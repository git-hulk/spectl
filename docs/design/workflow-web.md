# Local workflow workbench

The workbench opens on the current task. It lets a developer follow parallel agents, understand why a shard needed another round, and review the exact Git commits before accepting them locally. The CLI and browser share the [workflow engine](workflow-harness.md), the repository's workflow configuration and one task history.

## Starting a session

Run `spectl workflow web` at the repository root. The server binds to `127.0.0.1` on an ephemeral port unless `--port` is specified. Open the URL printed in the terminal. Keep the process running while it owns tasks. Closing a tab has no effect on execution. Use only trusted repositories and local agents. Configured checks and agents run with the user's privileges.

Built-in Codex and Claude Code agents run with **Full Access** in every stage, including research and review. Use an isolated runner because agents can act outside the worktree without asking for approval.

The browser exchanges the fragment for a tab-local bearer token, then clears the fragment. Every API call requires the token. Enforce the exact Host and origin on writes, serve no cross-origin API, and disable caching. Embed all assets in the binary. No CDN, database service, hosted model API or JavaScript build step is required to run the workbench.

## Interface

Use English labels on white (#fff), dark graphite type and hairline separators. Reserve the warm accent for active work or rework. Pair every status with a word or icon. The header exposes **All tasks** and **New task**. The **Tasks** sidebar lists recent runs newest first and marks the open task with `aria-current="true"`. At 780px and below, the sidebar is hidden. Use **All tasks** to choose a run from the same list in a dialog.

Restore the task saved in the tab's session storage if it is still listed. Otherwise, open a running task, then a task pending review, then the latest task, in that order of preference. Polling updates the list without switching an open task or resetting the sidebar's scroll position. Show the selected goal, workflow, branch, baseline, start date and time, and state above four connected views.

Display timestamps in the browser's local time zone using a 24-hour clock. In Graph and Timeline, append the role to the stage name when a stage has multiple roles, as in **Research · codebase** and **Research · contracts**.

- **Graph** opens first. Draw the configured research and design steps, planned shard dependencies by wave and the final verification. Label nodes by stage and show the selected shard title in the inspector. Identify the active role, round and rework. Keep one inspector for the selected node or time segment.
- **Timeline** aligns real activity intervals on a shared clock axis. Label each row with its stage name and show the selected shard title in the inspector. Keep parallel agents on separate rows and distinguish attempts. Keep the selected shard and round when switching views. Do not synthesize times for imported tasks.
- **Review** groups findings by file within the selected shard and round. Merge overlapping source excerpts and show each reviewer's comments directly below the highlighted line. Each comment identifies the reviewer, severity and explanation. P0 through P2 block progress. P3 is advisory. If the source is unavailable, show the comment with its reported location. Show each reviewer's decision and verification note once per round. Prior findings remain accessible after rework.
- **Changes** shows the target branch, full base and candidate identities, gate results and a file-by-file Git diff. Use [Diff2Html](https://github.com/rtfpessoa/diff2html) for parsing, file headers, line numbers, matching and rendering. Sanitize its output with DOMPurify. Bundle both libraries locally. Scope the [GitHub Primer](https://github.com/primer/primitives) light diff palette to this view. Keep unchanged code white. Never infer a patch from agent summaries.

The task dialog accepts a goal and a workflow declared in `workflows.yaml`. Show configured roles, checks and the target before submission. Missing configuration links the user to `spectl workflow init`. Stop and merge each require confirmation. On narrow screens stack the inspector and review notes and keep wide graphs and code independently scrollable.

Before starting any agents, the CLI and Web runner compare the in-repository workflow file with the copy in the isolated worktree. If the file is missing or differs, report the file, base commit and how to resolve the mismatch. If a check fails during execution, show the failed shard and the reason in Graph, Timeline and Review.

### Node status and runtime

| State | Surface | Text and icon |
| --- | --- | --- |
| Passed or complete | Light green `#e4f8e9` | `#116329` with a check |
| Failed or rejected | Light red `#ffebe9` | `#b4232a` with a cross |
| Waiting, canceled or stopped | White or neutral gray | Muted label |
| Running or reworking | White or warm accent | Activity or retry icon |

Graph nodes and timeline segments keep their status colors when selected. An outline indicates selection. A passed retry turns the current node green while earlier rejected rounds remain red.

Each agent has a runtime logo and a model label. The graph shows the active role during execution and the assigned role when work finishes. The timeline inspector identifies the exact activity. Review presents the implementer and reviewer separately. The task dialog previews each configured role. Use the bundled [Lobe Icons](https://github.com/lobehub/lobe-icons) marks for Claude and Codex, a terminal icon for custom adapters and the spectl logo for deterministic verification.

Set `roles.<name>.model` to a runtime model identifier or alias. The model is optional. Built-in agents receive `--model` only when explicitly configured. Command adapters receive the optional `model` value in their JSON input. The adapter decides how to apply it. Save the requested model per stage and role in `trace.models`, preserving the CLI status schema. A missing choice displays **Default model**. For older records with no model metadata display **Not recorded**. Do not infer a resolved model version from an alias or from today's configuration.

In Graph and Timeline, select a round and role to follow its execution. During the turn, show the runtime launcher and the full shell commands reported by Codex or Claude Code. Pair each command with its output and status by call ID, even when parallel commands finish out of order. Render commands and their output as plain text. Keep the scroll position when the reader scrolls up.

For Bug Fixer, select **Implement** or **Verify** in Graph or Timeline, or open **Review**, to see **Round history**. Each round pairs the implementation summary with the verification result. Show the shard and integration checks separately and keep their original results after retries. List every failure sent to the next implementation round as plain text under the failed round. If no retry started, label the reasons **Failure details**. Older tasks use the summaries and findings recorded for each round.

When a turn finishes, replace the live transcript with the final answer rendered as Markdown. Use the validated summary or the reviewer's verification note. Keep failures and blockers separate. Expand **Response details** for citations, constraints, design contracts, assumptions, self-verification or review findings. Older tasks retain their original summaries.

For Claude Code design turns, the launcher includes the full `--json-schema` argument. The runner reads Claude's structured result when available and validates the plan against the full FlowPlan schema. Invalid JSON diagnostics include the line, column and a short excerpt around the error.

Custom commands show the interpreter and temporary script name. Script contents, environment variables and stdin are omitted. Custom commands can write progress to stderr and flush it as they work. Their stdout must still contain a single JSON reply.

Active trace entries can include `liveOutput` and `liveCommands` even when the revision is unchanged. Mask configured secrets before publishing. Keep up to 1 MiB per text stream. When the command preview exceeds 2 MiB, drop older calls as whole units and indicate the omission. A private temporary file lets the workbench follow CLI runs across processes. Remove the preview when the turn ends or an interrupted run is recovered. Keep it out of SQLite and `workflow status`.

### GitHub diff colors

Use the light `diffBlob` tokens from `@primer/primitives` 11.10.1. Color is paired with line numbers, plus and minus signs, and hunk headers. A changed line retains the addition or deletion color. The library marks individual words inside it.

| Element | Line | Line number | Changed word |
| --- | --- | --- | --- |
| Addition | `#dafbe1` | `#aceebb` | `#aceebb` |
| Deletion | `#ffebe9` | `#ffcecb` | `#ffcecb` |
| Hunk header | `#ddf4ff` | `#b6e3ff` | — |

Use `#1f2328` for code, `#59636e` for secondary text and `#f6f8fa` for file headers. Diff2Html 3.8.17 provides the unified view with word-level highlighting. DOMPurify 3.5.2 sanitizes the generated HTML. The binary serves the included notices at `/licenses.txt`.

## Shared storage and execution

Store `tasks.sqlite3` under `spectl/workflows/<repo-id>` in the user's state directory (`XDG_STATE_HOME`, otherwise `~/Library/Application Support` on macOS or `~/.local/state` on Linux). Reuse the canonical checkout identity used for temporary worktrees. Restrict directory and file permissions. Use bundled SQLite, WAL, full synchronization, a bounded busy timeout and versioned schema. Keep transactions short. Never hold a transaction across an agent turn or Git operation.

Each run has one owner and an increasing revision. Store the strict `WorkflowStatus` snapshot alongside the source, branch, host state, delivery state, candidate SHA and trace. The trace adds stage dependencies, shard titles, elapsed intervals and structured findings keyed by shard and round. Mask configured secrets before persistence. Keep prompts, process output, credentials and full diffs out of SQLite. Import valid legacy snapshots on first initialization without moving the originals. Historical rows cannot authorize delivery. `workflow status` remains an offline, read-only command with its existing JSON schema.

Start requests are deduplicated in SQLite. A running owner observes stop requests across processes. A conditional transition to finalization excludes accepted stops. Process locks distinguish interrupted tasks from another live CLI or server. An interrupted execution cannot silently become eligible for delivery.

## Local delivery

CLI runs preserve their current behavior. The default applies a patch and `--commit` fast-forwards. Web runs use the same sandbox, verification, protected paths and fresh reviews. Require a named branch and an unchanged launch baseline. After all configured gates pass retain the exact integration commit at `refs/spectl/candidates/<run-id>` before temporary worktrees are cleaned up. Unchanged trees, failures and cancellations have no merge action.

Read a UTF-8 diff capped at 1 MiB and 20,000 lines between the two stored commits with external diff and text conversion disabled. In **Changes**, the **Target branch** selector defaults to the task's branch and lists existing local branches. Exclude workflow sandbox refs and disable branches checked out in another worktree.

If the target points to the verified base, choose **Merge into branch → Confirm merge**. Under the repository delivery lock, recheck the task, candidate ref, ancestry, target tip and checkout state. Fast-forward the current branch only with a clean worktree. For an inactive branch, atomically update its ref from the verified base to the exact candidate without switching branches or touching local edits. Reject stale confirmations and never force, push or open a pull request. Persist the destination and result before deleting the matching candidate ref. Reopening history must never retry a Git write automatically.

If the target points to a different commit, **Changes → Rebase & Verify** replays the retained commits onto the selected branch tip in an isolated worktree. It reruns the original reproduction scripts and the regression tests added during `implement`, then runs the integration checks and configured profile from the target commit. Local edits stay out of verification. The original run and reviews remain available. A conflict, failed check or changed target leaves the previous candidate intact.

On success the same task shows the selected destination, new commit pair and diff. Review it and confirm the merge separately. The original confirmation cannot authorize a rebased candidate. The latest verified base, manifest digest and summary are recorded in `trace.rebase`.

## Local API and verification

The browser polls once per second while active and every three seconds when idle. It keeps the selected task in session storage. All endpoints are under `/api/v1`. GET `/workspace` returns repository and workflow metadata. GET `/runs` lists recent runs. POST `/runs` reserves a task. GET `/runs/{id}` returns one consistent snapshot. POST `/runs/{id}/cancellations` requests a stop. GET `/runs/{id}/changes` returns the reviewed commit pair and patch. POST `/runs/{id}/landings` confirms local delivery. Repeated commands must not launch another agent or apply a second merge.

| Operation | Fields |
| --- | --- |
| Launch | `Idempotency-Key` header and `{workflow, goal, branch, baseSha, workflowDigest}` |
| Recent history | Latest 100 runs ordered by start, each with a run ID and revision |
| Detail | `{source, branch, revision, hostState, delivery, candidateSha, status, trace}` |
| Changes | `{branch, baseSha, candidateSha, patch, clean, current, headSha, branches}`. Top-level `headSha` is null on a different branch. Each branch includes `{name, headSha, current, busy}`. |
| POST `/runs/{id}/rebases` | `{branch, baseSha, candidateSha, targetBranch, headSha}` with the selected branch's tip. |
| POST `/runs/{id}/landings` | `{branch, baseSha, candidateSha, targetBranch, targetCurrent}` with the selected branch's checkout state. |

`branch` identifies the task's recorded destination and `targetBranch` selects a local branch for this operation. Older clients that omit the selection can only deliver to the task's checked-out branch.

Test against temporary Git repositories with deterministic custom agents. Cover parallel execution, rejection followed by approval, cross-process status and stop, stale or dirty targets, restart and confirmed delivery. Verify the existing example contracts against the local mock and run the workspace regression suite.
