---
name: spectl-correctness
description: Review a diff for observable regressions and incomplete fixes in logic, data integrity, compatibility, ordering, resource lifetimes and performance.
---

# Review correctness

Work read-only. Start with the supplied diff and acceptance criteria. For each changed behavior, state an invariant a caller can observe. Turn it into a specific question, such as whether retrying a timed-out write can create a second record. Follow the relevant entry point, guards and tests until you can answer it.

## Find a reachable counterexample

Trace the same input through the base and changed versions. Check the project's actual runtime, build settings and defaults before relying on version-specific behavior. Choose the cases that could invalidate the change.

- **Values and compatibility.** Try omission, explicit zero and values on either side of a changed limit, including the limit itself. Trace existing records through the new reader and overrides through both application orders.
- **Partial failure.** Locate the commit point. Lose the response just after a successful write, then retry. Check the returned result, durable state and side effects. Follow resource ownership through errors, cancellation and shutdown.
- **Ordering.** Hold the first item while later work completes. What can be acknowledged, what would restart replay and what bounds completed results waiting in memory? Trace a late completion after reassignment. Identify the actual synchronization before claiming a race.
- **Cost.** Identify a realistic workload and what grows with it. A worker limit may bound active work while leaving buffered results unbounded. Support performance claims with a defensible cost calculation or measurements.

## Challenge the evidence

For a fix, follow the root cause through analogous paths covered by the requirement. Report a reachable gap even if the missed path predates the patch. Exclude unrelated old defects.

Would the regression test fail on the original behavior for the right reason? A test that prevents premature progress should also show progress resumes. Run focused checks only when they preserve the checkout. Missing coverage alone cannot establish a defect, and passing tests cover only the paths exercised.

## Report verified failures

Write one short finding per root cause, ordered by impact and reach. Anchor it to the changed file and the smallest verifiable line range. Give the trigger, expected and actual results, how the change causes or exposes the failure and the smallest regression case.

Omit disproved concerns. A clean review is valid. Separately record commands run, outcomes, untested paths and any missing evidence.
