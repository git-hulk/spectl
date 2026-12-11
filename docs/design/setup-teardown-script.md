# Support Script Steps in Scenario Setup and Teardown

PRD: N/A — Engineering-initiated
Related designs: [design.md](../design.md), [security.md](../security.md), [specification.md](../specification.md)
Repository: `spectl`

## Summary

Extend the `spectl/v1alpha1` protocol so `setup` and `teardown` steps can execute an inline `script` block (mutually exclusive with `request`), backed by per-profile environment whitelists (`profiles.<profile>.env`) in `spectl.config.yaml`. Scripts emit structured JSON to an engine-provided temporary file at `$SPECTL_OUTPUT` for type-preserving JSONPath `capture`, while business verification `steps` remain strictly limited to external `HTTP` and `GRAPHQL` requests.

## Motivation

Today `setup` and `teardown` steps in `schemas/v1alpha1/scenario.schema.json` can only execute `HTTP` or `GRAPHQL` requests. When a target service has no public seed or purge HTTP endpoint, requires direct database/cache fixture setup and cleanup, or needs a local helper CLI to compute dynamic signatures or test tokens, scenarios cannot prepare or clean up state inside `spectl` and lose per-scenario isolation and typed `capture` propagation. Allowing `script` steps in `setup` and `teardown` makes scenarios self-contained without weakening the external black-box contract boundary of business `steps`.

## Detailed Design

### 1. Core mechanism

Modeled after GitHub Actions Workflow `run` steps and the `$GITHUB_OUTPUT` file channel [1], `spectl` separates fixture execution from business assertions and combines per-profile environment whitelisting, isolated process groups, and a JSON file output channel:

| Decision | Choice | Falsifiable rationale (when another choice wins) |
| --- | --- | --- |
| Phase boundary | `setup` and `teardown` accept `request` or `script` (`oneOf`); `steps` accepts `request` only | State seeded directly into a datastore during `setup` frequently lacks a public HTTP delete API, requiring symmetric `script` support in `teardown` to avoid state leaks; keeping `steps` `request`-only prevents scenarios from bypassing external HTTP/GraphQL contracts with local scripts. Opening `steps` to `script` would only make sense if `spectl` became a general workflow runner rather than an external API contract engine. |
| Multi-profile isolation | Clear inherited host environment (`env_clear()`) before spawning, injecting only baseline system variables (`PATH`, `TMPDIR`/`TEMP`, `HOME`, `LANG`), `profiles.<profile>.env`, step `script.env`, and `SPECTL_OUTPUT` | The same `Scenario` runs unmodified across `local`, `testing`, `reference`, and `candidate` profiles while preventing accidental leakage of unrelated host credentials. Inheriting full `std::env` would only be preferable for a single-environment local task runner with no secret-redaction or `spectl diff` isolation requirements. |
| Input passing | Pass literals and prior `{$ref: var}` captures through `script.env`; provide no string interpolation inside `script.run` | Passing values via `execve` environment entries eliminates shell quoting and command-injection bugs when captured values contain quotes, newlines, or metacharacters. String `SpecValue` captures pass unquoted; numbers, booleans, arrays, and objects serialize as canonical JSON (values containing NUL `\0` fail with `INVALID_RESOLVED_INPUT`, and `null` fails unless explicitly stringified). |
| Structured output vs logs | Create an empty temporary file per step and expose its path in `$SPECTL_OUTPUT`; parse `$SPECTL_OUTPUT` as strict JSON only when `capture` is declared, leaving `stdout`/`stderr` for diagnostic logs | Database CLIs and helper scripts routinely print progress lines to `stdout`, which would break direct `stdout` JSON parsing; unlike `key=value` text lines, a JSON output file preserves integers, 128-digit decimals, booleans, arrays, and nested objects for downstream `ValueTemplate` `$ref` bindings. |
| Interpreter and failure semantics | Support `shell` enum `"bash"` (default: `bash --noprofile --norc -eo pipefail <file>`), `"sh"` (`sh -e <file>`), and `"python3"` (`python3 <file>`); omit `expect`, treat exit code `0` as `PASS`, and classify non-zero exit or timeout as `ERROR` (process exit `3`) | Setup seeding and teardown cleanup are fixture prerequisites rather than target API contract assertions; classifying failures as `ERROR` prevents broken test fixtures from being waived into `XFAIL` via `known-failures.yaml` (`kind: Baseline`). |
| Deadlines and process cleanup | Enforce step `timeoutMs` / `defaults.stepTimeoutMs` (bounded by `scenarioTimeoutMs` in `setup` and `teardownTimeoutMs` in `teardown`); spawn each script in its own process group and send `SIGKILL` to the entire process group on timeout or cancellation | Shell scripts often spawn child pipelines or background helpers; killing only the top-level shell leaves orphaned grandchildren holding locks or connections. |

