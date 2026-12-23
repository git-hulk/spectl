# spectl

[![CI](https://github.com/git-hulk/spectl/actions/workflows/ci.yml/badge.svg)](https://github.com/git-hulk/spectl/actions/workflows/ci.yml)

<img src="assets/logo.png" width="100">

----

`spectl` is a local-first, language-agnostic external API specification engine and
regression ratchet for **HTTP/JSON**, **GraphQL**, and **SSE** services.

Write declarative behavioral scenarios once in YAML or JSON and verify any
implementation with deterministic assertions, first-class side-effect probes
(`HTTP_SINK`, `SCRIPT`, `HTTP`) with `eventually` and `consistently` checks, strict
`known-failures.yaml` (`XFAIL`/`XPASS`) regression gates, and `reference` vs
`candidate` differential comparison (`spectl diff`).

`spectl` is designed for fast, repeatable feedback loops for both humans and
AI Coding Agents—supporting managed `service.script` daemons, opt-in retries,
transparent response decompression, parallel `--jobs` execution, and
complexity-ordered work queues via `spectl next`.

----

## To start using spectl

See the [Specification Protocol] and [CLI Reference] for full documentation.

##### Try the built-in Order API example (21 HTTP + GraphQL scenarios)

Start the self-contained mock server in one terminal:

```bash
cargo run -p order-api-mock -- --port 18080
```

Validate and run the suite in another terminal:

```bash
export ORDER_HTTP_URL="http://127.0.0.1:18080"
export ORDER_GRAPHQL_URL="http://127.0.0.1:18080/graphql"
export TENANT_A_AUTH="Bearer local-tenant-a"
export TENANT_B_AUTH="Bearer local-tenant-b"

cargo run -p spectl-cli -- --config examples/order-api/spectl.config.yaml validate --profile local
cargo run -p spectl-cli -- --config examples/order-api/spectl.config.yaml run --profile local --all
```

##### Initialize your own project

```bash
spectl init
spectl validate
spectl run --profile local --all --jobs 4
```

##### Follow a multi-agent workflow

Run `spectl workflow web` from any directory and open the local URL printed in the terminal. Choose **Add project** and use **Browse folders** or enter a path. You can browse any folder and add a trusted Git checkout. The workbench loads an existing `workflows.yaml`. If it's missing, **Initialize & add** generates it and adds missing role skills. The sidebar groups tasks by project. **All tasks** combines their histories. The workbench remembers projects across restarts.

After signing in with `gh auth login`, open **New task** and paste a GitHub Issue or PR URL into **Task goal**. The workbench automatically selects the matching project, even if another project was selected. You can also use the URL as the entire CLI goal.

```bash
spectl workflow run --goal "https://github.com/OWNER/REPO/issues/42"
spectl workflow run --goal "https://github.com/OWNER/REPO/pull/123"
```

The workbench first checks saved projects for a matching GitHub `origin`. Both entry points can find the repository in the current checkout or a direct subfolder of the launch directory. They automatically clone missing repositories into `<launch directory>/<repo>` and initialize missing workflows. In the workbench, review the selected project, workflow and target, then choose **Start task** or **Start review**. Only use trusted repositories. The CLI can execute their configured commands immediately.

Commit the code the agents need and review the roles, checks and per-role instructions in `.agents/skills/spectl-<role>/SKILL.md` before starting a task. For CLI use, run `spectl workflow run --goal "…"`. Without a `workflows.yaml`, it uses spectl's default workflows and role skills for the detected stack and writes no configuration files. Run `spectl workflow init` to customize them.

When creating `workflows.yaml`, the CLI and workbench ask a read-only agent to choose verification commands for Feature and Bug Fixer. The agent looks for documented test targets that handle setup and teardown, such as `make test` for a Go project that needs emulators. spectl tries Claude Code first and can use Codex if the call fails. If neither provides usable commands, spectl falls back to the existing stack defaults. Initialization checks Bash syntax without running the commands. Review them before starting a task.

By default, Claude Code implements changes in Feature and Bug Fixer. Codex reviews design, correctness and security in both Feature and standalone Code Review.

Generated roles can edit any files within their assigned shard except protected paths. Set `writablePaths` on an implementation role to restrict it further. Existing configurations keep their limits. To update an older, unmodified local template, review it first and run `spectl workflow init --force` only if you want to replace it.

When the base commit has no workflow file, the runner uses your local `workflows.yaml` and role skills as they are. These files stay out of the task's changes. Commit them to share them with your team. If the base commit has a workflow file, the local copy must match it. CLI `--commit` and merging into the checked-out branch still require a clean checkout.

The [workflow workbench](docs/design/workflow-web.md) shares local SQLite history with `spectl workflow run` and `spectl workflow status`. History, saved projects and temporary worktrees live in `~/.spectl`. Web tasks retain the reviewed commit until you confirm a local fast-forward in **Changes**. CLI tasks keep their existing patch and `--commit` behavior.

## To start developing spectl

Requires a stable [Rust toolchain] (`>= 1.85`, edition 2024). No Docker,
database, or external network is required to build or run the test suite.

```bash
git clone https://github.com/git-hulk/spectl
cd spectl
cargo fmt --all -- --check
cargo clippy --workspace --all-targets -- -D warnings
cargo test --workspace --locked
```

##### Develop the workflow workbench

Cargo embeds the checked-in [Vite build](web/dist). Only frontend development requires Node.js and npm. To use hot reload, start `cargo run -p spectl-cli -- workflow web --port 8787` in one terminal. In another, run the following from the repository root using Node.js 24.

```bash
cd web
npm ci
npm run dev
```

Open the URL printed by spectl with port `8787` changed to `5173`. Keep the `#` and token. Vite proxies API requests to the local Rust service.

After editing the frontend, run `npm test` and `npm run build` in `web/`. Commit `web/dist` with the source changes. Rebuild the CLI with `cargo build -p spectl-cli` to embed the updated workbench.

## Documentation

- [Specification Protocol] — Scenario syntax, JSONPath assertions, SSE, retries, effects, and managed services.
- [CLI Reference] — Subcommands, flags, and exit codes.
- [Security & Trust Model] — Transport bounds, secret redaction, and independent CI verification.
- [Architecture & Design] — Core engine design and technical proposals (`docs/design/`).
- [Order API Example] — End-to-end HTTP + GraphQL specification suite walkthrough.

[Architecture & Design]: docs/design.md
[CLI Reference]: docs/cli.md
[Order API Example]: examples/order-api/README.md
[Rust toolchain]: https://www.rust-lang.org/tools/install
[Security & Trust Model]: docs/security.md
[Specification Protocol]: docs/specification.md
