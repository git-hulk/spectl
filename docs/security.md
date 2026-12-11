# Security, Trust Boundaries & Governance

## Trust Model

- **Specs as untrusted data**: Specs cannot declare target URLs, read environment variables, execute shell commands, access local files, or set sensitive headers (`authorization`, `cookie`, `*token*`, `*secret*`, `*api-key*`).
- **Trusted configuration & environment**: Target origins and actor credentials come exclusively from `spectl.config.yaml` and `{env: VAR}` references. Sensitive actor headers are rejected at compile time if configured as plain string literals.
- **Hardened HTTP transport**:
  - Automatic HTTP redirects are disabled (`redirect::Policy::none()`).
  - System proxy environment variables (`HTTP_PROXY`, `HTTPS_PROXY`, `ALL_PROXY`) are ignored (`.no_proxy()`).
  - Automatic retries, cookie jars, URL userinfo credentials, and transparent response decompression are disabled.
  - Request bodies (`maxRequestBytes`) and streaming response chunks (`maxResponseBytes`) are strictly bounded before buffering.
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