The sequence below traces how a `setup` `script` step with `capture` executes after static compilation, transfers typed JSON outputs, and cleans up on success, non-zero exit, or timeout:

```mermaid
sequenceDiagram
  participant R as "Runner (spectl-core)"
  participant P as "ResolvedProfile"
  participant FS as "TempDir (0700)"
  participant PG as "Script Process Group"

  R->>P: "Read profile.env whitelist and secret_values"
  R->>R: "Resolve {$ref} entries in script.env"
  R->>FS: "Write temporary script file and create empty $SPECTL_OUTPUT"
  R->>PG: "env_clear(), inject base env + profile.env + script.env + SPECTL_OUTPUT, spawn process group"
  alt "Exits within deadline with exitCode == 0"
    PG-->>R: "exitCode = 0 (bounded stdout/stderr <= maxResponseBytes)"
    opt "Step declares capture"
      R->>FS: "Bounded read $SPECTL_OUTPUT (<= maxResponseBytes) and parse strict JSON"
      R->>R: "Evaluate JSONPath captures into scenario variable store (missing node -> CAPTURE_MISSING ERROR)"
    end
    R->>FS: "Remove temporary directory"
  else "exitCode != 0"
    PG-->>R: "exitCode != 0 + stdout/stderr"
    R->>R: "Mask secret_values, escape control chars, truncate <= 4 KiB, record SCRIPT_FAILED ERROR"
    R->>FS: "Remove temporary directory"
  else "Deadline expired or cancellation signalled"
    R->>PG: "killpg(pgid, SIGKILL) entire process group"
    R->>R: "Record TIMEOUT or CANCELLED ERROR"
    R->>FS: "Remove temporary directory"
  end
```

### 2. Flow changes

```mermaid
flowchart LR
  S["Scenario start"] --> Setup["setup phase"]
  Setup -. "Removed: request-only restriction" .-> OldSetup["Legacy: HTTP / GRAPHQL + expect only"]
  Setup --> SetupDispatch["Per-step oneOf: request or script"]
  SetupDispatch --> SetupReq["request: HTTP / GRAPHQL + expect"]
  SetupDispatch --> SetupScript["script: isolated process group + $SPECTL_OUTPUT"]
  SetupReq --> Cap["Populate scenario capture store"]
  SetupScript --> Cap
  Cap --> Steps["steps phase: strictly request + expect / diff"]
  Steps --> Teardown["teardown phase: independent deadline"]
  Teardown --> TdDispatch["Per-step oneOf: request or script"]
  TdDispatch --> TdScript["script cleanup: requires + script.env"]
  TdDispatch --> TdReq["request cleanup: requires + HTTP / GRAPHQL"]

  classDef unchanged fill:#f3f4f6,stroke:#6b7280,color:#111827
  classDef added fill:#dcfce7,stroke:#16a34a,color:#14532d
  classDef removed fill:#fee2e2,stroke:#dc2626,color:#7f1d1d,stroke-dasharray:5 5
  class S,Setup,SetupReq,Cap,Steps,Teardown,TdReq unchanged
  class SetupDispatch,SetupScript,TdDispatch,TdScript added
  class OldSetup removed
  linkStyle 1 stroke:#dc2626,stroke-width:2px,stroke-dasharray:5 5
  linkStyle 2,4,6,9,10 stroke:#16a34a,stroke-width:2px
```

Neutral grey nodes remain unchanged, green nodes and solid green edges represent added `script` dispatch and execution paths, and the red dashed edge marks the removed single-request restriction on `setup` and `teardown`.

### 3. Protocol and schema changes

#### 3.1 Changed Config Schema (`schemas/v1alpha1/config.schema.json`)

Original contract: `profiles.<profile>` accepts `services`, `auth`, `reset`, `redactValues`, and `traceHeaders`.

Changed contract (non-breaking optional `env` map):

```yaml
apiVersion: spectl/v1alpha1
kind: Config
name: shortlink-automizelyapi
profiles:
  local:
    env:
      SPANNER_EMULATOR_HOST: "localhost:9010"
      TEST_SIGNING_SECRET: {env: LOCAL_SIGNING_SECRET}
    services:
      shortlink-api:
        type: HTTP
        baseUrl: "http://127.0.0.1:8080"
```

Validation and runtime rules:

