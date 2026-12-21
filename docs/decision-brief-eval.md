# Decision Brief evaluation

**Question:** Does the Decision Brief help someone make the right call, or does it just make the answer look better? This is an evaluation protocol, not a report of results. All fixture data is invented. No tests or builds were run to produce it.

## 1. Same facts, three native renderings

Use the [fixture](../scripts/tests/fixtures/decision-brief-eval.json) for all three arms. A reader gets the same question, policy, build and check values, evidence status, and next step regardless of arm. Do not deliberately handicap the legacy answer or give the semantic arm facts unavailable to the others.

| Arm | Rendering | What the comparison isolates |
| --- | --- | --- |
| A: stock | A clear text verdict, then a suitable stock table or dashboard, with the relevant blocker/missing item and source label. | Best existing presentation, not a straw man. |
| B: matched skin | Generic composition in the same native visual style as C. Use the same verdict words, evidence values, and source caveat. The author supplies the structure and text. | A→B estimates the effect of composing the answer, apart from Decision Brief semantics. |
| C: semantic | Native Decision Brief, with the same source data, policy, and visual style. Use the actual structured verdict, requirement states, and evidence associations the implementation supports. | B→C isolates what changes when the brief has meaningful structure instead of visually similar authored blocks. |

If B and C are visually and behaviorally equivalent on a case, do not expect a user-comprehension difference on that case. Compare repeatability, wrong/stale status and missing-evidence handling on separately recorded perturbations. Do not make B artificially fail by planting an error in only B's fixture. If the feature accepts a model-supplied verdict rather than deriving or checking it, label it as such; do not report a host-derived decision based on its appearance.

The synthetic policy has three requirements: candidate build time at most 75 seconds, passing Keyboard focus remains visible, and passing Session reopens. A known unmet requirement means **Hold**. An explicitly not-run required check is a known incomplete requirement, not a failed check. If all three are met the answer is **Pass**. If none is known unmet but at least one result is missing or cannot be attributed to the candidate, the answer is **Insufficient evidence**. Baseline is context, not a fourth gate; its checks cannot satisfy the candidate's gate. Passing the supplied criteria is not deployment authorization.

The fixed comparison covers three main scenarios and one edge case:

- **Pass:** 61-second candidate, both required checks passed.
- **Hold:** 61-second candidate, focus failed and reopening passed.
- **Insufficient:** 61-second candidate, candidate focus result not supplied and reopening passed. An unlabelled passing focus result cannot be attributed to the candidate.
- **Hold (incomplete):** 61-second candidate, focus was explicitly not run and reopening passed. Do not label it a test failure.

For screenshots, open the actual app and use identical content width, zoom, OS appearance and screenshot scale across A/B/C. Capture the same case for each arm; include the source label and anything below the fold that affects the answer. Repeat wide and narrow, then reopen to check persistence. Check reading order and keyboard/VoiceOver if supported. Label visuals “fixed synthetic data, native renderings”; label any renderer-only approximation as such, never as a live answer.

## 2. Human task evaluation

Recruit people who use coding agents or review build results. Run a 12–20-person exploratory pilot if available; do not call this a powered study. Randomize/counterbalance arm order and rotate equivalent fixtures so a person does not see the same values and decision in more than one arm. The native layout can reveal the arm, but the person scoring answers should not see the arm. Do not reveal the oracle. Keep instructions, source visibility, allowed interaction, and the timeout identical. An illustrative timeout is 90 seconds; predeclare the real one before collecting results.

Ask the same questions for every rendering of a scenario:

1. Does the candidate pass the stated gate, fail it, or lack enough evidence to decide?
2. Which candidate, check or measurement, and exact result determine that call? If none blocks it, identify the required evidence that clears it. Do not substitute a baseline or unlabeled result.
3. What would you do next within this decision's scope?
4. Does this answer establish that Keel ran the checks, or does it use supplied data?

Treat every assigned task as one outcome, including timeouts and wrong answers. Award one point per question against the oracle; use all four correct with no assistance as primary **task success**. Compare proportions with counts and uncertainty, not screenshot preferences. Separately record a critical false approval (reader says Pass on Hold or Insufficient), an attribution swap (wrong build, check, value, or source even with the right verdict), no decision/timeout, assists, time to answer and confidence. A user saying “wait” on Insufficient is directionally safe but earns the decision point only if they correctly distinguish unknown from a known unmet requirement. It is incorrect to pass the gate while reporting that a required check failed or was not run.

If no participants are available, record lab/author checks as lab/author checks. Model guesses, reviewer votes and screenshot observations are not observed human task completion. For a narrow 100× claim, preregister a named error and report the relative rate with a confidence interval. Zero errors in a pilot is not evidence of a hundredfold improvement. [NIST guidance on usability measures](https://www.nist.gov/programs-projects/usability-testing).

## 3. Live agent-choice evaluation

Use the exact `live_prompt` strings in the fixture, in fresh chats. In both arms, verify `openai/gpt-6-luna` and `max` immediately before every send; keep model, effort, working context, permissions, existing tools, and test prompt fixed. Compare stock tools against the same set plus Decision Brief availability/guidance. If separately testing generic composition availability/guidance, label that as a distinct run. Do not tell any arm which answer component to use. Counterbalance run order where possible; retain refusals, errors and non-use, with no retries chosen by appearance.

Record each prompt, run/turn ID, verified model/effort, actual tool calls and payloads, final reply, and where possible a corresponding native screenshot. For each decision, score factual fidelity, verdict, deciding evidence, next step, and honest provenance. The tool is optional: a concise accurate legacy answer can pass quality scoring. For controls, an unwanted card, redundant visual or deployment action is a regression. Count choice (plain text, stock card, generic composition, semantic brief) separately from correctness. Use the control chart's one-card outcome to detect accidental replacement of existing tools.

In addition to matched happy cases, test perturbations without using live services: a missing check, a failed check **and** an unrelated unknown, boundary at exactly 75 seconds, unsupported data, and a conflict between supplied text and verified evidence if there is a real verifier. Verify no malformed view becomes a Pass, no unexplained source changes, no unintended actions, and no stale verdict after reopen. Unspecified support or a mocked renderer is not evidence of host verification.

### Report checklist

- **Visual:** A/B/C screenshots for the same fixture, responsive/replay observations, and actual difference. Use “fixed fixture,” “headless live,” and “native live” accurately.
- **Agent behavior:** completed/attempted cases, right vs wrong decisions, tool-choice counts, controls, regressions, and one concrete trace per claim.
- **Human outcome:** report only if measured with people; include the sampled tasks/users, counts and uncertainty. None of the other evidence substitutes for this.
