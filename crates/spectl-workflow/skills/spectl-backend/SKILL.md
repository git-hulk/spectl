---
name: spectl-backend
description: Implement features, fix defects or improve performance in an existing service, CLI, library or data layer. Follow the project's vocabulary, interfaces and verification practices.
---

# Implement backend behavior

## Start with a real call

Read the repository instructions, the agreed behavior and the closest working feature. Follow its implementation from registration through the owning module and back to the caller. Reuse its names, error types and file layout. Read a proposed name at the call site alongside its producer and return type.

For a bug, identify the first incorrect state and explain why it occurs. Turn the reported input into a minimal regression test at the affected public boundary. Confirm the original fails for that reason before fixing it. Keep unrelated callers unchanged.

## Implement in dependency order

Use the standard library or an existing helper when its semantics match. Extend the module that owns the rule. Before adding a new module, identify its responsibility, dependencies and consumers.

Start with the caller's expected outcome, then implement only the layers it needs.

1. In **storage**, define the representation and its lifetime. Follow the project's migration pattern. Check existing records, mixed versions and the access path for the actual query.
2. In **domain logic**, enforce invariants, accept the values the operation needs and return what the caller consumes. For multi-step writes, identify the commit point and what a retry does after a lost response.
3. At the **external interface**, follow existing conventions for registration, decoding, validation, error mapping and formatting. Regenerate affected clients or artifacts with the repository's tools.

## Check concurrency and cost when relevant

Trace one item from intake to completion and durable progress. Before adding a lock, identify the conflicting accesses and which operations can overlap. Check cancellation, shutdown and late results from a prior owner. If the oldest item stalls, what bounds completed work waiting behind it?

Before optimizing, establish a target metric and measure the baseline using a representative workload. Profile the bottleneck, change one cause and rerun the same benchmark. Repeat if noise could explain the difference. Check resource use and correctness, discard ineffective changes and report the command, before and after measurements and any unmet target.

## Audit the diff and verify

- Identify a caller or explicit contract for each new public symbol, parameter and option. Keep internal details private. Remove speculative switches, redundant wrappers and work left over from abandoned designs.
- Run the project's required checks. Exercise the real entry point, including configuration and wiring. For a fix, rerun the original case and confirm the expected result and side effects.
- Report the behavior verified, commands and results. Distinguish a component check from a complete integration run and disclose untested paths.