- `profiles.<profile>.env` keys must match `^[A-Za-z_][A-Za-z0-9_]*$` and must not declare the reserved key `SPECTL_OUTPUT` (`SCHEMA_ERROR` at compile time).
- Sensitive variable names (case-insensitively matching `TOKEN`, `SECRET`, `PASSWORD`, `API_KEY`, `CREDENTIAL`, `AUTH`, or `PRIVATE_KEY`) must use `{env: VAR}` rather than plaintext YAML literals (`SCHEMA_ERROR` at compile time); resolved values from `{env: VAR}` are added to `secret_values` for report and stderr masking.
- Runtime preflight resolves `profiles.<profile>.env` only when at least one selected scenario contains a `script` step (`MISSING_ENV`, exit code `2`, if a required host variable is unset or empty); pure `request` scenario runs are unaffected by unset script environment variables.

#### 3.2 Changed Scenario Schema (`schemas/v1alpha1/scenario.schema.json`)

Original contract: `setupStep` and `teardownStep` both require `["id", "request", "expect"]`.

Changed contract (non-breaking `oneOf` union on `setupStep` and `teardownStep`; `businessStep` remains `required: ["id", "request", "expect"]`):

- **`setupStep`**:
  - Variant 1 (`request`, unchanged): `required: ["id", "request", "expect"]`, optional `capture`, `timeoutMs`.
  - Variant 2 (`script`, added): `required: ["id", "script"]`, forbids `request` and `expect`, optional `capture` (body JSONPath string or `{body: <jsonpath>}` only; `{header: ...}` fails compilation with `SCHEMA_ERROR`) and `timeoutMs`.
- **`teardownStep`**:
  - Variant 1 (`request`, unchanged): `required: ["id", "request", "expect"]`, optional `requires`, `timeoutMs`.
  - Variant 2 (`script`, added): `required: ["id", "script"]`, forbids `request`, `expect`, and `capture`, optional `requires` and `timeoutMs`; every `{$ref: var}` used in `script.env` must be declared in `requires` (matching `request` teardown rules and marking the step `SKIPPED` if uncaptured).
- **`script` object fields**:

| Field | Required | Type and constraints | Semantics |
| --- | --- | --- | --- |
| `run` | yes | `string` (`minLength: 1`) | Inline script body written to a temporary file and executed by `shell`. |
| `shell` | no | `"bash" \| "sh" \| "python3"` | Defaults to `"bash"`. Canonicalized explicitly to `"bash"` when computing `specDigest`. |
| `workingDir` | no | `string` (`minLength: 1`) | Contained relative subdirectory under the `spectl.config.yaml` project root; defaults to project root, rejects absolute paths and `..` at compile time, and rejects symlinks via `resolve_contained_path` before execution. |
| `env` | no | `object` (keys `^[A-Za-z_][A-Za-z0-9_]*$`, values `stringOrRef`) | Step-scoped environment overrides merged on top of `profiles.<profile>.env`; `SPECTL_OUTPUT` is forbidden. |

Example scenario:

```yaml
setup:
  - id: seed_legacy_row
    script:
      shell: bash
      env:
        ORG_ID: org-spectl-alpha
      run: |
        python3 ./scripts/seed_legacy_link.py > "$SPECTL_OUTPUT"
    capture:
      legacy_id: $.id

steps:
  - id: redirect_legacy_link
    request:
      method: GET
      path: [short_links, {$ref: legacy_id}]
      response: empty
    expect:
      status: 301

teardown:
  - id: purge_legacy_row
    requires: [legacy_id]
    script:
      env:
        LEGACY_ID: {$ref: legacy_id}
      run: |
        python3 ./scripts/delete_legacy_link.py "$LEGACY_ID"
```

#### 3.3 Changed Report Schema and Diagnostics (`schemas/v1alpha1/report.schema.json`)

- Add optional `"exitCode": { "type": "integer" }` to `$defs.stepEvidence.properties`: populated on `script` steps (`httpStatus` omitted), while `request` steps continue populating `httpStatus` (`exitCode` omitted).
- Add two `DiagnosticCode` variants:
  - `SCRIPT_FAILED`: interpreter spawn failure or non-zero exit status; `stepEvidence.message` records masked, control-escaped, 4 KiB-bounded `stderr` (falling back to `stdout` when `stderr` is empty).
  - `SCRIPT_OUTPUT_INVALID`: `capture` is declared on a `script` step, but `$SPECTL_OUTPUT` is empty, exceeds `maxResponseBytes`, or fails strict JSON parsing.
- `spectl validate` and `spectl lint` remain strictly offline and never execute `script.run`. `spectl lint` counts `{$ref}` inside `script.env` toward `UNUSED_CAPTURE`, and intentionally avoids static unused-variable warnings on `profiles.<profile>.env` because external CLIs (such as `psql` or compiled binaries) read environment variables implicitly.
- In `spectl diff`, `reference` and `candidate` runs execute `setup -> steps -> teardown` independently using each profile's own `profiles.<profile>.env`.

### 4. Compatibility and rollback

