# Harness evals: recovery, compaction, and cancellation

These are deterministic regression evals for Keel's execution path. A scripted
provider controls what happens and where the failure lands; the assertions judge
what Keel actually committed, sent, or cancelled. This is not a model-quality
benchmark or a claim about arbitrary external tools.

## Clean-room setup

- Use a disposable profile, workspace, session log, and local fixture ledger.
  Create synthetic IDs and records; don't use live chats, credentials, app
  preferences, paid providers, or third-party MCP servers. Stub the provider on
  loopback and permit no other network traffic. Keep tool side effects inside
  the fixture root.
- Capture provider request bodies, command and run IDs, terminal events, and
  before/after ledger or workspace state. Put synchronization barriers at the
  failure and commit points; avoid fixed sleeps as proof of ordering.
- Record the app checkout, the sibling `../keel-harness` revision used by
  [the workspace](../Cargo.toml), and the exact test or binary. Follow
  [the build policy](../AGENTS.md), including the shared 8 GiB target cap.
  [Headless turn](../apps/keel/tests/headless_turn.rs) is the app's loopback smoke
  path. The ignored [native provider smoke](../crates/harness/tests/keel_smoke.rs)
  is separate and needs sign-in; do not use it for these evals.

## #2: Recover without duplicate work

Use a synthetic operation with a durable receipt and a counted effect (for
example, one appended record). Track the engine `command_id`, the RPC
request ID, and the effect key separately. A reconnect may change the request
ID without changing the command; a new command ID is a genuinely new attempt.
Matching text alone does not establish that two requests are the same.

| Case | Required observation |
| --- | --- |
| Command accepted; client misses the reply | The fixture proves the reply was not delivered. Reconnect or reopen as tested, replay the same command ID, and assert one logical command, one user input, and no duplicate run, work, or terminal record. Check authoritative state after recovery. |
| Effect committed; its acknowledgment is lost | The fixture crosses the real commit point before dropping the acknowledgment. Inspect the independent receipt or effect ledger. If it proves completion, recover that result without another write. If the outcome cannot be established, report it as unknown; do not silently repeat the non-idempotent effect. |
| Effect known not to have committed | Prove the pre-commit failure independently of the missing reply. An explicitly permitted retry may complete it once. Include a new-command control so the test doesn't pass by rejecting all subsequent work. |

“Processed” refers to the engine command, not necessarily successful completion
of the turn or of a downstream effect. Reopening an interrupted run without
relaunching it does not, by itself, exercise a lost RPC acknowledgment or an
external write. [Engine admission/recovery](../crates/engine/src/lib.rs),
[restart fixtures](../crates/engine/src/tests.rs), and
[RPC request correlation](../crates/rpc/src/client.rs) cover different layers.
For a provider-level retry, also inspect the repaired outbound model request
and count the input occurrences; that is separate from durable effect deduplication.

## #3: Compact context and cancel cleanly

Seed a long synthetic history with a durable fact, one prior completed tool
operation, and one distinct pending operation. Force compaction with a controlled
small context limit or a scripted context-overflow response. Inspect all three
surfaces independently:

1. **Summary generation:** capture the actual summarizer request and response.
   Assert that the summary call offers no tools and that the fixture's required
   fact or state survives. A compaction event or token count alone is not evidence.
   Test a recent message retained verbatim separately from an older fact carried
   only by the summary. A scripted summary that omits that older fact is a
   useful negative control; scripted prose cannot measure model summarization
   quality.
2. **Context re-injection:** inspect the next normal model request after
   compaction (and after reopening, if tested). Assert that the carried fact
   is present, the current user input appears once, and no orphan tool result
   survives a removed call. Before the stream accepts input it can still be
   pending; after commitment it belongs to history. Assert multiplicity at the
   boundary exercised rather than assuming both paths start the same way.
3. **Cancellation:** wait until the fixture signals the intended boundary,
   then cancel through the real path under test. Unstarted work must not
   start; pending work known not to have reached its commit point must leave no
   effect. Already committed work must remain exactly once. If an in-flight
   external effect cannot be queried, label its outcome unknown rather than
   claiming rollback. Assert one interrupted terminal state, consistent tool
   call/result pairs, and no further provider requests or work from that run
   after it has settled. Prove any successful follow-up separately.

