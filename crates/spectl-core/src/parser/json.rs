use crate::parser::ParseError;
use crate::value::{SpecNumber, SpecValue};
use std::collections::BTreeMap;

/// Parse strict RFC 8259 JSON with duplicate-key rejection, nesting depth <= `max_depth`,
/// and exact 128-digit number bounds.
pub fn parse_json_strict(
    bytes: &[u8],
    max_bytes: usize,
    max_depth: usize,
) -> Result<SpecValue, ParseError> {
    if bytes.len() > max_bytes {
        return Err(ParseError {
            message: format!(
                "JSON document size {} exceeds limit of {max_bytes} bytes",
                bytes.len()
            ),
            line: 1,
            column: 1,
        });
    }
    let text = std::str::from_utf8(bytes).map_err(|e| ParseError {
        message: format!("invalid UTF-8 in JSON input: {e}"),
        line: 1,
        column: 1,
    })?;
    if text.starts_with('\u{FEFF}') {
        return Err(ParseError {
            message: "UTF-8 BOM is not permitted in strict JSON".to_string(),
            line: 1,
            column: 1,
        });
    }
    let mut parser = JsonParser {
        src: text,
        bytes: text.as_bytes(),
        pos: 0,
        max_depth,
    };
    parser.skip_ws();
    let val = parser.parse_value(0)?;
    parser.skip_ws();
    if parser.pos != parser.bytes.len() {
        return Err(parser.err("unexpected trailing characters after JSON value"));
    }
    Ok(val)
}

struct JsonParser<'a> {
    src: &'a str,
    bytes: &'a [u8],
    pos: usize,
    max_depth: usize,
}

impl<'a> JsonParser<'a> {
    fn line_col(&self, offset: usize) -> (usize, usize) {
        let clamped = offset.min(self.bytes.len());
        let mut line = 1usize;
        let mut col = 1usize;
        for ch in self.src[..clamped].chars() {
            if ch == '\n' {
                line += 1;
                col = 1;
            } else {
                col += 1;
            }
        }
        (line, col)
    }

    fn err(&self, msg: impl Into<String>) -> ParseError {
        let (line, column) = self.line_col(self.pos);
        ParseError {
            message: msg.into(),
            line,
            column,
        }
    }

    fn err_at(&self, offset: usize, msg: impl Into<String>) -> ParseError {
        let (line, column) = self.line_col(offset);
        ParseError {
            message: msg.into(),
            line,
            column,
        }
    }

    fn skip_ws(&mut self) {
        while self.pos < self.bytes.len() {
            match self.bytes[self.pos] {
                b' ' | b'\t' | b'\n' | b'\r' => self.pos += 1,
                _ => break,
            }
        }
    }

    fn peek(&self) -> Option<u8> {
        self.bytes.get(self.pos).copied()
    }

    fn parse_value(&mut self, depth: usize) -> Result<SpecValue, ParseError> {
        self.skip_ws();
        let Some(b) = self.peek() else {
            return Err(self.err("unexpected end of JSON input"));
        };
        match b {
            b'n' => {
                if self.bytes[self.pos..].starts_with(b"null") {
                    self.pos += 4;
                    Ok(SpecValue::Null)
                } else {
                    Err(self.err("invalid literal; expected 'null'"))
                }
            }
            b't' => {
                if self.bytes[self.pos..].starts_with(b"true") {
                    self.pos += 4;
                    Ok(SpecValue::Bool(true))
                } else {
                    Err(self.err("invalid literal; expected 'true'"))
                }
            }
            b'f' => {
                if self.bytes[self.pos..].starts_with(b"false") {
                    self.pos += 5;
                    Ok(SpecValue::Bool(false))
                } else {
                    Err(self.err("invalid literal; expected 'false'"))
                }
            }
            b'"' => self.parse_string().map(SpecValue::String),
            b'[' => self.parse_array(depth + 1),
            b'{' => self.parse_object(depth + 1),
            b'-' | b'0'..=b'9' => self.parse_number().map(SpecValue::Number),
            _ => Err(self.err(format!("unexpected character '{}'", b as char))),
        }
    }

    fn parse_array(&mut self, depth: usize) -> Result<SpecValue, ParseError> {
        if depth > self.max_depth {
            return Err(self.err(format!(
                "JSON nesting depth exceeds maximum of {}",
                self.max_depth
            )));
        }
        self.pos += 1;
        self.skip_ws();
        let mut items = Vec::new();
        if self.peek() == Some(b']') {
            self.pos += 1;
            return Ok(SpecValue::Array(items));
        }
        loop {
            let v = self.parse_value(depth)?;
            items.push(v);
            self.skip_ws();
            match self.peek() {
                Some(b',') => {
                    self.pos += 1;
                    self.skip_ws();
                    if self.peek() == Some(b']') {
                        return Err(self.err("trailing comma is not allowed in JSON array"));
                    }
                }
                Some(b']') => {
                    self.pos += 1;
                    break;
                }
                _ => return Err(self.err("expected ',' or ']' in JSON array")),
            }
        }
        Ok(SpecValue::Array(items))
    }

