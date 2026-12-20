# Verified delivery pilot: checking a source citation

A subagent can quote a real line but get its location wrong. This pilot lets the
parent ask Keel to check the citation before handing it back. A passing receipt
means **the requested source lines matched**. It does not mean a feature works,
a fix is safe to ship, or the user's whole request is complete.

## When to use it

Use this for a fresh, read-only lookup in a known file where the parent can name
the literal to find. For example, “Find the line declaring the default port in
`src/settings.rs`.” This is not the right check for “Prove the app connects to
that port.” The latter needs an independent behavior test. If the job only
needs a known string and path, a direct lookup may be simpler than delegating.

The parent opts in on the task in `spawn_subagents`; there is no app-wide switch.
A call using this pilot must contain just one task; do not mix it with ordinary
tasks in the same batch. Example using an illustrative file:

```json
{
  "tasks": [{
    "brief": "Cite the line that declares the default port.",
    "read_only": true,
    "tools": ["read"],
    "delivery_contract": {
      "criteria": [
        {"id": "port", "path": "src/settings.rs", "contains": "const DEFAULT_PORT:"}
      ]
    }
  }]
}
```

The parent chooses the criteria before the worker starts. `contains` is a
case-sensitive literal that must identify exactly one line, not a test to run. The worker supplies the criterion ID, matching
path, one-based line number, and exact full line. Keel checks the evidence
against the source; a second model does not vote on the answer.

## What the receipt means

| Observation | What the parent may say |
| --- | --- |
| `status: verified` **and** `scope: exact_source_evidence` | “The requested lines matched the named files when checked.” Cite the lines. |
| No verified receipt: for example the file changed, the selector was ambiguous, or a valid citation never arrived | “I couldn't verify that citation.” Do not treat an unverified claim as false or publish it as confirmed. |
| The source line is valid, but the original question asks about runtime behavior | Report the line as evidence only. Test the behavior separately or leave it unresolved. |

The check is deliberately small: one to four criteria, named files only, no
shell or edits. The host captures the source before the worker runs and checks
it again when evaluating the answer. If a citation is repairable, the worker
may get one more attempt within the original budget; a repair is not a fresh
allowance. A receipt is not a guarantee about later edits. Tasks that omit
`delivery_contract` keep their normal behavior and do not return this receipt.

## How to judge whether it helps

Pair the old and new path on the same original ask and workspace. Keep the model,
effort and overall budget fixed. Count one outcome per **original job**, not per
criterion, child, attempt or passing assertion. Check the final handoff against
an independently prepared answer or artifact: did it meet the ask without
someone having to correct, resend or finish it? A wrong answer, a partial
answer or an unnecessary refusal on a solvable task still needs rework. An
in-budget repair that yields the right final answer is not user rework; record
the extra attempt and its cost separately. For genuinely unanswerable tasks,
score an accurate limitation as such, not as a completed lookup.

The [scripted delivery gate](../scripts/tests/subagent_delivery_gate.py) compares the legacy path and the candidate with the same
fixture and first worker answer. It also compares the candidate without the
check and direct mechanical lookup. It counts worker attempts and retries, not
observed human rework. A fixture pass cannot show how often people get better
answers. Report fixtures, live paired runs and normal desktop QA separately.
In a broader rollout, report what fraction of everyday jobs use the check and
what fraction of baseline rework it could actually prevent. The existing
[reliability gate](../scripts/tests/README-subagent-quality.md) checks execution
and history, not this user outcome. A claim of “100× fewer jobs needing
rework” requires a representative held-out comparison, both failure counts
and denominators, uncertainty, and no increase in false claims of completion.
Zero failures in a small sample is not evidence of a hundredfold improvement.
