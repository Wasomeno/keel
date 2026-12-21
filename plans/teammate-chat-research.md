# Making Teammate DMs feel like a conversation

[Open the interactive study](teammate-chat.html) · Keel working tree based on `50e5b59` · Research and design proposal

## Decision

**Make it safe to send a second thought.** A person should be able to say “Wait, just the test” while Scout works, understand whether that changes the current work, and stop it deliberately. Keel already has portraits and typing dots. Its biggest mismatch with a peer conversation is what happens between messages.

Start with both ways of opening a one-to-one DM, especially Team → selected teammate. Preserve the distinct authors and routing in shared chats. Keep ordinary coding sessions, the Team directory and the teammate editor outside this change.

Try **Working** in the study. Send “Just the test”, press Enter again, then try Stop. Try **Failed send**, **History**, and **First DM** too. The sample has scripted replies, a simulated queue and a simulated confirmed stop. It never contacts Keel. Times, the initial avatar and the access disclosure are illustrative. It doesn't simulate real tools, permissions, file attachments, model menus or native text selection.

This is a source audit, literature review, and browser interaction study. No native session was observed, no user interviews were conducted and the comparisons below are hypotheses. Product documentation establishes precedents. It cannot establish which layout Keel users prefer.

## What a peer exchange should feel like

| Moment | Person | Scout or Keel |
|---|---|---|
| Opening | Would you merge the retry fix? | **Scout** “I’d wait. The retry can post the same comment twice.” |
| Follow-up | Which path? | **Scout** “The first response arrives after the timeout. Both attempts post. I’d reuse the request ID.” |
| Work starts | Can you test it? | **Keel status** “Running retry tests” when the operation is known. Stop stays available. |
| Correction | Wait, don’t edit the client. | **Keel status** “Queued for the next reply. Current work continues.” Offer Stop independently. |
| Outcome | | **Scout** “Reproduced it. Two comments appeared in one thread.” One expandable test result follows. |

The correction is the hard case. A queued instruction cannot protect the user from work already in progress. For time-sensitive changes, make the current action and Stop obvious. Never imply that a queued message has changed the running task. A future “Interrupt and send” needs explicit engine support, including the order of earlier queued sends and a confirmed stop.

## Findings from Keel

| Evidence in this checkout | Consequence and recommendation |
|---|---|
| [Route mapping](../crates/ui/src/view/main_route.rs), [Team split pane](../crates/ui/src/view/bots.rs) in `render_teammate_chat`, [main pane](../crates/ui/src/view/main_pane.rs) around `MainRoute::BotChat` and `render_queued_sends` | The regular BotChat dock includes the queue preview and checks the queue before showing welcome. The selected Team pane builds a separate dock without that preview or empty-state guard. Share the DM dock and empty-state predicate. Retain the selected-chat binding and hydration checks. |
| [Composer action](../crates/ui/src/composer.rs), [Enter handling and submission](../crates/ui/src/view/mod.rs) in `handle_primary_button` and `send_chat_text` | During a run, text or images queue a turn. An empty field changes the primary action to Stop. A second Enter can interrupt. Separate send and interruption for DMs, including the missing-provider branch. |
| [Queue contract](../crates/proto/src/rpc.rs) and [engine regression test](../crates/engine/src/tests.rs) named `queued_sends_stay_out_of_history_until_their_own_turns_start` | The mirror carries a count and limited previews. The engine publishes a user message when its turn starts. Show a pending area outside committed history. Matching by text fails for two identical sends. |
| [DM composer](../crates/ui/src/view/composer_view.rs) in `render_bot_composer` | Attachment, access or provider, model, effort and primary action occupy a separate row under a divider. This makes the input resemble a job configuration panel on every send. Keep access visible, move configuration into conversation details. |
| [DM header and welcome](../crates/ui/src/view/bots.rs) | A centered 54-unit portrait, name underneath, animated welcome and generic starters put emphasis on the character. Keep Keel’s distinctive portrait, shrink the persistent header, and let the role and history orient the reader. |
| [Message presentation](../crates/ui/src/transcript.rs) around `bubble_actions` and `is_bot_hidden_trace_block`, [turn grouping](../crates/ui/src/view/mod.rs) in `group_bot_reply_rows` | Outgoing messages have a filled bubble. Incoming DM prose has vertical padding with no fill. Both use a cap based on 84% of the reading column. Consecutive prose already groups, tools and file changes are largely hidden, and interactive cards can stand alone. Add definition to quick replies. Keep the existing prose grouping and inspectable results. |
| [ReplyDraft and error path](../crates/ui/src/view/mod.rs) | Reply context becomes a Markdown quotation. There is no source message ID in ReplyDraft. The send path clears the draft before acknowledgement and explicitly restores images on error. Retain text and quotation too. A reliable jump to original needs a stored reference. |
| [Scroll model](../crates/ui/src/transcript.rs), [list measurement](../crates/ui/src/view/transcript_list.rs), [typing loader](../crates/ui/src/teammate_avatar.rs) | Keel has follow mode, Latest, a 46-unit loader slot and a handoff to the measured reply. Reuse these. Own sends re-enable following, including queued sends. Test whether a queued correction should preserve the reading position. |

