# Support Profile-Managed Service Daemons and Suite Lifecycle Scripts

PRD: N/A — Engineering-initiated
Related designs: [design.md](../design.md), [security.md](../security.md), [setup-teardown-script.md](setup-teardown-script.md)
Repository: `spectl`

## Summary

Extend `spectl/v1alpha1` `Config` (`spectl.config.yaml`) with optional daemon `script`, `ready`, and `reuseExisting` settings on `profiles.<profile>.services.<name>`, plus optional one-shot suite `setup` and `teardown` script arrays on `profiles.<profile>`. `spectl run` and `spectl diff` can now initialize dependencies, boot target service processes in isolated process groups, wait for TCP or HTTP readiness, execute all selected scenarios, and tear everything down in reverse stack order with a single command.

## Motivation

Today `spectl` assumes every `services.<name>.baseUrl` is already running externally before `spectl run` or `spectl diff` starts. Coding agents and developers must manually compile binaries, pick non-conflicting ports, poll health endpoints, and clean up background PIDs outside `spectl`—work that doubles in `spectl diff` where isolated `reference` and `candidate` servers must run side by side without accidentally hitting a stale local process. Lifting the existing `script` execution primitive to the profile and service lifecycle turns `spectl` into a single-command hermetic sandbox for local profiles while leaving remote profiles (such as `testing`) unchanged.

## Detailed Design

### 1. Core mechanism

Reusing the `env_clear()` process-group sandbox introduced in [setup-teardown-script.md](setup-teardown-script.md) and adapting Playwright Test's `webServer` lifecycle model [1], `spectl` separates one-shot suite hooks from long-running service daemons under a strict stack lifecycle (`profile.setup -> service.script start -> scenarios -> service.script stop -> profile.teardown`):

| Decision | Choice | Falsifiable rationale (when another choice wins) |
| --- | --- | --- |
| Configuration attachment & single-process siblings | Attach daemon scripts to `services.<name>.script`; if a selected scenario binds to an unmanaged service (e.g., `order-graphql` at `http://127.0.0.1:18080/graphql`) whose `(scheme, host, port)` matches a sibling service in the same profile that declares `script` (e.g., `order-api` at `http://127.0.0.1:18080`), automatically start that sibling daemon; reject two `script` blocks on the same `(scheme, host, port)` within one profile | Keeps vocabulary minimal without inventing a separate `daemons` concept, while supporting servers that expose REST and GraphQL on a single port and catching port collisions statically. A standalone `daemons` section would only win if background processes had no corresponding `services.<name>` URL at all (which `profile.setup` / `teardown` already covers for external dependencies). |
| Readiness probe & early-exit fast failure | Default to polling TCP connect on `baseUrl` `host:port` every `100ms` up to `30000ms`; optionally poll HTTP `GET` on `baseUrl + ready.path` expecting `ready.expectedStatus` (default `200`); abort polling immediately with `SERVICE_START_FAILED` if `child.try_wait()` observes premature process exit | `30000ms` accommodates cold incremental builds (`go run` / `cargo run`), TCP probing works for services without dedicated health routes, and checking `try_wait()` on every poll avoids wasting 30 seconds when a server crashes on startup. |
| Port occupation (`reuseExisting`) | Default `reuseExisting: false`: check TCP port occupation on `baseUrl` `host:port` before spawning `service.script`, and fail immediately with `SERVICE_START_FAILED` if a listener is already accepting connections; when `reuseExisting: true`, run the configured `ready` probe before spawning, skip spawning if already ready, and leave the external process untouched on exit | Defaulting to `false` prevents CI gates and `spectl diff` runs from silently testing a forgotten background binary instead of the candidate build; opting into `true` on a `local` profile preserves fast IDE debugger workflows without killing the developer's server. |
| Reverse-order cleanup guarantee | Always stop spawned service process groups (`killpg(pgid, SIGKILL)`) before running `profile.teardown`, even when a later `service.script` fails readiness, scenarios fail, or `Ctrl-C` interrupts execution | Guarantees that temporary datastores or containers created in `profile.setup` are torn down only after the application servers connected to them have terminated, preventing locked resources and leaked ports. |
| `spectl diff` lifecycle | Start `reference` and `candidate` profile setups and needed service daemons once before the scenario loop (validated non-overlapping `host:port`), run all selected scenarios, and tear down `candidate` then `reference` on completion | Starting daemons once per `diff` suite avoids restarting servers on every scenario while preserving host-level isolation enforced by `validate_diff_preflight`. |

