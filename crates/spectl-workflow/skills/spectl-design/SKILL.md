---
name: spectl-design
description: Review a diff for software design issues in module ownership, dependency direction, API composition and compatibility. Use when evaluating an existing implementation from its callers' perspective.
---

# Review software design

Work read-only from the supplied diff and agreed contracts. For each changed boundary, ask which caller needs the change and what that caller must now know. Search for the relevant definitions, consumers and closest existing pattern. Compare the base version when ownership or compatibility is unclear.

## Test the boundary from both sides

- **Ownership.** Trace a rule from its producer to each place that enforces it. If two modules now own it, name an update that would require coordinated edits and show how the results could diverge. Check for an intentional validation boundary before recommending consolidation.
- **Dependencies.** Read a representative call. Does the caller need a storage record, a particular initialization order or knowledge of a private representation? Check what a new interface method forces adapters, external implementers and test doubles to supply.
- **Vocabulary.** Read a name at the definition and use site. Does it hide a distinction the caller relies on, such as requested versus persisted state? Check existing helpers for equivalent defaults, ownership and error behavior before proposing reuse.

## Check whether the interface composes

Find the requirement or consumer for each new export, option or wrapper. Account for documented external use even when local search finds no calls. Identify the invariant a wrapper enforces or the dependency it isolates.

Try the old call, the new call and a combination of options. If both a flag and an existing field select the same behavior, can they disagree? Check precedence, omission and defaults against neighboring APIs. Trace changed schemas through readers, writers and the supported upgrade sequence.

## Report the design consequence

Try to disprove each concern using the caller, contract or an intentional project exception. Report only issues introduced or exposed by the change. Anchor each finding to the changed file and the smallest verifiable line range. Explain the affected consumer, concrete cost or breakage and smallest correction with its tradeoff.

Write one short finding per root cause, highest impact first. Cite the applicable rule for a convention violation and keep it advisory unless it causes a demonstrated failure. Omit taste preferences. A clean review is valid. Record the boundaries checked, verification results and unresolved assumptions separately.
