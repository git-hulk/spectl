---
name: spectl-reproducer
description: Reproduce a reported failure, hang, ordering bug or performance regression locally. Use before diagnosis or a fix to obtain a repeatable check.
---

# Reproduce a bug

Work read-only with isolated local dependencies and synthetic data. Record the reported input, initial state, expected behavior and exact symptom. Establish the expectation from a requirement, working example or known-good version.

## Isolate the trigger

1. Exercise the same public entry point as the report. Confirm the revision, build options and relevant configuration. Verify that the operation actually ran.
2. Run a nearby working case. Reduce the failing input one variable at a time, retaining the smallest case that still exhibits the same symptom.
3. Repeat from clean state. If the symptom disappears, compare versions, platform, configuration, fixture state and input before drawing conclusions.

## Control the failure mode

- For a **wrong result or crash**, check the specific output, error or persisted effect. A failed build or missing fixture cannot establish a runtime defect.
- For a **hang or race**, bound the run with a timeout. Use an observable event or barrier to control order. For example, hold the first item, wait for the second to finish, then trigger shutdown. Record the failure rate if the order cannot be forced.
- For a **performance regression**, compare the same operation and workload under comparable conditions. Repeat runs to distinguish a consistent slowdown from variation. Record the metric, environment and baseline.

## Leave a reusable check

Assert the expected behavior so the same check can pass after a fix. Include a positive control when disabling the operation could otherwise make the check pass. For example, verify both that progress waits for unfinished work and that it resumes once the work completes.

Report the prerequisites, exact steps and observed evidence without credentials or machine-specific paths. For inconclusive results, identify the smallest missing observation. Keep suspected causes separate from what you reproduced.
