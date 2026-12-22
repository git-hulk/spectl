---
name: spectl-frontend
description: Implement, refine or fix a user-facing screen or component. Use for visual hierarchy, responsive layout, accessible interaction and state changes across a complete user flow.
---

# Build the user flow

## Decide what the screen must do

Identify who arrives here, what they need to notice first and what confirms success. Inspect the current screen and a neighboring flow. Read the relevant product brief and design guidance when available. For a refinement, preserve the product's identity, terminology and behavior outside the requested change.

Choose the layout for the task on this screen.

- **Tools and dashboards** put the work first. Keep filters beside the data they affect, align comparable values and make selection and pending changes obvious.
- **Reading pages** use a clear heading structure, comfortable line length and navigation that helps readers resume.
- **Landing pages** connect a concrete benefit to evidence and a clear next action. Use approved copy and assets.
- **Galleries and showcases** let the work lead. Keep controls discoverable without obscuring the subject.

## Shape the hierarchy with real content

Reuse the project's components, tokens and icon family. For a new visual direction, choose type, color and density that suit the audience and setting. Let the content suggest the composition. A schedule benefits from a shared time axis where separate cards would hide overlaps.

Group related elements with spacing and alignment. Use type size and weight to distinguish primary content from supporting detail. Keep status colors consistent across themes. Use a modal only when the task needs uninterrupted focus.

At narrow widths, keep the main task reachable and move secondary details behind disclosure when necessary. Try long translated labels, zoomed text and realistic data. Check for clipped actions, lost context and controls that depend on hover.

## Implement the transitions

- Trace the entry point through events, state and data loading to rendering. Keep drafts and selection with their owner. Derive display values and extend shared components only for a concrete caller.
- Distinguish first load, refresh, no data and no matches. Offer the appropriate next action, such as creating the first item or clearing filters. Preserve useful content during refresh and edits after a failed save. Explain how to recover.
- Check repeated submission, cancellation and late responses. If the user selects A then B and A finishes last, B must remain selected with its own data.
- Use native controls with accessible names, visible focus and logical keyboard order. Restore focus after dismissal. Convey state beyond color and respect reduced motion.

## Verify the rendered result

For a fix, reproduce the original interaction and add a regression test for the visible outcome. Confirm it fails before the fix and passes afterward. Run the project's checks.

Walk the actual route at narrow, intermediate and wide sizes where supported. Inspect the render for hierarchy, contrast and wrapping. Exercise keyboard and touch where applicable, recover from an error and revisit saved changes. Fix observed defects and recheck. Report the states and sizes inspected. If you cannot render the UI, state what remains visually unverified.
