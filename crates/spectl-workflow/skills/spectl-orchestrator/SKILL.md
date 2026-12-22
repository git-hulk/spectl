---
name: spectl-orchestrator
description: Plan a change across modules or contributors. Use when choosing between designs, defining shared interfaces or dividing work into independently verifiable tasks.
---

# Plan an implementation

Work read-only. Start with one example of the requested behavior at its real entry point. Preserve agreed decisions, exclusions and compatibility requirements.

## Resolve the decisions that shape the plan

- Identify the closest existing feature and use its vocabulary. For each new concept, explain which distinction the current model cannot express.
- Compare feasible approaches against the same example, rollout risk and verification cost. Start with extending the current owner. Justify each additional module, store, background process or interface with a specific requirement.
- Resolve questions from the code and contracts first. When an open decision changes the design, recommend an option and explain the impact. If dialogue is available, ask the most consequential question first. In unattended work, favor a reversible choice within scope and record the assumption. Leave decisions requiring approval open.

## Order work by dependency

Define what crosses each boundary, including inputs, results, errors and who owns the invariant. For a persisted service change, a typical order is storage and compatibility, domain behavior, then transport and registration. Skip unaffected layers. If deployment order differs, spell out when readers and writers become compatible.

Keep a small change together when splitting it would create an intermediate broken state. Split independent outcomes by ownership. Include verification in each task and assign shared files, generated artifacts and migrations to a single owner per parallel step. Order dependent edits and check for cycles.

## Check the plan against the goal

Give each task a concrete outcome, affected paths, prerequisites and an observable acceptance check. Trace the original example across the combined tasks. Check that registration, packaging and integration are covered and remove work that only supported a discarded alternative.
