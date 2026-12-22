---
name: spectl-frontend
description: Implement or fix a user-facing flow, including its state, component boundaries, responsive layout and accessible interactions.
---

# Implement a user interaction

## Follow an existing flow

Start with the action the user takes and the visible result that confirms success. Trace a similar screen from navigation through event handling, state updates and data loading to rendering. Reuse its terminology, components, design tokens and error conventions.

Check whether an existing component already supports the interaction. Keep state local to its owner. Before adding a shared property or variant, identify the caller that needs it and the behavior it selects.

## Model the transitions

- Identify the source of truth for persisted data, pending edits and selection. Derive display values where possible. Decide what survives navigation, refresh and a failed submission.
- Distinguish initial loading, refresh, empty results and recoverable errors. Keep useful content visible during refresh and preserve edits on failure.
- Trace rapid or overlapping actions. If the user selects A, then B, and A finishes last, verify the screen still shows B. Check duplicate submissions, cancellation and late updates after leaving the screen.

## Preserve the interaction across layouts

Use native controls with accessible names. Check that keyboard users can reach and dismiss the interaction and that focus returns to a useful target. Test narrow layouts, long labels and zoomed text for clipped content or inaccessible actions.

## Verify the whole flow

Enter through the actual route or control and check the result after the relevant state transition. For persisted changes, reload or revisit the view. Exercise an error followed by recovery.

For a defect, reproduce the original interaction and protect the observable result with a focused regression test. Run the project's checks. When a browser is available, verify the rendered result, keyboard order and focus. Report any behavior checked only in isolation.
