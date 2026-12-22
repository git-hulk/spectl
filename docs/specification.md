# Specification Protocol (`spectl/v1alpha1`)

## Overview

Each Spec file defines a single `Scenario` document in JSON or a strict JSON-compatible YAML 1.2 subset.

- **Strict parsing**: Duplicate keys, multiple YAML documents, anchors (`&`), aliases (`*`), custom tags (`!`), merge keys (`<<`), non-string mapping keys, `NaN`/`Infinity`, and nesting deeper than 64 levels are rejected at load time (`PARSE_ERROR`).
- **Exact decimal semantics**: Numbers support up to 128 significant digits and exponents within `±308`. Structural equality compares exact numerical values (`1 == 1.0`, `9007199254740993 != 9007199254740992`) without `f64` rounding, while `specDigest` preserves canonical normalized JSON number literals.
- **Typed variable references**: Captured values from `setup` and `steps` are referenced via `{$ref: variable_name}` (preserving JSON types in bodies, GraphQL variables and expected values, and requiring string values in URL path segments and query values). No `${...}` string interpolation or scripting expressions exist.

## Scenario Structure

```yaml
apiVersion: spectl/v1alpha1
kind: Scenario
metadata:
  id: orders.cancel.pending
  title: Pending order can be cancelled
  owner: order-team
  source: ORDER-1024
  tags: [orders, cancellation]
  complexity: 20
rule: A pending order can be cancelled and observed as CANCELLED.
setup:
  - id: create_order
    request:
      auth: tenant_a
      method: POST
      path: [orders]
      json: {productId: product-001, quantity: 1}
    expect:
      status: 201
    capture:
      order_id: $.id
steps:
  - id: verify_order
    request:
      auth: tenant_a
      method: GET
      path: [orders, {$ref: order_id}]
      response: json
    expect:
      status: 200
      headers:
        - {name: content-type, op: contains, value: application/json}
      body:
        - {id: state, path: $.status, op: eq, value: CANCELLED}
    diff:
      status: true
      headers:
        - content-type
      body:
        - $.status
teardown: []
```

## Region-Separated `expect`, `capture`, and `diff` + RFC 9535 JSONPath

Every decoded HTTP or GraphQL response separates transport metadata (`status`, `headers`) from payload (`body`):

