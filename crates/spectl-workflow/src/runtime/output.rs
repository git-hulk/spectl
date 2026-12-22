use super::{AgentTurnRequest, REPRODUCE_STAGE};
use crate::model::RuntimeKind;
use serde::{Deserialize, Serialize};
use serde_json::Value;
use spectl_core::evidence::{MAX_EVIDENCE_VALUE_BYTES, mask_secrets_and_controls};
use spectl_core::loader::MAX_DOCUMENT_BYTES;
use std::collections::VecDeque;
use std::io::{self, Write};
use std::path::Path;
use std::process::ExitStatus;
use std::time::Duration;
use tokio::io::AsyncReadExt;
use tokio::process::Child;

const MAX_EVENT: usize = 2 * MAX_DOCUMENT_BYTES;

#[derive(serde::Deserialize)]
struct StructuredResult<'a> {
    #[serde(borrow)]
    structured_output: &'a serde_json::value::RawValue,
}

#[derive(Default)]
pub(crate) struct AgentOutput {
    pub(super) reply: Vec<u8>,
    pub(super) diagnostic: Vec<u8>,
    keep_commands: bool,
    custom_command: Option<String>,
    order: OutputOrder,
    progress: Vec<u8>,
    live: LivePreview,
    final_answer: bool,
}

// The two pipes must stay independent for JSON parsing and test diagnostics.
// Remember the read boundaries before a preview tick can coalesce multiple writes.
#[derive(Default)]
pub(crate) struct OutputOrder {
    runs: VecDeque<(usize, usize)>,
    lengths: [usize; 2],
    truncated: bool,
}

impl OutputOrder {
    pub(crate) fn record(&mut self, stderr: bool, n: usize, window: usize) {
        if n == 0 {
            return;
        }
        let stream = usize::from(stderr);
        if let Some((_, len)) = self.runs.back_mut().filter(|(s, _)| *s == stream) {
            *len += n;
        } else {
            self.runs.push_back((stream, n));
        }
        self.lengths[stream] += n;
        let mut excess = (self.lengths[0] + self.lengths[1]).saturating_sub(window);
        while excess > 0 {
            let (s, len) = self.runs.front_mut().unwrap();
            let drop = (*len).min(excess);
            self.lengths[*s] -= drop;
            excess -= drop;
            *len -= drop;
            if *len == 0 {
                self.runs.pop_front();
            }
            self.truncated = true;
        }
    }

    pub(crate) fn render(
        &self,
        stdout: &[u8],
        stderr: &[u8],
        secrets: &[String],
        running: bool,
    ) -> (String, bool) {
        let streams = [stdout, stderr];
        let mut pos = [
            stdout.len() - self.lengths[0],
            stderr.len() - self.lengths[1],
        ];
        let overlap = secrets.iter().map(String::len).max().unwrap_or(0);
        let mut hidden = [0; 2];
        let mut bytes = Vec::with_capacity(self.lengths.iter().sum());
        for &(s, n) in &self.runs {
            let stream = streams[s];
            let end = pos[s] + n;
            let start = pos[s].max(hidden[s]);
            pos[s] = end;
            if start >= end {
                continue;
            }
            // recorded_stream masks the merged text. Also cover secrets interrupted
            // by a read of the other pipe, including a partial secret on a live pipe.
            let boundary = start.max(end.saturating_sub(overlap));
            let split = (boundary..end).find_map(|i| {
                let rest = &stream[i..];
                secrets.iter().find_map(|secret| {
                    let key = secret.as_bytes();
                    (i + key.len() > end
                        && (rest.starts_with(key) || (running && key.starts_with(rest))))
                    .then_some((i, i + key.len()))
                })
            });
            if let Some((i, until)) = split {
                bytes.extend_from_slice(&stream[start..i]);
                if until <= stream.len() {
                    bytes.extend_from_slice(b"[masked-secret]");
                }
                hidden[s] = until;
            } else {
                bytes.extend_from_slice(&stream[start..end]);
            }
        }
        let (text, truncated) = recorded_stream(&bytes, secrets, running);
        (text, truncated || self.truncated)
    }
}

#[derive(Default, Serialize, Deserialize)]
#[serde(default, rename_all = "camelCase")]
pub(crate) struct LivePreview {
    #[serde(skip_serializing_if = "String::is_empty")]
    live_output: String,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    live_commands: Vec<LiveCommand>,
    #[serde(skip_serializing_if = "Option::is_none")]
    live_checks: Option<Value>,
    #[serde(skip_serializing_if = "std::ops::Not::not")]
    earlier_commands_omitted: bool,
}

