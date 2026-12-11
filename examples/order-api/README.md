# Order API Example Specification Suite

This directory contains 21 executable `spectl/v1alpha1` Scenarios demonstrating mixed **HTTP/JSON** and **GraphQL over HTTP** behavioral verification, multi-tenant isolation, `known-failures.yaml` (`kind: Baseline`) regression ratcheting, per-scenario `reset` hooks, and `reference` vs `candidate` differential comparison.

## Running Locally

1. Start the mock Order API server (in a separate terminal):

```bash
cargo run -p order-api-mock -- --port 18080
```

2. Export synthetic test environment variables and run `spectl`:

```bash
export ORDER_HTTP_URL="http://127.0.0.1:18080"
export ORDER_GRAPHQL_URL="http://127.0.0.1:18080/graphql"
export TENANT_A_AUTH="Bearer tenant-a-local"
export TENANT_B_AUTH="Bearer tenant-b-local"

spectl --config spectl.config.yaml validate --profile local
spectl --config spectl.config.yaml run --profile local --all
```

3. To exercise `spectl diff`, start a second mock server instance on another port (e.g. `18081`), bind `REF_*` to `:18080` and `CANDIDATE_*` to `:18081`, and run:

```bash
spectl --config spectl.config.yaml diff --reference reference --candidate candidate --tag diff-ready
```
