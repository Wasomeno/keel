# Keel implementation standards (working draft)

> **Draft, not canonical.** The consistency audit is still open. See the [implementation audit checklist](implementation-audit-checklist.md) for current findings and verification. Publish this guide only after every finding has a verified fix or an evidenced, agreed exception.

Consult this draft when adding or reviewing native desktop UI, bundled skills or built-in MCP tools. Reuse the existing implementation for the same interaction. If the shared rule changes, update its helper, regression test and this guide together. See [verification](#verification) for the difference between a standard and the evidence for a particular screen.

- [Motion](#motion)
- [Overlay order, focus and navigation](#overlay-order-focus-and-navigation)
- [Components and styling](#components-and-styling)
- [Names and built-ins](#names-and-built-ins)
- [Verification](#verification)

## Motion

**Reduce Motion means an instant cut.** Read the effective setting with `self.reduced()`. Settle an open surface, remove a dismissed one and finish or discard any in-flight decorative motion so it cannot replay when the setting changes back. Do not substitute a fade, keep an invisible hit target, or delay focus. Hover-intent delays and notice reading time are separate from animation.

Use [`motion.rs`](../crates/ui/src/motion.rs) for timings and curves. Distances are logical pixels before UI zoom. `ease_out_strong` uses `cubic-bezier(0.23, 1, 0.32, 1)`; use regular `ease_out` for ordinary overlay exits. Reserve `SPATIAL` (420 ms) for long travel such as the new-chat composer handoff.

### Page, tab and disclosure transitions

| Interaction | Normal motion | Implementation |
| --- | --- | --- |
| Main workspace change | Incoming body fades and travels 16 px over 200 ms with `ease_out`. Direction follows route order; the sidebar stays put. New Chat ↔ Chat has its own composer handoff. | [`MainRoute::motion_rank`](../crates/ui/src/view/main_route.rs), [main pane](../crates/ui/src/view/main_pane.rs) |
| Sibling tab or section | Pointer changes use 160 ms, 8 px horizontal travel and strong ease-out. Keyboard shortcuts and Reduce Motion cut. | `motion::tab_transition` in [Settings](../crates/ui/src/view/settings/mod.rs), Skills, MCP and Automations. [Right-panel tabs](../crates/ui/src/view/right_panel.rs) share the timing/travel with a crossfade; only the active tab accepts input. |
| Open a catalog detail / go back | 200 ms, strong ease-out, +14 px in and −14 px on return. Pass event time and a generation-based ID. | `motion::detail_navigation` in [Skills](../crates/ui/src/view/skills.rs) and [MCP Discover](../crates/ui/src/view/mcp_discover.rs) |
| Docked sidebar or right panel | Sidebar 240/180 ms with `glide_curve`; right panel 260/200 ms with `drawer_curve`. Reverse from the current progress. | [Window motion state](../crates/ui/src/view/mod.rs) |
| Fold or disclosure | Where a body animates, use 220/160 ms for the body and 160/120 ms for the chevron. Open with strong ease-out and close with ease-out. The body and glyph need not share a lifecycle. | `FoldMotion`, `fold_duration` and `fold_easing`; [Files](../crates/ui/src/view/files_panel/fold.rs), [Project sidebar](../crates/ui/src/view/projects.rs) and [Sound chooser](../crates/ui/src/view/settings/notifications.rs) |

A chevron communicates state only where it changes. Project disclosure points right/down; the Sound picker points down/up. Animate those pointer changes without delaying content, focus or hit targets. Keyboard and Reduce Motion settle directly; programmatic Sound changes also cut. Do not add a rotating chevron to an Installed rail row that selects an already visible detail pane.

Start on a state change, keep the animation ID stable until the next event and have deferred cleanup check the current generation. Request frames only while motion is running.

### Overlays and feedback

| Surface | Shared recipe |
| --- | --- |
| Blocking forms and confirmations | `modal_card` + `modal_scrim`. The 0.36 wash animates separately. Card enters 180 ms, rising 10 px; pointer exit is 120 ms, dropping 6 px. Configured keyboard Dismiss and Reduce Motion cut. |
| Settings and media | Settings keeps its split `t.window` fill with the standard modal wash and elevation. Lightbox uses local presence and a 0.85 media wash. Keep the viewer at 96% during the fade; this is fitted size, not a scale animation. |
| Anchored menus and pickers | `popover` or `popover_at_ms`: 150 ms strong ease-out in, 100 ms ease-out back, 4 px toward the trigger. A menu opening below starts −4 px from its settled position; a menu opening above starts +4 px. Keyboard dismissal and Reduce Motion cut. |
| Sidebar hover cards | Chat summaries and project folders share the hover-card surface, 350 ms cold delay, 500 ms warm window and 160/120 ms enter/exit. The chat summary's content-following handoff is separate. |
| Plain tooltip | Use [`TooltipExt::keel_tooltip`](../crates/ui/src/view/tooltip.rs), the shared surface and entrance. Cold: 400 ms intent delay, then 120 ms / 3 px entrance. Neighbours appear immediately within the 500 ms warm window. Do not intercept a click. |
| Row hover | [`HoverFadeExt`](../crates/ui/src/hover_fade.rs): tint the row over 120 ms in / 100 ms out; preserve selection and focus. |
| Status notices | Share the top-edge 160/120 ms entrance/exit and 6 px travel. The error notice holds for 6 s before exit; Zoom has its own shorter lifecycle. Keep reading time separate from motion. |

### Measured menus and dismissal

Use [`attached_menu::measured_menu`](../crates/ui/src/view/attached_menu.rs) when a list must stay beside a measured trigger. Read the same-frame trigger bounds and lay out the list at its resolved width. Match the field where appropriate (Automation), or pass an intentional preferred width (Sound). Prefer below when the measured list fits. If it does not and above offers more room, flip above. Cap the list to available height on that side, allow internal scrolling, and keep a gap between the field and menu. Do not slide the menu over its own trigger or change direction without changing the motion origin.

The host owns placement, not interaction. The caller owns selection, trigger and option focus, outside-hit exclusions, safe dismissal and any paint-only exit. Use the physical gesture handoff to suppress a trigger re-open or a parent dismissal from the same click; the next distinct gesture may close the parent. A retained menu must not keep actionable rows. Sound and Automation share geometry but retain their own [Settings](../crates/ui/src/view/settings/notifications.rs) and [Automation](../crates/ui/src/view/automations.rs) handlers. [Dotify](../crates/ui/src/dotify.rs) samples the same motion with its own clock, anchor and dismissal lifecycle.

## Overlay order, focus and navigation

1. **Paint in order.** Start with the base page and right panel. Workspace menus use deferred tier 1, rich hover previews tier 2, blocking sheets and media tier 3, notices tier 4. GPUI orders deferred draws globally. Put a Settings or Automation menu in its owner's tier, after the parent. See the [root paint order](../crates/ui/src/view/main_pane.rs).
2. **Keep the blocker mounted until it stops blocking.** Cover the viewport and contain pointer/scroll input while a blocking surface is visible, including a retained pointer exit. Use a shared scrim and separate card motion. On retained Lightbox exit, keep the root occluding and shield the old toolbar hit targets; only a live backdrop click dismisses it. Register new blocking owners in [`overlay_routing.rs`](../crates/ui/src/view/overlay_routing.rs). An outside click never confirms a destructive action.
3. **Dismiss one layer and restore focus.** Use the configured [Dismiss action](../crates/ui/src/keys.rs); Escape is the default and must remain restorable. Handle the topmost menu or confirmation before its parent and consume that action. Save the trigger, focus the intended control, constrain navigation to the active modal or option list, and return to a valid trigger or destination control. Do not route keys to a hidden editor.
4. **Gate native views by route and blocker.** Use [`right_panel_allowed()`](../crates/ui/src/view/right_panel.rs) and [`MainRoute`](../crates/ui/src/view/main_route.rs) for the common route decision. Native Browser and [Quick Look](../crates/ui/src/view/files_panel/quick_look.rs) also check `has_blocking_overlay()` and their host-specific active tab/path state. A GPUI paint tier cannot cover an AppKit child.
5. **Closing a sheet is not navigation.** Closing Settings preserves the current route. Use `begin_settings_exit` and `finish_settings_exit` for a permitted pointer exit. [`close_pages()`](../crates/ui/src/view/mod.rs) cuts the previous Settings scrim on a route change so it cannot cover the new page.

## Components and styling

Start with [`style.rs`](../crates/ui/src/style.rs), the [theme tokens](../crates/theme/src/lib.rs), [shared controls](../crates/ui/src/view/controls.rs) and the [icon registry](../crates/ui/src/icons.rs).

- **Scale once.** Use `Space::px()` for the logical spacing ramp and `zpx` for fixed chrome dimensions. GPUI rems scale once at the root; do not multiply them again. Leave measured bounds, pointer coordinates, authored canvas geometry and the native titlebar in their own units. Board zoom is independent of UI zoom. Base sizes: control 26, input 28, navigation item 30, minimum row 44, header 54. The fixed `HEADER_HEIGHT` keeps macOS traffic lights aligned.
- **Align sibling workspace pages.** Use the [shared workspace header geometry](../crates/ui/src/view/main_route.rs) for the 24 pt side gutter and fixed titlebar plus 8 pt zoomed top spacing. Skills and MCP use a 1040 pt regular cap; their Discover detail uses a narrower reading column. Preserve intentional native-titlebar and split-pane roles without copying their geometry into a workspace page.
- **Choose the semantic type.** `t_caption` 11/14, `t_small` 12/16, `t_body` 13/18, `t_reading` 14/22, `t_title` 15/20 semibold, `t_code` 12.5/18. Use `t_title()` for matching tabbed workspace headings such as Skills and MCP. Keep Installed MCP summaries, labels and tool names proportional; code type belongs to literal editable connection values and other actual code, not reader-facing details.
- **Compose a surface once.** Use `r_sm()` / `r_md()` / `r_lg()` / `r_xl()` (4/6/10/14 before zoom). `.floating_surface(t)` sets the floating fill, border, zoom-aware `r_lg()` and floating elevation. Set an intended radius after it, for example `.floating_surface(t).rounded_full()`. For a blocking modal body, use one `elevation_modal(t)` shadow (16 down, 40 blur, −6 spread at 100%). Preserve the fill and border for the role. A menu or media control inside the modal does not inherit modal elevation.
- **Give an ordinary action one press cue.** Use `PRESS_OPACITY` (0.80) or a selected/pressed background tint. Do not stack whole-control dimming on top of a press tint or move the hit target. Keep danger ink readable; tint the background rather than dimming the label or icon. Media artwork and composite or high-frequency selection controls may have their own feedback when it serves their role.
- **Reuse controls and icons.** Start with `button`, `input_shell`, `toggle` and the shared segmented group. Use a registered icon, a named action and visible keyboard focus. Use `close_icon_button` for dialog Close: XS 12 pt glyph in the same 26 pt control; the generic icon button uses 14 pt. Preserve the complete hit area and existing action/focus behavior. For the dark Dotify switch's on-state knob, use `text_on_accent` against its light accent track.
- **Make the full rail row the target.** In Installed split views, apply rounded hover/focus to the entire row, not an inner label rectangle. Keep selection, toggle and overflow independent; put tool details on the [MCP detail pane](../crates/ui/src/view/mcp/installed_detail.rs), not the rail.

## Names and built-ins

Use **chat** for the conversation, **session** for runtime or persisted execution state, and **tab** for a visible tab. A **folder** is a filesystem directory. A **Space** is a registered chat grouping backed by a directory or device. A **project** groups folders. A **workspace** is where a run executes, as in Direct workspace or an isolated worktree. A **provider** supplies models, an **account** selects credentials, a **harness** runs the agent, and an **agent** is the persona or collaborator doing the work. The **right panel** can host Browser, files or Design Frames. A **board** belongs to one chat and contains editable **frames**.

A **skill** is guidance loaded on demand. An **MCP server** exposes callable tools. A display label can change without changing its wire ID. Never derive a saved ID from a translated title or silently rename an ID in an existing transcript.

### Skills

[Bundled sources](../prompts/README.md) → [harness materialization](../crates/harness/src/builtin_skills.rs) → [discovery and frontmatter](../crates/engine/src/skills.rs) → [Installed presentation](../crates/ui/src/view/skills.rs).

| Stable skill ID | Installed title or role |
| --- | --- |
| `keel-docx` | Word documents. Keep creation, editing, conversion and extraction together. |
| `keel-pdf-create`, `keel-pdf-edit`, `keel-pdf-extract` | Create PDFs, Edit PDFs, Extract from PDFs |
| `keel-pptx-create`, `keel-pptx-edit`, `keel-pptx-extract` | Create presentations, Edit presentations, Extract from presentations |
| `keel-document-design` | Document and deck design |
| `keel-design-frames` | Design frames. Use for substantial native design or critique, not blank frames or ordinary web code. |
| `keel-modeling` | Create, inspect, and export a chat's 3D scene. |
| `indonesian-natural` | Agent-only language guidance, intentionally outside Installed and the slash menu. Preserve its ID. |

For a new shipped skill, use one lowercase, hyphenated `keel-…` ID. Match the top-level `name` to the managed directory and registry entry. Write the activation condition in `description`. Keep invocation fields at the top level; use direct `metadata.author: Keel` and a nonempty YAML list of distinct string tags under `metadata.tags`. See the [PDF creation source](../prompts/skills/keel-pdf-create/SKILL.md) for a complete example.

Ship one source per skill. Bundle any referenced assets and scripts, register the source and choose its discovery root. For visible skills, define the title, description, icon and display order. Check Installed and slash discovery. Do not mirror a shipped skill into the project's `.agents/skills`: a same-name project skill deliberately overrides the built-in.

### MCP servers and tools

The [MCP registry](../crates/proto/src/mcp.rs) and [frame protocol](../crates/proto/src/design_frames.rs) define five reserved namespaces with 42 advertised tool names, including one compatibility alias. [MCP → Installed](../crates/ui/src/view/mcp.rs) shows four built-ins. A row describes a capability; it does not guarantee a connection or permission in every chat.

| Wire ID | Installed label | Tool contract |
| --- | --- | --- |
| `keel-browser` | Browser | 13 `browser_*` tools. Requires a chat browser connection, not an already-open pane. |
| `keel-design-bank` | Design Bank | 4 `design_*` tools. `design_search` and `design_view` read indexed or saved references. `design_inspect` samples the live browser tab. Use `design_save` only on request. [Reference workflow](keel-design.md) |
| `keel-design-frames` | Design Frames | 6 `frame_*` tools on the active chat's board. Plan mode allows only list, inspect and preview. Create and edit change the board. `frame_reference` queues a clickable tag for the completed reply, not an image. [Frame workflow](design-frames-agent.md) |
| `keel-modeling` | 3D Modeling | 5 `model_*` tools for the current chat's local 3D scene. Plan mode permits inspection and preview. Edits and exports follow the normal permission gate. |
| `keel-ui` | Internal, not installed by the user | 14 names for native chat cards and task progress. Use `show_steps` with `kind: "task"` for progress or `kind: "guide"` for instructions. Preserve `task_steps` for compatibility. |

**Adding or changing a tool:**

1. Register the server ID and bare snake_case tool name once. Keep the distinction between `design_search` (server tool), `keel-design-bank__design_search` (qualified call) and provider wrappers such as `mcp__…`. Continue accepting known compatibility spellings where supported. Never advertise an alias as a second capability.
2. Update schema, handler, [routing and permissions](../crates/harness/src/lib.rs), [server hints](../crates/harness/src/mcp_servers.rs) and detail copy together. Test both allowed and denied calls. A similar tool name is not grounds to grant another server the same permissions. Never expose environment or header values in discovery copy.
3. For internal cards, compare [the prompt](../prompts/cards.md) with [the schema and handler](../crates/engine/src/genui.rs). For example, `show_images` takes an array of local `paths`; `show_mr` needs the full GitLab merge request `url`.
4. For user-added servers, call `valid_user_mcp_server_id`. Assigned IDs allow up to 28 lowercase ASCII letters, digits and single internal hyphens, excluding all five reserved IDs. The generated base is shorter to allow a conflict suffix. Display names have a separate 40-character limit.

## Verification

Choose a test that proves the change. Reuse an exact test or live sample for equivalent callers only when they share the branch, input and layout or host conditions.

- **Menus and overlays:** check measured anchor/height, trigger and outside gestures, one-layer Dismiss, focus return and quick reopen. Test a choice only in a disposable fixture if it would save settings, play audio, edit a board or affect another record. Never confirm a destructive action in a user's data.
- **Motion and chrome:** exercise normal pointer, keyboard and Reduce Motion, including a policy change during a transition when relevant. Check representative theme, zoom, narrow layout and long content. Independently check hit targets and focus; a screenshot only proves the sampled paint.
- **Routing and integrations:** verify native host visibility and identity through a blocker and route change. Check shipped skill discovery/overrides, prompt and tool inventory, and relevant allowed/denied calls in local or otherwise approved fixtures. An advertised schema is not execution evidence.
- **Build and report:** follow [`AGENTS.md`](../AGENTS.md) for the shared target, build aliases and budget. Record the executable or fixture, test type, scope, result and cleanup. Keep source census, exact tests, compiled metadata, live AX/state, and live pointer or motion capture separate.

## Remaining differences

The [audit checklist](implementation-audit-checklist.md) owns current verification and exception decisions. On the same byte-matched build, Sound opened above and Automation Schedule below through the shared measured host. Sound's two pointer dismissals and Schedule's three keyboard dismissals were observed in those cases. These samples do not prove motion timing, a narrower Automation flip, or other modal owners. Close sizing and common modal elevation have focused GPUI evidence; live verification is narrower.

Lightbox keeps its media presence and retained shield; the retained hit boundary still lacks a matching live check. Rich URL previews, stacked Subagents navigation, high-frequency Frame inspectors and media controls have distinct lifecycles. Keep those differences scoped and documented instead of treating them as defaults. The audit records physical scrolling as user-skipped, not passed. This remains a draft while verification is incomplete.
