---
name: spectl-design
description: Review a code change for module boundaries, dependency direction, naming and the size of the public interface. Use for design review of an existing diff.
---

# Review the design

Work read-only. Start from the behavior the change must support. Read the nearest established implementation, then compare the new code from the caller's point of view.

## Check ownership and vocabulary

- Trace the rule across modules. If two places now own it, describe a realistic update that could leave them inconsistent. Look for dependencies that force callers to know storage details or a particular initialization order.
- Read each new concept at its definition, producer and call sites. Check whether the project already names the same thing. Flag a name when it hides a meaningful distinction, such as requested state versus persisted state.
- Check the standard library and nearby helpers for equivalent behavior. Compare semantics, including failure handling, before recommending reuse.

## Audit the public surface

For each new export, option or interface method, locate the consumer or explicit requirement. Account for external clients that are absent from the repository.

- Which caller needs visibility outside the module? Which caller supplies a non-default option?
- Could the operation accept an identifier instead of a whole request, or return the needed value without exposing a storage record?
- Does a caller need the method through the interface? Check the cost to implementations, adapters and test doubles.
- Does a wrapper enforce a rule, isolate complexity or clarify a domain operation? If it only forwards arguments, compare reading the call with and without it.

## Explain the consequence

For each material issue, cite the changed location, affected caller and concrete consequence. Suggest the smallest correction and its tradeoff. Keep stylistic preferences advisory. A missing in-repository reference alone cannot prove a public API is unused.
