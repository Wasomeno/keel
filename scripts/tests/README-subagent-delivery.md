# Read-only source evidence delivery pilot

This is an **offline actual-binary mechanism gate**, not a live-model benchmark, proof of general task correctness, or evidence of a 100× improvement. It tests an opt-in frozen exact-source contract, an independent source check, and at most one targeted repair.

A verified receipt means only that every requested literal has one exact source line at the named relative path in the recorded file bytes. It does **not** mean that the parent chose the right requirements, that a source comment describes actual runtime behavior, or that the parent's final prose answered the user's whole question.

## Run

No build is performed. Supply trusted existing executables:

```sh
python3 -B scripts/tests/subagent_delivery_gate.py \
  --baseline /absolute/path/to/pre-pilot/keel \
  --candidate /absolute/path/to/candidate/keel \
  --seeds 0 1
```

The default runs three arms:

1. `baseline`: pre-pilot binary, legacy task shape.
2. `candidate`: new binary, same task plus the optional frozen delivery contract.
3. `no_gate`: new binary, same legacy task without the delivery contract.

Baseline does not receive an unsupported new field. Rejecting a new field in an old binary would be a capability check, not a quality improvement. A correct legacy answer is scored as correct by the external oracle, without requiring a feature it cannot provide.

All arms get the same task, source bytes, first scripted reply, model identifier and allowance for at most one repair. The candidate can use its extra repair when the source check fails. **This is not an equal-token/cost result.** Seeds vary ordering and one through-read input, not independent natural tasks. `--no-ablation` omits the `no_gate` arm for diagnosis. A subset cannot pass the full gate.

Artifacts go to a new short `/tmp/kdg-*` directory, or `--output /tmp/new-name` (must not exist). Exit codes: `0` full candidate gate passes; `1` a gate failure or incomplete subset; `2` an infrastructure/protocol problem. A bounded active run that hangs is a failure, not a pass or an excluded sample.

## Safety

- Reuses the predecessor quality runner's actual headless-binary, local Unix RPC and scripted loopback-provider transport.
- Every case/arm has a new disposable HOME, data/profile, work and temp directory. No signed-in profile, real provider key, user chat or installed GUI launch.
- Only synthetic fixture sources are written. The stale-input case deliberately changes its own disposable source after the worker starts. The outside-scope marker is also synthetic.
- Worker tool allowlist is `read` only. A cancelled run targets only a subagent in the fixture chat. Teardown targets only the runner's process group.
- No Cargo, cache cleanup, app packaging, push or publication.
- Proxy guards discourage external network access, but this is **not an OS network/filesystem sandbox**. Run only binaries you trust.

## Cases and independent checks

| Case | Required result |
|---|---|
| Correct first answer | Exact two required citations, no repair. A correct legacy answer also passes. |
| Wrong quote | One targeted repair, then exact citations and verified hashes. |
| Missing required row | One targeted repair, then all criteria exactly once. |
| Persistently wrong quote | Never delivered as successful; exactly one repair and no third attempt. |
| Source changed after freeze | Not verified, no repair against changed scope. |
| Parent-directory escape | Rejected before any worker request. |
| Cancellation | In-flight incomplete response stops, cannot become a successful receipt. |
| Through-read | Actual `read` tool calls fetch both source files; the scripted provider derives its answer from the returned numbered tool results. The port is generated per seed and not taken from a canned answer. One delivery attempt may contain two model rounds; those are not counted as two repair attempts. |

The oracle checks the exact whole source line, path, one-based line number, all criterion IDs exactly once, uniqueness of the literal match, source hashes, scope, repair count, receipt status, bounded request count, workspace inventory and no provider replay after reopen. It does not scan arbitrary text for a JSON object or trust a worker's `verified`/`Done` claim. Only the known runtime result envelope is parsed.

`direct-control.json` performs the same simple bounded literal lookup with no worker and zero model calls. It should solve this fixture too. The repair gate can demonstrate rejection and repair of bad worker evidence, **not an advantage over direct lookup** on this trivial task.

`manifest.json` records binary/script/fixture hashes, exact task inputs, cases, seeds and boundaries. Per-case output contains raw synthetic provider requests, RPC frames, process logs and the independent result. These artifacts may contain local paths; review before sharing.

## Check the checker

```sh
python3 -B -m unittest discover -s scripts/tests -p test_subagent_delivery_gate.py -v
```

Controls include a correct unverified legacy answer, fabricated quotes despite a `verified` claim, wrong/missing/duplicate citations, duplicate literal matches, wrong source hashes, altered frozen requirements, prose or nested JSON masquerading as a receipt, unlimited repair, false success after cancellation, missing runs and zero-model direct lookup.

## Next: small natural-work pilot, not a 100× claim

1. Freeze **two** real read-only repository questions and the source snapshot before running any arm. A separate evaluator chooses paths/literals without putting their answers in the worker brief. Questions requiring semantic conclusions must have those conclusions graded separately; exact-source receipts alone are insufficient.
2. Use three matched arms: direct work, ordinary delegation, verified delegation. Use the same real model and effort, source snapshot, visible task and total model/token/turn budget. Verify the intended model and effort immediately before each live send. Start with six total runs, not a large quota-consuming sweep.
3. Have an independent evaluator judge the **whole final user handoff**, not the worker or receipt alone: all requested facts present, citations exact, conclusions supported, no false success, no unexpected changes. Count safe refusal as safe but **unsolved**, not equivalent to successful delivery.
4. Report raw paired outcomes, repair attempts, human corrections needed, cost and inconclusive runs. Stop and diagnose any false verified result, changed scope, unauthorized tool use or regression. Do not spend more quota to average a blocker away.
5. Only expand to held-out tasks if the pilot improves complete accepted work over ordinary delegation without losing to direct work in usefulness or cost. A failure-rate multiplier requires a preregistered denominator, baseline failures, representative independent tasks and uncertainty bounds. Eight synthetic cases or repeated seeds cannot establish it.

No live provider or native UI verification is performed by this script. The pilot remains opt-in and scope-limited.
