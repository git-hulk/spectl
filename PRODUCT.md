# Product

<!-- impeccable:product-schema 1 -->

## Platform

web

## Users

Developers who hand work to coding agents in their own Git checkouts. They start a task, leave it running and come back to it. Their most frequent job in the workbench, and the one that has to be fast, is to review a finished task and decide: merge it, post the review to GitHub, or send it back to an agent.

Following a running task and sorting through several tasks are secondary jobs.

## Product Purpose

spectl runs specification-driven agent workflows and keeps the evidence for each one. The local workbench (`spectl workflow web`) lets a developer follow parallel agents, understand why a shard needed another round, and review the exact Git commits before accepting them locally.

Success means the developer can make the decision from recorded evidence without opening a terminal.

## Positioning

Every task keeps the record behind its result: which role ran, in which round, what the checks returned, what each reviewer reported and which commit was reviewed. The workbench shows that record. It never infers a patch, a time or a result from an agent's summary.

## Operating Context

- Runs on the developer's machine at `127.0.0.1`. One workbench serves several Git checkouts.
- Tasks start from a written goal or a GitHub Issue or PR URL, in the browser or the CLI. Both share one history.
- Workflows come from `workflows.yaml`: research, design, implement, verify and review stages with named roles.
- Agents are Claude, Codex or custom commands. Verification is deterministic and run by spectl.
- Decisions are local (fast-forward a branch, rebase and verify, ask an agent for changes) or posted to GitHub (comment, approve).

## Capabilities and Constraints

- Four task views: Graph, Timeline, Review and Changes. Code Review workflows have no Changes view.
- The interface text is English.
- Light theme only.
- Diffs use the GitHub Primer light palette.
- All assets are embedded in the binary. No CDN, web fonts from other hosts or runtime build step.
- The page is plain ES modules and CSS, bundled by Vite into `web/dist`, which is checked in.
- Stop, merge, delete and posting to GitHub each need a confirmation.
- Terms: task, workflow, stage, role, shard, round, finding (P0 to P3), candidate, checkout.

Behavior is specified in `docs/design/workflow-web.md`.

## Brand Commitments

- Name: spectl, in lowercase.
- Logo: `assets/logo.png`.
- Agent marks: the bundled Lobe Icons for Claude and Codex.

## Evidence on Hand

- `examples/order-api` has real Specs and a mock service.
- The repository's own history has real diffs to demonstrate with.
- There are no testimonials, customers or benchmarks. Do not invent any.

## Product Principles

1. Lead with the decision that is waiting, then the evidence for it.
2. Show what was recorded. Say so when something was not.
3. Keep the evidence and the thing it explains visible together.
4. Never rely on color alone for a state.
5. Confirm anything that changes a branch, deletes history or reaches GitHub.

## Accessibility & Inclusion

- Every status has a word or an icon as well as a color.
- Every action works from the keyboard with a visible focus indicator.
- Motion respects `prefers-reduced-motion`.
