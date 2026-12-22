use crate::adapter::http::resolve_value_template;
use crate::error::DiagnosticCode;
use crate::evidence::TypedValueEvidence;
use crate::jsonpath::Resolved;
use crate::model::{
    AssertionOp, CaptureSource, CompiledAssertion, CompiledEffectAssertion, HeaderSelection,
    ObservationSelector, ResponseMode, ValueTemplate,
};
use crate::transport::TransportError;
use crate::value::{SpecNumber, SpecValue};
use std::borrow::Cow;
use std::collections::BTreeMap;

/// Normalized HTTP / GraphQL response Observation (§6.4).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Observation {
    pub status: u16,
    /// Lowercase header name -> ordered values (`None` represents non-UTF-8 header bytes, mapped to JSON `null`).
    pub headers: BTreeMap<String, Vec<Option<String>>>,
    pub body_kind: ResponseMode,
    pub body: SpecValue,
    pub duration: u64,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AssertionOutcome {
    pub id: String,
    pub passed: bool,
    pub code: Option<DiagnosticCode>,
    pub region: String,
    pub path: String,
    pub operator: String,
    pub expected: Option<SpecValue>,
    pub actual: Option<SpecValue>, // None represents Missing
}

/// Resolve a region-separated `ObservationSelector` (`status` / `headers` / `body` JSONPath) zero-copy where possible.
pub fn resolve_selector<'a>(obs: &'a Observation, selector: &ObservationSelector) -> Resolved<'a> {
    match selector {
        ObservationSelector::Status => Resolved::Present(Cow::Owned(SpecValue::Number(
            SpecNumber::from_u64(obs.status as u64),
        ))),
        ObservationSelector::Header { name, selection } => {
            let Some(values) = obs.headers.get(name) else {
                return Resolved::Missing;
            };
            match selection {
                HeaderSelection::First => match values.first() {
                    Some(Some(s)) => Resolved::Present(Cow::Owned(SpecValue::String(s.clone()))),
                    Some(None) => Resolved::Present(Cow::Owned(SpecValue::Null)),
                    None => Resolved::Missing,
                },
                HeaderSelection::Index(idx) => match values.get(*idx) {
                    Some(Some(s)) => Resolved::Present(Cow::Owned(SpecValue::String(s.clone()))),
                    Some(None) => Resolved::Present(Cow::Owned(SpecValue::Null)),
                    None => Resolved::Missing,
                },
                HeaderSelection::All => {
                    let arr = values
                        .iter()
                        .map(|v| match v {
                            Some(s) => SpecValue::String(s.clone()),
                            None => SpecValue::Null,
                        })
                        .collect();
                    Resolved::Present(Cow::Owned(SpecValue::Array(arr)))
                }
            }
        }
        ObservationSelector::Body { path } => path.resolve(&obs.body),
    }
}

/// Extract a single captured value for `capture` (`Header` or `Body` JSONPath).
pub fn extract_capture_value(
    obs: &Observation,
    source: &CaptureSource,
) -> Result<Option<SpecValue>, String> {
    match source {
        CaptureSource::Header { name, index } => {
            let Some(values) = obs.headers.get(name) else {
                return Ok(None);
            };
            match values.get(*index) {
                Some(Some(s)) => Ok(Some(SpecValue::String(s.clone()))),
                Some(None) => Err(format!(
                    "header '{name}[{index}]' contains non-UTF-8 bytes and cannot be captured"
                )),
                None => Ok(None),
            }
        }
        CaptureSource::Body { path } => path.resolve_single(&obs.body).map(|opt| opt.cloned()),
    }
}

/// Evaluate a single compiled assertion deterministically against an `Observation`.
///
/// Fails when the expected value references a variable that is not bound.
pub fn evaluate_assertion(
    obs: &Observation,
    assertion: &CompiledAssertion,
    variables: &BTreeMap<String, SpecValue>,
) -> Result<AssertionOutcome, TransportError> {
    let resolved = resolve_selector(obs, &assertion.selector);
    build_assertion_outcome(
        &assertion.id,
        assertion.selector.region_name(),
        assertion.selector.display_path(),
        (&assertion.op, resolved),
        variables,
    )
}

pub(crate) fn evaluate_effect_assertion(
    effect_name: &str,
    snapshot: &SpecValue,
    assertion: &CompiledEffectAssertion,
    variables: &BTreeMap<String, SpecValue>,
) -> Result<AssertionOutcome, TransportError> {
    let resolved = assertion.path.resolve(snapshot);
    build_assertion_outcome(
        &assertion.id,
        "effects",
        format!("{effect_name}:{}", assertion.path.as_str()),
        (&assertion.op, resolved),
        variables,
    )
}

