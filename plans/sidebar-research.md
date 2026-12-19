# Keel sidebar design study

[Open the interactive comparison](sidebar.html) · Rust/GPUI working tree based on `960829c` · Research and prototype only

## Recommendation

**Give the current conversation the strongest visual emphasis.** Keep New Chat, Team and a collapsible Tools group at the top. Put Projects, Spaces and Chats in one scrolling region. Keep Settings anchored below it. Use the sidebar edge to communicate a change in width. Inside the list, move only the content affected by a disclosure.

The supplied image is 580 × 1600 pixels. Assuming a 2× capture, the first chat title begins around y=373 and the first ungrouped chat around y=582 in a 290 × 800 window slice. In the prototype they begin around y=258 and y=463. This recovers roughly two to three chat rows in the example. The gain depends on open groups, zoom and the number of projects. Keel defaults to 248, with a 208–400 range. Keep that preference.

This is an expert review of a screenshot and source, with a browser interaction model. There is no usage telemetry, participant study or native frame recording here. Grouping tools is the main hypothesis. The timing mismatch and text contrast are independently reproducible.

## What the references suggest

| Source | Application to Keel |
|---|---|
| [Apple sidebar guidance](https://developer.apple.com/design/human-interface-guidelines/sidebars) | Disclosures control vertical demand. Preserve the fixed toggle and make groups independently collapsible. |
| [Linear Favorites](https://linear.app/docs/favorites) | A collection can appear once populated. Keel still needs an obvious first-project action because its empty row already creates a project. |
| [Slack sidebar preferences](https://slack.com/help/articles/212596808-Adjust-your-sidebar-preferences) and [VS Code layout](https://code.visualstudio.com/docs/configure/custom-layout) | People vary in which tools deserve permanent space. Remember the Tools disclosure. Avoid adding a customization screen until usage warrants it. |
| [Apple Motion](https://developer.apple.com/design/human-interface-guidelines/motion) and [Designing Fluid Interfaces](https://developer.apple.com/videos/play/wwdc2018/803/) | Keep feedback brief, optional and reversible. Apply this to the sidebar, hover peek and disclosure independently. |
| [W3C tree keyboard pattern](https://www.w3.org/WAI/ARIA/apg/patterns/treeview/) | Distinguish keyboard focus from selection and activation, especially during multi-select. Use native accessibility semantics in GPUI. |
| [Contrast](https://www.w3.org/WAI/WCAG22/Understanding/contrast-minimum) and [target size](https://www.w3.org/WAI/WCAG22/Understanding/target-size-minimum) | Use 4.5:1 for normal text and 24 logical units for small hit regions as design benchmarks. Web conformance and native accessibility require separate testing. |

Specific dimensions, timing choices and grouping below are recommendations for Keel. References establish principles, not an optimal layout for this audience.

## Structure and interaction

- **Fixed top.** Preserve window controls and drag areas. Keep New Chat as a quiet filled action with a single accent mark and retain composer focus on activation. Keep Team visible because it carries live state. Tools contains Skills, MCP and Automations. Preserve the current route, automation count and accessible name on the parent while folded. Open the group when navigating directly to a child, then respect a deliberate collapse. Remember the user's choice across launches.
- **Tradeoff.** A closed Tools group adds a click. Compare against keeping all five destinations visible with tighter spacing. If people regularly use several tools, default to the remembered expanded state for existing users. An icon-only rail would require learning symbols for Skills and MCP and offers little help with long conversation titles.
- **Scrolling middle.** When Projects is empty, replace the heading and clickable “No projects” with one “Create project” action opening the same modal. Once populated, retain the Projects tree and creation menu. Offer “Add folder” for empty Spaces using the current folder picker. In focused-space mode preserve the existing filter and escape route. Keep linked chats in one place. Chats continues to mean ungrouped chats.
- **Identity.** For duplicate space labels, show the shortest distinct parent suffix, with the full path available on demand. Only use known paths. For duplicate chat titles, show the complete title and distinguishing time or branch in the existing preview on focus as well as hover. Avoid guessing how identical titles differ.
- **Row actions.** Replace two 18-unit controls on the title line with one reserved 24-unit menu slot. Two controls and their adjacent 8-unit gaps currently consume about 52 units. A single slot with a 4-unit gap recovers about 24. Show the menu on active, hover and keyboard focus. Retain archive, delete confirmation, right-click selection, Command-click toggle and Shift-click range. Keep unread and running indicators visible independently. Test the additional click to archive with frequent users.
- **Keyboard.** Tab between primary navigation, list and footer. Within a tree use Up/Down for visible rows, Right to expand or enter, Left to collapse or return to parent, Enter to open, Space to toggle in selection mode and Escape to close menus first. Return focus to the parent when folding a focused descendant. Expose focus with a contrasting inset outline, current chat with a fill, and selected items with checks. Preserve text input shortcuts in the composer and rename prompts.

## Visual specification

| Element | Proposed treatment at normal zoom |
|---|---|
| Surface | Keep the existing dark window #161618, quiet separators, no internal shadows. Use theme tokens in production. |
| Rhythm | 10 outer inset, 9 row inset, 16 icons, 10 icon gap, 7 corner radius. Navigation and space rows 31 high. Section labels 12 semibold on 28 with 9 above. |
| Hierarchy | Keep the nested title aligned with its space name. Use 13.5/18 regular for titles and medium for the current chat. Use 12/16 for metadata. Preserve both lines at a stable 44 pitch. |
| Selection | Keep the existing selected fill near #2B2B2D. Normal rows use softer text than the current row. Separate count, status and menu hit regions. |
| Narrow width | Ellipsize the title once, preserve its full accessible label. Prioritize branch over repeated model detail where space is tight. Do not change pitch on hover or selection. Keep Settings outside the scroller. |

**Contrast calculation.** In `crates/theme/src/schema.rs:101–114`, #FFFFFF at 23/255 over #161618 produces approximately #2B2B2D. Using WCAG relative luminance, #71717A gives 3.74:1 on the window and 2.92:1 on selection. The existing #A1A1AA muted token gives 7.05:1 and 5.51:1 respectively. Use it for sidebar metadata in dark mode. Check light, custom, hover and selected combinations independently before changing any shared token.

## Prioritized motion audit

Locations are relative to `crates/ui/src/`. Frequencies reflect expected use, not measured events.

| # | Severity | Category | Location | Finding | Recommendation |
|---|---|---|---|---|---|
| 1 | High | Duration and cohesion | view/sidebar.rs:1371–1384,1469–1477 · motion.rs:1003–1025 · view/main_pane.rs:1069–1106 | On a full open the cascade is gated at 240 ms. Row index 6 waits 140 ms then needs 220 ms. At 240 ms its cubic ease-out is only about 84% complete, so the wrapper can disappear early. | Remove the reopen cascade. Keep one clipping edge and a stationary, full-width inner list. Use the same opacity rule in both directions to avoid a discontinuity on reversal. |
| 2 | High | Purpose and frequency | view/sidebar.rs:1477–1484,2039–2074 · motion.rs:979–1000 | Newly exposed rows can wait 350 ms before a 160 ms entrance while existing rows glide for 300 ms. Large folds can leave late items appearing after their neighbors settle. | Reveal a folded group together. Reserve a short fade for a genuinely new conversation. Preserve stable keys and instant filter changes. |
| 3 | Medium | Interruptibility and origin | view/sidebar.rs:598–628,210–254 | A fresh chevron generation starts at the opposite endpoint. Peek computes its position from fully shown or hidden. Reversing during travel risks a jump. | Sample current angle, opacity and displacement when redirected. Rotate around the chevron center and keep peek attached to the left edge. Verify rapid reversal in GPUI. |
| 4 | Medium | Performance | view/sidebar.rs:1386–1488 · view/main_pane.rs:1086–1105 | Visible list items are built into a vector while the panel width changes. This is a profiling candidate. No dropped frames were measured. | Measure list construction, layout and paint during streaming before pursuing caching or virtualization. |
| 5 | Low | Feedback and accessibility | hover_fade.rs:60–66,115–122 · view/sidebar.rs:1908–1948 | Instant press and reversible hover are useful. Archive and delete depend on pointer reveal in this rendering path. | Retain the fade, reveal controls on focus too, and ensure hidden controls cannot intercept selection. |

### Motion behavior to preserve and refine

- **Frequent scanning and selection.** Immediate keyboard focus, press and activation. Keep existing 120/100 ms hover in/out. No text translation, row scaling, or traveling selection pill. Keep live status feedback and a static equivalent with reduced motion.
- **Repeated disclosure.** Use Keel's 220/160 ms group and 160/120 ms chevron open/close tokens. Open with cubic-bezier(.23,1,.32,1), close with the existing cubic ease-out. Keep the parent stationary. Drive affected rows from the same progress, avoiding two simultaneous offsets. Keep the existing position sampling for interrupted reorders.
- **Occasional panel toggle.** Preserve the 240/180 ms sheet and cubic-bezier(.32,.72,0,1) in `view/mod.rs:2164–2215`. Keep the distance-based reversal and synchronized reading column. Resizing follows the pointer directly. Peek retains 160/120 ms and 16 units of travel. Preserve existing hover intent delays.
- **Reduced motion.** Respect Keel's OS and menu settings. Snap to final geometry and retain readable selected, focused, running and unread states. Check a setting change during a transition. Idle windows should request no animation frames for settled controls.

### Additional opportunities

1. Leave a subtle current-chat indicator on a folded ancestor so users can locate the open conversation.
2. Show an accessible automation count on folded Tools without duplicating it when expanded.
3. Keep the first visible conversation anchored when opening or closing a group above the viewport.

## Validation before adoption

1. Compare the original and proposed layouts in counterbalanced order with new and frequent users. Ask them to resume Field Notes, distinguish the two workspaces, find MCP, check an automation, create a project and archive a chat. Record time, wrong opens, scroll distance, missed counts and backtracking. Revisit grouping if tool discovery suffers.
2. Cover 208, 248, 290 and 400 widths, short windows, text zoom, light/dark themes, keyboard-only use, VoiceOver and both reduced-motion paths. Include long branches, empty projects, focused spaces, selection ranges and active streaming.
3. In native testing, reverse the panel and folds at 25%, 50% and 75%. Inspect slow playback for opacity jumps, stale hit targets and late rows. Profile 10, 100 and 500 visible items during streaming. Compare frame times with 16.7 ms at 60 Hz and 8.3 ms at 120 Hz.
4. Keep row pitch, rendered height, selection order and glide math synchronized. Check `view/sidebar.rs:21–30`, `view/projects.rs:2419` and `state.rs:438` together. Preserve the sidebar tests for selection, folded status and unified project/space movement.

The HTML demonstrates layout, folds, row selection, width and motion preferences. It approximates GPUI with CSS. Menus, data mutations, live indicators, native keyboard routing, resizing gestures and the reading pane are outside the preview. The reference image is embedded locally. Example suffixes and extra titles are illustrative.