The sequence below shows how `spectl run` orchestrates suite `setup`, pre-spawn `reuseExisting` probing, daemon readiness polling, scenario execution, and guaranteed reverse-order teardown:

```mermaid
sequenceDiagram
  participant CLI as "Runner (run_suite / diff_suite)"
  participant Hook as "Profile setup / teardown"
  participant Sup as "Service Supervisor"
  participant Svc as "Service Process Group"
  participant Net as "Target Endpoint (host:port)"

  CLI->>Hook: "Execute profile.setup[*] one-shot scripts sequentially (exitCode == 0)"
  loop "Each needed managed service (including same-origin siblings)"
    CLI->>Sup: "Acquire service(baseUrl, script, ready, reuseExisting)"
    Sup->>Net: "Pre-spawn check (ready probe if reuseExisting, else TCP port occupation)"
    alt "Already ready and reuseExisting == true"
      Sup-->>CLI: "Mark external (reused, do not kill on exit)"
    else "TCP port already occupied and reuseExisting == false"
      Sup-->>CLI: "Return SERVICE_START_FAILED (port already in use)"
    else "Not ready"
      Sup->>Svc: "env_clear(), inject base env + profile.env + script.env, spawn process_group(0)"
      loop "Every intervalMs until ready.timeoutMs"
        Sup->>Svc: "try_wait() check for premature exit"
        Sup->>Net: "Probe TCP connect or HTTP GET ready.path"
      end
      Sup-->>CLI: "Service ready (or killpg + SERVICE_START_FAILED on crash/timeout)"
    end
  end
  CLI->>Net: "Execute selected Scenarios (setup -> steps -> teardown)"
  CLI->>Sup: "Shutdown all spawned service process groups via killpg(SIGKILL)"
  Sup->>Svc: "killpg(pgid, SIGKILL) & reap"
  CLI->>Hook: "Execute all profile.teardown[*] scripts (independent budget, always attempted)"
```

### 2. Flow changes

```mermaid
flowchart LR
  Pre["Preflight & profile resolution"] -. "Removed: external manual server prerequisite" .-> OldExt["Legacy: require pre-running external baseUrl"]
  Pre --> PSetup["Run profile.setup one-shot scripts"]
  PSetup --> SStart["Start or reuse needed service.script daemons + ready probe"]
  SStart --> Suite["Execute selected Scenarios"]
  OldExt -. "Removed direct jump" .-> Suite
  Suite --> SStop["Stop spawned service process groups (killpg)"]
  SStop --> PTeardown["Run profile.teardown scripts (always attempted)"]
  PTeardown --> Rep["Emit Report & process exit code"]
  Suite -. "Removed direct jump" .-> Rep

  classDef unchanged fill:#f3f4f6,stroke:#6b7280,color:#111827
  classDef added fill:#dcfce7,stroke:#16a34a,color:#14532d
  classDef removed fill:#fee2e2,stroke:#dc2626,color:#7f1d1d,stroke-dasharray:5 5
  class Pre,Suite,Rep unchanged
  class PSetup,SStart,SStop,PTeardown added
  class OldExt removed
  linkStyle 0,4,8 stroke:#dc2626,stroke-width:2px,stroke-dasharray:5 5
  linkStyle 1,2,3,5,6,7 stroke:#16a34a,stroke-width:2px
```

Neutral grey nodes are unchanged stages, green nodes and solid green edges represent the added profile hook and managed service supervisor lifecycle, and red dashed edges mark the removed external server assumption.

### 3. Protocol and schema changes

#### 3.1 Changed Config Schema (`schemas/v1alpha1/config.schema.json`)

Original contract: `profiles.<profile>` accepts `services`, `auth`, `env`, `reset`, `redactValues`, and `traceHeaders`; `service` accepts only `type` and `baseUrl`.

Changed contract (all additions optional and backward-compatible):

```yaml
apiVersion: spectl/v1alpha1
kind: Config
name: shortlink-automizelyapi

profiles:
  local:
    env:
      SPANNER_EMULATOR_HOST: "localhost:9010"
    setup:
      - id: init_spanner_schema
        script:
          run: ./scripts/init_emulator_schema.sh
        timeoutMs: 20000
    teardown:
      - id: clean_temp_artifacts
        script:
          run: rm -rf ./_tmp_test_state
    services:
      shortlink-api:
        type: HTTP
        baseUrl: "http://127.0.0.1:8080"
        reuseExisting: true
        script:
          shell: bash
          env:
            HTTP_PORT: "8080"
          run: exec go run ./cmd/apiserver/main.go
        ready:
          path: [api, v1, healthz]
          expectedStatus: [200, 204]
          timeoutMs: 30000
          intervalMs: 100
```

