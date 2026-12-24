# Local workflow workbench

One local workbench serves multiple Git checkouts. It lets a developer follow parallel agents, understand why a shard needed another round, and review the exact Git commits before accepting them locally. Each checkout has its own configuration and task history, shared with the CLI through the [workflow engine](workflow-harness.md).

## Starting a session

Run `spectl workflow web` from any directory. The server binds to `127.0.0.1` on an ephemeral port unless `--port` is specified. Open the URL printed in the terminal. Keep the process running while it owns tasks. Closing a tab has no effect on execution. Use only trusted repositories and local agents. Configured checks and agents run with the user's privileges.

Built-in Codex and Claude Code agents run with **Full Access** in every stage, including research and review. Use an isolated runner because agents can act outside the worktree without asking for approval.

The browser takes the bearer token from the fragment, keeps it in local storage for that origin, then clears the fragment. Every API call requires the token. The address bar shows the open project and task as `?project=<id>&run=<run-id>`. Copy it to reopen the task in any tab of the same browser. It never contains the token and never starts an action. Links work while the server runs. To keep them working after a restart, use the same `--port` and open the new printed URL once. If the linked task or project no longer exists, the workbench says so instead of opening a different task. Enforce the exact Host and origin on writes, serve no cross-origin API, and disable caching. Embed all assets in the binary. No CDN, database service, hosted model API or JavaScript build step is required to run the workbench.

