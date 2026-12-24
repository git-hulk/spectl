---
name: spectl workbench
description: Flat, light workbench where each task is a patch waiting for a decision
colors:
  paper: "#ffffff"
  ink: "#15181c"
  muted: "#59636e"
  line: "#d9dde2"
  wire: "#8b949e"
  soft: "#f3f5f7"
  action: "#1f5fbf"
  action-hover: "#174a96"
  good: "#1a7f37"
  good-bg: "#daf1e0"
  bad: "#cf222e"
  bad-bg: "#ffebe9"
  changes: "#855200"
  changes-bg: "#fdf1d3"
  selected-muted: "#c6cdd5"
  selected-soft: "#2b3138"
  selected-good: "#7ee29a"
  selected-bad: "#ffa39d"
  selected-changes: "#f4c75c"
  selected-focus: "#9cc2ff"
  diff-text: "#1f2328"
  diff-border: "#d1d9e0"
  diff-header: "#f6f8fa"
  diff-add: "#dafbe1"
  diff-add-strong: "#aceebb"
  diff-delete: "#ffebe9"
  diff-delete-strong: "#ffcecb"
  diff-hunk: "#ddf4ff"
  diff-hunk-number: "#b6e3ff"
  syntax-keyword: "#cf222e"
  syntax-title: "#6639ba"
  syntax-constant: "#0550ae"
  syntax-string: "#0a3069"
  syntax-builtin: "#953800"
  syntax-comment: "#59636e"
typography:
  headline:
    fontFamily: '"Helvetica Neue", Helvetica, Arial, sans-serif'
    fontSize: "24px"
    fontWeight: 700
    lineHeight: 1.25
    letterSpacing: "-0.01em"
  title:
    fontFamily: '"Helvetica Neue", Helvetica, Arial, sans-serif'
    fontSize: "16px"
    fontWeight: 700
    lineHeight: 1.4
  title-small:
    fontFamily: '"Helvetica Neue", Helvetica, Arial, sans-serif'
    fontSize: "14px"
    fontWeight: 700
    lineHeight: 1.4
  body:
    fontFamily: '"Helvetica Neue", Helvetica, Arial, sans-serif'
    fontSize: "14px"
    fontWeight: 400
    lineHeight: 1.5
  label:
    fontFamily: '"Helvetica Neue", Helvetica, Arial, sans-serif'
    fontSize: "12px"
    fontWeight: 400
    lineHeight: 1.5
  code:
    fontFamily: 'ui-monospace, "SFMono-Regular", Menlo, Consolas, monospace'
    fontSize: "12px"
    fontWeight: 400
    lineHeight: 1.5
rounded:
  none: "0px"
spacing:
  control-gap: "10px"
  rail-inset: "18px"
  column-gap: "28px"
  section-gap: "34px"
  gutter: "36px"