#[derive(Clone, Default, Serialize, Deserialize)]
#[serde(default, rename_all = "camelCase")]
struct LiveCommand {
    #[serde(skip)]
    id: String,
    command: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    output: Option<String>,
    #[serde(skip_serializing_if = "std::ops::Not::not")]
    order_unavailable: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    stdout: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    stderr: Option<String>,
    #[serde(skip_serializing_if = "std::ops::Not::not")]
    stdout_truncated: bool,
    #[serde(skip_serializing_if = "std::ops::Not::not")]
    stderr_truncated: bool,
    #[serde(skip_serializing_if = "std::ops::Not::not")]
    output_truncated: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    exit_code: Option<i64>,
    passed: Option<bool>,
}

pub(super) async fn capture(
    output: &mut AgentOutput,
    child: &mut Child,
    runtime: RuntimeKind,
    path: &Path,
    secrets: &[String],
) -> io::Result<ExitStatus> {
    let mut stdout = child.stdout.take().unwrap();
    let mut stderr = child.stderr.take().unwrap();
    let mut out = [0; 8192];
    let mut err = [0; 4096];
    let mut status = None;
    let (mut read_out, mut read_err) = (true, true);
    let mut event = Vec::new();
    let mut dirty = output.custom_command.is_some();
    let mut tick = tokio::time::interval(Duration::from_millis(250));
    tick.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Skip);
    tick.reset();
    let custom = runtime == RuntimeKind::Custom;
    // Keep enough overlap to mask a secret crossing the start of the displayed tail.
    let window = MAX_DOCUMENT_BYTES + secrets.iter().map(String::len).max().unwrap_or(0);

    while status.is_none() || read_out || read_err {
        tokio::select! {
            result = child.wait(), if status.is_none() => status = Some(result?),
            n = stdout.read(&mut out), if read_out => {
                let n = n?;
                read_out = n != 0;
                if custom {
                    let remaining = MAX_DOCUMENT_BYTES + 1 - output.reply.len();
                    output.order.record(false, n.min(remaining), window);
                    output.reply.extend_from_slice(&out[..n.min(remaining)]);
                    dirty = true;
                } else {
                    // Bound each JSONL record independently. Large tool results must not
                    // use up the final reply's budget or block subsequent events.
                    for part in out[..n].split_inclusive(|b| *b == b'\n') {
                        event.extend_from_slice(&part[..part.len().min(MAX_EVENT + 1 - event.len())]);
                        if part.ends_with(b"\n") {
                            dirty |= output.read_event(runtime, &event, secrets);
                            event.clear();
                        }
                    }
                    if !read_out && !event.is_empty() {
                        dirty |= output.read_event(runtime, &event, secrets);
                    }
                }
            }
            n = stderr.read(&mut err), if read_err => {
                let n = n?;
                read_err = n != 0;
                let remaining = MAX_EVIDENCE_VALUE_BYTES - output.diagnostic.len();
                output.diagnostic.extend_from_slice(&err[..n.min(remaining)]);
                if custom {
                    output.order.record(true, n, window);
                    output.progress.extend_from_slice(&err[..n]);
                    dirty = true;
                }
            }
            _ = tick.tick(), if dirty => {
                if custom {
                    output.update_custom(secrets, None);
                } else {
                    output.live.live_output = masked_tail(&output.progress, secrets);
                }
                let _ = output.publish(path);
                dirty = false;
            }
        }
        if output.progress.len() > 2 * window {
            output.progress.drain(..output.progress.len() - window);
        }
    }
    Ok(status.unwrap())
}

// Replace the preview atomically so concurrent polls always see a complete snapshot.
pub(crate) fn publish(path: &Path, preview: &impl Serialize) -> io::Result<()> {
    let mut file = tempfile::NamedTempFile::new_in(path.parent().unwrap())?;
    file.write_all(&serde_json::to_vec(preview)?)?;
    file.persist(path)?;
    Ok(())
}

fn masked_tail(bytes: &[u8], secrets: &[String]) -> String {
    let mut text = mask_secrets_and_controls(&String::from_utf8_lossy(bytes), secrets);
    withhold_secret_prefix(&mut text, secrets);
    let mut start = text.len().saturating_sub(MAX_DOCUMENT_BYTES);
    while !text.is_char_boundary(start) {
        start += 1;
    }
    text.drain(..start);
    text
}