The [frontend](../../web) is an independent npm project. Vite bundles its ES modules, styles and third-party license notices into `web/dist`. Cargo embeds the checked-in files and the images from `assets/`. The CLI serves them with the Rust API without invoking Node.js or reading files from the target repository for the UI. See [frontend development](../../README.md#develop-the-workflow-workbench) for hot reload and rebuilding the bundle.

## Managing projects

Starting in a configured checkout selects it alongside saved projects. Starting in an unconfigured checkout offers its root for quick setup. With no projects, the workbench opens **Add project**.

**Browse folders** opens the system folder picker on the computer running spectl (macOS or Linux with Zenity). Canceling keeps the current selection. You can also navigate the folder list and breadcrumbs or type a path starting with `/` or `~/`. These options work without a desktop session.

You can browse and select ordinary folders. Only Git working trees can be added. Selecting a subdirectory previews the checkout root without writing files. Each linked worktree has its own identity. Adding the same checkout again opens it.

**Add project** loads existing workflows and history. Invalid workflow files show a diagnostic and stay untouched. Previewing a directory does not call an agent. For a missing file, **Initialize & add** uses the same read-only agent as `spectl workflow init` to choose verification commands, with stack defaults as a fallback. It preserves existing skills and leaves the generated files uncommitted. An empty Git repository needs its first commit before a task can run.

The registry at `~/.spectl/projects.yaml` stores checkout paths. The workbench remembers projects added through the UI and checkouts opened with a valid default workflow file. Custom `--workflows` and `--config` paths apply to the launch checkout for that session. Restoring projects never recreates deleted workflows. Missing checkouts appear as **Unavailable**. Select the project name and choose **Remove project** to forget the path. Files, tasks and running jobs stay intact.

## Interface

The workbench presents each task as a patch waiting for a decision. Use English labels on white (#fff), near-black ink, square corners and 1px rules, with no shadows, gradients or tinted cards. A selected row inverts to white on ink. Pair every status with a word or icon.

Keep color, type and weight to a few fixed choices:

- **Color** sits on status icons, finished steps in Graph and Timeline, and what needs a response. Green and red mark verdicts, ochre marks requested changes, and blue marks links and the primary action. Other text is ink `#15181c` or gray `#59636e`. Runtime logos keep their official colors.
- **Size** is 24px for the page title, 16px for section headings, 14px for body text and controls, and 12px for details and code.
- **Bold** is for headings and tasks awaiting sign-off.
- **Monospace** is for paths, hashes and code. Everything else, including times, uses the sans-serif face. Design for desktop windows from 700px wide. Phones are not supported.

The sidebar holds **New task**, **All tasks** and the task list, with **Runtimes** fixed at the bottom. **Awaiting sign-off** comes first and lists every candidate that can be merged. The remaining runs are grouped by project, newest first, with an active count and `aria-current="true"` on the open task. A task appears once. **All tasks** searches the combined history by title, project, workflow, status or run ID, filters it by outcome and lists the projects. **New task** defaults to the selected project. Switching the project reloads its workflows, branch and baseline.

**Runtimes** shows whether Claude, Codex and custom commands can run on this machine: **Not installed**, **Not logged in** or **Ready**. A ready runtime names its login: the subscription with its plan, such as **ChatGPT Plus** or **Claude Team**, or an API key. Each row also shows the CLI version and path. It reads the same status as `spectl workflow runtime list` when the page opens and on **Check again**. It is available before the first project is added.

Restore the task saved in the tab's session storage if it is still listed. Otherwise, open a task awaiting sign-off, then a running task, then the latest task, in that order of preference. Polling updates the list without switching an open task or resetting the sidebar's scroll position. Show the selected goal, workflow, branch, baseline, start date and time, and state above the task views.

Hover over a finished or interrupted task in the sidebar, or focus it with the keyboard, and choose **Delete task**. Confirm the project and goal before deleting the task from the shared Web and CLI history. Running tasks must stop first. Deletion is unavailable during merge, rebase verification or review submission. Deleting the open task returns to its project overview. Deleting another task keeps the current view.

Deletion removes the local run and its review snapshots. Project files, Git refs, linked tasks and reviews already posted to GitHub stay intact. A pending candidate remains at `refs/spectl/candidates/<run-id>`, but the workbench can no longer merge it from the deleted task.

Set `workflows.<name>.type` in `workflows.yaml` to choose the task views. **Feature** (`feature`) and **Bug Fixer** (`fixes`) show Changes, Review, Graph and Timeline. Use **Code Review** (`code-review`) for read-only reviews. It shows Review, Graph and Timeline. Open Review to inspect the branch or pull request diff.

For example, this workflow appears as **audit (Code Review)** and uses the existing `security` role.

```yaml
workflows:
  audit:
    type: code-review
    review:
      roles: [security]
```

The workbench saves the declared type in `trace.workflowKind` so later configuration edits leave historical views intact. The existing `status.workflowType` field holds the workflow name used for retries. When the type is absent, the recorded stages determine the views. A review without implementation hides Changes. A reproduction step enables Bug Fixer history for a single shard without design or review.

Display timestamps in the browser's local time zone using a 24-hour clock. In Graph and Timeline, append the role to the stage name when a stage has multiple roles, as in **Research · codebase** and **Research · contracts**.

A task opens where its next decision is made: **Changes** when a candidate awaits sign-off, **Review** when a read-only review has finished or changes were requested, and **Graph** otherwise.

Changes and Review start with the latest result of each implementer, the checks and each reviewer. Select a result to open its evidence.

- **Graph** draws the configured research and design steps, planned shard dependencies by wave and the final verification. Label nodes by stage and show the selected shard title in the inspector. Identify the active role, round and rework. Keep one inspector for the selected node or time segment.
- **Timeline** aligns real activity intervals on a shared clock axis. Label each row with its stage name and show the selected shard title in the inspector. Keep parallel agents on separate rows and distinguish attempts. Keep the selected shard and round when switching views. Do not synthesize times for imported tasks.
- **Review** shows the Git diff reviewed for the selected shard and round, including branch and GitHub PR reviews. Group comments directly below the matching old or new line. Put file comments below the file header. Each comment identifies the reviewer, severity and explanation. P0 through P2 block progress. P3 is advisory. For unmatched lines and older tasks, merge overlapping source excerpts or show the reported location when the source is unavailable. List the findings beside the results and jump to one in the diff on selection. Show each reviewer's decision and verification note once per round, below the diff. Prior findings remain accessible after rework.
- **Changes** shows the results, a diffstat that links to each file, an action bar and a file-by-file Git diff. The bar holds the target branch, **Ask agent**, the local merge and, for a project on GitHub, **Create pull request**. It stays in view while the diff scrolls. After a successful merge it names the branch, and after a push it links to the pull request. The merge dialog shows the full base and candidate identities. Both views use [Diff2Html](https://github.com/rtfpessoa/diff2html) for parsing, file headers, line numbers, matching and rendering. Sanitize its output with DOMPurify. Bundle both libraries locally. Scope the [GitHub Primer](https://github.com/primer/primitives) light diff palette to the diff in each view. Keep unchanged code white. Never infer a patch from agent summaries.

In **New task**, describe a goal or paste one GitHub Issue or PR URL. The workbench uses the signed-in GitHub CLI (`gh`) to preview the link. Links to PR files, commits and comment anchors refer to the whole PR or issue. Any surrounding text stays in **Instructions (optional)**. The preview shows the start of the description. Expand **Full description** to read the rest. If the lookup fails, choose **Retry** or remove the link to continue with just the text.

**New task** works even without a project. Pasting a link into **Task goal** automatically selects the matching **Project**, overriding any earlier selection in the dialog. Remove the link to restore the previous selection. **Run again** keeps the original project.

The workbench matches the GitHub `origin` of saved projects first, then checks the checkout containing the launch directory and its immediate subdirectories. HTTPS and SSH remotes work even when the local folder has a different name.

Once the GitHub preview succeeds, the workbench automatically clones a missing repository into `<launch directory>/<repo>`, adds the project and initializes missing workflows and role skills as needed. An unrelated folder or symlink at that path blocks cloning. Review the displayed checkout, workflow and target. Only **Start task** or **Start review** starts the workflow roles. Canceling leaves any checkout and project created during setup in place.

PRs suggest **Code Review**. Issues labeled `bug` suggest **Bug Fixer**, and `enhancement` suggests **Feature**. Suggestions use available workflows in `workflows.yaml` and respect manual selections. Other issues keep the project default. Check the target before starting. A PR review checks out the displayed commit in an isolated worktree. An implementation uses the local branch and treats the link as a reference. Expand **Workflow details** for roles and checks.

Before creating a task, the runner checks the GitHub title and PR commits again. For a PR review it also fetches both commits. If a read or fetch fails or the preview has changed, the dialog stays open and no task appears in history. Choose **Retry** to refresh the preview and confirm the target before starting.

The GitHub title becomes the task name in history and `status.goal`. The workbench saves optional instructions separately in `trace.githubInstructions`. **Run again** refreshes the preview and keeps the instructions and selected workflow. Agents receive the GitHub title and description in `context.github` as untrusted reference material. Their `context.goal` contains the user's instructions or a default for the selected workflow. Only use trusted sources on an isolated runner.

A task linked to an issue or PR shows its description and comments in a panel beside every task view. Use **Description and comments** below the task title to close or open it. The panel keeps its state when you switch views or tasks, and the browser remembers when you close it. In windows narrower than 1400px it starts closed and covers the right side of the page when opened. The task keeps the description its agents received in `trace.githubDetails`, with the author, state, labels or branches, and counts from the same read. Configured secrets are masked, and deleting the task deletes the copy. Opening the panel reads GitHub once more. If the description was edited after the task started, the panel says so and can show either version. Tasks from before descriptions were saved show the current version and say so.

The panel lists comments below the description, oldest first, and marks them as not sent to agents. PRs also include submitted reviews with their decision and inline comments with the file and line. Hidden comments and the reader's own unsubmitted review stay out. Each date links to the comment on GitHub, and long comments start collapsed. The workbench reads the latest 50 comments and 50 reviews with up to 50 inline comments each, and links to GitHub when there are more. It reads them each time the panel opens a task and does not save them, so starting a task never waits for them. A failed read leaves the description in place and offers **Retry**.

Descriptions and comments are untrusted. Render their Markdown and HTML with a fixed list of tags. Show images as links so that opening a task never loads remote content. Drop links that do not start with `http://` or `https://`.

Use **Check directory** to preview a missing workflow file before initializing it again. Stop and merge each require confirmation. In narrow windows stack the trailers, file list and review notes and keep wide graphs and code independently scrollable.

Before starting workflow roles, the CLI and Web runner compare the in-repository workflow file with the copy in the isolated worktree. If the base commit has no workflow file, use the local one, or the offline stack defaults when there is no local `workflows.yaml` either. In both cases require the path to remain absent in all isolated worktrees. If the base commit has a workflow file and the local copy differs or was deleted, report the file, base commit and how to resolve the mismatch. If a check fails during execution, show the failed shard and the reason in Graph, Timeline and Review.

### Node status and runtime

| State | Surface | Text and icon |
| --- | --- | --- |
| Passed or complete | Light green `#daf1e0` | Green `#1a7f37` check |
| Code Review changes requested | Light ochre `#fdf1d3` | **Needs fixes** with an ochre `#855200` comment icon |
| Failed or rejected | Light red `#ffebe9` | Red `#cf222e` cross |
| Waiting, canceled or stopped | White with a dashed outline in Graph, light gray in Timeline | Muted label |
| Running or reworking | White with an ink outline | Activity or retry icon |

When a read-only reviewer requests changes or reports a P0–P2 finding, the workbench shows **Awaiting fixes and re-review** above the views and **Needs fixes** in task lists. After fixing the code, choose **Review again** to start a fresh review. An approved review with only P3 suggestions still passes. Failed checks and agent errors keep the red cross. The CLI retains its `FAST_FAIL` result and exit code 1 for blocking reviews.

Graph nodes and timeline segments keep their status colors when selected. An outline indicates selection. Timeline segments too short for a tint use the solid status color. A passed retry shows a green check on the current node while earlier rejected rounds remain red.

Graph connections follow the destination node's status. Passed connections are green, requests for changes are ochre, failures are red and others are gray. On shared segments, failures take priority over requests for changes, which take priority over passes. Connections to End use the preceding node's status. The Timeline axis shows timestamps without vertical ticks or gridlines.

Each agent has a runtime logo and a model label. The graph shows the active role during execution and the assigned role when work finishes. The timeline inspector identifies the exact activity. Review presents the implementer and reviewer separately. The task dialog previews each configured role. Use the bundled [Lobe Icons](https://github.com/lobehub/lobe-icons) marks for Claude and Codex, a terminal icon for custom adapters and the spectl logo for deterministic verification.

Set `roles.<name>.model` to a runtime model identifier or alias. The model is optional. Built-in agents receive `--model` only when explicitly configured. Command adapters receive the optional `model` value in their JSON input. The adapter decides how to apply it. Save the requested model per stage and role in `trace.models`, preserving the CLI status schema. A missing choice displays **Default model**. For older records with no model metadata display **Not recorded**. Do not infer a resolved model version from an alias or from today's configuration.

Select a round and role in Graph or Timeline to follow its progress. Graph, Timeline, Review and Round history show only the latest reported command that is still running in the selected activity or round. Pair each command with its output by call ID. When a parallel command finishes, show the latest one still running. Remove the preview when none remain, including after failure or cancellation.

Graph, Timeline, Review and Round history use the bundled [PrismJS](https://prismjs.com/) library with the diff's syntax colors. Use the language specified on Markdown code fences and Bash for shell commands and scripts, including a command that Codex wraps in `zsh -lc`. Highlight a result as JSON or a Git diff when it is one, as the file's language when a command such as `cat` or `sed -n` prints a file, and as a log otherwise. Highlight visible text in chunks and sanitize the generated markup with DOMPurify. Preserve the literal text, including whitespace and HTML-like output. Unsupported languages and oversized single lines stay readable as plain text.

Show live stdout and stderr in one scrollable block. Follow the latest output until the reader scrolls up. Start following again for a new command. Use the runtime's combined output when available. For cumulative updates, append new text in arrival order. Show **Stream order unavailable** when both streams change in the same event without a combined transcript. A runtime that reports results only on completion cannot provide live output.

For Bug Fixer, select **Implement** or **Verify** in Graph or Timeline, or open **Review**, to see **Round history**. Each round pairs the implementation summary with the verification result. Show the shard and integration checks separately and keep their original results after retries. List every failure sent to the next implementation round under the failed round. If no retry started, label the reasons **Failure details**. Older tasks use the summaries and findings recorded for each round.

Select **Reproduce** to read the observations. Each verification records its own replay result and each regression test's outcomes before and after the fix. Expand a test name to see its file. Show integration results separately. An expected failure on the original code confirms the test caught the bug. Distinguish an unexpected pass, an inconclusive run, an execution error and a skipped check. Older runs without individual results show only the available evidence.

Above the task views, show the failed step, round, replay phase and exit code when available. Prefer a specific error or source location over the last line of output. Expand **Diagnostic details** for the original code and message. When the round limit is reached, summarize the final blockers. In round history, list unmatched regression tests for the same file together with one copy of the staging instructions.

Keep script invocations, exit codes, stdout, stderr and interleaved output in the task trace. Record each invocation once, including multiline scripts. Mask configured secrets, retain up to the last 1 MiB per stream and mark truncation. Skipped commands have no output record. Completed views omit commands, scripts and raw output, except for a failed step. Below the reason, show the name and exit code of each failed check or agent process with the last 20 lines of its output. Expand **Full output** for the rest.

During reproduction, verification and custom adapter execution, interleave stdout and stderr in pipe read order, including partial lines. Separate pipes may coalesce writes before the runner can read them. Graph, Timeline and Review refresh the active activity's `liveChecks` even when the task revision is unchanged.

When a turn finishes, replace the live transcript with a short Markdown summary. Reproduction, research, design and implementation agents lead with one to three bullets about their observations, findings, decisions or changes. Each reviewer starts the verification note with **I have checked:** and lists the checks they performed. Verification shows the recorded check results. Keep failures and blockers visible separately.

Graph, Timeline, Review and Round history show the opening text and up to three list items for agent replies. Expand **Response details** for the rest of the answer, citations, constraints, design contracts, assumptions, self-verification or review decisions. Older tasks and custom agents keep their original wording. Long paragraphs show a four-line preview.

Graph and Timeline show each reviewer's original findings, including P3 suggestions. Expand a row to read its explanation. Review shows each issue once alongside the diff and keeps each reviewer's decision and verification note below it.

Within a shard and round, Review groups similar titles and explanations on the same side of a file. Line comments can be up to three lines apart. File comments only match other file comments. Each group shows all reporting roles, the highest severity and the report with the longest combined explanation and suggested fix.

**Verify** lists every executed check by its configured ID with its individual result. A script that runs multiple commands has one result. Each Spec scenario shows its ID and recorded status, including XFAIL, XPASS, errors and skipped scenarios. Keep shard and integration results separate. Use the saved summary when older tasks have no individual results.

For Claude Code design turns, the launcher includes the full `--json-schema` argument. The runner reads Claude's structured result when available and validates the plan against the full FlowPlan schema. Invalid JSON diagnostics include the line, column and a short excerpt around the error.

Custom commands show the interpreter and temporary script name. Script contents, environment variables and stdin are omitted. Custom commands can write progress to stderr and flush it as they work. Their stdout must still contain a single JSON reply. Research, design, implementation and review record these two streams for each adapter invocation.

Active trace entries can include `liveOutput` and `liveCommands` even when the revision is unchanged. Mask configured secrets before publishing. Keep up to 1 MiB per text stream. When the command preview exceeds 2 MiB, omit older calls as whole units from the preview and indicate the omission. Keep them in the completed activity's `response.commands`. A private temporary file lets the workbench follow CLI runs across processes. Remove the preview when the turn ends or an interrupted run is recovered. Keep transient commentary and raw agent protocol events out of SQLite and `workflow status`.

### Publishing a GitHub review

Open **Review** on a completed GitHub PR review and choose **Comment**. Unposted P0, P1 and P2 findings start checked. P3 findings start unchecked. Adjust the selection in the dialog or use **Include in GitHub review** in the diff. Selections survive switching views within the task. Check the previews and the count on **Post review** before submitting. Comments attached to diff lines go inline. File comments and findings outside the diff go in the summary. To send just a message, uncheck all findings, enter a summary and choose **Post summary only**.

Review marks each finding in the diff with its priority, P0 to P3. The **Comment** preview shows what will be posted, so it uses the same labels as the GitHub comments (🔴 P0 · 🚨 Critical issue, 🟠 P1 and 🟡 P2 · ⚠️ Potential issue, 🔵 P3 · 💡 Suggestion). A bold title and explanation follow the label. When the reviewer supplies `suggestedFix`, expand **🛠️ Suggested fix** to read it. The section starts collapsed. Findings without a separate fix keep their full explanation visible.

Choose **Approve** to approve the reviewed commit with an optional message. The confirmation lists blocking findings and reviewer objections. You can still confirm approval. Approval leaves the local verdict intact and sends no selected findings.

The workbench uses the signed-in GitHub CLI account. It checks that the PR is open and that both commit IDs still match before [submitting the review](https://docs.github.com/en/rest/pulls/reviews#create-a-review-for-a-pull-request). A changed base or head requires a fresh review. Each confirmed submission records the GitHub review ID, action and posted finding indices under `trace.pullRequest.reviews`. Each group can be submitted once per task. A previous submission of any member marks the whole group as posted. Follow the links to see published reviews. Local branch reviews and older tasks without saved PR identities have no publishing actions.

### GitHub diff colors

Use the light `diffBlob` tokens from `@primer/primitives` 11.10.1. Color is paired with line numbers, plus and minus signs, and hunk headers. A changed line retains the addition or deletion color. The library marks individual words inside it.

| Element | Line | Line number | Changed word |
| --- | --- | --- | --- |
| Addition | `#dafbe1` | `#aceebb` | `#aceebb` |
| Deletion | `#ffebe9` | `#ffcecb` | `#ffcecb` |
| Hunk header | `#ddf4ff` | `#b6e3ff` | — |

Use `#1f2328` for plain code, `#59636e` for secondary text and `#f6f8fa` for file headers. Diff2Html 3.8.17 provides the unified view with word-level highlighting. DOMPurify 3.5.2 sanitizes the generated HTML. In Review and Changes, `Diff2HtmlUI.highlightCode()` highlights supported languages with Highlight.js in the Primer light syntax colors while preserving line and word backgrounds. Unrecognized file types retain the same diff markers in plain text. The binary serves the included notices at `/licenses.txt`.

## Shared storage and execution

spectl keeps everything it stores outside a repository in `~/.spectl`, which only the user can read:

| Path | Contents |
| --- | --- |
| `projects.yaml` | Saved projects |
| `workflows/<repo-id>` | Task history (`tasks.sqlite3`), reviewed diffs and locks |
| `worktrees/<repo-id>` | Temporary worktrees of running tasks |

Earlier releases used the system's state, cache and config directories, or the matching `XDG_*` variables. The first `workflow web`, `run` or `status` moves that data into `~/.spectl`. It stops without moving anything while an earlier release is still working on a task, and never replaces what is already in `~/.spectl`. Restart any workbench that was open before the move, because it still looks in the old location.

Reuse the canonical checkout identity used for temporary worktrees. Restrict directory and file permissions. Use bundled SQLite, WAL, full synchronization, a bounded busy timeout and versioned schema. Keep transactions short. Never hold a transaction across an agent turn or Git operation.

Each run has one owner and an increasing revision. Store the strict `WorkflowStatus` snapshot alongside the source, branch, host state, delivery state, candidate SHA and trace. The trace adds stage dependencies, shard titles, elapsed intervals and structured findings keyed by shard and round. Mask configured secrets before persistence. Keep prompts, raw agent protocol events, credentials and full diffs out of SQLite. Import valid legacy snapshots on first initialization without moving the originals. Historical rows cannot authorize delivery. `workflow status` remains an offline, read-only command with its existing JSON schema.

Before reviewers start, save one private, secret-masked patch per shard and round beside the task database. This preserves the original review after worktree cleanup, retries and rebases. Skip empty patches and patches larger than 1 MiB or 20,000 lines. The workbench loads a patch only when the corresponding review is open. Review patches cannot authorize delivery.

Start requests are deduplicated in SQLite. A running owner observes stop requests across processes. A conditional transition to finalization excludes accepted stops. Process locks distinguish interrupted tasks from another live CLI or server. An interrupted execution cannot silently become eligible for delivery.

## Asking the agent for changes

Open **Changes** on a task that is ready to merge. Choose **Ask agent** to write a message below the action bar while the diff stays in view. Hover over a line and choose the comment icon to add a note, including on deleted lines. **Send to agent** sends the message and every line comment. Drafts stay in the current tab while you switch views and versions.

Each request adds a version to the same task. The task keeps its URL and its row in the list, which shows the state of the newest version, or of the merged one. The reader stays on the version being read. The action bar follows the new one, with **View progress** and **Stop**, and offers **View version N** when it is ready. If it fails, is stopped or makes no changes, the earlier version can still be merged. **Ask again** brings the same message and comments back for editing. A task runs one version at a time.

The row above the views switches between versions. Each later version shows its request, and **Compare with previous version** shows only the latest adjustment until a rebase. **Changes** shows everything that would merge, including earlier work. Each candidate requires separate confirmation, and asking for changes leaves your checkout as it is.

A new version runs in an isolated worktree at the exact candidate commit with fresh agent processes. Agents receive the new request in `context.goal`. `context.followUp` has the original goal, the commit pair, the inline comments and `history`, which lists the request and summary of each earlier version, oldest first. The workflow runs its configured checks and reviews again. Bug Fixer replays the original reproduction script and regression tests during integration because the starting candidate already contains the fix.

Earlier releases started a separate linked task for each request. Opening the task history joins those to the task they continued.

## Local delivery

CLI runs preserve their current behavior. The default applies a patch and `--commit` fast-forwards. Web runs use the same sandbox, verification, protected paths and fresh reviews. Require a named branch and an unchanged launch baseline. After all configured gates pass retain the exact integration commit at `refs/spectl/candidates/<run-id>` before temporary worktrees are cleaned up. Unchanged trees, failures and cancellations have no merge action.

Read a UTF-8 diff capped at 1 MiB and 20,000 lines between the two stored commits with external diff and text conversion disabled. In **Changes**, the **Target branch** selector defaults to the task's branch and lists existing local branches. Exclude workflow sandbox refs and disable branches checked out in another worktree.

If the target points to the verified base, choose **Merge into branch** (**Merge locally** for a project on GitHub) and then **Confirm merge**. Under the repository delivery lock, recheck the task, candidate ref, ancestry, target tip and checkout state. Fast-forward the current branch only with a clean worktree. For an inactive branch, atomically update its ref from the verified base to the exact candidate without switching branches or touching local edits. Reject stale confirmations. A local merge never forces or pushes. Persist the destination and result before deleting the matching candidate ref. Reopening history must never retry a Git write automatically.

If the target points to a different commit, **Changes → Rebase & Verify** replays the retained commits onto the selected branch tip in an isolated worktree. It reruns the original reproduction scripts and the regression tests added during `implement`, then runs the integration checks and configured profile from the target commit. Local edits stay out of verification. The original run and reviews remain available. A conflict, failed check or changed target leaves the previous candidate intact.

On success the same task shows the selected destination, new commit pair and diff. Review it and confirm the merge separately. The original confirmation cannot authorize a rebased candidate. The latest verified base, manifest digest and summary are recorded in `trace.rebase`.

## Pushing to GitHub

When `origin` is a GitHub repository, the primary action in **Changes** is **Create pull request**, and the local merge stays beside it as **Merge locally**. The dialog shows the repository, the base branch and the signed-in `gh` account. Edit the branch name, title and description, or open it as a draft. If the pull request would include local commits that GitHub does not have yet, the dialog lists them. Nothing is pushed before **Push and create**.

The base is the task's branch, or the default branch when GitHub does not have that one. A version is pushed as one commit with the user's Git identity on top of the verified base. Its tree is identical to the candidate, so what was checked is what is pushed. Choosing a branch that already exists on GitHub is refused, unless an earlier attempt pushed this same version and only the response was lost.

The task then links to the pull request. Local merging and rebasing are no longer offered while it is open. After another request to the agent, **Update pull request** adds the new version as one more commit. Pushes are never forced. If someone else changed the branch, nothing is pushed. If the pull request was closed, the task can open another one or merge locally.

## Local API and verification

The browser polls once per second while active and every three seconds when idle. Each poll updates only the elements that changed, so a text selection, a pressed button and keyboard focus survive it. When a poll fails, a banner stays visible with the time of the last update and the spinners pause until the next successful poll. Errors from an action stay until the reader dismisses them or starts another action. It keeps the selected project and task in session storage. Unsent inline comments and the contents of the task dialog stay in memory until they are sent or the page reloads. Under `/api/v1`, GET `/projects` lists project metadata and recent task summaries. POST `/projects/pick-folder` takes a starting `{path}` and returns the chosen path or `{path: null}` on cancellation. POST `/projects/preview` accepts `{path}` and returns the browsing location, immediate subdirectories in `folders` and setup status for a selected checkout. POST `/projects` accepts the previewed root as `{path, initialize}`. Only `initialize: true` allows creating a missing file. POST `/projects/{pid}/remove` forgets a project. GET `/runtimes` returns the same list as `spectl workflow runtime list --format json`.

POST `/projects/github-preview` takes `{url}` and adds `checkout: {path, id, existing, needsClone, needsInit}` to the GitHub preview. Pass `{url, path, initialize}` to POST `/projects` to recheck the destination and clone if necessary. Use the returned project ID to load the workspace and launch the task.

The operations below are relative to `/api/v1/projects/{pid}`. The original unscoped routes address the launch checkout only. GET `/workspace` returns repository and workflow metadata, with `githubRepo` when `origin` is on GitHub. GET `/runs` lists recent tasks. POST `/runs` reserves a task or a new version. A task has the run ID of its first version, and `/runs/{id}` accepts the ID of any version. GET `/runs/{id}` returns one consistent snapshot. POST `/runs/{id}/cancellations` requests a stop. GET `/runs/{id}/changes` returns the reviewed commit pair and patch. POST `/runs/{id}/landings` confirms local delivery. Repeated commands must not launch another agent or apply a second merge.

| Operation | Fields |
| --- | --- |
| POST `/github-preview` | Send `{url}`. Returns `source`, `state`, `author`, `body` and issue labels and comment count or PR branches and change counts. This project route masks configured secrets in `body`. The source includes `type` (`github-issue` or `github-pr`), canonical URL, title and, for PRs, `baseRefOid` and `headRefOid`. |
| Launch | `Idempotency-Key` header and `{workflow, goal, branch, baseSha, workflowDigest, source?, followUp?}`. Pass the preview's `source` unchanged for a GitHub reference. An empty `goal` requires a source or inline feedback. |
| New version | Use the same workflow and the branch and base from Changes. Supply `followUp: {runId, candidateSha, comments}` without a GitHub source. Each comment has `{path, side, line, body}` with a one-based diff line on the original (`LEFT`) or candidate (`RIGHT`) side. The new run joins the same task and records the comments and `history` in `trace.followUp`. The server refuses it while another version is running. |
| GET `/runs/{id}/github-comments` | `{comments, truncated}` for the linked issue or PR. Each comment has `author`, `body`, `createdAt` and `url`, with `state` for a review and `path` and `line` for an inline comment. Configured secrets in `body` are masked. |
| GET `/runs/{id}/follow-up-diff` | Returns `{patch}` comparing the starting candidate with this version's candidate before rebase. |
| Recent history | Latest 100 tasks ordered by the start of the version shown, which is the merged one or else the newest. Each has the task's `runId`, goal and `revision`, the state and number (`version`) of that version, and `pending` when a version awaits a decision. `openedPullRequest` appears after a push. Tasks linked to GitHub include `githubSource`, also available in `trace.githubSource` on the detail endpoint. The description is only in the detail, under `trace.githubDetails`. |
| Detail | `{source, branch, revision, hostState, delivery, candidateSha, status, trace, taskId, taskRevision, versions}`. `versions` lists the state of each version, oldest first, with the first diagnostic of a failed one in `failure`. The GitHub link and the opened pull request in `trace` are those of the task. |
| POST `/runs/{id}/delete` | Send the task's ID and the `{revision}` from the selected row to delete every version. The server rejects stale or active tasks and retains the launch request keys to prevent duplicate execution after deletion. |
| GET `/runs/{id}/pull-request` | `{repo, account, state?}`. `state` is that of the pull request this task opened. Without one, or when it is `CLOSED`, the result adds `base` and `unpushed`, a list of `{sha, subject}`. |
| POST `/runs/{id}/pull-request` | `{candidateSha, title, body, open?: {branch, base, draft}}` pushes this version and returns `{url}`. Leave out `open` to update the open pull request, where `title` and `body` are the commit message. |
| GET `/runs/{id}/review-diffs/{shard}/{round}` | `{patch}` with the reviewed diff or `null` when unavailable. |
| POST `/runs/{id}/github-reviews` | `{revision, headRefOid, event, body, findings}` returns `{reviewId}`. Use `COMMENT` with selected `{index, inline?: {path, side}}` findings or `APPROVE` with an empty list. |
| Changes | `{branch, baseSha, candidateSha, patch, clean, current, headSha, branches}`. Top-level `headSha` is null on a different branch. Each branch includes `{name, headSha, current, busy}`. |
| POST `/runs/{id}/rebases` | `{branch, baseSha, candidateSha, targetBranch, headSha}` with the selected branch's tip. |
| POST `/runs/{id}/landings` | `{branch, baseSha, candidateSha, targetBranch, targetCurrent}` with the selected branch's checkout state. |

`branch` identifies the task's recorded destination and `targetBranch` selects a local branch for this operation. Older clients that omit the selection can only deliver to the task's checked-out branch.

Test against temporary Git repositories with deterministic custom agents. Cover parallel execution, rejection followed by approval, cross-process status and stop, stale or dirty targets, restart and confirmed delivery. Verify the existing example contracts against the local mock and run the workspace regression suite.
