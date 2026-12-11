pub mod graphql;
pub mod http;
pub(crate) mod sse;

use crate::assertion::Observation;
use crate::error::DiagnosticCode;

#[derive(Debug, Clone)]
pub enum AdapterDecodeOutcome {
    Valid(Observation),
    ContractFailure {
        http_status: u16,
        duration: u64,
        code: DiagnosticCode,
        message: String,
    },
    ExecutionError {
        http_status: u16,
        duration: u64,
        code: DiagnosticCode,
        message: String,
    },
}