Field specifications and static/runtime constraints:

- **`configScriptBlock`** (used by `profile.setup[*].script`, `profile.teardown[*].script`, and `services.<name>.script`):
  - `run` (required, non-empty string), `shell` (optional `"bash" | "sh" | "python3"`, default `"bash"`), `workingDir` (optional contained relative path without `..` or symlinks), and `env` (optional map of `^[A-Za-z_][A-Za-z0-9_]*$` to `stringOrEnv`, enforcing the same sensitive-key `{env: VAR}` rule as `profiles.<profile>.env`).
- **`profileHookStep`** (`profiles.<profile>.setup[*]` and `profiles.<profile>.teardown[*]`):
  - `required: ["id", "script"]`, optional `timeoutMs` (`1..=600000`, defaulting to `defaults.stepTimeoutMs`, not capped by `defaults.stepTimeoutMs` when explicitly set larger for slow builds/migrations). Hook `id` values must be unique across `setup` and `teardown` within the same profile (`DUPLICATE_ID`).
- **`services.<name>.script`**, **`services.<name>.ready`**, and **`services.<name>.reuseExisting`**:
  - `reuseExisting` (optional boolean, default `false`): valid only when `script` is declared on the same service (`SCHEMA_ERROR` if `ready` or `reuseExisting` is set without `script`).
  - `ready` (optional object):
    - `path` (optional array of static path segments, validated with `validate_static_path_segment`): when omitted, readiness probes TCP connect to `baseUrl` `host:port`; when present, readiness sends `HTTP GET` (using `HttpTransport::new_isolated()`, no redirect follow, no proxy) to `baseUrl` extended with `path`.
    - `expectedStatus` (optional integer `100..=599` or non-empty array of integers, default `[200]`): allowed only when `ready.path` is set (`SCHEMA_ERROR` if `expectedStatus` is specified on a TCP-only probe).
    - `timeoutMs` (optional integer `100..=600000`, default `30000`).
    - `intervalMs` (optional integer `10..=10000`, default `100`).
  - **Same-origin sibling resolution & collision check**:
    - Two services in the same profile with resolved `(scheme, host, port)` equal must not both declare `script` (`INVALID_PROFILE` at compile time for literal URLs and at profile resolution time for `{env: VAR}` URLs).
    - When selected scenarios require service `B` (which has no `script`), and service `A` in the same profile has `script` with the same resolved `(scheme, host, port)`, `resolve_profile_for_scenarios` automatically includes `A` in `needed_services` so `A`'s daemon starts before `B` is called.
  - **`profiles.<profile>.env` activation**: `resolve_profile_for_scenarios` resolves `profiles.<profile>.env` whenever selected scenarios use scenario `script` steps OR the resolved profile has any `profile.setup`, `profile.teardown`, or needed `service.script`.

#### 3.2 Diagnostics and Report Behavior

- Add two `DiagnosticCode` variants:
  - `PROFILE_HOOK_FAILED`: a `profile.setup` or `profile.teardown` script failed to spawn, exited non-zero, or timed out (user `Ctrl-C` cancellation emits `CANCELLED`).
  - `SERVICE_START_FAILED`: a managed `service.script` found its endpoint already occupied under `reuseExisting: false`, failed to spawn, exited before becoming ready, or exceeded `ready.timeoutMs` (including masked, 4 KiB-bounded `stderr`/`stdout` output).
- Suite-level hook or service startup failures set `Report.exitCode = 3` (`130` if interrupted by `Ctrl-C`), append structured `Diagnostic` entries to `Report.diagnostics`, mark unexecuted selected scenarios as `NOT_RUN`, and still execute reverse-order service shutdown and `profile.teardown` (appending any `profile.teardown` failures to `Report.diagnostics` and upgrading an otherwise-`0`/`1` suite exit code to `3`).
- `spectl validate` and `spectl lint` remain 100% offline and never spawn `profile.setup`, `service.script`, or `profile.teardown`. `spectl lint` treats a service `A` with `script` as used whenever a same-origin sibling service `B` is used by any scenario, avoiding false `UNUSED_SERVICE` warnings on single-binary REST+GraphQL configs.

