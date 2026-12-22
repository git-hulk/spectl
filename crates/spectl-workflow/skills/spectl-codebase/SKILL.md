---
name: spectl-codebase
description: Trace an existing feature or defect from its entry point to the owning code. Use for read-only research before planning or editing.
---

# Trace a change through the repository

Start with the operation a caller performs. Read the local instructions and the relevant contract. Use the repository's own names for the action, the entity and its state.

## Find the closest working example

Look first for a similar operation on the same entity. If none exists, look for the same operation on another entity or a feature using the same mechanism. For example, to add a parser statement, follow a neighboring statement through parsing, representation, formatting and fixtures.

Read the implementation bodies and tests. If two examples disagree, check which one the active entry point uses and whether a migration or a compatibility constraint explains the difference.

## Follow one input

1. Verify registration, construction and configuration. A defined handler can be unreachable or backed by a different implementation.
2. Follow the input through conversions, validation and state changes. Trace the result or error back to the caller. For asynchronous work, identify how the consumer associates a completion with the original request.
3. For a defect, compare the failing trace with a working case. Locate the first divergence and explain the mechanism. Label an unconfirmed cause as a hypothesis and identify the observation that would test it.

## Map the impact

Identify the existing owner of the rule, reusable helpers and callers that rely on current behavior. Check generated consumers and alternate entry points when a shared interface changes.

Report the shortest trace that explains the behavior, citing repository-relative paths and symbols. Point to the example worth following, the likely change locations and the command that exercises the real entry point. Flag any link you could not verify.
