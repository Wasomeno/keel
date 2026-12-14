# Keel Prompts

All of Keel's agent prompts live in this folder and are embedded at compile time via `include_str!`. Editing any `.md` file here updates the prompt on the next build.

## Files

| File | Constant / Helper | When it applies | Where it is loaded |
| :--- | :--- | :--- | :--- |
| [`system.md`](system.md) | `KEEL_SYSTEM_PROMPT` | Every Keel run (replaces `keel-core`'s coding-agent identity while keeping its working rules) | `crates/harness/src/keel.rs`, `crates/harness/src/native.rs` |
| [`indonesian.md`](indonesian.md) | `INDONESIAN_SKILL` | Bundled as the `indonesian-natural` skill; read on demand when writing Bahasa Indonesia | `crates/harness/src/builtin_skills.rs`, `crates/harness/src/native.rs` |
| [`skills/keel-design-frames.md`](skills/keel-design-frames.md) | `DESIGN_FRAMES_SKILL` | On demand for substantial design and critique in the native Design Frames board; not ordinary web code or blank frames | `crates/harness/src/builtin_skills.rs`, `crates/harness/src/mcp_servers.rs` |
| [`skills/keel-document-design/SKILL.md`](skills/keel-document-design/SKILL.md) | `DOCUMENT_SKILLS` | Shared PDF, Word and PowerPoint design guidance with [style tokens](skills/keel-document-design/styles.md) and a [printable offline gallery](skills/keel-document-design/gallery.html) | `crates/harness/src/builtin_skills.rs` |
| [`skills/keel-docx.md`](skills/keel-docx.md) | `DOCUMENT_SKILLS` | Bundled as the `keel-docx` skill for local Word, DOCX, ODT, and RTF work | `crates/harness/src/builtin_skills.rs`, `crates/harness/src/native.rs` |
| [`skills/keel-pdf-*.md`](skills/) | `DOCUMENT_SKILLS` | Bundled as `keel-pdf-create`, `keel-pdf-edit`, and `keel-pdf-extract` for local PDF authoring, edits, and extraction | `crates/harness/src/builtin_skills.rs`, `crates/harness/src/native.rs` |
| [`skills/keel-pptx-*.md`](skills/) | `DOCUMENT_SKILLS` | Bundled as `keel-pptx-create`, `keel-pptx-edit`, and `keel-pptx-extract` for editable decks, focused edits, and slide-by-slide extraction | `crates/harness/src/builtin_skills.rs`, `crates/harness/src/native.rs` |
| [`bot-conversation.md`](bot-conversation.md) | `BOT_CONVERSATION_PROMPT` | New sessions for created bots, regardless of workspace or UI tools; not Dr. Keelee | `crates/harness/src/native.rs` |
| [`cards.md`](cards.md) | `UI_CARDS_PROMPT` | Every turn with UI card tools enabled | `crates/harness/src/lib.rs`, `crates/harness/src/native.rs` |
| [`memory.md`](memory.md) | `MEMORY_PREAMBLE` | Every session (`<keel_memory>`, pinned in the session header on start; changes on resume sent downstream as `<keel_memory_update>` to preserve KV cache) | `crates/harness/src/native.rs` |
| [`plan-mode.md`](plan-mode.md) | `PLAN_MODE_PROMPT` | Passed to `keel-core` via `with_plan_mode_prompt` when UI card tools are enabled (overrides the harness's default plan-mode text so only one prompt is sent) | `crates/harness/src/lib.rs`, `crates/harness/src/native.rs` |
| [`scratch.md`](scratch.md) | `SCRATCH_PROMPT` | Only when chatting in a no-project scratch folder | `crates/harness/src/lib.rs`, `crates/harness/src/native.rs` |
| [`project-roots.md`](project-roots.md) | `roots_prompt` | Only when a project is attached (`{project}` is replaced with the project name, followed by the root list) | `crates/proto/src/projects.rs`, `crates/harness/src/native.rs` |
| (built in code) | `available_bots_block` | Only on a turn where the user asked for bots (`@Bot` tag, or "bring in / add / ask a bot or the bot team", see `keel_proto::bots::asks_for_bots`): one `<available_bots>` roster. Without that ask the main agent gets no roster and its `@Name` mentions start no bots | `crates/engine/src/lib.rs`, `crates/harness/src/native.rs` |
| (built in code) | `mcp_servers::servers_prompt` | New and resumed native chats: one `<keel_mcp_servers>` message listing the connected MCP servers (built in and user-added), their tool prefixes and tool counts; resent only when the list changes. Never holds env or header values | `crates/harness/src/mcp_servers.rs`, `crates/harness/src/native.rs` |

## Bundled document and design skills

`prompts/skills/` holds the `SKILL.md` files compiled into `keel-harness`. At engine start, `ensure_builtin_skills` writes them under `{data_dir}/harnesses/keel/builtin-skills/documents/<name>/SKILL.md`. The engine lists that folder in Settings and the composer's `/` menu with scope `builtin`, and the native harness adds it to skill discovery. Project skills still win when both define the same name. Editing a file here updates the managed copy on the next start or build.

The `keel-design-frames` skill lives under `builtin-skills/design/keel-design-frames/SKILL.md`. The same Settings, slash, and agent discovery routes apply. Connected Design Frames tools add a short routing hint, not the full skill body. Use `/keel-design-frames` to load it explicitly.

The DOCX skill also bundles `skills/keel-docx-inspect.py` as `keel-docx/scripts/inspect.py`. It reports document structure without printing document text or link targets.

## Verifying changes

```sh
cargo t -p keel-harness document_skills
python3 -B -m unittest discover -s scripts/tests -p 'test_docx_inspect.py'
```
