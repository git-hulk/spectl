---
name: spectl-security
description: Review a change for authorization, tenant isolation and sensitive data handling across entry points, storage and background work.
---

# Review access and data handling

Inspect the change read-only. Use synthetic examples and omit sensitive values from the report. Identify the actor, requested action, target resource and trust boundary.

## Trace the actual access decision

Start at registration. Check the middleware or wrapper actually installed on the changed route, command or worker. Compare it with a neighboring operation that enforces the same policy. A shared route prefix alone does not establish protection.

Follow identity and permissions from their trusted source to the final read or write. Check that the resource being accessed is the one covered by the decision. Distinguish caller-supplied identifiers from authenticated identity and tenant context.

## Check where scope can change

- Trace a permitted request and a request outside the permitted scope. For denial, check both the response and the absence of a write, queued operation or disclosed data.
- Compare batch, fallback and retry paths with the main path. Check how missing identity, unavailable policy data and stale permissions are handled.
- Follow tenant scope through storage queries, cache keys and work queues. When work is deferred, identify which principal performs it and when the policy requires authorization.

## Limit disclosure

Trace sensitive fields through success and error responses, logs and stored artifacts. Check filtering before serialization or logging. For new file or process operations, identify which inputs determine the destination and execution context and where the project constrains them.

For each finding, cite the changed location, realistic preconditions, affected data or principal and missing safeguard. Suggest a focused defensive check. Distinguish a confirmed policy violation from optional hardening.
