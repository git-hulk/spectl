use crate::model::SseOptions;
use crate::parser::{MAX_NESTING_DEPTH, parse_json_strict};
use crate::value::{SpecNumber, SpecValue};
use std::collections::BTreeMap;

/// Incremental WHATWG Server-Sent Events (`text/event-stream`) parser.
///
/// Splits lines on raw byte boundaries (`\r\n`, `\n`, `\r`) so multi-byte UTF-8
/// characters split across HTTP chunks are decoded cleanly.
pub(crate) struct SseStreamParser {
    max_response_bytes: usize,
    options: SseOptions,
    started: bool,
    pending_cr: bool,
    line_buf: Vec<u8>,
    event_type: Option<String>,
    event_id: Option<String>,
    retry: Option<u64>,
    data_buf: String,
    has_data: bool,
    events: Vec<SpecValue>,
    stopped: bool,
}

impl SseStreamParser {
    pub(crate) fn new(max_response_bytes: usize, options: Option<&SseOptions>) -> Self {
        Self {
            max_response_bytes,
            options: options.cloned().unwrap_or_default(),
            started: false,
            pending_cr: false,
            line_buf: Vec::new(),
            event_type: None,
            event_id: None,
            retry: None,
            data_buf: String::new(),
            has_data: false,
            events: Vec::new(),
            stopped: false,
        }
    }

    /// Feed a chunk of raw UTF-8 bytes into the parser.
    /// Returns `Ok(true)` if a configured stop condition (`maxEvents`, `untilEvent`, `untilData`)
    /// has been satisfied and the caller may stop reading the stream cleanly.
    pub(crate) fn push_bytes(&mut self, bytes: &[u8]) -> Result<bool, String> {
        if self.stopped {
            return Ok(true);
        }

        for &b in bytes {
            if self.pending_cr {
                self.pending_cr = false;
                if b == b'\n' {
                    continue;
                }
            }

            if b == b'\r' {
                self.pending_cr = true;
                self.process_current_line()?;
                if self.stopped {
                    return Ok(true);
                }
            } else if b == b'\n' {
                self.process_current_line()?;
                if self.stopped {
                    return Ok(true);
                }
            } else {
                self.line_buf.push(b);
            }
        }

        Ok(self.stopped)
    }

    /// Finish parsing at EOF. Per WHATWG SSE §9.2.6, any trailing line without a
    /// terminating blank line is not dispatched, and invalid trailing UTF-8 is still rejected.
    pub(crate) fn finish(mut self) -> Result<SpecValue, String> {
        if !self.stopped
            && !self.line_buf.is_empty()
            && std::str::from_utf8(&self.line_buf).is_err()
        {
            return Err("SSE response stream is not valid UTF-8".to_string());
        }
        self.line_buf.clear();

        let mut root = BTreeMap::new();
        root.insert(
            "count".to_string(),
            SpecValue::Number(SpecNumber::from_u64(self.events.len() as u64)),
        );
        root.insert("events".to_string(), SpecValue::Array(self.events));
        Ok(SpecValue::Object(root))
    }

    fn process_current_line(&mut self) -> Result<(), String> {
        let mut line_str = std::str::from_utf8(&self.line_buf)
            .map_err(|_| "SSE response stream is not valid UTF-8".to_string())?;
        if !self.started {
            self.started = true;
            if let Some(stripped) = line_str.strip_prefix('\u{FEFF}') {
                line_str = stripped;
            }
        }

        if line_str.is_empty() {
            self.dispatch_event();
            self.line_buf.clear();
            return Ok(());
        }

        if line_str.starts_with(':') {
            self.line_buf.clear();
            return Ok(());
        }

        let (field, value) = match line_str.find(':') {
            Some(idx) => {
                let raw_val = &line_str[idx + 1..];
                let trimmed = raw_val.strip_prefix(' ').unwrap_or(raw_val);
                (&line_str[..idx], trimmed)
            }
            None => (line_str, ""),
        };

        match field {
            "event" => {
                self.event_type = Some(value.to_string());
            }
            "data" => {
                if self.has_data {
                    self.data_buf.push('\n');
                }
                self.data_buf.push_str(value);
                self.has_data = true;
            }
            "id" => {
                if !value.contains('\0') {
                    self.event_id = Some(value.to_string());
                }
            }
            "retry" => {
                if !value.is_empty()
                    && value.bytes().all(|b| b.is_ascii_digit())
                    && let Ok(ms) = value.parse::<u64>()
                {
                    self.retry = Some(ms);
                }
            }
            _ => {}
        }

        self.line_buf.clear();
        Ok(())
    }

    fn dispatch_event(&mut self) {
        if !self.has_data {
            self.event_type = None;
            self.event_id = None;
            self.retry = None;
            return;
        }

        let event_name = match self.event_type.take() {
            Some(s) if !s.is_empty() => s,
            _ => "message".to_string(),
        };
        let data = std::mem::take(&mut self.data_buf);
        self.has_data = false;
        let event_id = self.event_id.take();
        let retry = self.retry.take();

        let mut obj = BTreeMap::new();
        obj.insert("event".to_string(), SpecValue::String(event_name.clone()));
        if let Some(id) = event_id {
            obj.insert("id".to_string(), SpecValue::String(id));
        }
        if let Some(ms) = retry {
            obj.insert(
                "retry".to_string(),
                SpecValue::Number(SpecNumber::from_u64(ms)),
            );
        }
        obj.insert("data".to_string(), SpecValue::String(data.clone()));
        if !data.is_empty()
            && let Ok(parsed) =
                parse_json_strict(data.as_bytes(), self.max_response_bytes, MAX_NESTING_DEPTH)
        {
            obj.insert("json".to_string(), parsed);
        }

        self.events.push(SpecValue::Object(obj));

        let hit_max = self
            .options
            .max_events
            .is_some_and(|max| self.events.len() >= max);
        let hit_event = self
            .options
            .until_event
            .as_deref()
            .is_some_and(|target| target == event_name);
        let hit_data = self
            .options
            .until_data
            .as_deref()
            .is_some_and(|target| target == data);

        if hit_max || hit_event || hit_data {
            self.stopped = true;
        }
    }
}

pub(crate) fn has_sse_media_type(headers: &BTreeMap<String, Vec<Option<String>>>) -> bool {
    let Some(vals) = headers.get("content-type") else {
        return false;
    };
    let Some(Some(first)) = vals.first() else {
        return false;
    };
    let media = first
        .split(';')
        .next()
        .unwrap_or("")
        .trim()
        .to_ascii_lowercase();
    media == "text/event-stream"
}
