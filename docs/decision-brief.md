# Decision brief pilot: choosing between two builds

When someone asks which of two builds to ship, lead with the recommendation. Put the facts that could change that recommendation directly below it. If the answer is clear from a sentence, use a sentence. This pilot is for a choice that is easier to understand when the same evidence is lined up for both candidates.

## When to use it

| Decision | Use it when |
| --- | --- |
| `ship` | The preferred build meets the requirements given in the task, and the evidence supports the recommendation. Name the build in the takeaway. |
| `hold` | A known blocker prevents shipping. Name the affected build and the next check or fix. An unperformed test is a blocker only if the task's policy explicitly makes it one; it is not a test failure. |
| `insufficient_evidence` | A missing or unattributed result prevents a responsible choice, and nothing already requires a hold. A required check that wasn't run ordinarily falls here. Name what would resolve the uncertainty; don't guess or mark it passed. |

This is a recommendation, not a release gate. Keel doesn't infer project policy from a green check, score or total. For example, one failed mandatory check can outweigh dozens of passing optional checks. Keep `Not run`, `Failed`, and `No result available` distinct. Don't score the builds on different requirements as if the scores were comparable.

## Tool contract (v2; v1 readable for replay)

`keel-ui__show_decision_brief` takes a decision, a one-line takeaway, two candidates, and one to four evidence rows. Each candidate has a stable `id` and a display `label`. Bind every evidence cell and blocker to its candidate ID, never to its position or display name. Each row has exactly one cell for each declared candidate. The tool normalizes cells into candidate declaration order before display.

- **`decision`:** `pass` (meets stated criteria — recommendation only, **never** permission to deploy or a release action; v1 `ship` remains accepted as a replay/input alias normalized to `pass`), `hold` (requires at least one concrete blocker or `failed`/`not_run` required cell), or `insufficient_evidence` (requires at least one unknown).
- **`provenance`:** `user_supplied` (data pasted/stated in the prompt) or `agent_reported` (default; derived from agent tool output). Host-verification values are rejected.
- **`metrics[].role`:** optional `required` or `context` (baseline/informational).
- **`metrics[].cells[].status`:** optional `met`, `failed`, `not_run`, `unknown`, or `context`. `pass` is rejected if any non-context cell for the selected candidate is `failed`, `not_run`, or `unknown`.
- **`blockers[].kind`:** optional `failed`, `not_run`, `unmet`, or `other`, so an incomplete required check is never rendered as a test failure.
- For `pass`, supply `selected_candidate_id` with an exact declared ID. Omit it for `hold` and `insufficient_evidence`.
- Optional `blockers` are a list of `{candidate_id, description, kind?}` entries. Optional `unknowns` are plain strings; `insufficient_evidence` requires at least one. Each list allows up to four entries.
- IDs use lowercase ASCII letters and digits, with hyphens or underscores allowed after the first character, up to 32 characters. IDs and display labels must be distinct within their respective pairs. Maximum lengths are 64 characters for labels, 80 for cell values, 180 for blocker descriptions and unknowns, and 220 for the takeaway.

Example **tool input**; names and results are illustrative:

```json
{
  "decision": "hold",
  "takeaway": "Hold Harbor 13; reconnect failed. Keep Harbor 12 as the fallback.",
  "candidates": [
    { "id": "harbor-12", "label": "Harbor 12" },
    { "id": "harbor-13", "label": "Harbor 13" }
  ],
  "metrics": [
    {
      "label": "Reconnect",
      "cells": [
        { "candidate_id": "harbor-13", "value": "Failed: duplicate save" },
        { "candidate_id": "harbor-12", "value": "Passed" }
      ]
    }
  ],
  "blockers": [
    { "candidate_id": "harbor-13", "description": "Fix duplicate save and rerun reconnect." }
  ]
}
```

The output is a native display payload with `component: "decision_brief"` and `version: 1`. The model does not supply those fields. Optional empty sections should not take up space. This is a separate tool, not a new child type inside arbitrary compositions; standalone cards and older messages keep their own rendering.

A brief carries **reported evidence**, not a verified receipt. Binding results to candidate IDs prevents display mixups, not model misattribution. No part of the brief can launch a test, ship a build, switch branches, grant access, or approve a plan. Text is literal, and the pilot adds no model-provided markup, links, code, or actions. Only a future host adapter independently matching a run to an exact candidate and check could provide that kind of verification. Until then, never use this card to claim Keel verified a test or release.

## What to verify before rollout

- **Better judgment:** In fresh chats use the same model, effort, permissions, prompt and source data for each baseline/candidate pair. Don't tell the agent to use the tool. Blind-grade the verdict, candidate attribution, source facts and next action before looking at layout. Include a simple control, a blocked candidate despite better totals, a required run explicitly not done, and missing or conflicting evidence.
- **Stable meaning:** Reverse candidate declaration and cell input order separately. A blocker follows its candidate ID, and the recommendation never changes because of display order. Invalid duplicate or foreign IDs should fail cleanly, without a misleading brief. Compare the actual tool payload and final answer with the fixture facts.
- **Readable in the real pane:** Keep the takeaway most prominent, use normal Keel type and spacing, and avoid dashboard chrome. At wide and narrow widths, including with the right panel open, check wrap and reading order, light and dark themes, and larger text. Check keyboard navigation in the surrounding chat; read-only values should not add surprise tab stops. Check that copied text and reopened conversations preserve the candidate labels, values and reported status.
- **Honest evidence:** Save matched native screenshots and the live tool trace separately from any fixture capture. A fixture can show that the UI draws a known input; it cannot show that the agent chose the right form or that a real test passed.

These are pilot checks, not results. This document does not report live desktop, width, keyboard or behavioral verification.
