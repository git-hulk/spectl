use crate::model::RuntimeKind;
use serde::{Deserialize, Serialize};
use serde_json::Value;
use spectl_core::evidence::{MAX_EVIDENCE_VALUE_BYTES, mask_secrets_and_controls};
use spectl_core::loader::MAX_DOCUMENT_BYTES;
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
struct AgentOutput {
    reply: Vec<u8>,
    diagnostic: Vec<u8>,
    progress: Vec<u8>,
    live: LivePreview,
    final_answer: bool,
}

#[derive(Default, Serialize, Deserialize)]
#[serde(default, rename_all = "camelCase")]
pub(crate) struct LivePreview {
    #[serde(skip_serializing_if = "String::is_empty")]
    live_output: String,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    live_commands: Vec<LiveCommand>,
    #[serde(skip_serializing_if = "std::ops::Not::not")]
    earlier_commands_omitted: bool,
}

#[derive(Serialize, Deserialize)]
struct LiveCommand {
    #[serde(skip)]
    id: String,
    command: String,
    output: String,
    passed: Option<bool>,
}

pub(super) async fn capture(
    child: &mut Child,
    runtime: RuntimeKind,
    path: &Path,
    secrets: &[String],
) -> io::Result<(ExitStatus, Vec<u8>, Vec<u8>)> {
    let mut stdout = child.stdout.take().unwrap();
    let mut stderr = child.stderr.take().unwrap();
    let mut out = [0; 8192];
    let mut err = [0; 4096];
    let mut status = None;
    let (mut read_out, mut read_err) = (true, true);
    let mut output = AgentOutput::default();
    let mut event = Vec::new();
    let mut dirty = false;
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
                    output.progress.extend_from_slice(&err[..n]);
                    dirty = true;
                }
            }
            _ = tick.tick(), if dirty => {
                output.live.live_output = masked_tail(&output.progress, secrets);
                if custom && !output.reply.is_empty() {
                    let text = &mut output.live.live_output;
                    if !text.is_empty() && !text.ends_with('\n') {
                        text.push('\n');
                    }
                    text.push_str(&masked_tail(&output.reply, secrets));
                }
                let _ = publish(path, &output.live);
                dirty = false;
            }
        }
        if output.progress.len() > 2 * window {
            output.progress.drain(..output.progress.len() - window);
        }
    }
    Ok((status.unwrap(), output.reply, output.diagnostic))
}

// Replace the preview atomically so concurrent polls always see a complete snapshot.
fn publish(path: &Path, preview: &LivePreview) -> io::Result<()> {
    let mut file = tempfile::NamedTempFile::new_in(path.parent().unwrap())?;
    file.write_all(&serde_json::to_vec(preview)?)?;
    file.persist(path)?;
    Ok(())
}

fn masked_tail(bytes: &[u8], secrets: &[String]) -> String {
    let mut text = mask_secrets_and_controls(&String::from_utf8_lossy(bytes), secrets);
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
    let mut start = text.len().saturating_sub(MAX_DOCUMENT_BYTES);
    while !text.is_char_boundary(start) {
        start += 1;
    }
    text.drain(..start);
    text
}

impl LivePreview {
    // A tool result can arrive after a later command has already finished.
    fn command(
        &mut self,
        id: &Value,
        command: Option<&str>,
        output: Option<&str>,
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
                    output: String::new(),
                    passed: None,
                });
                commands.last_mut().unwrap()
            }
        };
        if let Some(text) = output {
            entry.output = if passed.is_some() {
                mask_secrets_and_controls(text, secrets)
            } else {
                masked_tail(text.as_bytes(), secrets)
            };
        }
        entry.passed = passed;

        // Bound the snapshot by dropping whole older calls, never the head of a command.
        let mut bytes = 0;
        for i in (0..commands.len()).rev() {
            let c = &commands[i];
            bytes += c.id.len() + c.command.len() + c.output.len() + size_of::<LiveCommand>();
            if bytes > MAX_EVENT && commands.len() > 1 {
                let drop_count = (i + 1).min(commands.len() - 1);
                commands.drain(..drop_count);
                self.earlier_commands_omitted = true;
                break;
            }
        }
        true
    }

    fn claude_tools(&mut self, blocks: &Value, secrets: &[String]) -> bool {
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
                    dirty |= self.command(
                        &block["tool_use_id"],
                        None,
                        content.as_str().or(text.as_deref()),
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
                return self.live.claude_tools(&v["message"]["content"], secrets);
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
            assert_eq!(command.output, expected);
            assert_eq!(command.passed, (event == "item.completed").then_some(true));
        }
        assert!(out.reply.is_empty());
    }
}
