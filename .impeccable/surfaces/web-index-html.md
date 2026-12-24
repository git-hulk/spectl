---
version: 1
slug: "web-index-html"
primary_target: "web/index.html"
related_targets: []
---

# Workflow workbench

Mode: Operate. Scope: every page served by `spectl workflow web`: task views (Changes, Review, Graph, Timeline), All tasks, Runtimes, project home, Add project, New task and the confirmation dialogs.

Audience and job: a developer returns to a task an agent finished and decides whether to merge it, open a pull request, send it back, or post the review to GitHub. Following a running task and sorting several tasks come second.

Constraints: English interface copy. Light theme only. Desktop windows from 700px wide; the user dropped phones from scope. GitHub Primer light palette inside diffs. All four views, the API and every existing function stay. Assets ship inside the binary, so no web fonts and no new routes.

Memorable moment: the decision stays in view while the patch scrolls and names the branch when the merge succeeds.

Unresolved: the task list does not say whether a review was already posted to GitHub, so reviews never count as awaiting sign-off. It does not say whether an opened pull request was merged there either.

## Direction contract

THESIS: every task is a patch waiting for a decision, listed under the result of each check and reviewer. The user dropped the `Reviewed-by` and `Signed-off-by` lines because they did not help. Refuses the code-host page: status pills, cards in a grid, a merge box at the bottom.

OWN-WORLD: white ground, near-black ink #15181c, one action blue #1f5fbf, green #1a7f37 and red #cf222e for verdicts only, ochre for requested changes. The status icon carries the color and its text stays ink or grey. Square corners, 1px grey rules. Selection inverts to ink with white text. Helvetica for prose, monospace for paths, hashes and code. Four sizes (24, 16, 14, 12) and two weights; bold only for headings and tasks awaiting sign-off. The user asked for this simplification of color, type and bold. No shadows, tints behind cards or gradients.

STORY: the developer sees who built it, what tested it and who reviewed it, reads the patch, and merges it, opens a pull request or sends it back. Sending it back adds a version to the same task.

FIRST VIEWPORT: a 330px inbox of tasks on the left, those awaiting sign-off first. On the right the subject line at 24px, the view tabs, results at left with the diffstat at right, then an action bar with the target branch at its left end and the blue Create pull request button at its right end (Merge without a GitHub repository), then the diff from about 410px down.

FORM: patch e-mail, first on the grounded list, chosen by the user as the pick. seed:3cdf8547c127c717

FINISH: unreviewed and undocumented is unfinished; this build ends with the finish review, the verdict, DESIGN.md, and every shipping raster carrying its provenance
