# Keel Prompts

Keel embeds these prompt and skill sources with `include_str!`. Rebuild and start the updated app to pick up changes. Check prompts in a fresh session: a resumed chat can retain its saved system prompt.

## Files

| File | Constant / Helper | When it applies | Where it is loaded |
| :--- | :--- | :--- | :--- |
| [`system.md`](system.md) | `KEEL_SYSTEM_PROMPT` | Default for new main chats unless the profile supplies its own prompt; keeps the core working rules | `crates/harness/src/keel.rs`, `crates/harness/src/native.rs` |
| [`skills/indonesian-natural/SKILL.md`](skills/indonesian-natural/SKILL.md) | `INDONESIAN_SKILL` | Bundled as the `indonesian-natural` skill; read on demand when writing Bahasa Indonesia | `crates/harness/src/builtin_skills.rs`, `crates/harness/src/native.rs` |
| [`skills/keel-design-frames/SKILL.md`](skills/keel-design-frames/SKILL.md) | `DESIGN_FRAMES_SKILL` | On demand for substantial design and critique in the native Design Frames board; not ordinary web code or blank frames | `crates/harness/src/builtin_skills.rs`, `crates/harness/src/mcp_servers.rs` |
| [`skills/keel-modeling/SKILL.md`](skills/keel-modeling/SKILL.md) | `MODELING_SKILL` | On demand for creating, inspecting, and exporting 3D models in the chat's canvas | `crates/harness/src/builtin_skills.rs`, `crates/harness/src/mcp_servers.rs` |
| [`skills/keel-document-design/SKILL.md`](skills/keel-document-design/SKILL.md) | `DOCUMENT_SKILLS` | Shared PDF, Word and PowerPoint design guidance with [style tokens](skills/keel-document-design/styles.md) and a [printable offline gallery](skills/keel-document-design/gallery.html) | `crates/harness/src/builtin_skills.rs` |
| [`skills/keel-docx/SKILL.md`](skills/keel-docx/SKILL.md) | `DOCUMENT_SKILLS` | Bundled as the `keel-docx` skill for local Word, DOCX, ODT, and RTF work | `crates/harness/src/builtin_skills.rs`, `crates/harness/src/native.rs` |
| [`skills/keel-pdf-*/SKILL.md`](skills/) | `DOCUMENT_SKILLS` | Bundled as `keel-pdf-create`, `keel-pdf-edit`, and `keel-pdf-extract` for local PDF authoring, edits, and extraction | `crates/harness/src/builtin_skills.rs`, `crates/harness/src/native.rs` |
| [`skills/keel-pptx-*/SKILL.md`](skills/) | `DOCUMENT_SKILLS` | Bundled as `keel-pptx-create`, `keel-pptx-edit`, and `keel-pptx-extract` for editable decks, focused edits, and slide-by-slide extraction | `crates/harness/src/builtin_skills.rs`, `crates/harness/src/native.rs` |
| [`bot-conversation.md`](bot-conversation.md) | `BOT_CONVERSATION_PROMPT` | New sessions for created bots, regardless of workspace or UI tools; not Dr. Keelee | `crates/harness/src/native.rs` |
| [`bot-dm.md`](bot-dm.md) | `BOT_DM_PROMPT` | Bot scratch sessions with external paths allowed; other scratch sessions use `scratch.md` | `crates/harness/src/lib.rs`, `crates/harness/src/native.rs` |
| [`dr-keelee.md`](dr-keelee.md) | `DR_KEELEE_SYSTEM_PROMPT` | Dr. Keelee's bot-creator system prompt, before any extra bot instructions | `crates/harness/src/native.rs` |
| [`cards.md`](cards.md) | `UI_CARDS_PROMPT` | New main and bot sessions with UI card tools enabled | `crates/harness/src/lib.rs`, `crates/harness/src/native.rs` |
| [`memory.md`](memory.md) | `MEMORY_PREAMBLE` | Every session (`<keel_memory>`, pinned in the session header on start; changes on resume sent downstream as `<keel_memory_update>` to preserve KV cache) | `crates/harness/src/native.rs` |
| [`plan-mode.md`](plan-mode.md) | `PLAN_MODE_PROMPT` | Passed to `keel-core` via `with_plan_mode_prompt` when UI card tools are enabled (overrides the harness's default plan-mode text so only one prompt is sent) | `crates/harness/src/lib.rs`, `crates/harness/src/native.rs` |
| [`scratch.md`](scratch.md) | `SCRATCH_PROMPT` | Only when chatting in a no-project scratch folder | `crates/harness/src/lib.rs`, `crates/harness/src/native.rs` |
| [`project-roots.md`](project-roots.md) | `roots_prompt` | Only when a project is attached (`{project}` is replaced with the project name, followed by the root list) | `crates/proto/src/projects.rs`, `crates/harness/src/native.rs` |
| (built in code) | `available_bots_block` | Only on a turn where the user asked for bots (`@Bot` tag, or "bring in / add / ask a bot or the bot team", see `keel_proto::bots::asks_for_bots`): one `<available_bots>` roster. Without that ask the main agent gets no roster and its `@Name` mentions start no bots | `crates/engine/src/lib.rs`, `crates/harness/src/native.rs` |
| (built in code) | `mcp_servers::servers_prompt` | New and resumed native chats: one `<keel_mcp_servers>` message listing the connected MCP servers (built in and user-added), their tool prefixes and tool counts; resent only when the list changes. Never holds env or header values | `crates/harness/src/mcp_servers.rs`, `crates/harness/src/native.rs` |

## Chat cards

Use `keel-ui__show_steps` with `kind: "task"` for progress, or `kind: "guide"` for instructions in chat. The runtime still accepts `task_steps` for compatibility. Use `keel-ui__show_images` with local `paths` for galleries (`images` remains a compatibility argument) and `keel-ui__show_mr` with a full GitLab merge request URL. Match the [UI tool schemas and handlers](../crates/engine/src/genui.rs).

## Bundled skills

Edit the sources under `skills/<id>/SKILL.md`, not the managed copies. Put support files in the same package (scripts under `scripts/`). At startup, [`ensure_builtin_skills`](../crates/harness/src/builtin_skills.rs) refreshes `{data_dir}/harnesses/keel/builtin-skills/` from the compiled sources:

- `documents/<name>/SKILL.md` for the document skills.
- `design/keel-design-frames/SKILL.md` for native frame design. Connected Design Frames tools add a short routing hint, not the full skill body.
- `design/keel-modeling/SKILL.md` for the 3D canvas. Its ten [modeling references](skills/keel-modeling/references/) ship under `design/keel-modeling/references/` and load on demand through the skill.
- `indonesian-natural/SKILL.md` for on-demand agent use, outside the two user-facing catalogs.

Skills → Installed and the composer's `/` menu list the document and design skills with scope `builtin`. Project skills take precedence on a name match. Use `/keel-design-frames` to load the design skill explicitly.

The DOCX skill also bundles `skills/keel-docx/scripts/inspect.py` as `keel-docx/scripts/inspect.py`. It reports document structure without printing document text or link targets.

## Verifying changes

From the repository root, run the Python check independently of Cargo. For harness tests, follow the [build policy](../AGENTS.md): use the [shared test alias](../.cargo/config.toml) and target, measure `du -sk target` before and after, and stop for approval if the 8 GiB limit would be exceeded. The alias does not select `keel-harness` by default, so add it for this filter.

```sh
cargo t -p keel-harness builtin_skills
python3 -B -m unittest discover -s scripts/tests -p 'test_docx_inspect.py'
```