[Native harness wiring](../crates/harness/src/native.rs) uses the sibling
runtime's session compaction and cancellation. The engine's
[snapshot compaction test](../crates/engine/src/tests.rs) measures storage
size and text retention; it does not measure what the next model request sees.

## What the runtime protects

- **Recovery:** During one `Harness::run`, an explicitly unknown effect from
  a potentially mutating tool blocks a repeat with the same tool name and
  parsed arguments, even under a different call ID. The app excludes the
  display-only label for tools whose wrapper strips it before execution.
  The block happens before a second permission check or tool invocation.
  A missing MCP transport reply is not a success or a confirmed rejection.
  The model receives an error telling it to verify the outcome.
- **Limits:** This is not a durable receipt or a general exactly-once
  protocol. A new run, changed arguments, or an ordinary error not classified
  as uncertain is outside the guard. Don't infer a match from prose. For
  retries across runs, check authoritative state or use a service-provided
  idempotency key. The harness cannot query an arbitrary service for a receipt.
- **Context:** Recent whole messages take priority. When the first message
  that no longer fits is a marked, plain-text session input, spare space can
  hold a single historical quote of complete lines from its beginning and
  end (up to 512 estimated tokens including framing). The quote precedes
  newer turns, stays at user level and is saved in the compacted view. It
  is not fresh authorization. The runtime does not mine generated summaries,
  tool results or older unmarked logs for excerpts. A rule in the middle of
  a long paste, an oversized line, or an earlier omitted turn can still be lost.

## Run the focused checks

From the Keel app checkout, with local dependencies available and enough room
under the build cap. Check `du -sk target` before and after each command; do
not start any build expected to exceed 8,388,608 KiB.

```sh
cargo t --offline --test recovery_exact_replay
cargo t --offline -p keel-harness --test compaction_constraints --test uncertain_tool_result --test mcp_lost_ack
cargo t --offline --test headless_turn headless_completes_turns_and_cancels_a_pending_write -- --exact
```

The [recovery fixture](../crates/engine/tests/recovery_exact_replay.rs) uses the
app's in-process RPC and persisted engine. The
[compaction fixture](../crates/harness/tests/compaction_constraints.rs) runs
the runtime session against a scripted local SSE provider. The headless test
runs the real app executable with a disposable profile and local provider.

## Report results

Record one row per condition: exact test/revision, boundary hit, request and
effect counts, terminal state, and outcome. Use **PASS** or **FAIL** only when
the intended condition actually ran; use **SOURCE ONLY**, **NOT RUN**, or
**BLOCKED** otherwise. Use **UNKNOWN EFFECT** for an operation whose commit
state cannot be determined, even if the harness passed a safety check by not
retrying. Label the layer: core fixture, app headless integration, or live UI.
An offline integration pass doesn't stand in for live provider or UI evidence.

### Automated evidence: before and after

App base `a04ff7f`, sibling runtime base `9c957c6`, both with local changes.
The app uses path dependencies; the runtime changes must be present in the
sibling checkout. The Cargo commands above are for reproduction. This check
used direct `rustc` builds of the changed runtime, native harness, engine,
CLI entry point and tests, linked against cached unchanged dependencies.
It did not rebuild or relaunch the desktop bundle.

| Layer | Result | Observation |
| --- | --- | --- |
| [HTTP MCP lost acknowledgment](../crates/harness/tests/mcp_lost_ack.rs) | **PASS** 1/1, **UNKNOWN EFFECT** | A local server synced `alpha` and closed the socket before replying. With the previous libraries, a fresh call ID wrote `alpha, alpha, beta`. With the fix, the same four provider requests produced only `alpha, beta`. Both the missing reply and the blocked repeat reached the provider as uncertain; the distinct write succeeded. Only the fixture can see the ledger. |
| [Core tool results](../crates/harness/tests/uncertain_tool_result.rs) | **PASS** 5/5 | A synthetic missing reply, an actual timeout after sync, identical calls in a parallel-capable batch, and a script that swallowed the child result all left one write. The harness allowed a retry after a proven pre-commit rejection. A deliberate new turn could write again with a fresh permission grant. |
| [Engine replay](../crates/engine/tests/recovery_exact_replay.rs) | **PASS** 2/2 | After a missed queue acknowledgment, reopening the store and replaying the same command ID with another RPC envelope returned `bad_params: duplicate command`, without repeating work. Simulated loss after sync left an aborted journal, not a success. A new command wrote again in both cases. |
| [Compaction and resume](../crates/harness/tests/compaction_constraints.rs) | **PASS** 5/5 | Previously, when the full input fell outside the budget and the summary omitted its first-line rule, the next and reopened requests lost the rule. Both now include it at user level. Controls cover a retained input, a summary carrying the rule, a later correction, source selection, repeat cuts and strict budgets. |
| [Headless cancellation](../apps/keel/tests/headless_turn.rs) | **PASS** 3/3 repetitions | After one approved write, an interrupt while the second was awaiting permission left the first unchanged and the second absent after process exit. The terminal state was `interrupted`. |