### 4. Compatibility and rollback

| Surface | Impact and mitigation |
| --- | --- |
| Existing `Config` files and remote profiles (`testing`) | `setup`, `teardown`, `script`, `ready`, and `reuseExisting` are all optional; existing configs and remote profiles without `script` behave identically with zero overhead. |
| Existing `Scenario` `specDigest` and `Report` schema | Scenario and Report schemas are untouched (`Report.diagnostics` and `NOT_RUN` scenario entries already exist in `report.schema.json`), preserving 100% compatibility with `spectl next` and existing baselines. |
| Rollback | Remove `setup`, `teardown`, `script`, `ready`, and `reuseExisting` keys from `spectl.config.yaml` and roll back the `spectl` binary; no persistent state migration exists. |

### 5. Test plan

| Risk | Level | Checkable assertion |
| --- | --- | --- |
| Stale background server causes false pass in CI or `diff` | integration | With an external listener already bound to `:PORT` and `reuseExisting: false` (default), `spectl run` aborts before running scenarios with `SERVICE_START_FAILED` (exit `3`) and leaves the external listener alive. |
| Local developer server gets killed when `reuseExisting: true` | integration | With an external HTTP server already serving `:PORT` and `reuseExisting: true`, `spectl run` skips `service.script`, passes the scenario against the external server, and the external server still responds after `spectl` exits `0`. |
| Daemon crashes on startup and wastes full 30s timeout | integration | A `service.script` that prints a secret env value to `stderr` and exits `1` after `50ms` under `ready.timeoutMs: 30000` fails in `< 2s` with `SERVICE_START_FAILED` (exit `3`) and `[masked-secret]` in `Report.diagnostics`. |
| GraphQL-only scenario fails to boot shared HTTP+GraphQL binary | integration | When `order-api` (`http://127.0.0.1:PORT`) declares `script` and `order-graphql` (`http://127.0.0.1:PORT/graphql`) omits `script`, running `--id` on a GraphQL-only scenario automatically boots `order-api`'s daemon, passes `spectl lint` with `0` findings, and kills the daemon process group on exit. |
| Failed service startup skips `profile.teardown` and leaks resources | integration | When `profile.setup` creates a marker file, `service.script` exits `1`, and `profile.teardown` removes the marker file, `spectl run` exits `3` with `SERVICE_START_FAILED` and the marker file has been removed by `profile.teardown`. |
| `spectl diff` leaks or collides across two managed servers | integration | Configuring `reference` (`:PORT_A`) and `candidate` (`:PORT_B`) with distinct `service.script` daemons allows `spectl diff` to boot both without external pre-start, compare projections, and terminate both process groups before exiting. |
| `spectl validate` or `spectl lint` triggers profile scripts | integration | Configuring `profile.setup` and `service.script` that write marker files produces zero marker files and exit `0` under `spectl validate --profile local` and `spectl lint`. |

## Drawbacks

- **Cold compilation latency shifts into `ready.timeoutMs`**: If `service.script.run` invokes `cargo run` or `go run` on an uncached tree, compilation exceeding `30000ms` fails readiness unless `ready.timeoutMs` is raised or compilation runs in a `profile.setup` step with a larger `timeoutMs`.
- **Single-host port coordination remains static per profile**: `baseUrl` still declares an explicit port (or `{env: VAR}`) rather than kernel-assigned `:0` port discovery, so concurrent `spectl` invocations on the same host must use distinct ports via `{env: ...}`.

## Alternatives

- **Start target servers inside `Scenario.setup` `script` steps** — Rejected because `Scenario` steps kill their process group immediately when the step finishes, restart overhead would multiply by every scenario, and `Scenario` contracts must remain environment-agnostic across `local`, `testing`, `reference`, and `candidate` profiles.
- **Introduce a separate top-level `profiles.<profile>.daemons` map instead of `services.<name>.script`** — Rejected because every managed target server corresponds directly to an endpoint in `services`, and adding a parallel `daemons` map duplicates naming and loses automatic `baseUrl` readiness derivation.
- **Default `reuseExisting` to `true`** — Rejected because silently reusing a developer's stale background process during `spectl diff` or `--require-all-pass` verification can produce false positives against old code.

## Unresolved Questions

None

## References

1. [Playwright Test Configuration — `webServer` (`url`, `timeout`, `reuseExistingServer`)](https://playwright.dev/docs/test-webserver)
