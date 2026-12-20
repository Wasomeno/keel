# Subagent reliability and quality acceptance gate

This is an **offline actual-binary contract gate**, derived from reproduced two-turn history, mixed-admission, unsupported-effort and crash-recovery failures. It tests Keel, not a simulation of Keel. A scripted localhost provider supplies known replies so orchestration defects are not confused with model reasoning.

It **does not establish “100× better,” real-model reasoning quality, real-world failure rates, speed, or general production readiness.** Passing it is one bounded release prerequisite, not the whole release decision. `100x_quality_proven` remains false even when every check passes.

## Run

No build is performed. Supply two existing executables explicitly:

```sh
python3 -B scripts/tests/subagent_quality_gate.py \
  --baseline /absolute/path/to/old/keel \
  --candidate /absolute/path/to/new/keel \
  --seeds 0 1
```

Python 3.10+ standard library only; Unix-domain sockets are required. The default artifact directory is a new, short `/tmp/kqg-*` path. `--output /tmp/my-new-gate` must not exist. Use `--cases history` for diagnosis; a subset cannot pass the full gate. `--help` lists cases. A full pair takes roughly 2–3 minutes per seed, depending on startup time.

Exit codes: `0` = complete candidate matrix passed with no observed regression; `1` = contract failure or deliberately incomplete subset; `2` = an inconclusive infrastructure/protocol/timing problem. An active fixture that hangs within the declared 30-second bound fails the liveness contract. A pre-snapshot test that accidentally crosses a snapshot boundary is inconclusive, not product evidence.

## Safety boundaries

- Every executable invocation has a **new isolated HOME, workspace, data/profile, temp directory, Unix IPC socket and ephemeral TCP port**. Reopens reuse only that case's disposable profile.
- The environment is allowlisted. No shell account keys, signed-in app profile, or real provider account is inherited. The OpenAI-compatible endpoint is loopback and the only key is a known synthetic value.
- The provider asks children to use no tools. A sentinel file and exact workspace inventory must remain unchanged.
- HTTP proxy guards discourage accidental external traffic. **This is not an OS network or filesystem sandbox.** Run only executables you trust. The fixture checks every received provider request and model ID.
- No build, installed GUI launch, cache cleanup, source modification, push or release. Termination targets only the process group started by this runner. Existing app sessions are never contacted.
- All generated evidence remains in the fresh output directory. It contains synthetic prompts/responses and may contain local executable paths. Review before sharing. The runner never copies an existing user's chats or credentials.

## Acceptance matrix

| Family | Cases | Required evidence |
|---|---|---|
| History integrity | Two successive parent turns | Exact `VERIFIED-A/B`; distinct correctly attributed children with exact `EVIDENCE-A/B`; one metadata header and correct final text per child log; same history after reopen. |
| Admission | Valid-first and invalid-first mixed batches | Valid child returns exact `12` to parent; invalid model makes no provider request; each attempt represented; typed Not Started receipt with reason, no fake Started/Done, usage or child log. Both orders must pass. |
| Effort validation | Unsupported `ultra` | Refused before execution with typed Not Started and specific reason, not silently mapped to another effort. |
| Crash recovery | Before snapshot, after snapshot, child Done before parent Done | SIGKILL only the isolated test process; exact partial or final child text and identity survive two reopens; truthful Interrupted for unfinished child, Done for child with terminal evidence; no invented parent success, duplicate transcript or new provider request. |

The pre/post snapshot boundary is verified from the disposable SQLite snapshot hash/cursor, not inferred solely from a sleep. The script gates initial provider emission until after the queued user message is persisted. It records the snapshot immediately before release and before SIGKILL. These are **process-kill tests, not power-loss/fsync guarantees**. The fixture has no actual in-flight write, so “changes unconfirmed” is a truthful recovery status test, not proof of write rollback.

## Evidence and counting

- `manifest.json`: script/fixture/binary SHA-256, exact cases/seeds, synthetic model, safety and scope.
- Each case: raw local provider requests, RPC frames for every launch, process logs, fresh data, and `result.json` with individual diagnostic checks and one whole-case outcome.
- `summary.json`: per-case and per-family outcomes, fixes, regressions and inconclusive results. A family passes only if **every required variant and every requested seed** passes. A failure is not hidden by averaging successes.
- Seeds randomize case/pair execution order; tasks and oracles are unchanged. Repetition checks determinism. It creates **zero independent statistical samples** and never multiplies the quality score. Related child rows, log checks and assertions are diagnostics, not separate wins.
- Same-input matched runs use identical fixture/model settings. Baseline and candidate hashes are recorded and checked against mid-run modification. No ratio is computed from zero failures or correlated repetitions.

## Test the checker without launching Keel

```sh
python3 -B -m unittest discover -s scripts/tests -p test_subagent_quality_gate.py -v
```

Negative controls include old merged child IDs/logs, dropped valid siblings, silently omitted invalid attempts, fake rejection execution/usage, missing or duplicated recovery text, wrong terminal states, invented parent success, replay, incomplete repetitions and regressions. An assistant's “all passed” prose or a Done flag cannot replace exact result evidence.

## Remaining gates

Single-child pre-Started log/workspace setup failure belongs to deterministic core fault-injection tests until a safe public-boundary fixture exists. This runner deliberately does not race filesystem permissions or guess future random child IDs. Worktree write safety, cancellation ownership, credential routing, permissions, malicious tool outputs, real-model task quality, long sessions, memory/storage pressure, macOS GUI behavior and production load need separate suites. Live task comparisons must use the same model/effort/tasks and external artifact checks; this scripted gate cannot substitute for those.
