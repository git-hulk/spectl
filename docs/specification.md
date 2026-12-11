# Specification Protocol (`spectl/v1alpha1`)

## Overview

Each Spec file defines a single `Scenario` document in JSON or a strict JSON-compatible YAML 1.2 subset.

- **Strict parsing**: Duplicate keys, multiple YAML documents, anchors (`&`), aliases (`*`), custom tags (`!`), merge keys (`<<`), non-string mapping keys, `NaN`/`Infinity`, and nesting deeper than 64 levels are rejected at load time (`PARSE_ERROR`).
- **Exact decimal semantics**: Numbers support up to 128 significant digits and exponents within `±308`. Structural equality compares exact numerical values (`1 == 1.0`, `9007199254740993 != 9007199254740992`) without `f64` rounding, while `specDigest` preserves canonical normalized JSON number literals.
- **Typed variable references**: Captured values from `setup` and `steps` are referenced via `{$ref: variable_name}` (preserving JSON types in bodies/GraphQL variables, and requiring string values in URL path segments and query values). No `${...}` string interpolation or scripting expressions exist.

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
- **Assertion semantics**:
  - Missing JSON fields and `null` JSON values are distinct (`exists` matches `null`; `not_exists` matches only missing fields).
  - Singular JSONPath queries unwrap the matched node; non-singular wildcard/slice/filter/descendant queries evaluate against the matched nodelist array.
  - Supported operators: `eq`, `neq`, `one_of`, `exists`, `not_exists`, `contains`, `length`, `gt`, `gte`, `lt`, `lte`.
  - GraphQL steps validate the GraphQL envelope (`data` / non-empty `errors`) and enforce `errors: none` (default), `errors: required` (requires a non-`exists` body assertion under `$.errors`), or `errors: allowed` (requires a body assertion under `$.data` or `$.errors`).