    fn parse_object(&mut self, depth: usize) -> Result<SpecValue, ParseError> {
        if depth > self.max_depth {
            return Err(self.err(format!(
                "JSON nesting depth exceeds maximum of {}",
                self.max_depth
            )));
        }
        self.pos += 1;
        self.skip_ws();
        let mut map = BTreeMap::new();
        if self.peek() == Some(b'}') {
            self.pos += 1;
            return Ok(SpecValue::Object(map));
        }
        loop {
            self.skip_ws();
            if self.peek() != Some(b'"') {
                return Err(self.err("expected string key in JSON object"));
            }
            let key_offset = self.pos;
            let key = self.parse_string()?;
            if map.contains_key(&key) {
                return Err(self.err_at(key_offset, format!("duplicate object key '{key}'")));
            }
            self.skip_ws();
            if self.peek() != Some(b':') {
                return Err(self.err("expected ':' after object key"));
            }
            self.pos += 1;
            let val = self.parse_value(depth)?;
            map.insert(key, val);
            self.skip_ws();
            match self.peek() {
                Some(b',') => {
                    self.pos += 1;
                    self.skip_ws();
                    if self.peek() == Some(b'}') {
                        return Err(self.err("trailing comma is not allowed in JSON object"));
                    }
                }
                Some(b'}') => {
                    self.pos += 1;
                    break;
                }
                _ => return Err(self.err("expected ',' or '}' in JSON object")),
            }
        }
        Ok(SpecValue::Object(map))
    }

    fn parse_string(&mut self) -> Result<String, ParseError> {
        self.pos += 1;
        let mut out = String::new();
        while self.pos < self.bytes.len() {
            let b = self.bytes[self.pos];
            if b == b'"' {
                self.pos += 1;
                return Ok(out);
            }
            if b == b'\\' {
                self.pos += 1;
                if self.pos >= self.bytes.len() {
                    return Err(self.err("unterminated escape sequence in string"));
                }
                let esc = self.bytes[self.pos];
                self.pos += 1;
                match esc {
                    b'"' => out.push('"'),
                    b'\\' => out.push('\\'),
                    b'/' => out.push('/'),
                    b'b' => out.push('\u{08}'),
                    b'f' => out.push('\u{0C}'),
                    b'n' => out.push('\n'),
                    b'r' => out.push('\r'),
                    b't' => out.push('\t'),
                    b'u' => {
                        let code = self.read_hex4()?;
                        if (0xD800..=0xDBFF).contains(&code) {
                            if !self.bytes[self.pos..].starts_with(b"\\u") {
                                return Err(self.err("unpaired UTF-16 high surrogate in string"));
                            }
                            self.pos += 2;
                            let low = self.read_hex4()?;
                            if !(0xDC00..=0xDFFF).contains(&low) {
                                return Err(self.err("invalid UTF-16 low surrogate in string"));
                            }
                            let scalar =
                                0x10000 + (((code as u32 - 0xD800) << 10) | (low as u32 - 0xDC00));
                            let Some(ch) = char::from_u32(scalar) else {
                                return Err(self.err("invalid Unicode code point"));
                            };
                            out.push(ch);
                        } else if (0xDC00..=0xDFFF).contains(&code) {
                            return Err(self.err("unpaired UTF-16 low surrogate in string"));
                        } else {
                            let Some(ch) = char::from_u32(code as u32) else {
                                return Err(self.err("invalid Unicode code point"));
                            };
                            out.push(ch);
                        }
                    }
                    _ => return Err(self.err("invalid escape character in JSON string")),
                }
            } else if b < 0x20 {
                return Err(self.err("unescaped control character in JSON string"));
            } else {
                let ch = self.src[self.pos..]
                    .chars()
                    .next()
                    .expect("valid UTF-8 slice");
                out.push(ch);
                self.pos += ch.len_utf8();
            }
        }
        Err(self.err("unterminated JSON string"))
    }

    fn read_hex4(&mut self) -> Result<u16, ParseError> {
        if self.pos + 4 > self.bytes.len() {
            return Err(self.err("incomplete \\uXXXX escape in string"));
        }
        let hex_str = &self.src[self.pos..self.pos + 4];
        if !hex_str.bytes().all(|b| b.is_ascii_hexdigit()) {
            return Err(self.err("non-hex digit in \\uXXXX escape"));
        }
        let val = u16::from_str_radix(hex_str, 16).expect("validated hex");
        self.pos += 4;
        Ok(val)
    }

    fn parse_number(&mut self) -> Result<SpecNumber, ParseError> {
        let start = self.pos;
        while self.pos < self.bytes.len() {
            match self.bytes[self.pos] {
                b'0'..=b'9' | b'-' | b'+' | b'.' | b'e' | b'E' => self.pos += 1,
                _ => break,
            }
        }
        let token = &self.src[start..self.pos];
        SpecNumber::parse_strict(token).map_err(|msg| self.err_at(start, msg))
    }
}
