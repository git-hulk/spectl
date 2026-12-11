# `spectl` CLI Reference

Global option: `--config <PATH>` (default `./spectl.config.yaml`).

## Subcommands

| Command | Description |
|---|---|
| `spectl init` | Scaffold minimal `spectl.config.yaml`, `known-failures.yaml`, `specs/health.yaml`, and `AGENTS.md` without overwriting existing files. |
| `spectl validate [--profile NAME]` | Offline syntax, Draft 2020-12 schema, compiler, digest, and baseline check; `--profile` verifies logical service/auth bindings without reading environment secrets. |
| `spectl lint [--format console\|json]` | Read-only static quality, cross-profile binding, unused `capture` / `services` / `auth`, lowercase header, and `metadata.tags` hygiene check. |
| `spectl list [--tag TAG] [--format console\|json]` | List scenarios ordered by `complexity` ascending, then `id`. |
| `spectl show <ID> [--format console\|json]` | Print compiled scenario metadata, `specDigest`, stages, and referenced services/auth presets. |
| `spectl run --profile NAME (--id ID \| --tag TAG \| --all)` | Execute scenarios against `NAME`. Supports `--jobs N` (`-j N`, default `1`), `--require-all-pass`, `--format console\|json\|junit`, `--output PATH`, `--show-values`, and `--redact-values`. |
| `spectl diff --reference REF --candidate CAND (--id ID \| --tag TAG \| --all)` | Run two isolated profiles independently and diff declared `diff` projections. Supports `--jobs N` (`-j N`, default `1`). |
| `spectl next --report PATH [--limit N] [--format console\|json]` | Validate a `Report` JSON file and extract `FAIL` / `XFAIL` scenarios ordered by `complexity` ascending, then `specId`. |
| `spectl version` | Output binary version and supported `spectl/v1alpha1` protocol version. |

## Exit Codes

| Code | Meaning |
|---|---|
| `0` | All selected scenarios `PASS` (or approved `XFAIL` without `--require-all-pass`); `validate` valid; `lint` clean; `next` backlog extracted. |
| `1` | Any `FAIL`, `XPASS`, `XFAIL` when `--require-all-pass` is set, or `lint` findings detected. |
| `2` | Invalid CLI flag, config, Spec, profile binding, missing credential env var, or stale/invalid `known-failures.yaml` (preflight aborted before requests). |
| `3` | Runtime `ERROR` (network/TLS/timeout/oversized body/capture missing/profile hook, managed service, or effect probe failed/reset failed/teardown failed/reference failed in `diff`/report output failure). |
| `4` | Selection (`--id`, `--tag`, `--all`, `list`, `show`) matched zero Specs. |
| `130` | Interrupted by signal (`Ctrl-C`); best-effort bounded teardown attempted. |