components:
  button:
    backgroundColor: "{colors.paper}"
    textColor: "{colors.ink}"
    typography: "{typography.body}"
    rounded: "{rounded.none}"
    padding: "0 16px"
    height: "36px"
  button-hover:
    backgroundColor: "{colors.soft}"
  button-primary:
    backgroundColor: "{colors.action}"
    textColor: "{colors.paper}"
    typography: "{typography.body}"
    rounded: "{rounded.none}"
    padding: "0 16px"
    height: "36px"
  button-primary-hover:
    backgroundColor: "{colors.action-hover}"
  button-danger:
    backgroundColor: "{colors.bad}"
    textColor: "{colors.paper}"
    typography: "{typography.body}"
    rounded: "{rounded.none}"
    padding: "0 16px"
    height: "36px"
  tab:
    textColor: "{colors.muted}"
    typography: "{typography.body}"
    padding: "9px 0 10px"
  tab-selected:
    textColor: "{colors.ink}"
  inbox-row:
    backgroundColor: "{colors.paper}"
    textColor: "{colors.ink}"
    typography: "{typography.body}"
    padding: "8px 18px 9px"
  inbox-row-hover:
    backgroundColor: "{colors.soft}"
  inbox-row-selected:
    backgroundColor: "{colors.ink}"
    textColor: "{colors.paper}"
  result:
    textColor: "{colors.ink}"
    typography: "{typography.body}"
    height: "28px"
  action-bar:
    backgroundColor: "{colors.paper}"
    textColor: "{colors.ink}"
    typography: "{typography.body}"
    padding: "9px 0"
    height: "62px"
  severity-blocking:
    backgroundColor: "{colors.bad}"
    textColor: "{colors.paper}"
    typography: "{typography.code}"
    padding: "0 6px"
  severity-advisory:
    backgroundColor: "{colors.soft}"
    textColor: "{colors.ink}"
    typography: "{typography.code}"
    padding: "0 6px"
  graph-node:
    backgroundColor: "{colors.paper}"
    textColor: "{colors.ink}"
    rounded: "{rounded.none}"
    padding: "0 8px"
    height: "76px"
  graph-node-passed:
    backgroundColor: "{colors.good-bg}"
  graph-node-changes:
    backgroundColor: "{colors.changes-bg}"
  graph-node-failed:
    backgroundColor: "{colors.bad-bg}"
  timeline-bar:
    backgroundColor: "{colors.soft}"
    textColor: "{colors.ink}"
    typography: "{typography.label}"
    height: "26px"
  timeline-bar-passed:
    backgroundColor: "{colors.good-bg}"
  timeline-bar-changes:
    backgroundColor: "{colors.changes-bg}"
  timeline-bar-failed:
    backgroundColor: "{colors.bad-bg}"
  task-row:
    backgroundColor: "{colors.paper}"
    textColor: "{colors.ink}"
    typography: "{typography.body}"
    height: "46px"
  task-row-hover:
    backgroundColor: "{colors.soft}"
  field:
    backgroundColor: "{colors.paper}"
    textColor: "{colors.ink}"
    typography: "{typography.body}"
    rounded: "{rounded.none}"
    padding: "9px 12px"
  dialog:
    backgroundColor: "{colors.paper}"
    textColor: "{colors.ink}"
    rounded: "{rounded.none}"
    width: "min(580px, 94vw)"
---

# Design System: spectl workbench

## Overview

**Creative North Star: "The Unsigned Patch"**

Each task is a patch waiting for a decision. The page borrows from patch email: a subject line, the result of every implementer, check and reviewer, a diffstat, an action bar, then the diff. The task list is an inbox, with unsigned patches first.

The surface is plain on purpose. It is white, flat and light only, with near-black text, square corners and thin gray rules. Four type sizes and two weights cover every page. Color appears where a status, an action or a diff needs it, so the reader's eye goes to the decision that is waiting.

It is a dense desktop tool for one developer, with English copy. Windows from 700px wide are supported. Phones are out of scope.

**Key Characteristics:**
- White ground, ink text, square corners, no elevation
- Four sizes and two weights, with bold kept for headings and unsigned work
- Status color on icons and tints, while the text beside it stays ink or gray
- Monospace paths, hashes and code against a sans-serif interface
- An action bar that stays in view while the diff scrolls
- Selected list rows inverted to white on ink

## Colors

Ink on white with one blue for actions and three status hues. The frontmatter holds the palette. The tonal ramps in `.impeccable/design.json` are generated for the design panel and the interface uses none of them.

