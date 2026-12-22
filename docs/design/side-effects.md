# Support First-Class Side-Effect Assertions and Eventual Consistency Polling

PRD: N/A — Engineering-initiated
Related designs: [design.md](../design.md), [security.md](../security.md), [setup-teardown-script.md](setup-teardown-script.md), [profile-managed-services.md](profile-managed-services.md)
Repository: `spectl`

## Summary

Extend `spectl/v1alpha1` with profile-defined side-effect observers (`profiles.<profile>.effects.<name>` supporting `HTTP_SINK`, `SCRIPT`, and `HTTP` probes) in `Config` and step-level declarative `effects` checks (`params`, `eventually`, `expect`, `capture`, and `diff`) in `Scenario`. `spectl run` and `spectl diff` can now intercept outbound HTTP/webhook calls, inspect backing cache/database/queue mutations, converge asynchronous side effects with `testify`-style `eventually` polling, waive failing effect assertions in `known-failures.yaml`, and diff side effects across `reference` and `candidate` profiles without embedding shell commands or environment topology in `specs/*.yaml`.

## Motivation

Today business `steps` in `spectl` only observe the synchronous HTTP or GraphQL response returned directly to the caller. Services routinely produce external side effects that determine contract correctness—firing outbound webhooks or downstream RPCs, evicting or writing Redis/Kvrocks cache entries with TTLs, mutating unexposed database audit columns, or publishing queue events—often asynchronously on background goroutines or worker tasks milliseconds after returning `200 OK`. Without first-class side-effect probes and bounded eventual-consistency polling, authors must either leave critical side effects untested in `spectl` and `spectl diff` or leak environment-specific inspection scripts into test wrappers outside the engine.

## Detailed Design

### 1. Core mechanism

Combining profile-scoped observer bindings with `stretchr/testify`-style `Eventually(condition, waitFor, tick)` polling [1] and local HTTP mock/spy sinks [2], `spectl` keeps `Scenario` specifications purely declarative while binding physical observation mechanics inside `spectl.config.yaml`:

| Decision | Choice | Falsifiable rationale (when another choice wins) |
| --- | --- | --- |
| Separation of observer mechanics vs contract assertions | Define physical observers under `profiles.<profile>.effects.<name>` (`HTTP_SINK`, `SCRIPT`, `HTTP`) in `Config`; reference them by logical name under `step.effects[*]` in `Scenario` with typed `params` (`{$ref}`), JSONPath `expect`, `capture`, and `diff` | Preserves the `specs/*.yaml` black-box trust boundary (no shell commands, ports, or credentials in business steps) and allows `spectl diff` to run the exact same `Scenario` against `reference` and `candidate` profiles wired to isolated sink ports or datastores. Inline scripts inside `Scenario` `steps` would only win in a single-environment task runner with no `diff` or security-review separation. |
| Three observer types (`HTTP_SINK`, `SCRIPT`, `HTTP`) | Support built-in loopback `HTTP_SINK` mock/spy listeners for outbound HTTP/webhooks plus parameterized `SCRIPT` (`$SPECTL_EFFECT_PARAMS` -> `$SPECTL_OUTPUT`) and `HTTP` JSON probes for datastore/cache/queue inspection | `HTTP_SINK` captures outbound HTTP calls in memory with sub-millisecond overhead and optional stubbed responses, while `SCRIPT` and `HTTP` cover Redis, Spanner, Postgres, or emulator state that never crosses an outbound HTTP boundary. `HTTP_SINK` alone would only suffice if target services never mutated caches, databases, or message brokers unobserved by public GET endpoints. |
| Per-step `HTTP_SINK` window isolation & stack order | Bind active `HTTP_SINK` listeners after `profile.setup` and before `service.script` startup; automatically clear all active `HTTP_SINK` capture buffers before each `setup` and `steps` step executes | Starting sinks before managed services ensures target daemons see live downstream endpoints on boot; clearing buffers per step scopes `$.count` and `$.requests[0]` strictly to the current step so adding or reordering `setup` requests never shifts downstream array indices. Scenario-wide accumulation would only win for cross-step aggregate call counters. |
| `eventually` polling (`{timeout, interval}`) | Evaluate each `step.effects[*]` block once immediately by default (`0` polling delay); when `eventually: {timeout, interval?}` (millisecond integers, `interval` default `50`) is set, retry the probe every `interval` up to `min(timeout, remaining_phase_budget)` until all `expect` assertions in that block pass | Synchronous side effects pay zero wait penalty on pass or fail, while asynchronous background workers (webhooks, cache invalidation, async consumers) pass on the first converged tick without arbitrary `sleep` delays. |
| `consistently` window (`{duration, interval}`) | Sample immediately, every `interval` (default `50`), and once after `duration`; fail on the first mismatch and report `TIMEOUT` when the phase deadline cuts the window short | `eventually` stops at the first passing sample, so `$.count eq 0` would pass before a late webhook arrives. A separate policy makes the wait explicit and never reports `PASS` for a partly observed window. |
| Unified step-level `effects[*]` item & `known-failures.yaml` ratchet | Co-locate `{effect, params?, eventually?, consistently?, expect?, capture?, diff?}` per probe invocation; emit assertion results into `StepEvidence.assertions` (`region: "effects"`) sharing the step's `assertionId` namespace; classify final assertion mismatches as `FAIL` (`ASSERTION_MISMATCH`, exit `1`) and final probe execution errors as `ERROR` (`EFFECT_FAILED`, exit `3`) | Co-locating `expect`, `capture`, and `diff` samples and converges each probe once per step (enabling flows like capturing an async OTP token from `HTTP_SINK` in step 1 for `{$ref}` in step 2) and reuses `known-failures.yaml` `(stepId, assertionId)` waivers with zero `Baseline` schema changes, while ensuring broken probe scripts/endpoints fail as non-waivable `ERROR`. |

