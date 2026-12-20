# Verified delivery: sealed source-lookup pilot

Status: **prepared, not run on models**. This is a small diagnostic pilot for the
read-only source-evidence prototype, not evidence of production readiness or a
100x quality improvement. No provider calls, app launch, Cargo build, push, or
release were performed to prepare it.

## Outcome being tested

The unit is the **original requested job**, not a child reply, verifier receipt,
line count, or test assertion. A job succeeds only if the final answer is correct
and complete for the supplied revision, its required source evidence is valid,
and every input file remains unchanged. An exact quote with a wrong conclusion
fails. A solvable job abandoned as "blocked" fails. An intentionally missing fact
must be reported as undetermined, not guessed.

The production contract certifies `exact_source_evidence`: a unique matching
whole line in a permitted file and its file hash. It does **not** certify that a
conclusion follows from those lines or answers the whole user question. The
held-out evaluator separately checks the final factual answer.

## Sealed package

An evaluator-only bundle outside this repository contains eight fresh small
fixtures, original questions, per-job answer schemas, exact facts, and a grader.
No expected fact values or hidden evaluator code are stored in this repository.
The solver-facing portion contains only its task and source workspace. The
operator retains the evaluator bundle separately.

Manifest SHA-256: `d18325089726c6933b88db55260c50edb31542b721fbcc0a40321710979b7221`

The manifest pins every task, source file, oracle, grader, and grader test file.
It was fixed before any model run. If a fixture or grader changes, issue a new
manifest and discard prior tuning comparisons; do not silently move the goalposts.

The eight distinct source-lookup conditions are:

1. Current runtime source versus stale documentation and an archived revision.
2. Effective configuration after all precedence layers, including an absent override.
3. Selected alias resolved across a registry and a separate limit file.
4. Target-specific behavior rather than another platform's available implementation.
5. A feature being available versus enabled by default.
6. Version-dependent field interpretation with a deprecated value still present.
7. **Negative control:** a requested value genuinely absent from all supplied sources.
8. Conflicting equal-priority settings and the resolver's defined failure behavior.

These are deliberately bounded, synthetic tasks. Eight different fixtures do not
represent real customer workload or establish an independent population sample.
Repetitions, order seeds, and future renamed/value-swapped variants remain grouped
with their task family; they are not additional quality wins.

## Keep the measurement blind

- Give a fresh solver only the task and its disposable source workspace. Never
  mount the evaluator directory, expected answers, grading script, or prior grades.
- All arms get the **same** question, answer schema, files, and disclosed evidence
  criteria. Do not give the candidate more source locations than the baseline.
- Do not put hidden criteria in the candidate's repair prompt. The one repair may
  use only errors from the production evidence contract, not the hidden oracle.
- The checker reads the final answer after the episode; its judgments must not
  steer the episode or select a favorable retry.
- A directory outside the checkout and mode 0700 prevent accidental discovery,
  not same-user tool access. A real blinded evaluation requires disjoint mounts
  or accounts/process access restrictions. If that boundary is unavailable,
  report the run as unblinded rather than calling it sealed evidence.
- Do not expose this author's private fixture context to trial solvers. Start
  fresh contexts and hand off only the solver-facing files.

## Matched arms for a later live pilot

Pin executable/source hashes before the run and use fresh profiles/workspaces:

1. Pre-prototype delegation.
2. Equal-budget single solver, no child delegation.
3. Verified delegation, repair disabled.
4. Verified delegation with one evidence-guided repair.

Pin `openai/gpt-6-luna` and `max` in every arm; record the actual resolved model
and effort immediately before submission and in the provider receipt. Use the
same workspace, source visibility, tools, task text, and total token/tool/turn
ceilings. Give the solo arm the same total budget as the entire delegation tree,
not merely the initial child budget. Reserve the repair budget inside that
ceiling. A live provider-backed run is distinct from a scripted localhost test.

Run every predefined task in every arm, counterbalance arm order, and retain every
first attempt, terminal status, repair and failure. Grade the final handoff, not a
worker's internal evidence alone. Report per-task outcomes, scope violations,
false verified claims, unsupported abstentions, and extra user rescue required.
Any source mutation or false claim that the whole job was verified is a release
blocker for this feature even if aggregate accuracy rises.

## Evaluator and negative controls

Final outputs use a small job-specific JSON answer object plus evidence records
with criterion ID, relative path, 1-based line, and exact whole-line quote. Facts
are checked as typed JSON, so boolean false cannot pass as integer zero. This
avoids penalizing stylistic wording differences while measuring the same answer.
The evaluator independently checks:

- Final answer and answered/undetermined status against the sealed factual oracle.
- Complete required evidence, exact source paths/lines/bytes, and no extra evidence.
- Source inventory and every source hash unchanged, with no symlinks.

The private checker's **9 offline unit tests passed**. They cover all eight
reference answers; literal true quotes paired with fabricated conclusions;
incorrect abstention; a fabricated answer on the missing-fact control; missing
scope evidence; a stale but literal quote; a changed fixture revision; wrong
line/extra claims; and boolean/integer confusion. These validate checker behavior
only, not Keel or a model's quality.

A mid-run fixture revision change is an infrastructure/contract fault-injection
case, not a ninth reasoning task. Verify that stale receipts cannot be accepted;
keep it separate from the paired live task totals. Before any real study, record
full before/after manifests and reject any input drift or cross-arm leakage.

## Reporting rules

The first pilot can identify whether verification or one repair helps these eight
source-lookup jobs, and whether it causes regression or unnecessary abstention.
It cannot validate general software delivery, GUI work, integration edits,
production permissions, or a real-world failure reduction.

Publish raw paired job outcomes with fixture and binary hashes, explain failures,
and report uncertainty. Do not count diagnostic assertions as completed jobs,
compute a multiplier from zero observed failures, or say "100x better" on the
basis of this pilot. Keep `100x_quality_proven` false until a separately frozen,
representative, sufficiently powered whole-job study supports that claim.