- **`expect.status`** *(required)*: Shorthand integer (`status: 200`), single assertion object (`status: {op: one_of, value: [200, 201]}`), or array of status assertions. Every step must gate HTTP status in `100..=599` via `eq` or `one_of`.
- **`expect.headers`** *(optional)*: List of `{id?, name, index?, all?, op, value?}` items matched case-insensitively against HTTP response headers (defaults to the first header value; `index` selects a 0-based entry; `all: true` evaluates against the full value array).
- **`expect.body`** *(optional; forbidden when `response: empty`)*: List of `{id?, path?, op, value?}` items evaluated via **RFC 9535 JSONPath** (`$`, `$.data[0].id`, `$.items[-1]`, `$.items[?@.active == true].sku`, `$..code`; `path` defaults to `$` for root/text body assertions).
- **`capture`**: Maps variable names to a Body JSONPath shorthand (`order_id: $.data.id` or `{body: $.data.id}`) or an explicit HTTP header (`redirect_to: {header: location, index: 0}`).
- **`setup` and `teardown` `script` steps**: `setup` and `teardown` steps may specify `script` (`{shell?, workingDir?, env?, run}`) instead of `request` (`steps` remains `request`-only). Scripts run in an isolated process group (`env_clear()` plus `profiles.<profile>.env` and `script.env`) with `shell` set to `bash` (default, `--noprofile --norc -eo pipefail`), `sh` (`-e`), or `python3`. When a `setup` `script` step declares `capture`, it writes JSON to `$SPECTL_OUTPUT` for JSONPath extraction while `stdout`/`stderr` carry diagnostic logs.
- **`diff`**: Explicitly declares differential comparison targets under `status: true`, `headers: [...]`, and `body: [$.data.status, ...]` for `spectl diff`.
- **First-class side effects & `eventually` polling (`effects`)**: `request`-based `setup` and `steps` entries may declare `effects: [{effect, params?, eventually?, consistently?, expect?, capture?, diff?}]` bound to observers under `profiles.<profile>.effects.<name>` (`HTTP_SINK` loopback mock/spy servers cleared before each step, parameterized `SCRIPT` probes via `SPECTL_EFFECT_PARAMS` -> `$SPECTL_OUTPUT`, or `HTTP` JSON probes). When `eventually: {timeout, interval?}` (`interval` default `50`) is set, `spectl` polls the observer every `interval` up to `timeout` (in milliseconds) until all `expect` JSONPath assertions pass, then extracts `capture` variables and `diff` projections (`region: "effects"`).
- **Checking that a side effect does not happen (`consistently`)**: `consistently: {duration, interval?}` (`interval` default `50`) samples the observer immediately, then every `interval`, and once more after `duration` milliseconds. Every sample must pass, and the first mismatch fails the step. If the scenario deadline ends the window early, the step reports `ERROR` (`TIMEOUT`). `eventually` returns on the first passing sample, so it cannot detect a late webhook. When an `HTTP_SINK` check with `eventually` already passes before any request arrives (for example `$.count eq 0`), `validate --profile`, `lint`, `run` and `diff` reject it with `SCHEMA_ERROR`. `spectl` cannot detect the same mistake for `SCRIPT` and `HTTP` probes, so use `consistently` there too. The two policies cannot share an effect item. To require exactly one webhook, declare two items in order:

  ```yaml
  effects:
    - effect: order_webhook
      eventually: {timeout: 2000}
      expect: [{path: $.count, op: eq, value: 1}]
    - effect: order_webhook
      consistently: {duration: 500}
      expect: [{path: $.count, op: eq, value: 1}]
  ```
- **Server-Sent Events (`response: sse`)**: HTTP steps may set `response: sse` to advertise `Accept: text/event-stream` (unless overridden), require a `text/event-stream` response `Content-Type`, and parse WHATWG Server-Sent Events into `{"count": N, "events": [{"event": "...", "id"?: "...", "retry"?: N, "data": "...", "json"?: <parsed>}, ...]}` for standard JSONPath `expect.body`, `capture`, and `diff` evaluation. Optional `request.sse: {maxEvents?, untilEvent?, untilData?}` stops reading open-ended streams cleanly as soon as any stop condition triggers (always bounded by `timeout` and `maxResponseBytes`).
- **Opt-in bounded automatic retries (`retry`)**: Request-based steps in `setup`, `steps`, or `teardown` may declare `retry: {maxAttempts, backoff?, maxBackoff?, retryOnStatus?, retryOnTransportError?}` (`maxAttempts: 1..=10`, `backoff` default `100` ms, `maxBackoff` default `max(backoff, 5000)` ms, `retryOnStatus` default `[429, 502, 503, 504]`, `retryOnTransportError` default `true` covering `CONNECT_ERROR`, `TIMEOUT`, and `BODY_READ_ERROR`). Profiles in `spectl.config.yaml` may also configure `profiles.<profile>.retry` with an optional `methods` list (defaulting to idempotent HTTP methods `GET`, `HEAD`, `PUT`, `DELETE`, `OPTIONS`; GraphQL requests and non-listed methods require step-level opt-in, and step `retry: {maxAttempts: 1}` disables profile retries). Retries honor integer `Retry-After` headers capped at `maxBackoff`, stay bounded by the remaining phase deadline, and never retry responses whose HTTP status already satisfies `expect.status`.
- **Transparent HTTP response decompression**: Outbound HTTP, GraphQL, and HTTP effect probe requests advertise `Accept-Encoding: gzip, deflate, br` unless overridden by step or auth headers, and decode `gzip` (`x-gzip`), `deflate`, and `br` responses transparently (including multi-coding chains) while enforcing `maxResponseBytes` on both wire and decompressed sizes. Invalid or unsupported encodings fail with `RESPONSE_MODE_MISMATCH`; decompressed payloads exceeding `maxResponseBytes` fail with `RESPONSE_TOO_LARGE`.
- **Assertion semantics**:
  - Missing JSON fields and `null` JSON values are distinct (`exists` matches `null`; `not_exists` matches only missing fields).
  - Singular JSONPath queries unwrap the matched node; non-singular wildcard/slice/filter/descendant queries evaluate against the matched nodelist array.
  - Supported operators: `eq`, `neq`, `one_of`, `exists`, `not_exists`, `contains`, `length`, `gt`, `gte`, `lt`, `lte`.
  - The `value` of `eq`, `neq` and `contains`, and each `one_of` item, may contain `{$ref: variable_name}`. Use a variable captured by an earlier step. Effect assertions can also use captures from the same step's response and earlier effect items. `length`, `gt`, `gte`, `lt` and `lte` accept only literal numbers. Reports redact an expected value that contains a reference in the same way as actual values.
  - GraphQL steps validate the GraphQL envelope (`data` / non-empty `errors`) and enforce `errors: none` (default), `errors: required` (requires a non-`exists` body assertion under `$.errors`), or `errors: allowed` (requires a body assertion under `$.data` or `$.errors`).