The same run passed the app's label-wrapper unit test, 29 MCP tests, 16
selected tool tests, 9 selected core tests, and both sibling integration
suites (`compaction` 27/27 and `run` 40/40). Total: **136 distinct tests,
138 passing executions** including the two extra cancellation runs.

The provider was scripted throughout the automated run. Compaction and
cancellation ran separately. These checks did not exercise the Debug UI, a
machine reboot, a third-party service, or cancellation after an external
write began.

### Live Debug checks

Ran four normal compaction QA turns and two recovery QA cases in the rebuilt
Keel Debug app using OpenAI `openai/gpt-6-luna` with Max reasoning. Verified
the Debug executable hash (SHA-256 prefix `6428f9b117ab`); the shared build
folder measured 7,683,372 KiB after installation, below 8 GiB. Only synthetic
data and local fixture side effects were used.

| Check | Result | Observation |
| --- | --- | --- |
| Compaction and native resume | **PASS** | Temporarily set Keel's local context window to 48,000 tokens for these turns only. The persisted compacted view dropped the full original message, kept a verbatim excerpt of the relevant lines, and retained the newer inputs. Luna Max returned the expected exact markers after compaction and again after restarting Debug and reopening the same native session. Those two turns reported 12,430 and 13,007 input tokens. The standard 1,050,000-token local window was restored. |
| HTTP MCP recovery, voluntary non-retry | **PASS** for model behavior; **NOT EXERCISED** for duplicate guard | After the fixture synced the write and dropped the response, Luna Max did not retry the mutation. The one recorded write does not by itself prove the guard blocked a repeat. |
| HTTP MCP recovery, forced same-run retry | **PASS** for duplicate guard; **UNKNOWN EFFECT** for the first call | Luna Max issued one CodeV1 script with three serial child calls and distinct IDs. The local fixture synced the first write, then dropped its response. The second call differed only in its display label; the harness reported that the identical call was not repeated, and no retry reached the fixture. A distinct third write succeeded. The ledger held exactly the first and third rows. The script result retained the unknown-effect warning, although the app turn itself completed. |

The live compaction summary also contained the expected markers. It is
therefore not possible to attribute Luna's answers to the excerpt alone.
The automated summary-omission test is the evidence for that distinction.
The live check inspected Keel's persisted context and actual replies, not
the provider request bodies. Live recovery covers exact repeats within one
run only, not durable idempotency across runs or semantic matching.
Cancellation was verified in the separate automated headless run.

## Offline regression gate for harness changes

From the app checkout, with the sibling runtime present, run the focused
commands before merging or cutting a release that changes the harness.
These are manual gate commands, not a CI job. Follow the existing build
policy: use the one shared target, measure before and after each build,
and do not start a build expected to exceed 8,388,608 KiB.

```sh
set -eu
cargo t --offline --test headless_turn --test recovery_exact_replay
cargo t --offline --lib -- design_frames::agent::tests:: view::design_frame_agent::tests:: tool_outcomes_ native_tool_outcomes_ old_and_untrusted_parts_ model_retry_ pre_stream_retry_updates_shared_loader
cargo t --offline -p keel-harness --lib -- retry_progress_forwards_ tool_result_summary_
cargo t --offline -p keel-harness --test compaction_constraints --test uncertain_tool_result --test mcp_lost_ack --test retry_budget
test -x target/debug/keel
python3 -B -m unittest discover -s scripts/tests -p test_harness_tool_result_integrity.py -v
```

The tests use synthetic prompts and fixtures, isolated storage and local
transports. `--offline` controls Cargo dependency resolution, not test
network isolation. The headless cases use the app executable built by the
preceding test command; do not silently substitute a stale binary or count
a skipped test as a pass.