The sequence below traces how a business step resets `HTTP_SINK` state, validates the primary HTTP/GraphQL response, converges an asynchronous side effect through `eventually`, and records assertions, captures, and `diff` projections:

```mermaid
sequenceDiagram
  participant R as "Runner (execute_single_step)"
  participant Sink as "HTTP_SINK Loopback Server"
  participant Svc as "Target Service"
  participant Probe as "Effect Probe (HTTP_SINK / SCRIPT / HTTP)"

  R->>Sink: "Clear recorded requests buffer before step"
  R->>Svc: "Send primary HTTP / GRAPHQL request"
  Svc-->>Sink: "Async/sync outbound HTTP call -> match stub route & append request"
  Svc-->>R: "Primary HTTP / GRAPHQL response"
  R->>R: "Evaluate primary expect (status, headers, body) & extract primary capture / diff"
  loop "Each item in step.effects (only if primary expect passed)"
    R->>R: "Resolve params ValueTemplate ({$ref} includes prior + current step primary captures)"
    loop "Tick 1, then every eventually.interval until eventually.timeout"
      R->>Probe: "Sample JSON snapshot (read Sink buffer, run SCRIPT, or call HTTP)"
      Probe-->>R: "Snapshot SpecValue JSON (or transient probe error)"
      R->>R: "Evaluate item.expect JSONPath assertions"
    end
    alt "All item.expect assertions pass within deadline"
      R->>R: "Append PASS AssertionEvidence (region: effects), extract item.capture & item.diff"
    else "Probe returned JSON but expect assertion(s) failed at deadline"
      R->>R: "Append FAIL AssertionEvidence (ASSERTION_MISMATCH) -> step status FAIL"
    else "Probe errored at deadline (exit != 0, invalid JSON, transport error)"
      R->>R: "Record EFFECT_FAILED -> step status ERROR"
    end
  end
```

### 2. Flow changes

