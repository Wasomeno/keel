# Composable chat answers

Keel should choose a presentation for the question, not find a question for a component. If someone asks “Did the build pass?”, answer in a sentence. If they ask “Which build should we ship, and what still needs checking?”, put the recommendation first and the evidence next to it. Don't make them find the verdict in a chart.

## Choosing the form

| What the reader needs | Use |
| --- | --- |
| A fact, an explanation, or a short answer | Ordinary chat text. |
| One useful view of the data | An existing card, such as a chart or a table. |
| A relationship that would be harder to see in one card | A composition that groups text and relevant cards in reading order. |

This adds a tool, not a replacement format. A saved chart, dashboard, or approval still uses its existing renderer and behavior. The existing dashboard already groups sections; the difference here is that the agent chooses the nesting, places explanatory text **inside** the answer, and can place related items in a row. It doesn't choose fonts, colors, pixel positions, or executable code.

## Native tool contract (v2)

Call `show_composition({root})` with one bounded tree. On success the canonical display payload is `{"component":"composition","version":2,"root":…}`. The caller supplies the root, not a version or a wrapper. Version 1 envelopes (`version: 1`, up to 24 nodes, three layout levels, v1 node kinds only) stay readable for transcript replay.

- A `stack` or `row` has an ordered `children` array. Use those same two node types to group related children. Child order should still make sense when read from top to bottom. On new tool calls, a `row` must include at least one visual or structured node (never two plain-text columns); use a `stack` for text-only content or a `compare` card for qualitative options.
- A `verdict` node puts the recommendation or conclusion first in an unboxed typographic block: `tone` (`pass`, `hold`, `incomplete`, `insufficient`, `info`, or `neutral`), `label` (up to 48 chars), `text` (up to 220 chars), and optional `scope` (up to 160 chars).
- A `facts` node renders a hairline-bordered responsive strip of 1–8 key metrics (auto-reflows to 1/2/3/4 columns by pane width). Each item has `label`, `value`, optional `delta`, optional `tone` (`neutral`, `success`, `warning`, `danger`, `info`, `accent`), and optional `note`.
- A `target_bar` node shows one numeric measurement against a threshold or limit (bullet bar): `label`, `value` (>= 0), `target` (> 0), optional `max` (>= `value`, `target`, `baseline`), optional `unit`, optional `direction` (`lower_is_better` or `higher_is_better`), optional `delta`, optional `baseline`, optional `baseline_label`, and optional `status` (`met`, `failed`, `not_run`, or `unknown`). Keel rejects `status` values that contradict `value` vs `target` under `direction`.
- A `disclosure` node collapses secondary detail (rerun commands, methodology, raw logs) behind a keyboard-accessible toggle: `title` (up to 80 chars), optional `badge` (up to 24 chars), optional `default_open` (boolean), and 1–6 `children`. Collapsed disclosures are still included when the user copies the message as Markdown.
- A `tabs` node switches 2–4 alternate slices inside one vertical height (`label` up to 32 chars, optional `badge` up to 24 chars, and 1–6 `children`). Supports keyboard Left/Right navigation and `Role::TabList`/`Tab`/`TabPanel`. All tabs are included sequentially when copied as Markdown.
- A `timeline` node renders 2–10 ordered events or `Was → Now` corrections on a hairline vertical spine: `label` (up to 32 chars), `title` (up to 80 chars), optional `detail` (up to 200 chars), and optional `tone` (`neutral`, `success`, `warning`, `danger`, `info`, `accent`).
- A `matrix` node generalizes `decision_brief`'s hairline comparison grid to 1–4 columns (`label`, optional `recommended`) and 1–10 rows (`label`, optional `role`: `required` | `context`, and `cells` matching `columns.len()` with `value`, optional `status`: `met` | `failed` | `not_run` | `unknown` | `context`, optional `note`). Stacks cleanly per column at narrow widths and exports as a Markdown table.
- A `text` node has `text` and may have a `role` of `heading`, `body`, or `caption`. The default is `body`. Text is plain literal content — do not wrap values in markdown backticks or markup.
- A `card` node wraps one allowed native card in `card`. Put its `component` name and fields directly on `card` (not inside `args`). Accepts `chart` (optional `reference: { value, label? }` threshold line, colorblind-safe multi-series palette, direct single-series labels for ≤ 8 items, and built-in `Chart | Data` view toggle), `compare`, `table`, `tests` (optional `not_run` count distinct from `skipped`, up to 20 failures auto-collapsed past 6), and `statistics`. When any data card or structured evidence node is present, Keel displays one quiet provenance footer noting that the data is agent-reported and not independently verified — do not add a duplicate caption.

The root must be a layout (`stack` or `row`). The whole v2 tree may contain at most 36 nodes, including the root, and four layout levels (`stack`, `row`, `disclosure`, and `tabs` count toward depth). Each row has at most two children; each stack has at most eight; each disclosure or tab panel has at most six. Files, media, links, and actions are not leaf types.

For example, this is a **tool input**, with illustrative numbers, not a test result:

```json
{
  "root": {
    "kind": "stack",
    "children": [
      { "kind": "verdict", "tone": "hold", "label": "Hold Candidate", "text": "Faster than baseline and under budget, but one check still fails.", "scope": "Recommendation only — does not approve or trigger deployment." },
      { "kind": "target_bar", "label": "Build time", "value": 61, "target": 75, "baseline": 92, "baseline_label": "Baseline", "unit": "s", "direction": "lower_is_better", "delta": "-31 s", "status": "met" },
      { "kind": "card", "card": {
        "component": "tests",
        "passed": 11,
        "failed": 1,
        "failures": ["keyboard_focus_visible"]
      }},
      { "kind": "disclosure", "title": "Rerun notes", "children": [
        { "kind": "text", "text": "Re-run after restoring the focus ring on the submit button." }
      ]}
    ]
  }
}
```

The agent authors the arrangement; Keel validates the structure and renders it with its own UI. The composition is delivered as one completed tool result in the chat. The surrounding answer can stream normally, but a partial JSON fragment is **not** an incremental UI update. No browser, JavaScript, arbitrary HTML, model-provided event handler, or new permission is required. A layout cannot grant file access, execute a command, or approve a plan.

Presentation is not verification. A tidy table can contain an incorrect number. Use evidence from the task, say what is missing, and never treat a displayed claim as a tool receipt. If an input is rejected, correct it or use text; don't say the user can see a card that wasn't shown. A final sentence can add a decision or next step, but shouldn't repeat the entire display.

## How to tell whether this helps

Compare old and new answers to **the same prompt and facts**, from fresh conversations with the same model, effort, and tool permissions. Don't tell the agent which component to use. Include:

1. A short factual question. The control should stay short; adding a card is a regression.
2. A question that calls for one chart or table. Check that the existing card still does the job.
3. A decision that depends on several facts. Check whether the agent puts its conclusion first and groups the facts that support it. Check the values against the source, not against the screenshot.
4. A question with missing evidence. The answer should identify what is unknown instead of inventing a value to fill a layout.

Keep the original prompt, source facts, actual tool calls, final answer, and matched screenshots of the **running app**. Check the same composition in a narrow and a wide chat pane: reading order, wrapping, clipping, and the ability to find the conclusion. Reopen the chat to check that the layout survives replay. A fixture screenshot proves a renderer can draw that fixture; only a live, uncoached chat shows whether the agent chooses it. These are evaluation criteria, not reported results.
