use crate::parser::ParseError;
use crate::value::{SpecNumber, SpecValue};
use saphyr_parser::{Event, Parser, ScalarStyle, Span};
use std::collections::BTreeMap;

enum YamlFrame {
    Sequence(Vec<SpecValue>),
    Mapping {
        map: BTreeMap<String, SpecValue>,
        pending_key: Option<String>,
    },
}

fn span_err(span: Span, msg: impl Into<String>) -> ParseError {
    ParseError {
        message: msg.into(),
        line: span.start.line().max(1),
        column: span.start.col().max(1),
    }
}

/// Parse strict JSON-compatible YAML 1.2 subset into `SpecValue` (§5.3).
/// Rejects multiple documents, anchors, aliases, custom tags, merge keys `<<`,
/// duplicate keys, non-string keys, non-finite numbers, and depth > `max_depth`.
pub fn parse_yaml_strict(
    bytes: &[u8],
    max_bytes: usize,
    max_depth: usize,
) -> Result<SpecValue, ParseError> {
    if bytes.len() > max_bytes {
        return Err(ParseError {
            message: format!(
                "YAML document size {} exceeds limit of {max_bytes} bytes",
                bytes.len()
            ),
            line: 1,
            column: 1,
        });
    }
    let text = std::str::from_utf8(bytes).map_err(|e| ParseError {
        message: format!("invalid UTF-8 in YAML input: {e}"),
        line: 1,
        column: 1,
    })?;
    let text = text.strip_prefix('\u{FEFF}').unwrap_or(text);

    let mut parser = Parser::new_from_str(text);
    let mut doc_count = 0usize;
    let mut stack: Vec<YamlFrame> = Vec::new();
    let mut root: Option<SpecValue> = None;

    while let Some(ev_res) = parser.next_event() {
        let (ev, span) = ev_res.map_err(|se| ParseError {
            message: format!("YAML syntax error: {se}"),
            line: se.marker().line().max(1),
            column: se.marker().col().max(1),
        })?;

        match ev {
            Event::Nothing | Event::StreamStart | Event::StreamEnd | Event::DocumentEnd => {}
            Event::DocumentStart(_) => {
                doc_count += 1;
                if doc_count > 1 {
                    return Err(span_err(
                        span,
                        "multiple YAML documents in a single file are forbidden",
                    ));
                }
            }
            Event::Alias(_) => {
                return Err(span_err(span, "YAML aliases (*alias) are forbidden"));
            }
            Event::SequenceStart(anchor, tag) => {
                if anchor != 0 {
                    return Err(span_err(span, "YAML anchors (&anchor) are forbidden"));
                }
                if tag.is_some() {
                    return Err(span_err(span, "YAML tags (!tag) are forbidden"));
                }
                if let Some(YamlFrame::Mapping { pending_key, .. }) = stack.last()
                    && pending_key.is_none()
                {
                    return Err(span_err(span, "non-string YAML mapping key is forbidden"));
                }
                if stack.len() + 1 > max_depth {
                    return Err(span_err(
                        span,
                        format!("YAML nesting depth exceeds maximum of {max_depth}"),
                    ));
                }
                stack.push(YamlFrame::Sequence(Vec::new()));
            }
            Event::SequenceEnd => {
                let Some(YamlFrame::Sequence(items)) = stack.pop() else {
                    return Err(span_err(span, "unexpected end of YAML sequence"));
                };
                push_completed_value(&mut stack, &mut root, SpecValue::Array(items), span)?;
            }
            Event::MappingStart(anchor, tag) => {
                if anchor != 0 {
                    return Err(span_err(span, "YAML anchors (&anchor) are forbidden"));
                }
                if tag.is_some() {
                    return Err(span_err(span, "YAML tags (!tag) are forbidden"));
                }
                if let Some(YamlFrame::Mapping { pending_key, .. }) = stack.last()
                    && pending_key.is_none()
                {
                    return Err(span_err(span, "non-string YAML mapping key is forbidden"));
                }
                if stack.len() + 1 > max_depth {
                    return Err(span_err(
                        span,
                        format!("YAML nesting depth exceeds maximum of {max_depth}"),
                    ));
                }
                stack.push(YamlFrame::Mapping {
                    map: BTreeMap::new(),
                    pending_key: None,
                });
            }
            Event::MappingEnd => {
                let Some(YamlFrame::Mapping { map, pending_key }) = stack.pop() else {
                    return Err(span_err(span, "unexpected end of YAML mapping"));
                };
                if pending_key.is_some() {
                    return Err(span_err(span, "YAML mapping ended with missing value"));
                }
                push_completed_value(&mut stack, &mut root, SpecValue::Object(map), span)?;
            }
            Event::Scalar(val, style, anchor, tag) => {
                if anchor != 0 {
                    return Err(span_err(span, "YAML anchors (&anchor) are forbidden"));
                }
                if tag.is_some() {
                    return Err(span_err(span, "YAML tags (!tag) are forbidden"));
                }

                let is_mapping_key = matches!(
                    stack.last(),
                    Some(YamlFrame::Mapping {
                        pending_key: None,
                        ..
                    })
                );

                if is_mapping_key {
                    let key_str = parse_yaml_mapping_key(&val, style, span)?;
                    if let Some(YamlFrame::Mapping { map, pending_key }) = stack.last_mut() {
                        if map.contains_key(&key_str) {
                            return Err(span_err(
                                span,
                                format!("duplicate YAML mapping key '{key_str}'"),
                            ));
                        }
                        *pending_key = Some(key_str);
                    }
                } else {
                    let parsed_val = parse_yaml_scalar_value(&val, style, span)?;
                    push_completed_value(&mut stack, &mut root, parsed_val, span)?;
                }
            }
        }
    }

    if doc_count == 0 {
        return Err(ParseError {
            message: "empty YAML document".to_string(),
            line: 1,
            column: 1,
        });
    }
    if !stack.is_empty() {
        return Err(ParseError {
            message: "unclosed container in YAML document".to_string(),
            line: 1,
            column: 1,
        });
    }
    root.ok_or_else(|| ParseError {
        message: "YAML document contains no root value".to_string(),
        line: 1,
        column: 1,
    })
}