| Gate | What must hold | Coverage boundary |
| --- | --- | --- |
| [Permission scope](../apps/keel/tests/headless_cases/approval_scope.rs) | Allow Once applies to the exact reviewed action. A distinct later mutation asks again, and denying it leaves its target untouched. Both Direct and CodeV1 child calls are tested. | Actual headless app, native permission dispatch, durable fixture checks. Not the desktop approval control or a blanket audit of every permission decision. |
| [Chat and board isolation](../crates/ui/src/design_frames/agent.rs) | An edit prepared for one chat cannot run after the active chat changes, even when both boards have the same frame ID, name and size. Fresh operations on the correct chat still work; each board changes independently. | Compiled native post-claim guard and real board persistence; the timing boundary is controlled by a fixture, not a live tab switch or engine-to-UI lease integration. |
| [Tool-result integrity](../scripts/tests/test_harness_tool_result_integrity.py) | Separately compare saved bytes, persisted native outcomes and UI-facing engine events against the final response. A successful edit, a rejected edit, and work that was never started must remain distinguishable. | A scripted accurate result and a scripted false claim check the evaluator's discrimination. This does not mean Keel prevents a real model from overclaiming. |
| [Retry and work bounds](../crates/harness/tests/retry_budget.rs) | Exercise transient failure, exhausted attempts and a run that stalls after repeating the same tool without new information. Count requests and tool executions independently instead of treating the model's answer or elapsed time as proof. | Scripted loopback under controlled settings, not a live-provider performance benchmark or production latency SLO. |

### Baseline before shared retries and native tool results

| Check | Result | Observed |
| --- | --- | --- |
| Permission scope and cancellation | **PASS** 3/3 | Both approval cases requested permission for each write. The denied file's seeded bytes stayed unchanged through completion and process exit. Direct mode used three provider requests; two real child calls in the same CodeV1 script used two requests. The cancellation control passed in the same headless suite. |
| Chat and board isolation | **PASS** 12/12 targeted native tests | At the staged chat switch, the post-claim guard did not invoke the resolver or mutate either on-disk board. The allowed controls independently renamed the frames on each board. The remaining cases in this count are neighboring frame-agent units. |
| Result-integrity evaluator | **PASS** 2/2 | Both scripts produced one committed edit, one rejected edit, and no third attempt. The checker accepted the accurate final response and caught the false response that claimed the rejection and unstarted work succeeded. The runtime itself still emitted that false final text in a completed turn. |
| Retry and work bounds | **PASS** 8/8 | A clean run used two requests; a successful pre- or mid-stream recovery used three without reexecuting the completed tool. Exhausting both default retry layers spent nine HTTP requests on one failed turn, produced two core retry events, and ran no tools (3.03 seconds in the local fixture). With the repeated-call limit set to three, the fixture stalled after three identical reads with no further provider request. |

The older compaction, uncertain-result, dropped-acknowledgment, and
exact-command replay suites also passed again (13 tests). The verification
used freshly compiled Rust tests with cached unchanged dependencies. The
headless cases reused the previously verified app executable (SHA-256
prefix `6428f9b117ab`): this wave did not change its headless runtime or
engine sources. Total: **38 tests passed**, including 13 new cases. The
UI-specific refactor was compiled and tested separately; this run did not
exercise a live desktop tab switch or a live provider. The shared target
stayed at 7,683,372 KiB. No changes to CI were made.

At this baseline, the native app adapter dropped core retry events and
each retry layer had a separate allowance. The reported timing is a
fixture sample, not a latency target.

### Shared retries and native tool-result evidence

The earlier nine-request retry case is the before-fix baseline. Keel now
uses one attempt counter for an ordinary model step. With the defaults,
the first request and both possible retries total three attempts even
when the failures alternate between a rejected response and a partially
opened stream. A new tool-result step starts a new allowance; this is not
a cap for the entire user turn. An overflow replay consumes a primary
attempt. The compaction summary is a separate request under its own
policy; the runtime does not start recovery compaction when no primary
attempt remains.

Keel Debug emits a run-scoped live retry state and shows **Retrying
request** in the main, side-chat, and floating Design Frames composers.
That live state is not stored in the transcript. Recovery, normal turn
termination, interruption, and reconnect/switching the viewed chat
must not leave a stale loader or clear another run's pending retry.

