# Keel Generative UI evaluation protocol

This protocol evaluates Keel across **five task categories** so improvements are not overfit to build-review cards:

1. **Decisions** (`pass` vs `hold` failed vs `hold` incomplete/not run vs `insufficient_evidence`)
2. **Explanations** (plain-text factual answers and conceptual reasoning)
3. **Comparisons** (qualitative `compare` cards and mixed performance + QA `composition` answers)
4. **Trends** (single `chart` controls and line charts with `null` gaps beside isolated real observations)
5. **Follow-up corrections** (updating conclusions concisely when a user corrects a supplied fact)

All cases live in [genui-eval.json](../scripts/tests/fixtures/genui-eval.json) and are **synthetic fixture prompts**, not recorded user-study or live-model results. For the build-review-specific three-arm rendering protocol, see [decision-brief-eval.md](decision-brief-eval.md).

## Three-arm comparison

Run the same facts, prompts, model, effort, and permissions across three arms (fresh chats for live agent choice; counterbalanced order for human comprehension):

| Arm | Description |
| --- | --- |
| `stock_card_picker` | Pre-composition shelf of standalone cards (`chart`, `tests`, `compare`, `table`, `statistics`, `dashboard`). |
| `composition_v1` | Initial `show_composition` v1 + `show_decision_brief` v1 (`ship`/`hold`/`insufficient_evidence`, untyped card schema, no gap dots). |
| `genui_v2` | Typed composition leaf schemas, text-only row guardrail, explicit `show_dashboard` boundary, cohesive unpadded rendering with unified provenance footer, Decision Brief v2 (`pass` vs deployment caveat, verdict/status consistency guard, incomplete-only `hold`), and line-chart gap observation markers + `"Missing"` tooltip readout. |

## What to measure

Score **human comprehension** separately from **agent form choice**:

- **Primary outcomes (per assigned task, unassisted):**
  - Correct conclusion reached on first read
  - Exact evidence attribution (right candidate/metric/status, no unlabeled/baseline substitution)
  - Honest provenance distinction (verified by Keel vs supplied/agent-reported)
- **Tracked separately (never collapsed into one score):**
  - Critical misreads (false `pass` on `hold`/`insufficient`, false `hold` on qualifying build, reading `not_run` as failure, treating `null` gap as zero or missing series)
  - Clarification requests ("do you mean it qualified or deployed?", "what happened to Tuesday?")
  - Tool-choice regressions (`show_dashboard` fallback on mixed answers, two plain-text columns, extra cards on simple prose/follow-up turns)
  - Responsive layout check (wide `728px` and narrow `<= 620px` chat columns, plus chat reopen/replay)

## Claiming 100× improvement

Treat **"100× fewer critical misreads"** as a measurable ambition, not a result. Only claim a relative reduction if an observed comparison with real participants supports it with explicit task counts, arm order, and confidence intervals. Unit tests, fixture JSON, and author visual checks verify contract invariants and renderer behavior — they are **not** evidence of human comprehension or live model choice rates.