fn push_completed_value(
    stack: &mut [YamlFrame],
    root: &mut Option<SpecValue>,
    val: SpecValue,
    span: Span,
) -> Result<(), ParseError> {
    match stack.last_mut() {
        Some(YamlFrame::Sequence(items)) => {
            items.push(val);
            Ok(())
        }
        Some(YamlFrame::Mapping { map, pending_key }) => {
            let Some(key) = pending_key.take() else {
                return Err(span_err(
                    span,
                    "internal YAML parser error: value without pending key",
                ));
            };
            map.insert(key, val);
            Ok(())
        }
        None => {
            if root.is_some() {
                return Err(span_err(span, "multiple root values in YAML document"));
            }
            *root = Some(val);
            Ok(())
        }
    }
}

fn parse_yaml_mapping_key(val: &str, style: ScalarStyle, span: Span) -> Result<String, ParseError> {
    if style == ScalarStyle::Plain {
        if span.start.index() == span.end.index() {
            return Err(span_err(
                span,
                "empty unquoted YAML mapping key is forbidden",
            ));
        }
        if val == "<<" {
            return Err(span_err(span, "YAML merge key '<<' is forbidden"));
        }
        if matches!(
            val,
            "null" | "Null" | "NULL" | "~" | "true" | "false" | "True" | "False" | "TRUE" | "FALSE"
        ) || is_non_finite_keyword(val)
            || is_yaml_radix_int(val)
            || is_numeric_like_token(val)
        {
            return Err(span_err(
                span,
                "non-string unquoted YAML mapping key is forbidden; quote string keys",
            ));
        }
    }
    Ok(val.to_string())
}

