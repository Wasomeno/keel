# Teammates in Keel

Use **Chats** and **Team** at the top of the sidebar to switch between regular sessions and teammate direct messages. Each view remembers the last conversation you opened in this window. A shared chat stays in Chats even when you mention a teammate.

Search within either view and press Enter to open the first match. Each view keeps its own search. Clear the search to see the full list again.

In **Team**, choose **Add teammate** to describe a role to Dr. Keelee or start with a template. A template adds an editable prompt to Dr. Keelee’s draft. Review it before sending. Give each teammate a unique name, a specific job, and clear limits. A rename keeps the same identity. Recreating a removed teammate with the same name creates a separate identity.

## Chat and handoffs

- Start a shared message with `@Scout` to address Scout. Start with `@Scout @Rivet` to give both the same request in parallel. Replying to a teammate addresses its author unless you specify a different recipient.
- A mention later in the message is context for the recipient. For example, `@Scout ask @Rivet to review the findings` starts Scout first. Scout can then address Rivet in its answer.
- After the parallel replies finish, Keel groups handoffs by recipient. Each recipient gets one turn with the requests from that group. Human follow-ups have priority. Automatic handoffs stop after two rounds, and the engine allows eight live runs across chats. Larger groups can exceed the available slots.
- A teammate can pass silently. Code-formatted mentions do not trigger participation. DMs stay one-to-one. External agents cannot run Keel teammates.
- A shared turn uses the chat's folder and permissions. A teammate DM uses full access, including explicit paths outside its scratch directory. Review the distinction before giving a teammate sensitive tasks.

## Activity and memory

Open the teammate's menu, then **Info → Activity**. Select an active chat to return to work. **Refresh** reloads assigned routines and up to 30 saved notes, newest first.

A teammate uses the same memory across its DM and shared chats. Only give it information appropriate for that role. Clearing a conversation retains memory. Removing a teammate removes its memory directory and DM. Messages already posted in shared chats remain there. Invalidating a summary with `bot_forget` leaves the original log intact.

Changes to the specialist's name, prompt and guardrails apply on the next turn. A running turn retains its original instructions.

## Scheduled work

In Automations, choose a teammate under **Run as**. The teammate uses its own model preferences and memory. The automation's rolling MEMORY.md is separate from the teammate's notes. Assigned runs use Ask permissions, so they may wait for a decision. Unassigned runs retain the existing full-access policy.

Results appear in Review Queue. If the owner is removed, assign another teammate before running the automation again. Creating a new teammate with the old display name does not transfer responsibility.

Keel needs a running local engine. Closing the UI with an active daemon differs from shutting down the host. Interrupted runs are marked aborted during recovery. Check completed actions before retrying work.
