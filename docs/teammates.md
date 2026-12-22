# Teammates in Keel

Use **Chats** and **Team** at the top of the sidebar to switch between regular sessions and teammate direct messages. Each view remembers the last conversation you opened in this window. A shared chat stays in Chats even when you mention a teammate.

Search within either view and press Enter to open the first match. Each view keeps its own search. Clear the search to see the full list again.

In **Team**, choose **Add teammate** to describe a role to Dr. Keelee or start with a template. A template adds an editable prompt to Dr. Keelee’s draft. Review it before sending. Give each teammate a unique name, a specific job, and clear limits. A rename keeps the same identity. Recreating a removed teammate with the same name creates a separate identity.

## Choose an external agent

Open **Team**, select a teammate (including Dr. Keelee), then click the model name at the bottom right of the composer. Choose an installed agent’s icon, pick a model and confirm **Switch agent**. Sign in with the agent first. For a ChatGPT account connected through Factory, open **Factory Droid** and select the model marked **· ChatGPT**. For Google Antigravity, open its icon and choose its model.

Switching keeps the DM, files and visible transcript. Each agent keeps its own session. A new agent does not automatically receive earlier DM messages. Select a Keel provider and model in the same picker to return to Keel. Clearing a conversation keeps the selected agent.

With built-in tools enabled, Dr. Keelee can list, create, edit and remove teammates through the **keel-team** tool server. Ordinary teammates do not receive these tools.

The selection applies to DMs, shared chats and assigned routines. The agent receives the teammate’s role, instructions and anti-jobs as prompt text on every turn. In a shared chat it also receives recent conversation context and, when requested, the team roster. Each teammate has a separate provider session in each chat. Keel does not forward the DM transcript or private memory log as shared-chat context. Providers may retain their own history.

External agents run on the host using their own credentials, tools and access policies. Review the provider’s settings and Keel’s tool sharing preferences before assigning sensitive work. External DMs start in Ask mode. Keel can mediate only the actions the agent asks it to approve. In shared chats, Full Access can approve single-use requests automatically. Unsupported permission modes fall back to Ask. Turn off Plan mode before addressing an external teammate. Side chats with inherited context are unsupported.

## Chat and handoffs

- Send a follow-up to queue it. Use **Progress** or `/status` to check in. To change direction immediately, send `/redirect` followed by the correction.
- When switching agents with an empty draft, choose **Switch and draft handover** to review up to four recent excerpts. Edit or discard the draft before sending.
- Teammate image checks stay private. Use an explicit delivery card for finished images, SVGs, scenes and files. New DM deliveries keep revision copies except for live HTML pages.

- Start a shared message with `@Scout` to address Scout. Start with `@Scout @Rivet` to give both the same request in parallel. Replying to a teammate addresses its author unless you specify a different recipient.
- A mention later in the message is context for the recipient. For example, `@Scout ask @Rivet to review the findings` starts Scout first. Scout can then address Rivet in its answer.
- After the parallel replies finish, Keel groups handoffs by recipient. Each recipient gets one turn with the requests from that group. Human follow-ups have priority. Automatic handoffs stop after two rounds, and the engine allows eight live runs across chats. Larger groups can exceed the available slots.
- A teammate can pass silently. Code-formatted mentions do not trigger participation. DMs stay one-to-one. Shared chats can mix Keel and external teammates, including when the main agent is external.
- Shared turns use the chat’s folder and permissions. Native DMs start in Ask mode. Use the composer to change access. Full access allows work outside the chat folder. Written role instructions guide behavior. The permission mode controls tool access.

## Teammate info and memory

Open the teammate’s menu and choose **Info**. The brief description appears beneath the name while the teammate is idle. **Overview** shows profile details and **Instructions** shows the system prompt and guardrails.

Native teammates keep DM notes separate from notes in each shared conversation or routine run. You can review, correct and delete recent DM notes while the teammate is idle. Earlier notes may include facts from before this separation. Changing notes does not rewrite messages or provider history. Clearing a conversation retains memory. Removing a teammate removes its memory directory and DM. Messages already posted in shared chats remain there. Invalidating a summary with `bot_forget` leaves the original log intact.

Changes to the specialist's name, prompt and guardrails apply on the next turn. A running turn retains its original instructions.

## Scheduled work

In Automations, choose a teammate under **Run as**. The teammate uses its own model preferences. Keel memory tools are available to native teammates. The automation's rolling MEMORY.md is separate from the teammate's notes. Assigned runs use Ask permissions, so they may wait for a decision. If a scheduled start is blocked, check the routine list for the reason during this app session. Unassigned runs retain the existing full-access policy.

Results appear in Review Queue. If the owner is removed, assign another teammate before running the automation again. Creating a new teammate with the old display name does not transfer responsibility.

Keel needs a running local engine. Closing the UI with an active daemon differs from shutting down the host. Interrupted runs are marked aborted during recovery. Check completed actions before retrying work.

## Protocol and provider references

Keel uses the same ACP v1 adapters as external chats. The [session setup specification](https://agentclientprotocol.com/protocol/v1/session-setup) defines workspace and session binding. Keel checks the capabilities advertised by each installation before resuming a saved conversation. The [prompt turn specification](https://agentclientprotocol.com/protocol/v1/prompt-turn) describes content blocks, streamed replies, permission requests and cancellation. Keel handles mentions, attribution and handoffs locally.

For installation and supported features, see the [Claude Agent ACP adapter](https://github.com/agentclientprotocol/claude-agent-acp), [Factory Droid IDE integrations](https://docs.factory.com/ide-integrations), and [Antigravity ACP guide](https://antigravity.google/docs/ide/extensions/acp/).
