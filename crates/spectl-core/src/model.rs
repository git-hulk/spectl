use crate::jsonpath::JsonPath;
use crate::value::{SpecNumber, SpecValue};
use std::collections::BTreeMap;
use std::path::PathBuf;

/// String literal or `{env: VAR}` reference in `spectl.config.yaml` (§4).
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum StringOrEnv {
    Literal(String),
    Env(String),
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ServiceType {
    Http,
    Graphql,
}

impl ServiceType {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Http => "HTTP",
            Self::Graphql => "GRAPHQL",
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ProjectDefaults {
    pub step_timeout: u64,
    pub scenario_timeout: u64,
    pub teardown_timeout: u64,
    pub max_request_bytes: usize,
    pub max_response_bytes: usize,
}

impl Default for ProjectDefaults {
    fn default() -> Self {
        Self {
            step_timeout: 10_000,
            scenario_timeout: 60_000,
            teardown_timeout: 15_000,
            max_request_bytes: 1_048_576,
            max_response_bytes: 2_097_152,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AuthPresetConfig {
    /// Normalized lowercase header name -> literal or `{env: VAR}`.
    pub headers: BTreeMap<String, StringOrEnv>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ConfigScriptConfig {
    pub shell: ScriptShell,
    pub working_dir: Option<String>,
    pub env: BTreeMap<String, StringOrEnv>,
    pub run: String,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ProfileHookConfig {
    pub id: String,
    pub script: ConfigScriptConfig,
    pub timeout: Option<u64>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ServiceReadyConfig {
    pub path: Option<Vec<String>>,
    pub expected_status: Vec<u16>,
    pub timeout: u64,
    pub interval: u64,
}

impl Default for ServiceReadyConfig {
    fn default() -> Self {
        Self {
            path: None,
            expected_status: vec![200],
            timeout: 30_000,
            interval: 100,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ServiceConfig {
    pub service_type: ServiceType,
    pub base_url: StringOrEnv,
    pub script: Option<ConfigScriptConfig>,
    pub ready: ServiceReadyConfig,
    pub reuse_existing: bool,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum HttpMethod {
    Get,
    Head,
    Post,
    Put,
    Patch,
    Delete,
    Options,
}

impl HttpMethod {
    pub fn parse(s: &str) -> Option<Self> {
        match s {
            "GET" => Some(Self::Get),
            "HEAD" => Some(Self::Head),
            "POST" => Some(Self::Post),
            "PUT" => Some(Self::Put),
            "PATCH" => Some(Self::Patch),
            "DELETE" => Some(Self::Delete),
            "OPTIONS" => Some(Self::Options),
            _ => None,
        }
    }

    pub fn as_str(self) -> &'static str {
        match self {
            Self::Get => "GET",
            Self::Head => "HEAD",
            Self::Post => "POST",
            Self::Put => "PUT",
            Self::Patch => "PATCH",
            Self::Delete => "DELETE",
            Self::Options => "OPTIONS",
        }
    }

    pub fn to_http_method(self) -> http::Method {
        match self {
            Self::Get => http::Method::GET,
            Self::Head => http::Method::HEAD,
            Self::Post => http::Method::POST,
            Self::Put => http::Method::PUT,
            Self::Patch => http::Method::PATCH,
            Self::Delete => http::Method::DELETE,
            Self::Options => http::Method::OPTIONS,
        }
    }
}

/// Optional per-scenario environment reset hook (v1.1 §4.2).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ResetHookConfig {
    pub service: String,
    pub auth: Option<String>,
    pub method: HttpMethod,
    pub path: Vec<String>,
    pub expected_status: Vec<u16>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum HttpSinkStubBody {
    Empty,
    Json(SpecValue),
    Text(String),
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct HttpSinkRouteConfig {
    pub method: Option<HttpMethod>,
    pub path: Option<Vec<String>>,
    pub status: u16,
    /// Lowercase header name -> value
    pub headers: BTreeMap<String, String>,
    pub body: HttpSinkStubBody,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum EffectObserverConfig {
    HttpSink {
        listen: StringOrEnv,
        routes: Vec<HttpSinkRouteConfig>,
    },
    Script {
        script: ConfigScriptConfig,
        timeout: Option<u64>,
    },
    Http {
        service: String,
        auth: Option<String>,
        method: HttpMethod,
        path: Vec<String>,
        expected_status: Vec<u16>,
    },
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RetryPolicy {
    pub max_attempts: u8,
    pub backoff: u64,
    pub max_backoff: u64,
    pub retry_on_status: Vec<u16>,
    pub retry_on_transport_error: bool,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ProfileRetryConfig {
    pub policy: RetryPolicy,
    pub methods: Vec<HttpMethod>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ProfileConfig {
    pub services: BTreeMap<String, ServiceConfig>,
    pub effects: BTreeMap<String, EffectObserverConfig>,
    pub auth: BTreeMap<String, AuthPresetConfig>,
    pub env: BTreeMap<String, StringOrEnv>,
    pub setup: Vec<ProfileHookConfig>,
    pub teardown: Vec<ProfileHookConfig>,
    pub reset: Option<ResetHookConfig>,
    pub retry: Option<ProfileRetryConfig>,
    pub redact_values: bool,
    pub trace_headers: bool,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ProjectConfig {
    pub name: String,
    pub root_dir: Option<PathBuf>,
    pub spec_dir: String,
    pub known_failures_file: Option<String>,
    pub defaults: ProjectDefaults,
    pub profiles: BTreeMap<String, ProfileConfig>,
    pub config_digest: String,
}

/// Known failure ledger entry (§9.1).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct KnownFailurePair {
    pub step_id: String,
    pub assertion_id: String,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct KnownFailureEntry {
    pub spec_id: String,
    pub profile: String,
    pub spec_digest: String,
    pub step_id: String,
    pub assertion_ids: Vec<String>,
    pub reason: String,
    pub issue: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct KnownFailuresLedger {
    pub entries: Vec<KnownFailureEntry>,
    pub digest: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum StringOrRef {
    Literal(String),
    Ref(String),
}

/// Recursive payload template supporting typed `{$ref: var}` (§5.2).
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ValueTemplate {
    Literal(SpecValue),
    Ref(String),
    Array(Vec<ValueTemplate>),
    Object(BTreeMap<String, ValueTemplate>),
}

impl ValueTemplate {
    pub fn contains_ref(&self) -> bool {
        match self {
            Self::Literal(_) => false,
            Self::Ref(_) => true,
            Self::Array(items) => items.iter().any(Self::contains_ref),
            Self::Object(map) => map.values().any(Self::contains_ref),
        }
    }

    pub fn to_canonical_spec_value(&self) -> SpecValue {
        match self {
            Self::Literal(v) => v.clone(),
            Self::Ref(var) => {
                let mut m = BTreeMap::new();
                m.insert("$ref".to_string(), SpecValue::String(var.clone()));
                SpecValue::Object(m)
            }
            Self::Array(items) => {
                SpecValue::Array(items.iter().map(Self::to_canonical_spec_value).collect())
            }
            Self::Object(map) => {
                let mut out = BTreeMap::new();
                for (k, v) in map {
                    out.insert(k.clone(), v.to_canonical_spec_value());
                }
                SpecValue::Object(out)
            }
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ResponseMode {
    Json,
    Text,
    Empty,
    Sse,
}

impl ResponseMode {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Json => "json",
            Self::Text => "text",
            Self::Empty => "empty",
            Self::Sse => "sse",
        }
    }
}

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct SseOptions {
    pub max_events: Option<usize>,
    pub until_event: Option<String>,
    pub until_data: Option<String>,
}

impl SseOptions {
    pub fn has_stop_condition(&self) -> bool {
        self.max_events.is_some() || self.until_event.is_some() || self.until_data.is_some()
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum GraphqlErrorsPolicy {
    None,
    Required,
    Allowed,
}

impl GraphqlErrorsPolicy {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::None => "none",
            Self::Required => "required",
            Self::Allowed => "allowed",
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct QueryParamPlan {
    pub name: String,
    pub value: StringOrRef,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct HttpRequestPlan {
    pub service: Option<String>,
    pub auth: Option<String>,
    pub method: HttpMethod,
    pub path: Vec<StringOrRef>,
    pub query: Vec<QueryParamPlan>,
    pub headers: BTreeMap<String, String>,
    pub json: Option<ValueTemplate>,
    pub response: ResponseMode,
    pub sse: Option<SseOptions>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct GraphqlRequestPlan {
    pub service: Option<String>,
    pub auth: Option<String>,
    pub headers: BTreeMap<String, String>,
    pub document: String,
    pub operation_name: Option<String>,
    pub variables: Option<BTreeMap<String, ValueTemplate>>,
    pub errors: GraphqlErrorsPolicy,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum CompiledRequest {
    Http(HttpRequestPlan),
    Graphql(GraphqlRequestPlan),
}

impl CompiledRequest {
    pub fn service(&self) -> Option<&str> {
        match self {
            Self::Http(h) => h.service.as_deref(),
            Self::Graphql(g) => g.service.as_deref(),
        }
    }

    pub fn auth(&self) -> Option<&str> {
        match self {
            Self::Http(h) => h.auth.as_deref(),
            Self::Graphql(g) => g.auth.as_deref(),
        }
    }

    pub fn headers(&self) -> &BTreeMap<String, String> {
        match self {
            Self::Http(h) => &h.headers,
            Self::Graphql(g) => &g.headers,
        }
    }

    pub fn expected_service_type(&self) -> ServiceType {
        match self {
            Self::Http(_) => ServiceType::Http,
            Self::Graphql(_) => ServiceType::Graphql,
        }
    }

    pub fn response_mode(&self) -> ResponseMode {
        match self {
            Self::Http(h) => h.response,
            Self::Graphql(_) => ResponseMode::Json,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ScriptShell {
    Bash,
    Sh,
    Python3,
}

impl ScriptShell {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Bash => "bash",
            Self::Sh => "sh",
            Self::Python3 => "python3",
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ScriptPlan {
    pub shell: ScriptShell,
    pub working_dir: Option<String>,
    pub env: BTreeMap<String, StringOrRef>,
    pub run: String,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum StepOperation {
    Request(CompiledRequest),
    Script(ScriptPlan),
}

/// How an HTTP response header is selected when multiple values may exist.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum HeaderSelection {
    /// Primary (first) header value: `headers[name][0]`.
    First,
    /// Explicit 0-based index into multi-valued header: `headers[name][index]`.
    Index(usize),
    /// Full ordered array of values for `headers[name]`.
    All,
}

/// Region-separated selector targeting HTTP status, a specific response header, or a Body JSONPath.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ObservationSelector {
    Status,
    Header {
        /// Normalized lowercase HTTP header name.
        name: String,
        selection: HeaderSelection,
    },
    Body {
        path: JsonPath,
    },
}

impl ObservationSelector {
    pub fn region_name(&self) -> &'static str {
        match self {
            Self::Status => "status",
            Self::Header { .. } => "headers",
            Self::Body { .. } => "body",
        }
    }

    pub fn display_path(&self) -> String {
        match self {
            Self::Status => "status".to_string(),
            Self::Header { name, selection } => match selection {
                HeaderSelection::First => name.clone(),
                HeaderSelection::Index(i) => format!("{name}[{i}]"),
                HeaderSelection::All => format!("{name}[*]"),
            },
            Self::Body { path } => path.as_str().to_string(),
        }
    }

    pub fn projection_key(&self) -> String {
        match self {
            Self::Status => "status".to_string(),
            Self::Header { name, selection } => match selection {
                HeaderSelection::First => format!("headers:{name}:first"),
                HeaderSelection::Index(i) => format!("headers:{name}:index:{i}"),
                HeaderSelection::All => format!("headers:{name}:all"),
            },
            Self::Body { path } => format!("body:{}", path.canonical_str()),
        }
    }

    pub fn is_status(&self) -> bool {
        matches!(self, Self::Status)
    }
}

/// Structured variable extraction source (`capture`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum CaptureSource {
    Header {
        /// Normalized lowercase HTTP header name.
        name: String,
        index: usize,
    },
    Body {
        path: JsonPath,
    },
}

impl CaptureSource {
    pub fn display_target(&self) -> String {
        match self {
            Self::Header { name, index: 0 } => format!("header '{name}'"),
            Self::Header { name, index } => format!("header '{name}[{index}]'"),
            Self::Body { path } => format!("body JSONPath '{path}'"),
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum AssertionOp {
    Eq(ValueTemplate),
    Neq(ValueTemplate),
    OneOf(Vec<ValueTemplate>),
    Exists,
    NotExists,
    Contains(ValueTemplate),
    Length(u64, SpecNumber),
    Gt(SpecNumber),
    Gte(SpecNumber),
    Lt(SpecNumber),
    Lte(SpecNumber),
}

impl AssertionOp {
    pub fn name(&self) -> &'static str {
        match self {
            Self::Eq(_) => "eq",
            Self::Neq(_) => "neq",
            Self::OneOf(_) => "one_of",
            Self::Exists => "exists",
            Self::NotExists => "not_exists",
            Self::Contains(_) => "contains",
            Self::Length(_, _) => "length",
            Self::Gt(_) => "gt",
            Self::Gte(_) => "gte",
            Self::Lt(_) => "lt",
            Self::Lte(_) => "lte",
        }
    }

    /// Expected values that may contain `{$ref: var}`.
    pub fn templates(&self) -> &[ValueTemplate] {
        match self {
            Self::Eq(v) | Self::Neq(v) | Self::Contains(v) => std::slice::from_ref(v),
            Self::OneOf(items) => items,
            _ => &[],
        }
    }

    pub fn expected_value(&self) -> Option<SpecValue> {
        match self {
            Self::Eq(v) | Self::Neq(v) | Self::Contains(v) => Some(v.to_canonical_spec_value()),
            Self::OneOf(items) => Some(SpecValue::Array(
                items
                    .iter()
                    .map(ValueTemplate::to_canonical_spec_value)
                    .collect(),
            )),
            Self::Exists | Self::NotExists => None,
            Self::Length(_, num)
            | Self::Gt(num)
            | Self::Gte(num)
            | Self::Lt(num)
            | Self::Lte(num) => Some(SpecValue::Number(num.clone())),
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CompiledAssertion {
    pub id: String,
    pub selector: ObservationSelector,
    pub op: AssertionOp,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum StepPhase {
    Setup,
    Steps,
    Teardown,
}

impl StepPhase {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Setup => "setup",
            Self::Steps => "steps",
            Self::Teardown => "teardown",
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct EventuallyPolicy {
    pub timeout: u64,
    pub interval: u64,
}

/// Every sample taken until `duration` elapses must satisfy `expect`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ConsistentlyPolicy {
    pub duration: u64,
    pub interval: u64,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CompiledEffectAssertion {
    pub id: String,
    pub path: JsonPath,
    pub op: AssertionOp,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CompiledEffectCheck {
    pub effect: String,
    pub params: Option<BTreeMap<String, ValueTemplate>>,
    pub eventually: Option<EventuallyPolicy>,
    pub consistently: Option<ConsistentlyPolicy>,
    pub expect: Vec<CompiledEffectAssertion>,
    pub capture: BTreeMap<String, JsonPath>,
    pub diff: Vec<JsonPath>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CompiledStep {
    pub id: String,
    pub phase: StepPhase,
    pub operation: StepOperation,
    pub expect: Vec<CompiledAssertion>,
    pub capture: BTreeMap<String, CaptureSource>,
    pub diff: Vec<ObservationSelector>,
    pub effects: Vec<CompiledEffectCheck>,
    pub requires: Vec<String>,
    pub retry: Option<RetryPolicy>,
    pub timeout: Option<u64>,
}

impl CompiledStep {
    pub fn has_assertion_id(&self, assertion_id: &str) -> bool {
        self.expect.iter().any(|a| a.id == assertion_id)
            || self
                .effects
                .iter()
                .any(|e| e.expect.iter().any(|a| a.id == assertion_id))
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ScenarioMetadata {
    pub id: String,
    pub title: String,
    pub owner: String,
    pub source: Option<String>,
    pub tags: Vec<String>,
    pub complexity: u16,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CompiledScenario {
    pub file: String,
    pub metadata: ScenarioMetadata,
    pub rule: String,
    pub digest: String,
    pub setup: Vec<CompiledStep>,
    pub steps: Vec<CompiledStep>,
    pub teardown: Vec<CompiledStep>,
}
