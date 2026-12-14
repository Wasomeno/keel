# Keel memory

Keel’s native agent can save curated Markdown notes for later chats. These
notes live in Keel’s profile, outside the working checkout. They are separate
from chat transcripts, project instructions, and skills.

- **User memory** applies across projects and lives under
  `{data_dir}/harnesses/keel/agent/memory/`.
- **Project memory** applies to the current checkout and lives under
  `{data_dir}/harnesses/keel/projects/<id>/memory/`.

Each directory has a bounded `MEMORY.md` index and individual topic files.
The agent receives the index and reads topics on demand. Storage, locking,
and validation are implemented in [the engine memory module](crates/engine/src/memory.rs).
The [native agent](crates/harness/src/native.rs) supplies the tools and
[prompt guidance](prompts/memory.md). Users can inspect and manage notes in
Settings → Memory.