## Profile Lifecycle Hooks & Managed Service Daemons (`Config`)

Profiles in `spectl.config.yaml` (`kind: Config`) can optionally manage one-shot suite lifecycle hooks and target service daemons so `spectl run` and `spectl diff` operate as single-command hermetic loops:

- **`profiles.<profile>.setup` and `profiles.<profile>.teardown`**: Ordered arrays of `{id, script, timeout?}` one-shot scripts (`capture` is not used at profile scope; `timeout` defaults to `defaults.stepTimeout`, in milliseconds, and permits values up to `600000` for builds or schema migrations).
- **`profiles.<profile>.services.<name>.script`**, **`ready`**, and **`reuseExisting`**:
  - `script` (`{shell?, workingDir?, env?, run}`) runs a foreground service daemon in an isolated process group (`process_group(0)`).
  - `ready` (`{path?, expectedStatus?, timeout?, interval?}`) polls TCP connect on `baseUrl` `host:port` by default (every `100` ms up to `30000` ms), or sends `HTTP GET` to `baseUrl + ready.path` expecting `expectedStatus` (default `[200]`). Premature daemon exit fails immediately with `SERVICE_START_FAILED` without waiting for `timeout`.
  - `reuseExisting` (boolean, default `false`): when `false`, pre-existing TCP listeners on `host:port` fail fast with `SERVICE_START_FAILED` (exit `3`); when `true`, an already-ready external server is reused and left running on exit.
  - **Same-origin sibling activation**: When a selected scenario binds to an unmanaged service sharing `(scheme, host, port)` with a sibling service in the same profile that declares `script` (for example, a single binary serving REST at `http://127.0.0.1:18080` and GraphQL at `http://127.0.0.1:18080/graphql`), `spectl` automatically starts the sibling daemon. Declaring `script` on two services with the same `(scheme, host, port)` in one profile is rejected (`INVALID_PROFILE`).
- **Stack execution order & `--jobs` parallelism**: `profile.setup -> HTTP_SINK start -> service.script start (+ ready) -> selected Scenarios (sequential by default, or up to --jobs N concurrently while preserving deterministic complexity/id report ordering) -> service.script stop (killpg SIGKILL) -> HTTP_SINK stop -> profile.teardown` (symmetric across `reference` and `candidate` in `spectl diff`), with reverse cleanup guaranteed on failure or `Ctrl-C`. Preflight rejects `--jobs > 1` when selected scenarios use shared `HTTP_SINK` observers or a profile `reset` hook without `traceHeaders: true`. `spectl validate` and `spectl lint` remain strictly offline and never execute scripts.