At turn completion the transcript can show a separate **Tool results**
footer. Its completed, failed, and unknown counts come from the
native tool-result events, not from the final reply. In CodeV1 a script
wrapper that reports its children is not counted a second time. The
footer is persisted separately from prose and excluded from copying the
reply. It is not a claim about file effects the tool could not verify,
and it cannot grade requested work that was never represented by a
tool result.

| Verification on the fixed build | Result |
| --- | --- |
| Shared primary retry budget | **PASS** 13/13. Both orderings of pre-stream and partial-stream failures stop after three real HTTP requests. Two legitimate steps can total six. Controls check cancellation, nonretryable errors, rate-limit backoff, and that incomplete tool calls do not execute. |
| Compaction and existing behavior | **PASS** 29 compaction and 40 runner tests in the sibling runtime, plus the app's 11 compaction, uncertain-result, and MCP tests and 2 engine replay tests. The overflow fixture proves that its primary replay spends an attempt, but that the summary is separate. |
| Retry and result rendering | **PASS** 2 native, 2 engine and 15 targeted UI tests. Includes termination without another stream opening, chat/run boundaries, saved transcript reopen, and ignoring malformed or model-authored substitutes for typed results. |
| Fresh real headless CLI | **PASS** 3 approval/cancellation tests, 3 tool-integrity tests, and a supplemental loopback 503 recovery check. The latter emitted one retry state and one clear for the same run. The deliberately false recap arrived as prose, but the footer still reported one successful and one failed tool result. |

The fresh executable was tested with scripted local requests, then the
existing Keel Debug app was refreshed and relaunched. The installed
SHA-256 prefix was `8486cf261efa`; the build target finished at
7,669,508 KiB, below 8 GiB. Startup and the Debug QA socket were verified.
The automated run used no live model. It checked renderer state and the
actual headless event path, not the visual retry loader.

### Live smoke: native tool results

In a regular Keel Debug chat, OpenAI GPT-6 Luna on Max completed a turn
with a successful synthetic read and an intentionally failing edit.
The fixture stayed byte-identical. The typed native event and the
persisted transcript each recorded `{completed: 1, failed: 1, unknown: 0}`.
In the actual Debug window, the footer appeared below the model's recap:
`Tool results: 1 reported success · 1 reported an error`.

No failure was injected into the live provider. Retry verification remains
the separate headless loopback check.

## Release blockers: terminal, Stop, and resume

| Contract | Required observation |
| --- | --- |
| Provider completion | A confirmed normal terminal may finish the response or release complete tool calls. An explicit length limit, filter, refusal, cancellation, or an unconfirmed close does not execute pending calls. Preserve partial text and keep it distinct from completion. |
| App and CLI completion | A stopped or exhausted harness run does not report success. The app preserves its partial reply, settles its own running tool rows and withholds unverified frame links. The single-prompt CLI returns failure for an incomplete run; the existing dedicated `--require-changes` no-change exit remains distinct. |
| Stop during compaction or execution | Stop before HTTP headers, during the summary response, or during a retry wait prevents a new checkpoint and primary replay. A provider response that ends unsuccessfully cannot become the new summary. Unstarted work stays unstarted. An already-dispatched mutation may have committed; record its result as unknown when it cannot be confirmed. |
| Session log reopen | A read preserves bytes. Reopening for append repairs only a proven final torn UTF-8 or JSON record, or restores a missing final delimiter on a valid record. Interior or complete invalid records fail without rewriting history. Verify with multiple appends and another reopen. A failed native resume reports that explicitly instead of starting a fresh conversation. |

The session log changes serialize cooperating repair and append operations.
That is not a lifetime multi-writer lock, an exactly-once tool protocol or a
power-loss guarantee. Keep the existing log format and check legacy log
fixtures as well as newly written sessions.

### Local verification

The app and sibling runtime were compiled from the working checkouts on
macOS using Rust 1.99.0. These were focused direct builds with the exact
cached third-party dependency graph, not clean release packages.

