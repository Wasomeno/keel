# Teammate conversation design

This implementation updates the queue proposal in [the earlier DM study](../plans/teammate-chat-research.md). It covers a teammate opened from Team or as a standalone chat. Tagged participants in shared chats keep their existing behavior.

## What happens when a second message arrives

[OpenAI's guide to steering](https://developers.openai.com/blog/mastering-codex-remote-for-engineering) distinguishes follow-ups that wait for completion from instructions that change active work. Keel's native harness currently consumes its steering buffer only after an end-of-turn result. The engine also rejects live steering on external agents. Using that command for DMs would either delay or lose corrections.

A follow-up waits in the conversation queue. Use **Progress** or send `/status` to check activity without interrupting. Send `/redirect make it green` to interrupt and put a correction ahead of ordinary follow-ups. Stop during cancellation drops the pending redirect. Cancellation cannot undo a completed edit or external action. Check what already happened before retrying after an interruption.

## Live activity

The activity line appears under the teammate’s name in the active DM. A live action takes priority over an active plan step. During a long file edit, Keel can recognize an SVG draft before the write starts and show “Drafting the SVG”. The activity line never includes the draft or raw command. Between actions, “Last step” identifies the most recent completed step. Before the first signal, the header says “Waiting for an update”.

The bubble shows three moving dots, which stay still with reduced motion. The status and dots yield to the reply and clear when the turn ends. Switching DMs changes the source of activity to the new conversation.

## Message search and artifacts

[Slack's conversation files](https://slack.com/intl/en-gb/help/articles/201330736-Add-files-to-Slack) combine browsing with filtering in the conversation. [Apple's search guidance](https://developer.apple.com/design/human-interface-guidelines/searching) emphasizes visible scope. The portrait stays above both views. Search uses the current transcript, newest first, with author and a snippet near the match. The folder opens a filterable collection with thumbnails and native preview actions. Videos jump to the playback card. The collection deduplicates repeated paths by type. Results are cached by transcript revision and paged in groups of 40. Switching chat clears the search.

The scope is the loaded DM. New direct deliveries keep copies of individual files and 3D scenes. HTML pages stay in their original folder so relative links work. Older references, live pages and boards can change. Frames link to the conversation.

## Native release checks

- Queue two follow-ups during a long call in both native and external DMs. Check that progress leaves the run intact. Redirect once and verify one cancellation and no duplicate. Repeat with an attachment and with Stop during cancellation.
- Watch a teammate move through several actions. Confirm that one read-only line updates in place without duplicate typing dots or any way to expand it. Test completion, Stop and failure. Reopen the DM and verify the activity line is gone while replies, cards and relevant errors remain.
- Search for a late phrase in long prose, an accented word and a code snippet. Test Enter, Escape, no matches, pagination, draft preservation and switching teammates.
- Open an upload, generated image, document and saved 3D scene. Check missing paths, duplicate thumbnails and isolation between two DMs. Verify the last result clears the composer at a narrow width.
- Observe correction-to-bubble and correction-to-next-model-request latency separately. Track duplicate sends and retrieval success before making any performance claim.