fn parse_yaml_scalar_value(
    val: &str,
    style: ScalarStyle,
    span: Span,
) -> Result<SpecValue, ParseError> {
    if style != ScalarStyle::Plain {
        return Ok(SpecValue::String(val.to_string()));
    }
    if span.start.index() == span.end.index() {
        return Err(span_err(
            span,
            "empty unquoted YAML value is forbidden; use explicit 'null' or '\"\"'",
        ));
    }

    match val {
        "null" => return Ok(SpecValue::Null),
        "true" => return Ok(SpecValue::Bool(true)),
        "false" => return Ok(SpecValue::Bool(false)),
        "~" | "Null" | "NULL" => {
            return Err(span_err(
                span,
                format!("non-JSON YAML null literal '{val}' is forbidden; use 'null'"),
            ));
        }
        "True" | "TRUE" | "False" | "FALSE" => {
            return Err(span_err(
                span,
                format!(
                    "non-JSON YAML boolean literal '{val}' is forbidden; use lowercase 'true' or 'false'"
                ),
            ));
        }
        _ => {}
    }

    if is_non_finite_keyword(val) {
        return Err(span_err(
            span,
            format!("non-finite numeric literal '{val}' is forbidden"),
        ));
    }
    if is_yaml_radix_int(val) {
        return Err(span_err(
            span,
            format!("non-decimal YAML integer literal '{val}' is forbidden"),
        ));
    }
    if is_numeric_like_token(val) {
        let num = SpecNumber::parse_strict(val)
            .map_err(|msg| span_err(span, format!("invalid numeric literal '{val}': {msg}")))?;
        return Ok(SpecValue::Number(num));
    }

    Ok(SpecValue::String(val.to_string()))
}

fn is_non_finite_keyword(s: &str) -> bool {
    let lower = s.to_ascii_lowercase();
    matches!(
        lower.as_str(),
        ".inf" | "-.inf" | "+.inf" | ".nan" | "nan" | "infinity" | "-infinity" | "+infinity"
    )
}

fn is_yaml_radix_int(s: &str) -> bool {
    let rest = s.strip_prefix(['+', '-']).unwrap_or(s);
    if rest.len() >= 3 {
        let prefix = &rest[..2];
        let body = &rest[2..];
        if (prefix.eq_ignore_ascii_case("0x")
            && body.bytes().all(|b| b.is_ascii_hexdigit() || b == b'_'))
            || (prefix.eq_ignore_ascii_case("0o")
                && body.bytes().all(|b| matches!(b, b'0'..=b'7' | b'_')))
            || (prefix.eq_ignore_ascii_case("0b")
                && body.bytes().all(|b| matches!(b, b'0' | b'1' | b'_')))
        {
            return true;
        }
    }
    false
}

fn is_numeric_like_token(s: &str) -> bool {
    let bytes = s.as_bytes();
    if bytes.is_empty() || !matches!(bytes[0], b'0'..=b'9' | b'+' | b'-' | b'.') {
        return false;
    }
    let mut i = 0;
    if matches!(bytes[0], b'+' | b'-') {
        i += 1;
        if i >= bytes.len() {
            return false;
        }
    }
    let mut saw_digit = false;
    let mut dot_count = 0usize;
    let mut saw_exp = false;
    while i < bytes.len() {
        match bytes[i] {
            b'0'..=b'9' => {
                saw_digit = true;
                i += 1;
            }
            b'_' => i += 1,
            b'.' => {
                if saw_exp || dot_count >= 1 {
                    return false;
                }
                dot_count += 1;
                i += 1;
            }
            b'e' | b'E' => {
                if saw_exp || !saw_digit {
                    return false;
                }
                saw_exp = true;
                i += 1;
                if i < bytes.len() && matches!(bytes[i], b'+' | b'-') {
                    i += 1;
                }
                if i >= bytes.len() || !bytes[i].is_ascii_digit() {
                    return false;
                }
            }
            _ => return false,
        }
    }
    saw_digit
}
