# spectl

`spectl` is a local-first, language-agnostic external API specification engine and regression ratchet for **HTTP/JSON** and **GraphQL over HTTP** services, designed for deterministic human and AI Coding Agent feedback loops.

## Highlights

- **Strict, deterministic contract AST (`SpecValue`)**: Parses a strict JSON-compatible YAML 1.2 subset and RFC 8259 JSON, rejecting duplicate keys at any depth, YAML anchors/aliases/tags/multi-docs, nesting deeper than 64 levels, and floating-point precision loss (exact 128-significant-digit decimal arithmetic).
- **HTTP & GraphQL protocol boundaries**: Validates HTTP status, headers, `json` / `text` / `empty` body modes, and GraphQL response envelopes with explicit `errors: none | required | allowed` policies over a shared bounded, non-redirecting, proxy-free `rustls` transport.
- **Strict regression ratchet (`known-failures.yaml`)**: Externalizes temporary implementation waivers bound to `(specId, profile, specDigest)` and exact `(stepId, assertionId)` pairs. Unexpected passes block CI as `XPASS` until the waiver is reviewed and removed.
- **First-class side effects & `eventually` polling**: Intercepts outbound HTTP/webhook calls via built-in loopback `HTTP_SINK` mock/spy servers and inspects cache/datastore/queue state via parameterized `SCRIPT` and `HTTP` probes (`profiles.<profile>.effects`), supporting `testify`-style `eventually: {timeout, interval}` convergence, side-effect `capture`, `known-failures.yaml` waivers, and side-effect `spectl diff`.
- **Explicit differential comparison (`spectl diff`)**: Runs isolated `reference` and `candidate` deployments independently and compares declared `status`, `headers`, `body`, and `effects` `diff` projections without vacuous passes.
- **Fast local Agent loop**: Supports one-shot `profile.setup` / `profile.teardown` hooks and managed `services.<name>.script` daemons with TCP/HTTP readiness probing and `reuseExisting` port safety, exposes static `expected` literals safely by default, masks configured secret environment values, supports optional per-profile HTTP `reset` hooks for sub-second repeatability, and orders actionable work via `spectl next`.

## Repository Layout

- `crates/spectl-core` — Pure specification parser (`parser/`), exact 128-digit value model (`value/`), embedded Draft 2020-12 JSON Schema validator (`schema.rs`), contained loader (`loader.rs`), static compiler (`compiler/`), static linter (`lint.rs`), runtime profile resolver (`profile.rs`), isolated script & managed service supervisor (`script.rs`), built-in `HTTP_SINK` & side-effect probe engine (`effect.rs`), RFC 9535 JSONPath & region-separated assertion engine (`jsonpath.rs`, `assertion.rs`), HTTP/GraphQL adapters, runner, known-failure gate, and differential comparator.
- `crates/spectl-cli` — `spectl` command-line binary (`cli.rs`, `commands/`, `reporter/`).
- `crates/order-api-mock` — Internal (`publish = false`) deterministic HTTP + GraphQL Order API fixture shared by integration tests and interactive demos.
- `schemas/v1alpha1/` — Draft 2020-12 JSON Schemas (`config`, `scenario`, `baseline`, `report`), synced with `crates/spectl-core/schemas/v1alpha1/`.
- `examples/order-api/` — Complete 21-scenario HTTP + GraphQL Order Service specification suite organized by domain namespace.
- `docs/` — [design.md](docs/design.md), [specification.md](docs/specification.md), [cli.md](docs/cli.md), and [security.md](docs/security.md).

## Prerequisites

- Stable Rust toolchain (`>= 1.85`, Rust 2024 edition). No Docker, database, external network, or API keys are required to build or run the test suite.

## Quickstart & Exact Verification Commands

### 1. Format, Lint, and Run Full Acceptance Matrix (`A01–A46`)

```bash
cargo fmt --all -- --check
cargo clippy --workspace --all-targets -- -D warnings
cargo test --workspace --locked
```

### 2. Run the 21-Scenario `examples/order-api` Suite Interactively

In terminal 1, start the self-contained local mock Order API server:

```bash
cargo run -p order-api-mock -- --port 18080
```

In terminal 2, validate, inspect, and execute the suite against it:

```bash
export ORDER_HTTP_URL="http://127.0.0.1:18080"
export ORDER_GRAPHQL_URL="http://127.0.0.1:18080/graphql"
export TENANT_A_AUTH="Bearer local-tenant-a"
export TENANT_B_AUTH="Bearer local-tenant-b"

cargo run -p spectl-cli -- --config examples/order-api/spectl.config.yaml validate --profile local
cargo run -p spectl-cli -- --config examples/order-api/spectl.config.yaml lint
cargo run -p spectl-cli -- --config examples/order-api/spectl.config.yaml list
cargo run -p spectl-cli -- --config examples/order-api/spectl.config.yaml show orders.cancel.pending
cargo run -p spectl-cli -- --config examples/order-api/spectl.config.yaml run --profile local --all --format console
```

## Phase 1 Limitations

- Business `steps` support `HTTP` and `GRAPHQL` (query/mutation over HTTP POST) requests only; Scenario `setup` / `teardown` steps additionally support isolated `script` steps (`bash`, `sh`, `python3`) with `$SPECTL_OUTPUT` JSON `capture` ([setup-teardown-script.md](docs/design/setup-teardown-script.md)), and `Config` profiles support one-shot `setup` / `teardown` hooks plus managed `services.<name>.script` daemons with TCP/HTTP `ready` probes ([profile-managed-services.md](docs/design/profile-managed-services.md)). No gRPC, WebSockets/SSE, multipart uploads, automatic retries, or transparent HTTP response decompression in Phase 1.
- Scenarios execute sequentially (`--jobs` parallelism is deferred); server-side state isolation is owned by the target environment or coordinated through the optional per-profile `reset` HTTP hook.