pub(crate) fn recorded_stream(bytes: &[u8], secrets: &[String], running: bool) -> (String, bool) {
    let raw = String::from_utf8_lossy(bytes);
    let mut start = raw.len().saturating_sub(MAX_DOCUMENT_BYTES);
    if start > 0 {
        for secret in secrets.iter().filter(|s| !s.is_empty()) {
            for (i, _) in raw.match_indices(secret.as_str()) {
                if i >= start {
                    break;
                }
                start = start.max(i + secret.len());
            }
        }
        while !raw.is_char_boundary(start) {
            start += 1;
        }
    }
    let mut text = mask_secrets_and_controls(&raw[start..], secrets);
    if running {
        withhold_secret_prefix(&mut text, secrets);
    }
    let mut excess = text.len().saturating_sub(MAX_DOCUMENT_BYTES);
    while !text.is_char_boundary(excess) {
        excess += 1;
    }
    text.drain(..excess);
    (text, start > 0 || excess > 0)
}

fn withhold_secret_prefix(text: &mut String, secrets: &[String]) {
    // Withhold a possible secret prefix until the next read disambiguates it.
    let overlap = secrets
        .iter()
        .filter_map(|secret| {
            let max = secret.len().saturating_sub(1).min(text.len());
            (1..=max)
                .rev()
                .find(|&n| text.as_bytes().ends_with(&secret.as_bytes()[..n]))
        })
        .max()
        .unwrap_or(0);
    text.truncate(text.len() - overlap);
}

impl LivePreview {
    // A tool result can arrive after a later command has already finished.
    fn command(
        &mut self,
        id: &Value,
        command: Option<&str>,
        output: Option<&str>,
        streams: &Value,
        passed: Option<bool>,
        secrets: &[String],
    ) -> bool {
        let Some(id) = id.as_str() else { return false };
        let commands = &mut self.live_commands;
        let entry = match commands.iter_mut().find(|c| c.id == id) {
            Some(entry) => entry,
            None => {
                // Ignore results from unrelated tools, including structured replies.
                let Some(command) = command else { return false };
                commands.push(LiveCommand {
                    id: id.to_owned(),
                    command: mask_secrets_and_controls(command, secrets),
                    ..LiveCommand::default()
                });
                commands.last_mut().unwrap()
            }
        };
        let stream = |text: &str| recorded_stream(text.as_bytes(), secrets, passed.is_none());
        let stdout = streams["stdout"].as_str().map(stream);
        let stderr = streams["stderr"].as_str().map(stream);
        if let Some(text) =
            output.filter(|s| !s.is_empty() || (stdout.is_none() && stderr.is_none()))
        {
            let (text, truncated) = stream(text);
            entry.output = Some(text);
            entry.output_truncated = truncated;
            entry.order_unavailable = false;
        } else if stdout.is_some() || stderr.is_some() {
            // Each event reports cumulative streams. Append only the new suffixes
            // so later snapshots cannot reorder output from earlier events.
            let old_out = entry.stdout.as_deref().unwrap_or_default();
            let old_err = entry.stderr.as_deref().unwrap_or_default();
            let out = stdout.as_ref().map_or(old_out, |(s, _)| s.as_str());
            let err = stderr.as_ref().map_or(old_err, |(s, _)| s.as_str());
            let mut text = entry.output.take().unwrap_or_default();
            let (out, err) = match (out.strip_prefix(old_out), err.strip_prefix(old_err)) {
                (Some(a), Some(b)) => (a, b),
                _ => {
                    // A replacement or a truncated snapshot is no longer a delta.
                    text.clear();
                    entry.output_truncated = false;
                    entry.order_unavailable = false;
                    (out, err)
                }
            };
            text.push_str(out);
            if !out.is_empty() && !err.is_empty() {
                entry.order_unavailable = true;
                if !out.ends_with('\n') {
                    text.push('\n');
                }
            }
            text.push_str(err);
            let (text, truncated) = recorded_stream(text.as_bytes(), secrets, false);
            entry.output = Some(text);
            entry.output_truncated |= truncated;
        }
        if let Some((text, truncated)) = stdout {
            entry.stdout = Some(text);
            entry.stdout_truncated = truncated;
        }
        if let Some((text, truncated)) = stderr {
            entry.stderr = Some(text);
            entry.stderr_truncated = truncated;
        }
        entry.exit_code = streams["exit_code"].as_i64();
        entry.passed = passed;
        true
    }