| Surface | Impact and mitigation |
| --- | --- |
| Existing `Scenario` `specDigest` and `Baseline` (`known-failures.yaml`) | Request-only scenarios do not enter the new `script` normalization path in `scenario_to_normalized_spec_value`, keeping `specDigest` byte-for-byte identical so existing baseline waivers remain valid. |
| Existing `Config` and `Report` readers | `profiles.<profile>.env` and `stepEvidence.exitCode` are optional additive fields; `spectl next` and existing JSON, JUnit, and console report consumers remain compatible without changes. |
| Security trust model and rollback | Because `setup` and `teardown` can run local commands, `specs/` carries the same review boundary as CI workflows (documented in `docs/security.md`), bounded by `env_clear()` and `profiles.<profile>.env` whitelisting. Reverting the feature requires only removing scenarios that use `script` and rolling back the `spectl` binary, with no persistent data migration. |

### 5. Test plan

| Risk | Level | Checkable assertion |
| --- | --- | --- |
| Business `steps` bypass external API verification via `script` | unit / compiler | A scenario declaring `script` inside `steps` fails `spectl validate` with `SCHEMA_ERROR` (exit `2`) before spawning any process or network request. |
| Unlisted host secrets leak into scripts or error reports | integration | Setting `UNLISTED_HOST_SECRET=leak123` in the parent process yields an empty variable inside `script.run`; printing a sensitive `{env: VAR}` from `profiles.<profile>.env` to `stderr` and exiting `1` produces `[masked-secret]` in both JSON and console reports. |
| Noisy `stdout` logs corrupt typed variable extraction | integration | A `setup` `script` writing plain log lines to `stdout` and `{"id":"ord-9","count":42,"flags":{"vip":true}}` to `$SPECTL_OUTPUT` passes integer `42` and object `{"vip":true}` (not strings) into a downstream HTTP step's JSON body via `{$ref}`. |
| Broken setup/teardown scripts get waived as `XFAIL` | integration | A `setup` or `teardown` `script` exiting `1` classifies the scenario as `ERROR` (`SCRIPT_FAILED` / `TEARDOWN_FAILED`, process exit `3`) and cannot be waived by `known-failures.yaml`. |
| Background child processes survive script timeout | integration | A `script` running `sleep 60 & wait` under `stepTimeoutMs: 150` terminates with `TIMEOUT` `ERROR` and the child `sleep` PID is killed by process-group `SIGKILL`. |
| `workingDir` escapes project root via `..` or symlink | unit / integration | `workingDir: "../outside"` fails compilation with `SCHEMA_ERROR`; a symlinked subdirectory inside the workspace is rejected by `resolve_contained_path` before spawning. |
| `spectl validate` or `spectl lint` triggers script side effects | integration | With a `setup` `script` that touches a marker file and with `profiles.local.env` host variables unset, `spectl validate --profile local` and `spectl lint` both exit `0` and no marker file is created. |

## Drawbacks

- **Scenario files are no longer zero-execution static data**: Any contributor who can run unreviewed `specs/*.yaml` in CI can execute commands within the runner's `profiles.<profile>.env` sandbox. We mitigate this by documenting in `docs/security.md` that `specs/` requires the same code-review gate as `.github/workflows/`, and by clearing the inherited host environment (`env_clear()`).
- **Host interpreter availability**: Scenarios using `shell: bash` or `shell: python3` require those interpreters in the host `PATH` (for example, minimal Alpine images ship `sh` without `bash` by default), failing fast with `SCRIPT_FAILED` `ERROR` when missing.

## Alternatives

- **Pre-register named scripts in `spectl.config.yaml` and invoke by name from `Scenario`** — Rejected because extracting every two-line fixture setup into a separate script file and registering it in `spectl.config.yaml` fragments scenario readability across multiple files, whereas inline `script.run` paired with per-profile `env` whitelisting preserves single-file clarity while keeping environment bindings decoupled.
- **Embed a memory-only sandboxed scripting engine (Lua, Rhai, or Starlark) with no external I/O** — Rejected because pure in-memory computation cannot seed or clean external datastores (Spanner, Postgres, Redis), which is the primary gap in `setup` and `teardown`, while adding a language runtime dependency.
- **Parse script `stdout` directly as JSON without `$SPECTL_OUTPUT`** — Rejected because CLIs and database tools invoked inside scripts routinely emit informational lines on `stdout`, causing fragile parse failures unless authors redirect every intermediate command to `/dev/null`.

## Unresolved Questions

None

## References

1. [Workflow commands for GitHub Actions — Setting an output parameter (`GITHUB_OUTPUT`)](https://docs.github.com/en/actions/writing-workflows/choosing-what-your-workflow-does/workflow-commands-for-github-actions#setting-an-output-parameter)