/// Literal expected values come from the Spec and are never redacted. Captured values
/// follow the same rules as actual values (§12.2).
pub(crate) fn expected_evidence(
    op: &AssertionOp,
    expected: Option<&SpecValue>,
    redact: bool,
    secret_values: &[String],
) -> Option<TypedValueEvidence> {
    let value = Some(expected?);
    Some(if op.templates().iter().any(ValueTemplate::contains_ref) {
        TypedValueEvidence::from_optional_value(value, redact, secret_values)
    } else {
        TypedValueEvidence::from_optional_value(value, false, &[])
    })
}

fn build_assertion_outcome(
    id: &str,
    region: &str,
    display_path: String,
    target: (&AssertionOp, Resolved<'_>),
    variables: &BTreeMap<String, SpecValue>,
) -> Result<AssertionOutcome, TransportError> {
    let (op, resolved) = target;
    let values = op
        .templates()
        .iter()
        .map(|tpl| resolve_value_template(tpl, variables))
        .collect::<Result<Vec<_>, _>>()?;
    let passed = match (op, &resolved) {
        (AssertionOp::Exists, Resolved::Present(_)) => true,
        (AssertionOp::Exists, Resolved::Missing) => false,
        (AssertionOp::NotExists, Resolved::Missing) => true,
        (AssertionOp::NotExists, Resolved::Present(_)) => false,
        (AssertionOp::Eq(_), Resolved::Present(act)) => *act.as_ref() == values[0],
        (AssertionOp::Eq(_), Resolved::Missing) => false,
        (AssertionOp::Neq(_), Resolved::Present(act)) => *act.as_ref() != values[0],
        (AssertionOp::Neq(_), Resolved::Missing) => false,
        (AssertionOp::OneOf(_), Resolved::Present(act)) => values.contains(act.as_ref()),
        (AssertionOp::OneOf(_), Resolved::Missing) => false,
        (AssertionOp::Contains(_), Resolved::Present(act)) => match (act.as_ref(), &values[0]) {
            (SpecValue::String(haystack), SpecValue::String(needle)) => haystack.contains(needle),
            (SpecValue::Array(items), needle) => items.iter().any(|item| item == needle),
            _ => false,
        },
        (AssertionOp::Contains(_), Resolved::Missing) => false,
        (AssertionOp::Length(exp_len, _), Resolved::Present(act)) => {
            let actual_len = match act.as_ref() {
                SpecValue::Array(a) => Some(a.len() as u64),
                SpecValue::Object(o) => Some(o.len() as u64),
                SpecValue::String(s) => Some(s.chars().count() as u64),
                _ => None,
            };
            actual_len == Some(*exp_len)
        }
        (AssertionOp::Length(_, _), Resolved::Missing) => false,
        (AssertionOp::Gt(exp), Resolved::Present(act)) => match act.as_ref() {
            SpecValue::Number(n) => n > exp,
            _ => false,
        },
        (AssertionOp::Gte(exp), Resolved::Present(act)) => match act.as_ref() {
            SpecValue::Number(n) => n >= exp,
            _ => false,
        },
        (AssertionOp::Lt(exp), Resolved::Present(act)) => match act.as_ref() {
            SpecValue::Number(n) => n < exp,
            _ => false,
        },
        (AssertionOp::Lte(exp), Resolved::Present(act)) => match act.as_ref() {
            SpecValue::Number(n) => n <= exp,
            _ => false,
        },
        (
            AssertionOp::Gt(_) | AssertionOp::Gte(_) | AssertionOp::Lt(_) | AssertionOp::Lte(_),
            Resolved::Missing,
        ) => false,
    };

    let actual_opt = match resolved {
        Resolved::Missing => None,
        Resolved::Present(v) => Some(v.into_owned()),
    };

    let expected = match op {
        AssertionOp::OneOf(_) => Some(SpecValue::Array(values)),
        _ => values.into_iter().next().or_else(|| op.expected_value()),
    };

    Ok(AssertionOutcome {
        id: id.to_string(),
        passed,
        code: if passed {
            None
        } else {
            Some(DiagnosticCode::AssertionMismatch)
        },
        region: region.to_string(),
        path: display_path,
        operator: op.name().to_string(),
        expected,
        actual: actual_opt,
    })
}
