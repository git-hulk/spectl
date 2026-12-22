---
name: spectl-correctness
description: Review changed logic for observable regressions, boundary conditions, ordering mistakes, unbounded state and resource lifecycle failures.
---

# Review correctness

Read the diff and relevant callers without modifying files. State the invariant in terms of what a caller should observe. Trace a concrete input through both the previous and changed behavior.

## Look for a counterexample

- Exercise values just below, at and above a changed limit. Check omitted inputs and defaults. Verify that a caller can actually reach the suspected branch.
- Follow a write that succeeds just before its response is lost. On retry, check for duplication, lost updates or success reported before durability. Trace cleanup through errors and cancellation.
- Apply overrides in different orders. Check that a supplied dependency keeps its settings and that invalid configuration fails before any unintended side effect.

## Trace concurrent work when present

Follow one item from intake to dispatch, completion and durable progress. Identify which accesses overlap and the ordering guarantee they need. A single reader can still dispatch to multiple workers.

Hold the first item while later items finish. Check what a restart would replay, what releases the waiting results and what bounds their memory. A worker limit alone may leave completed results unbounded. Check whether repeatedly scanning the pending list makes total work quadratic. For reassignment, trace a late completion from the previous owner.

## Verify each finding

Check the surrounding guards, actual wiring and test fixtures. Would the existing assertion fail for the proposed counterexample? A test that prevents premature progress should also demonstrate that progress resumes.

Report the changed location, triggering conditions, expected and actual outcomes and the smallest regression case. Separate demonstrated defects from missing coverage or unmeasured performance concerns.
