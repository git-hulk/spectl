use std::cmp::Ordering;
use std::fmt;

/// Maximum significant decimal digits for JSON/YAML numbers (§5.3).
pub const MAX_SIGNIFICANT_DIGITS: usize = 128;
/// Maximum absolute exponent for JSON/YAML numbers (§5.3).
pub const MAX_EXPONENT_ABS: i32 = 308;
/// Maximum raw mantissa digits to prevent pathological zero-padded literals.
const MAX_RAW_MANTISSA_DIGITS: usize = 512;

/// Exact arbitrary-precision decimal number within §5.3 bounds.
///
/// Represents `0` with `negative = false, digits = [], sci_exp = 0`.
/// Any non-zero value is normalized to `(-1)^negative * (d_0 . d_1 ... d_{k-1}) * 10^sci_exp`
/// with `d_0 in 1..=9` and `d_{k-1} in 1..=9` (leading and trailing zeros stripped).
/// Preserves the original validated literal text in `raw` for canonical digest hashing (§5.4).
#[derive(Clone, Debug)]
pub struct SpecNumber {
    raw: String,
    negative: bool,
    digits: Vec<u8>,
    sci_exp: i32,
}

impl SpecNumber {
    pub fn parse_strict(raw: &str) -> Result<Self, String> {
        let bytes = raw.as_bytes();
        if bytes.is_empty() {
            return Err("empty number token".to_string());
        }
        let mut idx = 0;
        let mut negative = false;
        if bytes[idx] == b'-' {
            negative = true;
            idx += 1;
            if idx >= bytes.len() {
                return Err("bare minus sign is not a valid number".to_string());
            }
        } else if bytes[idx] == b'+' {
            return Err("leading '+' is not allowed in JSON numbers".to_string());
        }

        let int_start = idx;
        if bytes[idx] == b'0' {
            idx += 1;
            if idx < bytes.len() && bytes[idx].is_ascii_digit() {
                return Err("leading zeros are not allowed in JSON numbers".to_string());
            }
        } else if bytes[idx].is_ascii_digit() {
            while idx < bytes.len() && bytes[idx].is_ascii_digit() {
                idx += 1;
            }
        } else {
            return Err(format!("invalid number literal '{raw}'"));
        }
        let int_part = &bytes[int_start..idx];

        let mut frac_part: &[u8] = &[];
        if idx < bytes.len() && bytes[idx] == b'.' {
            idx += 1;
            let frac_start = idx;
            while idx < bytes.len() && bytes[idx].is_ascii_digit() {
                idx += 1;
            }
            if idx == frac_start {
                return Err("decimal point must be followed by at least one digit".to_string());
            }
            frac_part = &bytes[frac_start..idx];
        }

        if int_part.len() + frac_part.len() > MAX_RAW_MANTISSA_DIGITS {
            return Err(format!(
                "number mantissa exceeds maximum length ({MAX_RAW_MANTISSA_DIGITS} digits)"
            ));
        }

        let mut raw_exp: i32 = 0;
        if idx < bytes.len() && (bytes[idx] == b'e' || bytes[idx] == b'E') {
            idx += 1;
            if idx >= bytes.len() {
                return Err("exponent indicator must be followed by digits".to_string());
            }
            let mut exp_neg = false;
            if bytes[idx] == b'-' {
                exp_neg = true;
                idx += 1;
            } else if bytes[idx] == b'+' {
                idx += 1;
            }
            let exp_start = idx;
            while idx < bytes.len() && bytes[idx].is_ascii_digit() {
                let d = (bytes[idx] - b'0') as i32;
                raw_exp = raw_exp.saturating_mul(10).saturating_add(d);
                idx += 1;
            }
            if idx == exp_start {
                return Err("exponent must contain at least one digit".to_string());
            }
            if raw_exp > MAX_EXPONENT_ABS {
                return Err(format!(
                    "exponent magnitude exceeds maximum ({MAX_EXPONENT_ABS})"
                ));
            }
            if exp_neg {
                raw_exp = -raw_exp;
            }
        }

        if idx != bytes.len() {
            return Err(format!("invalid trailing characters in number '{raw}'"));
        }

        let int_len = int_part.len() as i32;
        let mut combined = Vec::with_capacity(int_part.len() + frac_part.len());
        for &b in int_part.iter().chain(frac_part.iter()) {
            combined.push(b - b'0');
        }

        let Some(first) = combined.iter().position(|&d| d != 0) else {
            return Ok(Self {
                raw: raw.to_string(),
                negative: false,
                digits: Vec::new(),
                sci_exp: 0,
            });
        };
        let last = combined.iter().rposition(|&d| d != 0).unwrap_or(first);
        let sig_slice = &combined[first..=last];
        if sig_slice.len() > MAX_SIGNIFICANT_DIGITS {
            return Err(format!(
                "number has {} significant digits, exceeding limit of {MAX_SIGNIFICANT_DIGITS}",
                sig_slice.len()
            ));
        }

        let sci_exp = (int_len - 1 - (first as i32)) + raw_exp;
        if sci_exp.abs() > MAX_EXPONENT_ABS {
            return Err(format!(
                "normalized scientific exponent {sci_exp} exceeds limit of ±{MAX_EXPONENT_ABS}"
            ));
        }

        Ok(Self {
            raw: raw.to_string(),
            negative,
            digits: sig_slice.to_vec(),
            sci_exp,
        })
    }