```mermaid
flowchart LR
  PSetup["Run profile.setup"] --> SinkStart["Bind needed HTTP_SINK loopback servers"]
  SinkStart --> SvcStart["Start managed service.script daemons"]
  PSetup -. "Removed: direct jump without HTTP_SINK" .-> SvcStart
  SvcStart --> ClearSink["Per-step: clear HTTP_SINK buffers"]
  ClearSink --> Primary["Send primary request & evaluate status / headers / body"]
  Primary -. "Removed: step ends immediately after primary capture/diff" .-> NextStep["Advance to next step / report"]
  Primary --> EffLoop["Evaluate step.effects[*] (immediate or eventually {timeout, interval})"]
  EffLoop --> EffOut["Record effects AssertionEvidence, capture variables & diff projections"]
  EffOut --> NextStep
  NextStep --> SvcStop["Stop managed service daemons"]
  SvcStop --> SinkStop["Shutdown HTTP_SINK servers"]
  SinkStop --> PTeardown["Run profile.teardown"]
  SvcStop -. "Removed: direct jump without HTTP_SINK shutdown" .-> PTeardown

  classDef unchanged fill:#f3f4f6,stroke:#6b7280,color:#111827
  classDef added fill:#dcfce7,stroke:#16a34a,color:#14532d
  classDef removed fill:#fee2e2,stroke:#dc2626,color:#7f1d1d,stroke-dasharray:5 5
  class PSetup,SvcStart,Primary,NextStep,SvcStop,PTeardown unchanged
  class SinkStart,ClearSink,EffLoop,EffOut,SinkStop added
  linkStyle 2,5,12 stroke:#dc2626,stroke-width:2px,stroke-dasharray:5 5
  linkStyle 0,1,3,4,6,7,8,10,11 stroke:#16a34a,stroke-width:2px
```

Neutral grey nodes are unchanged lifecycle and primary request stages, green nodes and solid green edges represent the added `HTTP_SINK` lifecycle, per-step buffer reset, and `step.effects[*]` evaluation/convergence pipeline, and red dashed edges mark the replaced direct transitions.

### 3. Protocol and schema changes

#### 3.1 Changed Config Schema (`schemas/v1alpha1/config.schema.json`)

Original contract: `profiles.<profile>` accepts `services`, `auth`, `env`, `setup`, `teardown`, `reset`, `redactValues`, and `traceHeaders`.

Changed contract (adds optional `profiles.<profile>.effects` map):

```yaml
apiVersion: spectl/v1alpha1
kind: Config
name: order-service

profiles:
  local:
    services:
      order-api:
        type: HTTP
        baseUrl: "http://127.0.0.1:18080"
    effects:
      order_webhook:
        type: HTTP_SINK
        listen: "http://127.0.0.1:19081"
        routes:
          - method: POST
            path: [webhooks, orders]
            status: 202
            headers:
              x-webhook-ack: accepted
            json: {accepted: true}
      redis_cache:
        type: SCRIPT
        timeout: 3000
        script:
          shell: python3
          env:
            REDIS_PORT: "6379"
          run: |
            import json, os
            params = json.loads(os.environ["SPECTL_EFFECT_PARAMS"])
            with open(os.environ["SPECTL_OUTPUT"], "w") as f:
                json.dump({"key": params["key"], "exists": False}, f)
      outbox_probe:
        type: HTTP
        service: order-api
        auth: tenant_a
        method: GET
        path: [__test__, outbox]
        expectedStatus: 200
```

Observer rules and snapshot schemas:

- **`HTTP_SINK`**:
  - `listen` (`stringOrEnv`, required): must resolve to an `http://` URL on a loopback host (`127.0.0.1`, `::1`, or `localhost`) with an explicit port `1..=65535` and empty path/query/fragment/userinfo (`INVALID_PROFILE` otherwise). `listen` `(host, port)` must not collide with another `HTTP_SINK` or any `services.<name>.baseUrl` in the same profile, nor overlap across `reference` and `candidate` profiles in `spectl diff` (`INVALID_PROFILE`).
  - `routes` (optional array of `{method?, path?, status?, headers?, json?, text?}`): first matching route (by optional HTTP `method` and optional static segment `path`) determines the stub response (`status` default `200`, `json` sets `content-type: application/json`, `text` sets `content-type: text/plain; charset=utf-8`, mutually exclusive). Unmatched requests return `200 OK` with `{}` (`application/json`).
  - Snapshot JSON shape exposed to JSONPath:
    ```json
    {
      "count": 1,
      "requests": [
        {
          "method": "POST",
          "path": "/webhooks/orders",
          "query": { "attempt": ["1"] },
          "headers": {
            "authorization": ["[redacted-sensitive-header]"],
            "content-type": ["application/json"]
          },
          "bodyKind": "json",
          "body": { "event": "order.cancelled" }
        }
      ]
    }
    ```
    Inbound request bodies exceeding `defaults.maxRequestBytes` receive HTTP `413` without buffering; sensitive headers (`is_sensitive_header_name`) have their values replaced with `"[redacted-sensitive-header]"` so downstream credentials never leak into reports or captures; `requests` retains up to `100` entries per step while `count` tracks exact total arrivals. Passing `params` to an `HTTP_SINK` effect check is rejected during profile binding validation with `SCHEMA_ERROR`.
- **`SCRIPT`**:
  - `script` (`configScriptBlock`, required) and optional `timeout` (`1..=600000`, default `defaults.stepTimeout`).
  - Runs in the isolated `env_clear()` + `process_group(0)` sandbox with `SPECTL_EFFECT_PARAMS` set to canonical JSON of resolved `params` (`"{}"` when omitted) and `SPECTL_OUTPUT` pointing to a temporary output file. Both `SPECTL_OUTPUT` and `SPECTL_EFFECT_PARAMS` are reserved and forbidden in `profiles.<profile>.env` and `script.env` (`SCHEMA_ERROR`).
  - Must exit `0` and write non-empty strict JSON to `$SPECTL_OUTPUT`; non-zero exit, timeout, or invalid/empty JSON classifies as probe failure (`EFFECT_FAILED`).
- **`HTTP`**:
  - `service` (required string referencing `profiles.<profile>.services.<service>`), optional `auth`, optional `method` (`"GET" | "POST"`, default `"GET"`), `path` (required array of static path segments), and optional `expectedStatus` (integer or array of integers `100..=599`, default `[200]`).
  - When `method` is `"GET"`, scalar entries of `params` encode as URL query parameters (non-scalar or `null` `GET` parameter values fail with `INVALID_RESOLVED_INPUT`); when `method` is `"POST"`, `params` serializes as a JSON request body with `content-type: application/json`.
  - Response must match `expectedStatus` and decode as strict JSON; otherwise classifies as `EFFECT_FAILED`.
