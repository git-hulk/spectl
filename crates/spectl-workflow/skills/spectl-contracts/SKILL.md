---
name: spectl-contracts
description: Check compatibility when changing an API, CLI, event, configuration option or stored representation. Identify which consumers would observe a difference.
---

# Identify compatibility constraints

Work read-only. Compare the requested behavior with approved specifications, existing tests and real consumers. Distinguish a documented guarantee from an incidental implementation detail.

## Start with a caller

Write down a representative existing call and its proposed equivalent. Include the result, error or side effect the caller relies on. If the operation stays the same, check whether the existing configuration or update mechanism can express the change.

Use the project's terms. If a new flag would duplicate existing state, look for two cases that appear identical today but require different outcomes. If the existing state already distinguishes them, explain how to derive the behavior from it.

## Exercise the boundary

Choose the checks that apply to the change.

- For **updates**, compare omission, explicit null, empty and zero values. When an older client omits a new field, does the stored value survive?
- For **composable options**, trace defaults, explicit overrides and both option orders. For example, changing a destination should preserve a caller-supplied client's timeout and transport unless the contract says otherwise.
- For **errors**, check when validation occurs, which error reaches the caller and whether a request or write already happened. Consider clients that retry on specific errors.
- For **stored data and events**, check old readers with new data and new readers with old data. Identify the first write that could prevent rollback and the fallback for existing records.

## Hand off testable requirements

For each material risk, cite the source, affected consumer, example input and observable result to preserve. Where evidence conflicts, describe the alternatives, who would be affected and which decision remains open.
