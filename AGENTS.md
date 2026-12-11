# Specification-driven development with spectl

- Read the relevant approved Spec before modifying implementation code.
- Run `spectl validate` offline first, then check baseline behavior using
  `spectl run --profile local --id <spec-id> --show-values` (on synthetic local test environments only).
- Generate a full JSON report with `spectl run --profile local --all --format json --output results.json`
  and pick the next lowest-complexity failing scenario via `spectl next --report results.json`.
- Implement the smallest code change that satisfies the approved contract.
- Rerun the target Spec, then rerun the full regression suite.
- Never modify approved Specs, `spectl.config.yaml`, test actor identities, or `known-failures.yaml`
  waivers merely to turn a red check green. Propose contract changes in a separate review.
- Never convert `ERROR` (transport, capture, timeout, reset, or cleanup failures) into `XFAIL`; fix
  infrastructure or lifecycle issues first.
- When a waived scenario begins passing (`XPASS`), submit the `known-failures.yaml` entry removal
  for review and rerun `--require-all-pass`.
- Never run mutating scenarios or `--show-values` against production origins or live credentials.