### Primary
- **Action Blue** (#1f5fbf): Links, the primary button, disclosure labels such as "Response details", focus rings, the text caret, checkboxes and the comment button in a diff. Selected text sits on a pale blue (`#cfe0f7`).
- **Action Blue Hover** (#174a96): The primary button under the pointer. Nothing else.

### Secondary
- **Passed Green** (#1a7f37): Icons for passed, approved, merged and ready to merge. Passed graph borders and wires. Added-line counts.
- **Passed Tint** (#daf1e0): Passed graph nodes and timeline bars, and the success note.
- **Failed Red** (#cf222e): Icons for failed and rejected, failed graph borders and wires, removed-line counts, form error text. Also a solid fill for danger buttons, the alert bar and P0 to P2 badges.
- **Failed Tint** (#ffebe9): Failed graph nodes and timeline bars, error notes and the feedback sent to the next round.
- **Changes Ochre** (#855200): The comment icon, graph border and wire for requested changes.
- **Changes Tint** (#fdf1d3): Graph nodes and timeline bars with requested changes, and the commented line in a source excerpt.

### Neutral
- **Paper** (#ffffff): Every page, row, dialog and field.
- **Ink** (#15181c): Text, the dialog border, the active tab underline and the fill of a selected row.
- **Muted Gray** (#59636e): Metadata, timestamps, inactive tabs and placeholders.
- **Rule Gray** (#d9dde2): 1px dividers between rows, sections and columns.
- **Wire Gray** (#8b949e): Borders of buttons, fields and graph nodes, and graph wires.
- **Soft Gray** (#f3f5f7): Hover, neutral notes, command output, inline code in agent text and P3 badges.

### Selected Row
A selected row redefines the tokens inside it, so its icons and gray text stay legible on ink.
- **Selected Muted** (#c6cdd5): Metadata.
- **Selected Soft** (#2b3138): The hover tools on a selected task.
- **Selected Good** (#7ee29a): Passed icons.
- **Selected Bad** (#ffa39d): Failed icons.
- **Selected Changes** (#f4c75c): Requested-changes icons.
- **Selected Focus** (#9cc2ff): The focus ring.

### Diff
GitHub Primer light colors from `@primer/primitives` 11.10.1, used inside diffs only.
- **Diff Text** (#1f2328): Plain code and file names.
- **Diff Border** (#d1d9e0): Rules above and below a file header.
- **Diff Header** (#f6f8fa): File header fill.
- **Diff Add** (#dafbe1): Added line.
- **Diff Add Strong** (#aceebb): Added line number and changed word.
- **Diff Delete** (#ffebe9): Deleted line.
- **Diff Delete Strong** (#ffcecb): Deleted line number and changed word.
- **Diff Hunk** (#ddf4ff): Hunk header.
- **Diff Hunk Number** (#b6e3ff): Line number cell of a hunk header.

### Syntax
One palette for diffs, code blocks, commands and their output. In logs, passed results are green, errors red and warnings use the builtin color. Inline code in agent text stays in ink.
- **Syntax Keyword** (#cf222e): Keywords and types. `#a40e26` on a changed word, for contrast.
- **Syntax Title** (#6639ba): Function and class names.
- **Syntax Constant** (#0550ae): Numbers, literals, attributes and properties.
- **Syntax String** (#0a3069): Strings and regular expressions.
- **Syntax Builtin** (#953800): Built-ins and symbols.
- **Syntax Comment** (#59636e): Comments. `#4b535d` on a changed word, for contrast.

### Named Rules
**The Icon Carries It Rule.** A status puts its color on the icon. The word beside it stays ink or gray. Outside code, the only colored words are links, line counts and form errors.

**The One Blue Button Rule.** A page view has at most one primary button, and it performs the waiting decision or leads to it. Other bordered buttons are white.

## Typography

**Body Font:** Helvetica Neue (with Helvetica, Arial, sans-serif)
**Mono Font:** ui-monospace (with SFMono-Regular, Menlo, Consolas, monospace)

**Character:** Plain system type for reading and monospace for anything that came from Git. Assets ship inside the binary, so there are no web fonts. Numerals are tabular everywhere.

### Hierarchy
- **Headline** (700, 24px, 1.25, -0.01em): The page title. One per page.
- **Title** (700, 16px, 1.4): Section, inspector and dialog headings.
- **Small title** (700, 14px, 1.4): Inbox groups, project names in the inbox, finding titles, failure headings, and the round, activity and feedback headings in Round history.
- **Body** (400, 14px, 1.5): Text, controls, table rows and statuses. Agent text uses a line height of 1.6 and stops at 75ch.
- **Label** (400, 12px, 1.5): Metadata under a title, model names, table facts, graph details and hints.
- **Code** (400, 12px, 1.5, mono): Paths, hashes, the target branch selector, the diffstat and severity badges. Diffs use a 20px line and command output uses 1.6.

The wordmark and the search field on All tasks use 16px at regular weight.

### Named Rules
**The Four Sizes Rule.** Use 24, 16, 14 or 12px. Nothing sits between them.

**The Unsigned Is Bold Rule.** Bold is for headings and tasks awaiting sign-off. A task title loses its bold once the task no longer waits for a decision. Agent-written Markdown keeps its own bold.

**The Git Is Mono Rule.** Monospace is for paths, hashes, code and command output. Times and model names are sans-serif.

## Layout

A sticky inbox rail on the left and one scrolling page on the right, split by a 1px rule. The rail is 23% of the window, between 264px and 330px. The page has a 36px gutter and stops at 1560px. The Add project form stops at 760px.

A task page reads top to bottom: title and actions, one line of metadata, view tabs, then the view. Changes and Review place results on the left and the diffstat or findings on the right behind a 1px rule, then the action bar, then the diff.

Rows are dense: 36px for rail links and folders, 40px for project names and single-track timeline rows, 46px for table rows. There is no spacing scale in the code. The recurring distances are the ones in the frontmatter.

Sticky parts stack in a fixed order: alerts, action bar (62px), then the current file header. Dialog footers stick to the bottom of the dialog. Wide graphs and code scroll inside their own box.

- **1400px and up:** results get a wider share beside the diffstat. The GitHub panel sits beside the page, and up to 1800px the page then uses the 1180px layout.
- **1180px and below:** 24px gutter. The diffstat drops below the results. Round history and review notes become one column.
- **940px and below:** 226px rail, 20px gutter. Timeline rows drop the model name and keep the runtime logo. Inbox rows drop the project or workflow, and the task table drops the workflow and source.
- **800px and below:** 196px rail, 18px gutter and no label on the branch selector. Results drop the model name too.
- **700px:** the minimum page width. Narrower windows scroll sideways.

## Elevation & Depth

Flat. There are no elevation shadows, gradients or blurs. Structure comes from 1px gray rules. A dialog is separated by its 1px ink border and a 45% ink backdrop.

Soft gray marks hover, notes and command output. It never sits behind a group of content as a card.

The underlines on tabs and the search field are drawn with a hard-edged shadow of 1px or 2px and no blur. They are rules, not depth.

### Named Rules
**The Rules Not Boxes Rule.** Separate content with a 1px line and space. Keep a full border for controls, graph nodes and dialogs.

## Shapes

Every corner is square (0px), including buttons, fields, badges, dialogs and graph nodes. Checkboxes and select arrows keep the browser's own shape and take the action blue.

Lines have fixed meanings. A solid 1px rule divides. A dashed gray border or wire is work that has not run or was stopped. A dashed red loop above a graph node is a rejected round.

Icons are one drawn set: 24-unit grid, 1.85 stroke, round caps and joins, no fill, in the current text color. They are 16px by default, 14px beside a status and 12px inside a graph node. The Claude, Codex and spectl runtime logos are 14px and keep their official colors.

## Components

### Buttons
Square, bordered and quiet until one is the decision.
- **Shape:** Square corners (0px), 36px high, 16px side padding, 1px border, regular weight.
- **Default:** White with a wire-gray border. Soft gray on hover.
- **Primary:** Action blue with white text. Darker blue on hover. Used for Create or Update pull request, View changes, Comment or Approve, and the button that submits a form or confirms a dialog.
- **Danger:** Red with white text, 12% darker on hover. Used only to confirm Stop, Delete and Remove inside a dialog.
- **Focus:** 2px blue outline with a 2px offset. Inside the rail the outline moves inward.
- **Disabled:** 50% opacity.
- **Text button:** Blue text, underlined on hover. Remove project turns red on hover.
- **Icon button:** 30px square, soft gray on hover, always with an accessible name. The delete icon turns red.

### Inbox Rail
The task list reads like a mailbox.
- **Order:** Brand and active count, New task, All tasks, Awaiting sign-off, then a collapsible group per project. Add project comes last. Runtimes stays at the bottom of the rail, below a gray rule, while the list scrolls.
- **Row:** A one-line title at 14px, then the status, workflow and time at 12px. Awaiting sign-off rows show the project instead of the workflow.
- **Unsigned:** The title is bold.
- **Hover:** Soft gray, with GitHub and delete tools at the top right. They also appear on keyboard focus.
- **Selected:** Ink fill with white text and the lighter status colors. The same inversion marks a selected filter, round, activity, shard and folder. In Round history a selected activity is underlined instead.

### Tabs
- **Style:** Text only, 28px apart, on a 1px gray rule.
- **State:** Gray by default. Ink with a gray underline on hover. Ink with a 2px ink underline when selected.
- **Versions:** A second row of the same tabs above the views, 24px apart and without the gray rule. It appears once a task has two versions. A running, failed or stopped version adds its status icon. **Compare with previous version** sits at the right end, and the request that led to the version is on the line below.

### GitHub Panel
The linked issue or PR, beside the task. It starts open from 1400px and stays closed once dismissed. **Description and comments** in the metadata line opens and closes it, next to a link to GitHub.
- **Shape:** White and full height at the right edge, between 320px and 440px wide, behind a 1px gray rule. It scrolls on its own. Below 1400px it covers the page and the rule turns ink.
- **Content:** A header like a dialog's, one gray line of facts, one line saying which version this is, then the description.
- **Edited on GitHub:** A soft gray note with a link that switches between the two versions.
- **Comments:** A 16px heading with "Not sent to agents" in small gray, then one entry per comment between gray rules: author, linked date and review decision, the file and line in monospace, then the text. Long comments stop after eight lines with a link to expand.

### Results
What every implementer, check and reviewer concluded.
- **Row:** The role or check name in ink with its runtime logo and model, then the result. Rows are 28px high and follow the order of the workflow.
- **Result:** A colored icon and an underlined word that opens the evidence. The underline thickens on hover. A 12px gray note adds counts such as "1 suggestion".
- **Beside it:** The diffstat in Changes, with counts and plus and minus marks per file. The findings list in Review.

### Action Bar
Where the reader decides.
- **Style:** White, at least 62px high, between two 1px gray rules. It sticks to the top while the diff scrolls.
- **Left:** The target branch in Changes. After a decision, a green check with "Merged into local main", the linked pull request and its state, or "Approved on GitHub". While another version runs or after it ends, one sentence about it. Without changes to merge, a short message that says why.
- **Right:** In Changes, Ask agent, Merge locally and the blue Create pull request. Without a GitHub repository the merge button is blue. Once a pull request is open, Ask agent, and the blue Update pull request when a newer version is not pushed. In Review of a finished GitHub PR, Approve and Comment. Comment is blue when changes were requested, otherwise Approve is.
- **Nothing to decide:** Review leaves the bar out.
- **Composer:** Ask agent opens a message field below the bar, 184px high and fixed with it so the diff stays readable. Cancel and the blue Send to agent replace the actions in the bar. A gray line counts the line comments that go along, and turns into a red message when there is nothing to send.

### Status
- **Style:** A 14px icon, a 6px gap and a word. Green, red and ochre go on the icon only. Running, waiting, stopped and completed icons take the text color.
- **Icons:** A circled check for a final pass, a plain check for one step, a circled cross for failed, a comment for requested changes, a pen for ready to merge, a clock for waiting, a square for stopped and an open ring for running. Graph and Timeline add a shield for a review in progress and circling arrows for rework.
- **Running:** The ring turns once a second. It stops with reduced motion, and pauses when the server is unreachable.

### Severity Badge
- **Blocking:** P0, P1 and P2 are white 12px monospace on solid red.
- **Advisory:** P3 is ink on soft gray.
- **Label:** The review thread adds the word Blocking or Advisory beside the badge.

### Graph Node
- **Style:** White, 76px high, up to 230px wide, with a 1px wire-gray border. It shows the stage, the role if there are several, the runtime and a status with its round.
- **State:** Passed steps, requested changes and failures take the green, ochre or red border and tint. Running is white with an ink border. Waiting and stopped are gray with a dashed border.
- **Hover:** A 1px ink outline. The status color stays.
- **Selected:** A 2px ink outline. The status color stays.
- **Focus:** A 3px blue outline with a 3px offset.
- **Wires:** 1.5px and colored by the node they lead to: green, ochre or red for a result, otherwise gray. A wire to End takes the color of the node before it. The wire to the selected node is 2.5px.

### Timeline Bar
- **Row:** Stage and runtime, a 12px status, then bars on a shared clock axis with no gridlines. The selected row has a soft gray fill.
- **Style:** 26px high, with an icon and a 12px label. The label shortens below 154px and disappears below 94px.
- **State:** Green, ochre or red tint for a result. White with an ink border while running. Soft gray when stopped.
- **Sliver:** Below 20px the bar drops its icon and uses the solid status color. The tooltip and the accessible name still give the result.
- **Selected:** A 2px ink outline.

### Runtime List
Used on Runtimes.
- **Row:** The runtime logo and name at 14px, a status and the login, between gray rules. A 12px gray line below adds the reason, the version and the path of the CLI.
- **Status:** A green circled check for Ready, a red circled cross for Not logged in and an ink crossed circle for Not installed.

### Task Table
Used on All tasks and the project page.
- **Row:** 46px high with a gray rule above. Status, title, then project, workflow, source and time in 12px gray. GitHub and delete icons end the row.
- **Unsigned:** The title is bold.
- **Hover:** Soft gray on the row and an underline on the title.
- **Filters:** Text buttons with a gray count above the table. The selected filter is inverted.
- **Empty:** One gray sentence.

### Diffs and Threads
- **File:** A 36px header that sticks below the action bar, then a unified diff in 12px monospace on 20px lines.
- **Thread:** White, between two gray rules, directly under the line it explains. It shows the reviewer, runtime, line and severity, then a bold title and the text.
- **Comment button:** A 20px blue square with a white comment icon in the gutter. It appears on line hover or focus when the patch can still go back to an agent.

### Notes and Alerts
- **Note:** A full-width soft gray block with 12px by 16px padding. Errors use the failed tint and success uses the passed tint, both with ink text.
- **Failure summary:** The failed tint above the task views. A red icon and a bold heading name the failure, gray text gives the round, check and exit code, and one line states the cause. **Diagnostic details** opens the original message on white.
- **Alert bar:** Solid red with white text. It sticks to the top of the window for a lost connection or a failed action.
- **Command output:** Soft gray, 12px monospace, scrolling in its own box. Inside a failed-tint block it turns white.
- **Empty state:** A 16px heading, one gray sentence and a button when there is somewhere to go.

### Forms
- **Field:** White with a 1px wire-gray border and 9px by 12px padding. The label sits above in regular weight.
- **Path field:** The same border around a folder icon and a 12px monospace path.
- **Search:** No box, only a line below, at 16px. The line turns blue on focus.
- **Focus:** A 2px blue outline on the border.
- **Error:** Red text next to the field, or a failed-tint message above the dialog's buttons.

### Dialogs
Used for starting a task and for confirming anything that changes a branch, deletes history or reaches GitHub.
- **Shape:** Up to 580px wide with a 1px ink border. A diff comparison goes up to 1100px.
- **Header:** A 16px title and a close icon above a gray rule.
- **Body:** 18px by 22px padding. Facts are a two-column list with gray terms, and hashes in monospace.
- **Footer:** Cancel, then the primary or danger button, aligned right. It stays in view when the body scrolls.

## Do's and Don'ts

### Do:
- **Do** pair every status with a word or an icon, and give an icon on its own an accessible name.
- **Do** keep status words in ink or gray and put the color on the icon or the tint behind it.
- **Do** invert selected rows in lists, and use an ink outline in Graph and Timeline so the status color stays visible.
- **Do** keep the action bar in view above the diff.
- **Do** use white, regular-weight text on the blue and red buttons.
- **Do** show runtime logos in their official colors.
- **Do** keep diffs in the Primer light colors, with line numbers and plus and minus signs.

### Don't:
- **Don't** add a fifth size or a third weight.
- **Don't** use bold for emphasis in labels, buttons or metadata.
- **Don't** round a corner or add an elevation shadow, a gradient or a card background.
- **Don't** add a second blue button to a view.
- **Don't** set prose, times or buttons in monospace.
- **Don't** use diff or syntax colors outside diffs and code.
- **Don't** add a dark theme or a phone layout. Both are out of scope.