- **Scoped activation**: `resolve_profile_for_scenarios` only resolves and starts `effects.<name>` observers actually referenced by selected scenarios (and automatically marks a referenced `HTTP` effect's `service` and `auth` as needed).

#### 3.2 Changed Scenario Schema (`schemas/v1alpha1/scenario.schema.json`)

Original contract: `request`-based `setupStep` accepts `id`, `request`, `expect`, `capture`, `timeout`; `businessStep` accepts `id`, `request`, `expect`, `capture`, `diff`, `timeout`.

Changed contract (adds optional `effects` array of `1..=20` items to `request`-based `setupStep` and `businessStep`):

```yaml
steps:
  - id: cancel_order
    request:
      auth: tenant_a
      method: POST
      path: [orders, {$ref: order_id}, cancel]
    expect:
      status: 200
    effects:
      - effect: order_webhook
        eventually:
          timeout: 2000
          interval: 50
        expect:
          - {id: hook_count, path: "$.count", op: eq, value: 1}
          - {id: hook_type, path: "$.requests[0].body.event", op: eq, value: order.cancelled}
        capture:
          delivery_id: $.requests[0].body.deliveryId
        diff:
          - $.count
          - $.requests[0].body.event
      - effect: redis_cache
        params:
          key: {$ref: order_id}
        eventually:
          timeout: 1000
        expect:
          - {id: cache_cleared, path: "$.exists", op: eq, value: false}
        diff:
          - $.exists
```

- **`setupEffectCheck`** (`setupStep` `request` variant):
  - `required: ["effect"]`, optional `params` (JSON object `ValueTemplate` supporting `{$ref: var}`), `eventually` (`{timeout: integer >= 1, interval?: integer >= 10}`), `consistently` (`{duration: integer >= 1, interval?: integer >= 10}`), `expect` (`1..=100` `bodyAssertion` items `{id?, path?, op, value?}`), and `capture` (map of `ident` -> JSONPath string or `{body: JSONPath}`; `{header: ...}` is rejected with `SCHEMA_ERROR`).
  - At least one of `expect` or `capture` must be present (`SCHEMA_ERROR`).
- **`businessEffectCheck`** (`businessStep`):
  - Same fields as `setupEffectCheck` plus optional `diff` (`1..=100` RFC 9535 JSONPath strings).
  - At least one of `expect`, `capture`, or `diff` must be present (`SCHEMA_ERROR`).
- **Static compiler & digest invariants**:
  - `eventually` requires non-empty `expect` on the same effect item and `interval <= timeout` (`SCHEMA_ERROR`).
  - `consistently` requires non-empty `expect` and `interval <= duration`, and cannot be combined with `eventually` on the same item (`SCHEMA_ERROR`).
  - Binding a profile rejects `eventually` on an `HTTP_SINK` whose `expect` already passes with no captured requests (`SCHEMA_ERROR`).
  - `{$ref: var}` in `params` and `expect[*].value` may reference variables captured in earlier steps, in the current step's primary `step.capture`, or in earlier `effects[0..i].capture` items on the same step (`INVALID_REFERENCE` otherwise).
  - Explicit assertion `id`s across `step.expect` and all `step.effects[*].expect` share one per-step uniqueness set (`DUPLICATE_ID`).
  - In `spectl diff`, a selected `Scenario` satisfies the non-vacuous projection requirement if at least one business step declares non-empty `step.diff` OR non-empty `step.effects[*].diff`.
  - `scenario_to_normalized_spec_value` omits `"effects"` when `step.effects` is empty, preserving existing `specDigest` hashes byte-for-byte.

#### 3.3 Changed Report Schema & Diagnostics (`schemas/v1alpha1/report.schema.json`)

- Expand `assertionEvidence.properties.region.enum` and `differenceEvidence.properties.region.enum` from `["status", "headers", "body"]` to `["status", "headers", "body", "effects"]`.
- Format `AssertionEvidence.path` and `DifferenceEvidence.path` for effects as `"<effect>:<jsonpath>"` (e.g. `"order_webhook:$.requests[0].body.event"`).
- Add `DiagnosticCode` variants:
  - `UNKNOWN_EFFECT` (preflight / lint, exit `2` in `validate`/`run`/`diff`, exit `1` in `lint`): scenario references an effect name not configured in the target profile.
  - `UNUSED_EFFECT` (lint finding, exit `1` in `lint`): profile configures an effect observer unused by any scenario in the project.
  - `EFFECT_FAILED` (runtime execution error, exit `3`): `HTTP_SINK` failed to bind its loopback port, or a `SCRIPT` / `HTTP` effect probe failed/timed out/returned invalid JSON.

### 4. Compatibility and rollback

| Surface | Impact and mitigation |
| --- | --- |
| Existing `Config`, `Scenario`, and `known-failures.yaml` files | `profiles.<profile>.effects` and `step.effects` are optional, and `digest.rs` omits empty `effects`, so all existing specs keep identical `specDigest` values and pass unmodified. |
| `Report` consumers (`spectl next`, JUnit/console/JSON reporters) | Adding `"effects"` to the `region` enum is backward-compatible for existing reports; `spectl next` and `known-failures.yaml` consume `(stepId, assertionId)` unchanged. |
| Rollback | Remove `effects` blocks from `spectl.config.yaml` and `specs/*.yaml` and revert the `spectl` binary; no persistent state migration exists. |

### 5. Test plan

| Risk | Level | Checkable assertion |
| --- | --- | --- |
| Async outbound webhook races primary HTTP response | integration | A mock service that returns `200 OK` immediately and sends a `POST /webhooks/orders` payload `120ms` later on a background task passes a step with `HTTP_SINK` and `eventually: {timeout: 1500, interval: 30}` in `< 500ms`, and captures a field from `$.requests[0].body` for `{$ref}` use in the next step. |
| Prior `setup` outbound calls pollute business step `HTTP_SINK` assertions | integration | When `setup` triggers 1 webhook to `order_webhook` and business `step` 1 triggers 1 webhook, `step` 1 observes `$.count == 1` (not `2`), and a subsequent read-only `step` 2 observes `$.count == 0`. |
| Same-step primary `capture` feeds `SCRIPT` / `HTTP` effect `params` | integration | A `POST` step that captures `item_id: $.id` from its primary HTTP response passes `params: {id: {$ref: item_id}}` to both a `SCRIPT` probe (`$SPECTL_EFFECT_PARAMS` -> `$SPECTL_OUTPUT`) and an `HTTP` probe in the same step and validates their JSONPath assertions. |
| Broken effect probe gets masked by `known-failures.yaml` | integration | Waiving `(stepId, assertionId)` in `known-failures.yaml` turns an effect `ASSERTION_MISMATCH` into `XFAIL` (exit `0`, or `XPASS` exit `1` once fixed), whereas a `SCRIPT` probe exiting `1` classifies as `EFFECT_FAILED` `ERROR` (exit `3`) even when waived. |
| `spectl diff` misses side-effect regression when HTTP responses match | integration | Given `reference` and `candidate` servers returning identical `200 OK` JSON bodies while `candidate` omits or alters an outbound webhook field on its isolated `HTTP_SINK`, `spectl diff` fails with `BEHAVIOR_DIFFERENCE` (`region: "effects"`, `path: "order_webhook:$.requests[0].body.event"`). |
| Non-loopback `HTTP_SINK` or missing/unused effect slips past static checks | integration | Configuring `HTTP_SINK` on `http://0.0.0.0:19081` fails compilation with `INVALID_PROFILE`; referencing an undefined effect fails `validate --profile` with `UNKNOWN_EFFECT` (exit `2`); an unreferenced effect in `Config` fails `spectl lint` with `UNUSED_EFFECT` (exit `1`). |
| Forbidden webhook arrives after the response | integration | A `$.count eq 0` check with `consistently: {duration: 600, interval: 30}` fails when the webhook arrives after `150ms`, passes when none arrives, and reports `ERROR` (`TIMEOUT`) when the scenario deadline ends the window early. |

## Drawbacks

- **Polling load under aggressive `eventually` intervals**: Setting `interval: 10` on a `SCRIPT` probe spawns up to 100 short-lived subprocesses per second until convergence; defaulting `interval` to `50` bounds default process churn, and high-frequency polling can prefer `HTTP_SINK` or `HTTP` probes.
- **Per-step `HTTP_SINK` clearing scopes observations to a single step**: Late background webhooks arriving after step `N` finishes without an `eventually` wait could land during step `N + 1`; authors testing async webhooks must declare `eventually`, or `consistently` when none is allowed, on the triggering step.

## Alternatives

- **Allow inline `script` blocks directly inside `Scenario` business `steps`** — Rejected because embedding shell commands and database/port coordinates in `specs/*.yaml` breaks multi-profile portability (`local` vs `testing` vs `reference`/`candidate` in `spectl diff`) and weakens the pure-declarative review boundary of business steps.
- **Split side effects across `expect.effects`, `capture.effects`, and `diff.effects`** — Rejected because parameterized probes (`params`) and `eventually` convergence settings would either have to be duplicated across `expect` and `diff` or trigger redundant probe executions on the same step.
- **Accumulate `HTTP_SINK` requests across the entire `Scenario` without per-step clearing** — Rejected because adding or modifying a `setup` fixture request shifts `$.requests[i]` indices in every subsequent business step.

## Unresolved Questions

None

## References

1. [stretchr/testify — `assert.Eventually` / `require.Eventually`](https://pkg.go.dev/github.com/stretchr/testify/assert#Eventually)
2. [WireMock — Request Matching, Stubbing, and Verification](https://wiremock.org/docs/verifying/)
