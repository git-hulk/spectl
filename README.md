# spectl

**External API specification engine and regression ratchet for HTTP/JSON, GraphQL, and SSE services.**

Write language-agnostic API behavior specs in YAML/JSON once, then verify any implementation locally or in CI with deterministic assertions, side-effect probes, strict `XFAIL`/`XPASS` regression gates, and `reference` vs `candidate` diffs — built for fast human and AI Coding Agent feedback loops.

## What a Spec Looks Like

```yaml
apiVersion: spectl/v1alpha1
kind: Scenario
metadata:
  id: orders.cancel.pending
  title: Pending order can be cancelled
  owner: order-team
  tags: [orders]
rule: Cancelling a pending order transitions its status to CANCELLED.
setup:
  - id: create_order
    request: { auth: tenant_a, method: POST, path: [orders], json: { productId: p1, quantity: 1 } }
    expect: { status: 201 }
    capture: { order_id: $.id }
steps:
  - id: cancel_order
    request: { auth: tenant_a, method: POST, path: [orders, { $ref: order_id }, cancel] }
    expect:
      status: 200
      body:
        - { id: state, path: $.status, op: eq, value: CANCELLED }
```

## Features

- **HTTP/JSON, GraphQL & SSE**: Region-separated `status`, `headers`, and RFC 9535 JSONPath `body` assertions with exact decimal comparisons, transparent decompression (`gzip`/`deflate`/`br`), and opt-in bounded retries.
- **Side Effects & `eventually` Polling**: Intercept outbound webhooks via built-in `HTTP_SINK` spies and inspect caches, datastores, or queues via `SCRIPT` / `HTTP` probes with `testify`-style convergence polling.
- **Strict Regression Ratchet**: Track temporary waivers in `known-failures.yaml` pinned to exact spec digests; unexpected passes fail CI as `XPASS` until reviewed and removed.
- **Differential Comparison (`spectl diff`)**: Run isolated `reference` and `candidate` profiles independently and diff explicit projections across responses and side effects.
- **Fast Local & Agent Loops**: Managed `service.script` daemons, suite `setup`/`teardown` hooks, `--jobs` parallel execution, safe secret redaction, and `spectl next` failure prioritization.

## Quick Start

Requires Rust `>= 1.85` (no Docker, database, or external network needed).

### 1. Build `spectl`

```bash
cargo build --locked -p spectl-cli
```

### 2. Try the Built-in Example Suite

Start the self-contained mock Order API in terminal 1:

```bash
cargo run -p order-api-mock -- --port 18080
```

Validate and run all 21 HTTP + GraphQL scenarios in terminal 2:

```bash
export ORDER_HTTP_URL="http://127.0.0.1:18080"
export ORDER_GRAPHQL_URL="http://127.0.0.1:18080/graphql"
export TENANT_A_AUTH="Bearer local-tenant-a"
export TENANT_B_AUTH="Bearer local-tenant-b"

./target/debug/spectl --config examples/order-api/spectl.config.yaml validate --profile local
./target/debug/spectl --config examples/order-api/spectl.config.yaml run --profile local --all
```

### 3. Start Your Own Project

```bash
./target/debug/spectl init
./target/debug/spectl validate
./target/debug/spectl run --profile local --all --jobs 4
```

## Core Commands

| Command | Purpose |
| --- | --- |
| `spectl init` | Scaffold `spectl.config.yaml`, `known-failures.yaml`, `specs/health.yaml`, and `AGENTS.md` |
| `spectl validate [--profile NAME]` | Offline syntax, schema, digest, and binding check (never reads env secrets) |
| `spectl lint` | Static hygiene check across profiles, captures, headers, and tags |
| `spectl run --profile NAME (--id \| --tag \| --all)` | Execute scenarios (`--jobs N`, `--require-all-pass`, `--format console\|json\|junit`) |
| `spectl diff --reference REF --candidate CAND ...` | Compare `reference` and `candidate` profiles on declared `diff` projections |
| `spectl next --report results.json` | Show the next lowest-complexity failing scenario to fix |

## Documentation & Development

- [Specification Protocol](docs/specification.md) — Scenario syntax, JSONPath assertions, SSE, retries, effects, and managed services
- [CLI Reference](docs/cli.md) — Subcommands, flags, and exit codes
- [Security & Trust Model](docs/security.md) — Transport bounds, secret masking, and CI isolation
- [Order API Example](examples/order-api/README.md) — Full 21-scenario HTTP + GraphQL walkthrough
- [Architecture & Design](docs/design.md) — Engine architecture and design documents (`docs/design/`)

Run the workspace verification checks:

```bash
cargo fmt --all -- --check
cargo clippy --workspace --all-targets -- -D warnings
cargo test --workspace --locked
```
