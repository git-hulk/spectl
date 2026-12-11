# Security, Trust Boundaries & Governance

## Trust Model

- **Business steps vs lifecycle scripts & effect probes**: Business verification `steps` cannot declare target URLs, read host environment variables, execute inline shell commands, access local files, or set sensitive headers (`authorization`, `cookie`, `*token*`, `*secret*`, `*api-key*`). Side-effect observers (`profiles.<profile>.effects.<name>`) keep execution mechanics inside `spectl.config.yaml`: `HTTP_SINK` listeners are restricted to loopback hosts (`127.0.0.1`, `[::1]`, `localhost`) and automatically mask inbound sensitive headers to `[redacted-sensitive-header]`, while `SCRIPT` probes, `Scenario` `setup`/`teardown` `script` steps, and `Config` `profiles.<profile>.{setup, teardown}` / `services.<name>.script` run in isolated process groups (`process_group(0)`) with `env_clear()` and receive only baseline system paths (`PATH`, `TMPDIR`/`TEMP`, `HOME`, `LANG`), `profiles.<profile>.env` whitelisted entries, `script.env`, and `$SPECTL_OUTPUT` / `$SPECTL_EFFECT_PARAMS`. Spawned service process groups are terminated via `killpg(SIGKILL)` on exit or failure, whereas external servers matched under `reuseExisting: true` are never killed.
- **Trusted configuration & environment**: Service base URLs, `auth` credentials, and `profiles.<profile>.env` / `script.env` bindings come from `spectl.config.yaml` and `{env: VAR}` references. Sensitive `auth` headers and sensitive `env` keys (`*TOKEN*`, `*SECRET*`, `*PASSWORD*`, `*API_KEY*`, `*CREDENTIAL*`, `*AUTH*`, `*PRIVATE_KEY*`) are rejected at compile time if configured as plain string literals, and resolved secret values are masked to `[masked-secret]` across step evidence and suite startup/teardown diagnostics.
- **Hardened HTTP transport**:
  - Automatic HTTP redirects are disabled (`redirect::Policy::none()`).
  - System proxy environment variables (`HTTP_PROXY`, `HTTPS_PROXY`, `ALL_PROXY`) are ignored (`.no_proxy()`).
  - Automatic retries are disabled by default and require explicit bounded opt-in (`retry: {maxAttempts, backoff?, maxBackoff?, retryOnStatus?, retryOnTransportError?}` on a step, or `profiles.<profile>.retry` which restricts automatic retries to idempotent HTTP methods by default). Cookie jars and URL userinfo credentials remain disabled.
  - Request bodies (`maxRequestBytes`), streaming response chunks, and transparent HTTP response decompression (`gzip`, `deflate`, `br`) are strictly bounded by `maxResponseBytes` before buffering.
- **Filesystem containment**: Project paths disallow absolute paths, `..` traversal, and symlinks (`symlink_metadata` checked per segment). Atomic `--output` writes refuse to overwrite `spectl.config.yaml`, `known-failures.yaml`, `AGENTS.md`, or any path inside `specDir`.

## Secret-Safe Evidence & Redaction

- Static `expected` literals from Spec files are unredacted (`redacted: false`) because Specs cannot contain secrets.
- Server-returned `actual` values (except HTTP `/status` and `/bodyKind`) are redacted by default (`redacted: true`).
- Whole `/headers` pointers are forbidden; sensitive header pointers permit only `exists` / `not_exists` assertions and cannot be captured or compared.
- When `--show-values` (or profile `redactValues: false`) is used on synthetic local data, exact configured secret environment values are still masked to `[masked-secret]`, values are truncated at 4 KiB, and terminal control characters are escaped. Passing `--require-all-pass` or `--redact-values` forces full redaction in CI.

## Independent CI Verification

Candidate application code must never control its own Spec bundle, `known-failures.yaml` ledger, or `spectl` binary:

1. Check out approved `specs/` and `known-failures.yaml` from protected main branch (or separate contract repo) and run a pinned `spectl` binary.
2. Deploy the candidate build to an isolated test environment with synthetic test credentials and no access to the runner's filesystem or CI secrets.
3. Run `spectl run --profile ci --all --format json --output results.json` (and `--require-all-pass` for release gates) and enforce the process exit code.
