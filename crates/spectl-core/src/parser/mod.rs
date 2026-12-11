//! Strict in-memory JSON and YAML parsers producing `SpecValue` with line/column diagnostics.

pub mod json;
pub mod yaml;

pub use json::parse_json_strict;
pub use yaml::parse_yaml_strict;

/// Maximum nesting depth for JSON and YAML documents (§5.3).
pub const MAX_NESTING_DEPTH: usize = 64;

/// Parse error carrying 1-based line and column.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ParseError {
    pub message: String,
    pub line: usize,
    pub column: usize,
}