### What the evidence supports

- **Preserve reference across turns.** [Herring’s study of computer-mediated conversation](https://onlinelibrary.wiley.com/doi/full/10.1111/j.1083-6101.1999.tb00106.x) describes how intervening messages separate related turns. [Messages on Mac](https://support.apple.com/en-mo/guide/messages/icht35827/mac) offers contextual inline replies. Make Reply discoverable on hover, focus and context menu. Keep the quoted excerpt visible when the author returns. The research concerns human text exchanges and does not prescribe bubble geometry.
- **Keep the cost of scanning low.** [Slack’s desktop display settings](https://slack.com/help/articles/213893898-Change-how-messages-are-displayed) trade photos and whitespace against density. [Slack’s unread navigation](https://slack.com/help/articles/226410907-View-all-your-unread-messages) links timestamps to conversations. In a two-person DM the header already identifies Scout. Spend repeated space on message boundaries and occasional time anchors. In a group, preserve the author.
- **Name only states the system can verify.** [Signal distinguishes sending, service acceptance, delivery and reading](https://support.signal.org/hc/en-us/articles/360007320751-How-do-I-know-if-my-message-was-delivered-or-read). Keel’s relevant distinctions are submitting, queued, started, stopped and failed. Skip online dots, read receipts, staged typing delays and invented personal availability.
- **Keep recovery local.** [Ashktorab et al., CHI 2019](https://research.ibm.com/publications/resilient-chatbots-repair-strategy-preferences-for-conversational-breakdowns) found a preference for actionable options and explanations in a scenario study with 203 participants. Translate that into a short explanation and a specific next step beside the failed message. The study did not evaluate transport retries.
- **Set accurate expectations.** [Luger and Sellen, CHI 2016](https://www.microsoft.com/en-us/research/wp-content/uploads/2016/08/p5286-luger.pdf) studied gaps between expectations and agent experience. [Microsoft’s human-AI interaction guidelines](https://www.microsoft.com/en-us/research/blog/guidelines-for-human-ai-interaction-design/) emphasize capability disclosure, correction and dismissal. Label the teammate as AI and expose access at rest. Preserve the ability to intervene even while typing.
- **Avoid announcing every update.** [W3C guidance on status messages](https://www.w3.org/WAI/WCAG21/Understanding/status-messages) warns about excessive announcements. In GPUI, expose the sender, content, time and actions as accessible groups. Announce queue acceptance, decisions and outcomes once. Verify with VoiceOver. Web guidance alone cannot validate native accessibility.

## Layout options

The initial study compared three layouts using the same history. The linked prototype now shows the selected all-bubble layout.

| Layout | Best fit | Main cost |
|---|---|---|
| Short + expanded | Quick conversational exchanges interspersed with reviews, code and deliverables | Needs stable rules for when a reply expands |
| All bubbles | Frequent short, informal DMs where authorship should be obvious at a glance | Dense reviews wrap sooner and large filled regions dominate |
| Left aligned | Reading many technical messages in sequence or comparing snippets | Requires repeated author labels and makes very short exchanges less distinct |

**Selected design — All bubbles.** In the first prototype a two-paragraph reply switched from a bubble to a document with a sender label and then back to a bubble. That change made the same speaker feel like two different interfaces. Keep every length of prose in the same bubble and separate structured results by content type.

### Geometry to prototype natively

These are starting values in Keel design pixels, scaled with zoom.

- **Header** — 52–56 high, 32–36 portrait, name and “AI teammate · Code review” on the left. Show “Full local access” or the active external provider and applicable policy on the right. Keep an obvious details menu for model, effort, memory, activity, customization and switching. Preserve window drag regions and the destructive switch confirmation. Recalculate the header inset used by the virtual list.
- **History** — center a 680–720 reading column with 16–24 gutters. Bottom-align a short exchange. Use a soft neutral fill for Scout and a light accent for the user with independent text contrast. Reserve the teammate’s custom color for identity so a change of recipient never changes who appears to own the outgoing side.
- **Rhythm** — try 4 between consecutive messages by one author and 14–16 at a speaker change. Break groups at a date change, an action request or a five-minute gap. Show a day marker and a time after long gaps. Reveal exact local time on focus or hover. Missing timestamps get no fabricated time. Never split one model answer into artificial message bursts.
- **Width** — keep Keel’s 84% cap for short and long prose. Group adjacent paragraphs in one bubble. Render fenced code, tables and structured results as separate attachments in reading order. Use horizontal scrolling for wide code and tables, with copy and selection intact.
- **Composer** — one 44–48 high row at rest, image attachment, “Message Scout”, Send. Grow to about six lines before internal scrolling. Place the reply preview, attachments and pending state immediately above. Retain paste, focus, IME composition, Shift+Enter, per-chat drafts and the existing question dock. No control should depend solely on hover.
- **First DM** — show the role and one specific example that inserts an editable draft. For a reviewer, “Review my latest diff for regressions.” Skip a fabricated greeting in history. Preserve Dr. Keelee’s creation flow and explicit starter drafts. Opening an existing DM should never flash onboarding.

## Interaction contract

| Event | Visible response | Guardrail |
|---|---|---|
| Enter with content | Submit once and retain a recoverable local copy | Ignore composition events and repeated empty Enter. Keep image-only sends. |
| Send while busy | Show “Queues after this reply” before submit, then queue count and preview when confirmed | Avoid a second transcript bubble or an implication that the active instruction changed. |
| Work takes time | One quiet activity line with Stop. Use a specific action only if grounded in an event. | Avoid simultaneous dots, timers and multiple animated portraits. Use static status with reduced motion. |
| Approval or clarification | Keep the actionable question prominent, with scope, consequences and applicable options | Preserve the draft and pending count. Never infer approval from a casual reply. |
| Stop | “Stopping…” until confirmed, then report what stopped and what remains queued | Stopping cannot undo earlier writes. If confirmation fails, state the uncertainty. |
| Send rejected | “Not sent” with the retained text, quote and attachments. Offer Retry or return to draft. | Preserve newer input. For uncertain delivery, reconcile before retrying to avoid duplicate work. |
| Reading history | Hold the visible message steady and show Latest when a reply arrives | Resize, card expansion and loader removal must preserve the anchor. |
| Return to DM | Restore that conversation’s draft, scroll position and relevant pending state | Never show the previous recipient’s content while binding. Respect existing unread state. |

### Tone and trust

A compact layout cannot rescue a routine answer that opens with a plan, narrates each operation and ends with a recap. For everyday questions, lead with the answer and one reason. Ask a question only when the answer changes the next action. A full research request still deserves a full report. Use the [existing rich answer guidance](../docs/composable-chat-answers.md) for deliberate evidence, with a concise conversational handoff and a readable attachment.

Review [teammate instructions](../crates/proto/src/bots.rs) and provider behavior separately. A global change to `effective_system_prompt` could affect shared chats and routines. Test DM-specific guidance with native and external agents while preserving the user’s chosen role and exclusions.

The [teammate access model](../docs/teammates.md) matters here. Native DMs have full local access and can share saved notes across contexts. External agents use their own policies and may retain history. Make this legible before sensitive work. When files change, provide a compact, event-backed result with a path to inspect it. The hidden trace filter includes file changes, so verify the data source before promising a changes link. Keep private reasoning hidden.

## Delivery sequence

1. **Fix the DM interaction first.** Centralize queue visibility and welcome gating on both routes. Separate Send and Stop in DM button and keyboard paths. Retain failed submissions by chat and message ID. Keep the existing engine queue and reuse the current action logic for ordinary sessions.
2. **Reduce persistent controls.** Compact the header and composer together. Retain access and provider information, image support and the model picker through details. Check spacing with identical short and long fixtures. Keep the shared-chat author treatment intact.
3. **Protect long work.** Validate loader handoff, selection, copy, questions, errors and cards. Test desktop and narrow panes, zoom, high contrast, light and dark themes, reduced motion and keyboard navigation.
4. **Extend data only where necessary.** Stable per-item queue IDs and authoritative state are prerequisites for individual queued edit, cancel or reorder. Structured reply references need durable IDs with a quotation fallback for old messages. Do not parse user-written Markdown as trusted linkage. Defer reactions, presence and artificial delays.

## Validation plan

Run a moderated comparison with 6–8 people split between frequent Keel users and people accustomed to workplace messaging. Use the current native DM as baseline. Counterbalance layouts and equivalent tasks to reduce learning effects. Keep reply content and latency fixed. Evaluate behavior before asking about preference.

| Task | Observe |
|---|---|
| Send a correction during a slow review, then press Enter again | Can they tell if the current action changed? Any accidental interruption or duplicate send? |
| Stop with an unsent draft, then recover a failed message | Time to find Stop, whether text or images are lost, and whether they distinguish rejection from an unknown outcome |
| Quote an older message while a result arrives | Correct source, reading position, time to return to latest |
| Scan a long review and locate the failing test | Correct author, verdict, evidence and ease of copying code |
| Switch from native to an already configured external DM | Can they identify the recipient, access boundary and where to find model controls without changing anything? |

Require zero accidental stops, wrong-recipient sends, lost drafts or duplicate submissions in regression scenarios. Treat any confusion about queued corrections or access as a release blocker for the new design. Compare median task time and errors with baseline, then ask “How much did this feel like exchanging messages with a colleague?” on a seven-point scale and ask why. A small study is directional. Do not claim statistical superiority from it.

For native regression coverage, exercise both routes with an active turn, two identical queued messages, delayed acknowledgement, an image-only draft, rejection, reconnection, a required question and a recipient switch. Verify the queue-to-history transition against the existing engine test. Confirm that ordinary chats retain their existing keyboard behavior.