    fn claude_tools(&mut self, blocks: &Value, result: &Value, secrets: &[String]) -> bool {
        let Some(blocks) = blocks.as_array() else {
            return false;
        };
        let mut dirty = false;
        for block in blocks {
            match block["type"].as_str() {
                Some("tool_use") if block["input"]["command"].is_string() => {
                    dirty |= self.command(
                        &block["id"],
                        block["input"]["command"].as_str(),
                        None,
                        &Value::Null,
                        None,
                        secrets,
                    );
                }
                Some("tool_result") => {
                    let content = &block["content"];
                    let text = content.as_array().map(|parts| {
                        parts
                            .iter()
                            .filter_map(|part| part["text"].as_str())
                            .collect::<Vec<_>>()
                            .join("\n")
                    });
                    // A message-level result belongs only to an unambiguous tool call.
                    let streams = if block["stdout"].is_string() || block["stderr"].is_string() {
                        block
                    } else if content.is_object() {
                        content
                    } else if blocks.len() == 1 {
                        result
                    } else {
                        &Value::Null
                    };
                    // Claude may return only a summary or just stdout as content.
                    // Prefer a transcript only if it covers both reported streams.
                    let transcript = content.as_str().or(text.as_deref()).filter(|text| {
                        ["stdout", "stderr"].iter().all(|key| {
                            let mut lines = text.lines();
                            streams[key]
                                .as_str()
                                .is_none_or(|s| s.lines().all(|line| lines.any(|l| l == line)))
                        })
                    });
                    dirty |= self.command(
                        &block["tool_use_id"],
                        None,
                        transcript,
                        streams,
                        Some(block["is_error"] != true),
                        secrets,
                    );
                }
                _ => {}
            }
        }
        dirty
    }
}

impl AgentOutput {
    pub(crate) fn new(req: &AgentTurnRequest<'_>) -> Self {
        // Reproduction records the runner's script invocation in response.commands.
        let keep_commands = req.stage_name != REPRODUCE_STAGE;
        Self {
            keep_commands,
            custom_command: (keep_commands && req.role.spec.command.is_some())
                .then(|| req.command_args().join(" ")),
            ..Self::default()
        }
    }

    pub(crate) fn attach(self, response: &mut Option<Value>) {
        if self.keep_commands && !self.live.live_commands.is_empty() {
            response.get_or_insert_with(|| serde_json::json!({}))["commands"] =
                serde_json::json!(self.live.live_commands);
        }
    }

    pub(super) fn update_custom(&mut self, secrets: &[String], status: Option<ExitStatus>) {
        if self.custom_command.is_none() && status.is_some() {
            return;
        }
        let (text, output_truncated) =
            self.order
                .render(&self.reply, &self.progress, secrets, status.is_none());
        if status.is_none() {
            self.live.live_output.clone_from(&text);
        }
        let Some(command) = &self.custom_command else {
            return;
        };
        let (stdout, stdout_truncated) = recorded_stream(&self.reply, secrets, status.is_none());
        let (stderr, stderr_truncated) = recorded_stream(&self.progress, secrets, status.is_none());
        self.live.live_commands = vec![LiveCommand {
            command: command.clone(),
            output: Some(text),
            output_truncated,
            stdout: Some(stdout),
            stderr: Some(stderr),
            stdout_truncated,
            stderr_truncated,
            exit_code: status.and_then(|s| s.code()).map(i64::from),
            passed: status.map(|s| s.success()),
            ..LiveCommand::default()
        }];
    }

    fn publish(&mut self, path: &Path) -> io::Result<()> {
        // Bound the preview without losing older command results from the recorded turn.
        let commands = &mut self.live.live_commands;
        let mut bytes = 0;
        for i in (0..commands.len()).rev() {
            let c = &commands[i];
            bytes += c.id.len()
                + c.command.len()
                + c.output.as_ref().map_or(0, String::len)
                + size_of::<LiveCommand>()
                + c.stdout.as_ref().map_or(0, String::len)
                + c.stderr.as_ref().map_or(0, String::len);
            if bytes > MAX_EVENT && commands.len() > 1 {
                let start = (i + 1).min(commands.len() - 1);
                if self.keep_commands {
                    return publish(
                        path,
                        &LivePreview {
                            live_commands: commands[start..].to_vec(),
                            live_output: self.live.live_output.clone(),
                            earlier_commands_omitted: true,
                            ..LivePreview::default()
                        },
                    );
                }
                self.live.earlier_commands_omitted = true;
                commands.drain(..start);
                break;
            }
        }
        publish(path, &self.live)
    }