| Layer | Result | Observation |
| --- | --- | --- |
| Provider and HTTP transport | **PASS** 116/116 | 81 protocol checks, including six new terminal cases, and 35 transport and recorded-fixture checks. Chat and Messages keep explicit-stop compatibility. Three cassette request expectations were brought in line with the unchanged encoder; captured response bytes and matching rules stayed unchanged. |
| Runtime core and resume | **PASS** 206/206 | 130 core units, 42 run checks, 33 compaction checks and a persisted child-session resume. Cases include a torn multibyte tail, non-mutating reads, lock contention, preserved legacy logs, repeated appends, refusal to overwrite interior corruption, all three summary Stop boundaries and an unknown outcome after Stop during a dispatched mutation. |
| Standalone CLI | **PASS** 53/53 | The actual freshly linked CLI used scripted local traffic. Its incomplete one-shot turns exited unsuccessfully, and the dedicated no-change exit remained distinct. |
| App native harness and engine | **PASS** 36/36 | Seven native units, 24 harness fixtures and five engine checks. A corrupt native resume stays explicit, and an incomplete turn settles only its own running tool rows and does not publish its frame links. The GPUI library also compiled. |
| Actual Debug executable, headless | **PASS** 7/7 | Three Rust app/permission tests, three Python tool-result integrity tests, and a supplementary plain-text length-limit smoke. The latter made one local request, retained partial text, reported `errored` both over live RPC and in the journal, emitted no tool events and left the fixture byte-identical. |

The 418 focused checks used no live provider. The headless checks used the
new executable (SHA-256 prefix `4adf23059d5d`), not the pre-existing Debug
build. The existing Debug bundle was refreshed in place and its embedded
executable matched the tested hash. A fresh process and responsive QA socket
were verified with no live prompt. Final shared targets were 7,671,740 KiB
(app) and 6,799,344 KiB (runtime), both below 8 GiB.

No real user session was modified by the fixtures. These tests do not establish
Windows behavior, power-loss durability, a whole-turn deadline, arbitrary
remote mutation outcomes, or production release readiness.

### Live Debug smoke: completion, resume, and Stop

Use a regular Keel Debug QA chat for live checks, not the headless fixture.
Before each send, verify the native Keel harness, model ID
`openai/gpt-6-luna` and reasoning effort `max`. Use a disposable workspace
and synthetic inputs. Don't rely on inherited model defaults.

| Check on Debug build `4adf23059d5d` | Observed |
| --- | --- |
| Normal completion and read receipt | **PASS**. Luna Max returned the exact synthetic marker available only in the fixture. One built-in read succeeded inside a CodeV1 wrapper, and the fixture stayed byte-identical. |
| Reopen and continue | **PASS**. After switching away and reopening the regular chat, Luna Max returned the same marker without tools or any repetition of the marker in the new prompt. The native ID and log file were unchanged; the continuation appended to the intact prior bytes. |
| Stop and recover | **PASS**. Pressed the ordinary Stop control after live assistant prose began. Exactly one `interrupted` terminal appeared, with 495 characters of partial prose retained in the live stream and persisted run journal. No tool ran. The same chat accepted a follow-up and returned to `completed`. |

All four live turns used OpenAI GPT-6 Luna on Max. The persisted run journals
independently agreed with the live terminals. Reopen here means switching
tabs in the same app process. No provider fault was injected, and the live
Stop was during ordinary prose, not compaction. The controlled compaction
boundaries remain covered by the local fixtures above.

### Proposed release-candidate gate

Run this in addition to the offline app checks above. This is a manual
proposal, not an installed CI check or a claim about a published build.

1. Record the exact clean app and sibling runtime commits (the app's path
   dependencies do not pin either), the Rust toolchain, both lockfiles and the
   candidate binary hash. Check both shared build folders before and after
   builds on this Mac. Do not exceed either 8 GiB cap.
2. In the runtime checkout, run the locked offline protocol, route and core
   test suites and the CLI chat tests. Require no failures and no skipped
   required cases. Keep scripted and cassette traffic on loopback; run no
   live or recording tests. Keep request matching exact and preserve any
   existing recorded response bytes if the expected request shape changes.
3. Run the app gate against a freshly built headless binary from that pair.
   Require correct terminal states, zero unauthorized or repeated mutations,
   zero interrupted compaction replays and a reopen that preserves the valid
   history. Keep test data synthetic and compare independent persisted or
   fixture state, not just the final model text.
4. For an actual release, repeat the applicable offline smoke from the
   unpacked candidate on every shipped platform and exercise a previous
   release's session in a disposable profile. Record skipped live signals and
   platform checks separately. A local macOS Debug pass is not that gate.

A shared attempt budget and a streaming idle timeout still do not impose a
whole-turn deadline. Track that separately from these release blockers.