    pub fn from_u64(n: u64) -> Self {
        Self::parse_strict(&n.to_string()).expect("u64 is always a valid SpecNumber")
    }

    pub fn raw(&self) -> &str {
        &self.raw
    }

    pub fn is_zero(&self) -> bool {
        self.digits.is_empty()
    }

    pub fn is_integer(&self) -> bool {
        if self.digits.is_empty() {
            return true;
        }
        if self.sci_exp < 0 {
            return false;
        }
        (self.sci_exp as usize) + 1 >= self.digits.len()
    }

    pub fn to_u64_exact(&self) -> Option<u64> {
        if self.negative || !self.is_integer() {
            return None;
        }
        if self.digits.is_empty() {
            return Some(0);
        }
        let total_digits = (self.sci_exp as usize) + 1;
        if total_digits > 20 {
            return None;
        }
        let mut acc: u64 = 0;
        for i in 0..total_digits {
            let d = self.digits.get(i).copied().unwrap_or(0) as u64;
            acc = acc.checked_mul(10)?.checked_add(d)?;
        }
        Some(acc)
    }

    pub fn to_u16_exact(&self) -> Option<u16> {
        u16::try_from(self.to_u64_exact()?).ok()
    }
}

impl PartialEq for SpecNumber {
    fn eq(&self, other: &Self) -> bool {
        self.negative == other.negative
            && self.sci_exp == other.sci_exp
            && self.digits == other.digits
    }
}

impl Eq for SpecNumber {}

impl PartialOrd for SpecNumber {
    fn partial_cmp(&self, other: &Self) -> Option<Ordering> {
        Some(self.cmp(other))
    }
}

impl Ord for SpecNumber {
    fn cmp(&self, other: &Self) -> Ordering {
        if self.is_zero() && other.is_zero() {
            return Ordering::Equal;
        }
        if self.is_zero() {
            return if other.negative {
                Ordering::Greater
            } else {
                Ordering::Less
            };
        }
        if other.is_zero() {
            return if self.negative {
                Ordering::Less
            } else {
                Ordering::Greater
            };
        }
        match (self.negative, other.negative) {
            (true, false) => Ordering::Less,
            (false, true) => Ordering::Greater,
            (false, false) => self
                .sci_exp
                .cmp(&other.sci_exp)
                .then_with(|| self.digits.cmp(&other.digits)),
            (true, true) => other
                .sci_exp
                .cmp(&self.sci_exp)
                .then_with(|| other.digits.cmp(&self.digits)),
        }
    }
}

impl fmt::Display for SpecNumber {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.raw)
    }
}
