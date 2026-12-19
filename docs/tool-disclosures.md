# Keel tool activity review

[Try the interactive comparison](tool-disclosures.html) in a browser. Switch grouping, open a tool, then close and reopen the summary. The study starts expanded for comparison. A completed turn should still start collapsed in Keel unless the user requested expanded steps.

| Before | After | Why |
| --- | --- | --- |
| The screenshot shows 13 steps, seven rows, and six calls across three groups. | Use one count that reconciles with the details. | Each number describes a different unit. The screenshot alone cannot establish how many underlying events fired. |
| Four of seven rows have the same “Thought” label. | Show three action groups and one control to restore notes in place. | In this example the first expansion takes four rows instead of seven, a 43% reduction. This measures row count only. |
| Every group shows milliseconds. Chevrons follow labels of varying lengths. | Keep elapsed time on the summary. Align child chevrons at the trailing edge and move exact times inside. | Scan the actions down one column and compare counts down another. |
| [Each click replaces a timestamp](../crates/ui/src/view/mod.rs#L4065) and [the renderer assumes a starting endpoint](../crates/ui/src/trace_view.rs#L93). | Reverse from the visible height, opacity and angle. | Clicking again halfway through opening can otherwise jump to fully open before closing. This is a code finding, pending native observation. |
| [The detail moves up to 4 px while being clipped and faded](../crates/ui/src/trace_view.rs#L659). | Keep the first text baseline fixed as the clip opens. | The moving boundary already explains where the detail came from. |
| [The settled summary](../crates/ui/src/trace_view.rs#L1923) exposes a focusable button and a click handler. Live and nested rows also have explicit key handling. | Share one activation path across all three. | Check Enter and Space on the settled button, including whether GPUI synthesizes clicks. Avoid double activation. |

## Verdict

**Block the current motion for rapid reversal.** First fix continuity and verify the keyboard path. Evaluate the grouping independently so a timing change cannot mask a harder-to-navigate hierarchy. This review uses the supplied screenshot, source inspection and an interactive browser study. It includes no user interviews, native frame measurements or real session replay.

## What the research supports

- [VS Code’s agent view modes](https://code.visualstudio.com/updates/v1_145/) offer compact live previews, a verbose view and grouped history. Keep Keel’s existing expanded preference. Let someone following a running command continue inspecting it when the result arrives.
- [Vercel AI Elements Tool](https://ai-sdk.dev/elements/components/tool) separates invocation status from inspectable inputs, output and errors. Put the outcome in the row and make evidence available on expansion. Show an actionable failure even when the parent is closed.
- [Carbon accordion guidance](https://carbondesignsystem.com/components/accordion/usage/) supports a full header hit area and aligned trailing icons. Use Keel’s existing right-to-down rotation, consistent with the [WAI disclosure pattern](https://www.w3.org/WAI/ARIA/apg/patterns/disclosure/). Keep independent groups open for side-by-side investigation within the transcript.
- [Carbon motion guidance](https://carbondesignsystem.com/elements/motion/overview/) favors restrained feedback for frequent work. [WCAG guidance on interaction animation](https://www.w3.org/WAI/WCAG22/Understanding/animation-from-interactions.html) supports disabling nonessential movement. The timing values below are design hypotheses for Keel.
- Use [24 CSS pixels as a minimum web target benchmark](https://www.w3.org/WAI/WCAG22/Understanding/target-size-minimum.html) and [4.5 to 1 for ordinary text](https://www.w3.org/WAI/WCAG22/Understanding/contrast-minimum.html). Check native sizing at Keel’s zoom settings and measure metadata against both resting and hovered backgrounds.

## Structure and behavior

**Collapsed.** One short line with status, count, time and a nearby chevron. The prototype uses “6 tool calls” from the visible 1 + 3 + 2. [worked_summary_at](../crates/ui/src/view/mod.rs#L10455) counts tool entries, reasoning, plans and agents, with a fallback for approvals. Its duration spans earliest tool start to latest end, including gaps. Never sum group durations or describe that interval as total response time. Verify the actual event tree before changing copy. Count matching leaf invocations once by stable ID, excluding wrapper scripts and receipts. If the mapping is ambiguous, use “Activity” and elapsed time. For a plan-only turn, name the plan.

**Expanded.** Reserve one quiet vertical rule for the group. Use a 32 px minimum row, 14 px action text and 12 px secondary counts in the study. Use semantic theme tokens in Keel. Keep a single call implicit. Show the count for multiple calls. Wrap long paths and preserve the filename. Keep labels factual and use the original title if the outcome is unknown. Show the call list, command, time and available output inline. A single call opens directly to the evidence. Keep copy and file actions outside the disclosure button.

**Context.** Restore existing user-visible notes in chronological order with one control above the groups. Preserve note and tool expansion independently. The study uses invented sample notes and commands. Never generate new reasoning text from private model state. Keep approvals, questions, plans, agent handoffs and warnings independently accessible. Preserve [the final answer boundary](../crates/ui/src/view/mod.rs#L10937) and file cards. For a turn containing only notes, go straight to the notes. A flat chronological view remains valuable for debugging interleaved activity.

**Running and failed.** Keep the live label stable while results stream. Never collapse a manually opened group on completion. Use a text status plus icon for an unresolved error. When a retry succeeds, show recovery in the affected group and keep the failed attempt inspectable. A failed command alone cannot establish turn failure, as [the existing test specifies](../crates/ui/src/view/mod.rs#L8539). If recovery is unknown, report the failed call count neutrally. An approval awaiting input stays visible outside the fold.

## Motion and native implementation

1. Keep [the existing scroll anchor](../crates/ui/src/view/mod.rs#L4048), stable row IDs and the virtualized list. Reuse [FoldMotion](../crates/ui/src/motion.rs#L495) for interruption, extending the sampled state to opacity. Keep motion state only for active IDs. Sample before replacing a target. Never replay entry motion when scrolling history into view.
2. Try 180 ms open and 120 ms close with cubic-bezier(0.23, 1, 0.32, 1). Retain the existing 160/120 ms chevron rotation. Use a 160/100 ms fade. No per-row cascade on history expansion, bounce, or secondary slide. Keep the trace timing local so file trees stay unchanged.
3. The browser study interpolates a grid track. For GPUI follow [Keel’s paint-only motion rule](../DESIGN.md#L621). Commit the list change once, clip the incoming content, and paint the outgoing visible portion during close without leaving interactive ghost rows. If that displaces the answer abruptly, test a temporary paint offset on visible following rows with matching hit testing. Avoid repeatedly measuring the full transcript. [Existing height caching](../crates/ui/src/trace_view.rs#L618) uses a line ID. Verify invalidation after width, zoom or output changes.
4. With reduced motion or keyboard activation, apply the final geometry and arrow immediately. Keep visible focus. If a focused descendant disappears, return focus to its disclosure. Verify VoiceOver announces label, state and outcome once. Follow the settled summary’s macOS value fallback across all states.

## Validation before shipping

Compare the existing grouping, the proposed grouping with immediate toggles, and the same proposal with reversible motion. Rotate test order. Give participants the same tasks on different fixtures. Record first correct selection, time, unintended opens and missed errors. Ask which file changed, where to find a specific command, whether browser verification succeeded, and how to restore interleaved notes. Keep the simpler grouping only if error recognition and note retrieval hold up.

Test a single command, 100 calls, concurrent agents, a recovered retry, a pending approval, long output, a narrow pane and history restored mid-turn. Reverse at 25%, 50% and 75% progress. Check continuity on the reversal frame, header drift within one logical pixel when scrolling permits, no lost selection and no idle animation after settling. Profile 60 Hz and 120 Hz frame times separately. Test auto-follow at the bottom and interrupted follow halfway up a conversation. Confirm multiple expanded tools survive a parent close and reopen.

The browser comparison models hierarchy and disclosure motion. Its original grouping approximates the screenshot and uses the same motion as the proposal to isolate layout. State presets are static examples. They cannot validate native streaming, scroll anchoring, accessibility bridging or rendering performance.