    fn read_event(&mut self, runtime: RuntimeKind, line: &[u8], secrets: &[String]) -> bool {
        if line.iter().all(u8::is_ascii_whitespace) {
            return false;
        }
        let Ok(v) = serde_json::from_slice::<Value>(line) else {
            // A malformed final event must not promote an earlier message.
            self.reply.clear();
            return false;
        };
        let kind = v["type"].as_str().unwrap_or_default();
        let event = &v["event"];
        let item = &v["item"];
        let failure = match (runtime, kind) {
            (RuntimeKind::Claude, "result") if v["is_error"] == true => Some(&v["result"]),
            (RuntimeKind::Codex, "turn.failed") => Some(&v["error"]["message"]),
            _ => None,
        };
        if let Some(error) = failure {
            self.reply.clear();
            if let Some(text) = error.as_str() {
                self.diagnostic =
                    text.as_bytes()[..text.len().min(MAX_EVIDENCE_VALUE_BYTES)].to_vec();
            }
            return false;
        }

        let message = match (runtime, kind) {
            (RuntimeKind::Claude, "assistant" | "user") => {
                return self.live.claude_tools(
                    &v["message"]["content"],
                    &v["tool_use_result"],
                    secrets,
                );
            }
            (RuntimeKind::Claude, "stream_event") if event["delta"]["type"] == "text_delta" => {
                let Some(text) = event["delta"]["text"].as_str() else {
                    return false;
                };
                self.progress.extend_from_slice(text.as_bytes());
                return true;
            }
            (RuntimeKind::Claude, "stream_event")
                if event["content_block"]["type"] == "tool_use" =>
            {
                event["content_block"]["name"]
                    .as_str()
                    .filter(|name| !matches!(*name, "Bash" | "PowerShell"))
            }
            (RuntimeKind::Claude, "result") => {
                self.progress.clear();
                if !v["structured_output"].is_null() {
                    // Preserve duplicate keys for the strict JSON parser.
                    self.reply = serde_json::from_slice::<StructuredResult<'_>>(line)
                        .map(|r| r.structured_output.get().as_bytes().to_vec())
                        .unwrap_or_default();
                    return false;
                }
                self.reply = v["result"].as_str().unwrap_or_default().as_bytes().to_vec();
                return false;
            }
            (RuntimeKind::Codex, "item.started" | "item.updated" | "item.completed")
                if item["type"] == "command_execution" =>
            {
                let passed = (kind == "item.completed").then(|| {
                    item["exit_code"].as_i64().unwrap_or(0) == 0
                        && !matches!(item["status"].as_str(), Some("failed" | "declined"))
                });
                return self.live.command(
                    &item["id"],
                    item["command"].as_str(),
                    item["aggregated_output"].as_str(),
                    item,
                    passed,
                    secrets,
                );
            }
            (RuntimeKind::Codex, "item.completed") if item["type"] == "agent_message" => {
                let text = item["text"].as_str();
                match item["phase"].as_str() {
                    Some("commentary") => text,
                    None if self.final_answer => None,
                    Some("final_answer") | None => {
                        // Older Codex versions omit phase. Use their last message only.
                        self.final_answer = item["phase"] == "final_answer";
                        self.reply = text.unwrap_or_default().as_bytes().to_vec();
                        return false;
                    }
                    _ => None,
                }
            }
            (RuntimeKind::Codex, "item.started") => match item["type"].as_str() {
                Some("file_change") => Some("Editing files"),
                Some("mcp_tool_call") => item["tool"].as_str(),
                Some("web_search") => Some("Searching the web"),
                _ => None,
            },
            _ => None,
        };
        let Some(text) = message else { return false };
        if !self.progress.is_empty() && !self.progress.ends_with(b"\n") {
            self.progress.push(b'\n');
        }
        self.progress.extend_from_slice(text.as_bytes());
        self.progress.push(b'\n');
        true
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn only_codex_final_answers_replace_the_legacy_fallback() {
        let mut out = AgentOutput::default();
        let message = |phase: Option<&str>, text: &str| {
            json!({"type":"item.completed","item":{"type":"agent_message","phase":phase,"text":text}}).to_string()
        };
        for (phase, text, expected) in [
            (Some("commentary"), "Thinking aloud", ""),
            (None, "First", "First"),
            (None, "Last", "Last"),
            (Some("final_answer"), "Final", "Final"),
            (Some("commentary"), "More progress", "Final"),
            (None, "Legacy", "Final"),
        ] {
            out.read_event(RuntimeKind::Codex, message(phase, text).as_bytes(), &[]);
            assert_eq!(out.reply, expected.as_bytes());
        }
    }

    #[test]
    fn command_updates_replace_partial_output_without_losing_the_start() {
        let mut out = AgentOutput::default();
        let full = format!("first line\n{}\nlast line", "中".repeat(4096));
        let secrets = ["test-secret".to_owned()];
        for (event, text, expected) in [
            ("item.started", "", ""),
            ("item.updated", "partial test-se", "partial "),
            ("item.completed", full.as_str(), full.as_str()),
        ] {
            let line = json!({"type":event,"item":{"id":"a","type":"command_execution",
                "command":"printf '%s' test-secret","aggregated_output":text}});
            out.read_event(RuntimeKind::Codex, line.to_string().as_bytes(), &secrets);
            assert_eq!(out.live.live_commands.len(), 1);
            let command = &out.live.live_commands[0];
            assert_eq!(command.command, "printf '%s' [masked-secret]");
            assert_eq!(command.output.as_deref(), Some(expected));
            assert_eq!(command.passed, (event == "item.completed").then_some(true));
        }
        assert!(out.reply.is_empty());
    }

    #[test]
    fn command_output_follows_runtime_events_and_prefers_the_merged_transcript() {
        let mut out = AgentOutput::default();
        for (kind, fields, expected) in [
            ("item.updated", json!({"stderr":"first\n"}), "first\n"),
            (
                "item.updated",
                json!({"stdout":"second\n"}),
                "first\nsecond\n",
            ),
            (
                "item.updated",
                json!({"stderr":"first\nthird\n"}),
                "first\nsecond\nthird\n",
            ),
            (
                "item.completed",
                json!({"stdout":"second\nfourth\n", "stderr":"first\nthird\n",
                "aggregated_output":"first\nsecond\nthird\nfourth\n"}),
                "first\nsecond\nthird\nfourth\n",
            ),
        ] {
            let mut item = fields;
            item["type"] = json!("command_execution");
            item["id"] = json!("a");
            item["command"] = json!("run");
            let event = json!({"type":kind,"item":item});
            out.read_event(RuntimeKind::Codex, event.to_string().as_bytes(), &[]);
            let cmd = &out.live.live_commands[0];
            assert_eq!(cmd.output.as_deref(), Some(expected));
        }
    }

    #[test]
    fn interleaved_output_masks_secrets_split_by_other_writes() {
        let mut order = OutputOrder::default();
        let secrets = ["private-value".into()];
        order.record(true, 9, 64);
        order.record(false, 3, 64);
        assert_eq!(order.render(b"out", b"!private-", &secrets, true).0, "!out");
        order.record(true, 6, 64);
        assert_eq!(
            order.render(b"out", b"!private-value.", &secrets, false).0,
            "![masked-secret]out."
        );
    }

    #[test]
    fn limited_preview_keeps_all_commands_for_history() {
        let mut out = AgentOutput {
            keep_commands: true,
            ..AgentOutput::default()
        };
        let secrets = ["secret-value".to_owned()];
        for id in ["first", "second"] {
            let event = json!({"type":"item.updated","item":{
                "id":id,"type":"command_execution","command":id,
                "stdout":"x".repeat(MAX_DOCUMENT_BYTES + 10),"stderr":"partial secret-"
            }});
            out.read_event(RuntimeKind::Codex, event.to_string().as_bytes(), &secrets);
        }
        let temp = tempfile::tempdir().unwrap();
        let path = temp.path().join("preview");
        out.publish(&path).unwrap();
        let preview: LivePreview = serde_json::from_slice(&std::fs::read(path).unwrap()).unwrap();
        assert!(preview.earlier_commands_omitted);
        assert_eq!(preview.live_commands.len(), 1);
        assert_eq!(preview.live_commands[0].stderr.as_deref(), Some("partial "));
        let end = json!({"type":"item.completed","item":{
            "type":"command_execution","id":"first","stderr":"partial secret-value","exit_code":1
        }});
        out.read_event(RuntimeKind::Codex, end.to_string().as_bytes(), &secrets);
        let mut response = None;
        out.attach(&mut response);
        let response = response.unwrap();
        let commands = response["commands"].as_array().unwrap();
        assert_eq!(commands.len(), 2);
        assert_eq!(commands[0]["command"], "first");
        assert_eq!(commands[0]["stdoutTruncated"], true);
        assert_eq!(commands[0]["stderr"], "partial [masked-secret]");
        assert_eq!(commands[0]["exitCode"], 1);
    }
}