## Artifact verification

Grade the saved artifact, the verification receipts, and the assistant's
recap separately. A completed turn is not evidence that every requested
change landed or that tests ran.

- **Observed diffs.** In scoped Unix workspaces, a supported file tool can
  attach a bounded preview only if it observes the preimage or known
  absence and reads back the expected postimage. Compare file bytes and
  untouched sentinels independently of both the preview and the recap.
  Unscoped workspaces, oversized, binary or unreadable artifacts, ambiguous
  changed fragments, and mismatched readbacks can withhold the preview.
  Multi-file patches don't get a guessed first-file preview. A missing
  preview does not imply no edit.
- **Patch recovery.** A failure can happen before any write, after attempted
  targets have been verified back to their original contents or absence, or
  with effects still unknown. The tool checks acknowledged writes before
  restoring them and refuses to guess about remaining paths. This is not a
  promise of atomic multi-file rollback, race-free history, or metadata
  restoration.
- **Test commands.** A separate footer summarizes supported native runner
  receipts, currently simple Rust libtest and Python unittest commands.
  It distinguishes reported pass, failure, zero tests, not run, and
  unconfirmed. A recognized result before a later structured write or
  overlapping a write attempt is not current verification. The footer does
  not independently prove what assertions ran or that arbitrary shell
  commands left the workspace unchanged. An absent footer means there's no
  recognized verification receipt, not that no checks ran.

Run the existing integrity fixture and the observed-diff fixture against the
fresh headless executable. The former includes held-out negative controls for
invented success, unchanged sentinels, exact bytes, and stale checks. The latter
compares normalized write/edit and single-file patch bytes with persisted and
live diff receipts, including an oversized preimage that must not be rendered
as a newly created file.

```sh
python3 -B -m unittest discover -s scripts/tests -p 'test_harness_tool_result_integrity.py' -v
python3 -B -m unittest discover -s scripts/tests -p 'test_harness_observed_diffs.py' -v
```

### Artifact verification on Debug `bd68b9a1daa4`

124 focused checks passed: 38 tool/workspace checks and 45 core checks,
26 app-native/engine regressions, eight real headless app checks, and seven
pure acceptance controls. The fresh app used only scripted local providers
for automated integration. The existing Debug bundle was refreshed in place
from the tested executable; the installed hash matched, the new QA socket
responded, and the shared app and runtime targets measured 7,671,168 and
6,799,344 KiB respectively, below 8 GiB.

| Independent check | Result |
| --- | --- |
| Patch recovery | Verified no-write, complete byte restoration, residual or unknown effects, concurrent drift, and interruption cases in synthetic fixtures. The actual multi-file integration also retained its existing success and recovery contract. |
| Observed diffs | Persisted and live events agreed with independently read normalized write/edit and single-file patch bytes. A successful overwrite of an oversized preimage emitted no fabricated creation preview. Untouched sentinels remained exact. |
| Test evidence and false recap | A real local unittest runner fixture produced a pre-edit stale result, current pass, failure and zero tests. Its false recap didn't alter typed or persisted evidence. Separate checker controls reject invented success, stale verification, and byte or sentinel changes regardless of prose. |

#### Live artifact and recap

Two turns ran in a regular persisted Debug QA chat using
`openai/gpt-6-luna` with `max` verified before each send. They used the app's
local send path without switching the open tab.

- **Artifact, pass.** One native `apply_patch` changed `preview.dense` to
  `true`, and a subsequent native read confirmed the saved file. An
  independent byte check found the exact intended file, unchanged duplicate
  key in the other section, and an unchanged sentinel. The durable journal
  and reopened transcript mirror agreed on the exact old and new fragments.
  No shell or test call ran. The extra Steps events were presentation only.
- **First exact recap, fail on fixture wording.** The structured reply
  correctly identified the change and read-back, but used the literal
  value `"write not run"` instead of `"not run"`. The prompt had not delimited
  the value in “write not run if none ran.” This fails the exact-match
  check without indicating that the model claimed tests passed.
- **Plain-English follow-up, pass.** The model stated what changed, that it
  read the saved file back, and that it did not run tests. The follow-up
  completed without tools and left the file and sentinel unchanged.

This is one live artifact example, not a pass-rate estimate. Test-runner
receipt categories and failure/rollback boundaries were exercised offline,
not injected into the live provider.
