//! Core specification engine for `spectl`.
#![allow(clippy::result_large_err)]

pub mod adapter;
pub mod assertion;
pub mod compiler;
pub mod diff;
mod effect;
pub mod error;
pub mod evidence;
pub mod jsonpath;
pub mod known_failures;
pub mod lint;
pub mod loader;
pub mod model;
pub mod parser;
pub mod profile;
pub mod runner;
pub mod schema;
mod script;
pub mod transport;
pub mod value;
