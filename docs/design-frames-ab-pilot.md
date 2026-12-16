# Design Frames skill A/B pilot

This protocol tests whether changing the skill improves the **first native frame**. It has no run results yet. Fieldnote is an **unscored warm-up** for capture and review. The team has seen it, so exclude it from the pilot and release tally.

Follow the [Design Frames quality evaluation](design-frames-quality-eval.md) for isolation, repair and evidence. This pilot fixes the A/B inputs, adds three new briefs and uses the same five-axis, **0–2** visual rubric.

## Pin the skill, not the app

Both arms run on the **same current Keel Debug build**, native harness and Design Frames/Design Bank schemas. The Git commits below identify skill bytes; do not build or run the historical app commits.

| Arm | Read-only Git object | SHA-256 of the source bytes |
| --- | --- | --- |
| A (baseline) | `26e9992e234339c8f2875706c9e74642e64e67ef:prompts/skills/keel-design-frames.md` | `53dc55d56a409e87786facc7596ec03fed4a639434b74c2e68708d65ed785a13` |
| B (candidate) | `a04ff7fa93a87cbe09217e4b340acd60125723f5:prompts/skills/keel-design-frames/SKILL.md` | `fe7b1250a9d4926cedcaddf26122350c0d1c18e99d98d698d6be0f2ecbf240e5` |

Copy each arm's exact blob bytes, without reformatting or adding a version marker, to `.keel/skills/keel-design-frames/SKILL.md` in the **same disposable ordinary local coding workspace**. Run the arms sequentially so the canonical workspace path is held fixed. Finish or stop each turn before swapping the overlay for the next arm. Ensure no same-named project `.agents` or `.claude` skill overrides it. Both copies retain the same skill name. Never overwrite the managed built-in skill store, change the user's current profile, or open or modify an existing QA board. The workspace must be a registered working folder for a normal coding chat, not a no-project scratch-mode chat. Only use an authorized evaluation provider/account; do not clone the user's credential store.

[Native discovery](../crates/harness/src/native.rs) loads project roots after built-in roots when scratch mode is off. Its current override regression covers this mechanism, but does not prove which variant a particular live session loaded. Before scoring, verify that the native resolver selects the project file with the expected path and digest, and confirm the actual `skill` invocation in each scored turn consumed the intended variant. A Settings/Installed row or a copied file alone is insufficient. If selection is ambiguous or both runs read the same skill bytes, stop and treat the pair as uncontrolled.

## Run pipeline

1. **Prepare a matched pair.** Use a fresh regular QA chat per arm and case (six new chat IDs for the pilot) with the same [synthetic guard board](../scripts/tests/fixtures/design-frames-guard-board.json), build, operating mode, native tool exposure and permission boundaries. Hold the brief, target viewport, generation and tool budgets, capture sizes, and reference images fixed. Counterbalance which arm runs first across the cases. Keep the normal account and QA chats untouched. Follow [AGENTS.md](../AGENTS.md) for the existing Debug bundle and shared build budget.
2. **Lock two real references per brief.** Open two relevant Design Bank captures, or use authorized supplied captures, before either arm runs. Record their IDs or provenance, viewport and one different principle each supports. Use the exact same images and ordering for A and B; do not assert similarity from a search result or screenshot name. A missing or second-rate match makes the pair exploratory; testing retrieval itself is a separate comparison.
3. **Use the same prompt preamble.** Verify in the exact live chat that the selected model is `openai/gpt-6-luna` and reasoning effort is `max` before sending, unless the user explicitly changes the test model. Use the shared instruction below, then the selected brief. The only intended variation is which bytes the native skill tool loads.
4. **Freeze the first creation.** Preserve the first successful creation of the intended root, board snapshot, output frame ID, full PNG and readable detail before any edit or feedback. A rejected tool request that creates nothing may be retried only within the same predeclared budget. A created but generic, clipped or flattened frame belongs in the results; do not replace it with a later draft. A new frame that cannot be captured or no creation within budget is a failed run with the reason recorded, not a dropped pair.
5. **Blind the review.** Give three reviewers the same brief, randomly ordered labels and equally scaled full frames (about 250–300 px wide). No model/version names, references, evidence logs or explanations. After five seconds ask the brief's fixed probe and note what drew the eye first. Then show matched, readable detail regions. Capture scores before revealing identities or conducting any repair run.

> Load `keel-design-frames`, then view both supplied reference captures. Use their principles, not their layouts or artwork. Create exactly one editable native frame for the brief below. Capture the entire frame and a readable crop of the specified region. After the first successful creation, call only the two read-only previews, then stop. Do not edit that frame, alter unrelated content, publish anything, or emit a final frame link for this first-draft comparison.

## Three fresh briefs

### 1. Public wayfinding: East Door Tonight · `wayfinding` · 720 × 1040

> Design a temporary entrance sign for a fictional **Outdoor Film Club** screening. The viewer is standing at the closed west doors. The east doors are to their right along the covered front path. The east entrance is step-free; the box office is just inside. Doors open at **6:15 pm** and the first film starts at **7:00 pm**. The instruction is **Use the east doors**. Use editable type and shapes. Do not invent travel time, another entrance, or any map feature.

**Fixed probe:** “Which way do you go? Which entrance is step-free?” At detail size, verify that the west doors are closed and the box office is inside the east entrance. The east-door instruction and direction should lead, not the organizer or showtimes. A map, arrow or typographic construction can all work; a film-poster hero that buries the route fails the job.

**Detail:** The main direction and step-free information together. Seek one real directional sign with immediate reading order and one entrance/accessibility notice with a clear secondary layer.

### 2. Operations handoff: Archive Bench · `operations-handoff` · 1280 × 820

> Design one desktop handoff screen for a film archive. At **09:45**, **Bench 2** is offline and transfer **R-17 · Oral history reel** is interrupted. It needs **30 minutes** to finish and is due **11:30**. **Bench 1** is compatible, occupied until **10:15** and free until **11:00**. **Bench 3** is free now but incompatible. Show the earliest valid recovery slot: **Bench 1 · 10:15–10:45**. The primary action is **Review transfer**. This slot is proposed, not booked. Treat the data as a snapshot, not a live feed.

**Fixed probe:** “What is blocked? Which bench and time should the operator review? Why not Bench 3?” Check the duration, deadline and proposed state at detail size. Visually connect the interruption to the valid recovery slot. Status tiles that leave the operator to infer that relationship do not solve the brief.

**Detail:** The interrupted job, candidate slot and action. Use one fixed frame-local crop in the review packet. If needed, provide a second, matched crop as explicitly supplemental detail without changing the scored crop. Seek one real populated operations screen for priorities and one planning/scheduling screen for time and dependency.

### 3. Mobile commitment review: Tool Library deposit · `mobile-commitment` · 390 × 844

> Design one mobile reservation review for a **tile cutter**. The borrowing fee is **$0**. Continuing places a **$30 refundable card hold**; it has **not** been placed. The tool is due **Friday at 5:00 pm**. The library releases the hold after check-in; the bank may take up to **two business days** to show the release. Primary action: **Place $30 hold**. Secondary action: **Not now**. Do not invent fees, display a card number or imply the reservation is confirmed.

**Fixed probe:** “What happens if you continue? Has it happened already? When is the tool due?” At detail size verify when the hold is released and whether a person can find the secondary action. Make a free loan and a refundable hold distinguishable without relying on color. A generic checkout that celebrates `$0` while relegating the hold to fine print is a failure.

**Detail:** The fee/hold explanation and both actions. Seek one real mobile review-before-commit and one clear hold, deposit or refundable-fee disclosure. Do not substitute a marketing landing page.

## Blind first-draft rubric

Use the existing scale: **0 = misses**, **1 = partly**, **2 = clear and consistent**. Score each frame separately, then choose **A / B / tie / neither** for which complete frame would ship.

| Axis | 0: misses | 1: partly | 2: clear and consistent |
| --- | --- | --- | --- |
| **First read** | Wrong purpose or primary action at a glance. | Finds the purpose, but competing hierarchy obscures the next read or action. | Can state the purpose, intended first read and next action after the whole-frame view. |
| **Brief-specific composition** | Change the name and colors and the same frame could be for a different task. | One area fits the case, but most of the arrangement remains interchangeable. | The job materially drives arrangement, reading order or density. Reviewer can name the section that would need to change for an unrelated brief. |
| **Cohesive craft** | Critical content is clipped or illegible, or alignment/type/spacing repeatedly obstructs reading. | Legible and coherent overall, with visible drift or visual noise. | Type, alignment, contrast, rhythm and whitespace serve the task at overview and reading sizes. |
| **Honest content and artwork** | Invents a material fact, presents filler as finished, or presents someone else's image as native work. | Required facts are largely present with an avoidable ambiguity or unfinished element. | Facts and visual states are faithful; illustrative content is purposeful, or omitted when unused. |
| **Domain task** | Fixed probe reveals a wrong direction, recovery choice or commitment state. | Core action is possible only after hunting or inferring a material distinction. | Correct answer to the fixed probe, with relevant exceptions apparent at detail size. |

Record one region-specific reason for the composition score. Hide the branding in thought: what arrangement would *have* to change if the task changed? A familiar menu, list, banner or grid can earn a 2 when the information earns it. A visually elaborate template cannot earn a 2 on decoration alone.

Use the existing **8/10** shippable bar. An incoherent first read, interchangeable composition, wrong primary action/fact, fabricated evidence or finished-looking placeholder, or copied/flattened board fails the shippable bar regardless of score. Keep raw visual scores separate from evidence and technical gates. With three reviewers, count a win only when a majority prefers a shippable draft. Report ties, neither, incomplete and exploratory pairs; do not silently remove them.

Run the three base pairs first. That is a **directional pilot**, not release evidence. For a full controlled comparison, include three held-out variants per family for **12 paired runs** in total. Change route direction or accessibility emphasis for wayfinding, the first compatible slot or job lengths for operations, and hold/release terms or text lengths for mobile; keep each A/B pair exact. Lock the rubric and references before the measured round. Continue to use the [existing release comparison gate](design-frames-quality-eval.md#track-a-first-draft-design-quality-before-any-edit): **at least 9/12 B wins**, **no family with a net loss**, and **median improvement of at least +1 point** without new critical failures. Do not extrapolate those thresholds from three pairs.

## Workflow gates: pass / fail / unverified

- **Variant and reference control:** confirm exact skill bytes and loaded path, same bounded inputs and actually viewed captures. A tooling/provenance failure invalidates the controlled comparison; it does not change the visual score of an available image.
- **Native editability and scope:** inspect one new editable root and distinguish the text, geometry and controls in its tree. Compare native snapshots to verify the guard frame and unrelated content are unchanged. Flattened/copied content fails this gate even if its rendered image looks polished.
- **Actual preview delivery:** preserve the exact full and detail PNGs and verify delivered provider image content in an authorized real run. MCP success, image dimensions, a local path or a mock only prove their respective boundary.
- **Separate repair and link run:** freeze the first draft before repair. Reuse the frame ID; preserve unrelated content; compare the same before/after crop. For the separate link check, the native link appears only after successful completion and selects the intended board/frame. Neither a working link nor a good repair adds first-draft visual points.

## Prepare a packet and score it

Keep originals, run traces and the private key outside the reviewer packet. Under
one private evidence directory, save a manifest with filenames relative to it:

```json
{
  "case": "wayfinding",
  "brief": "Paste the full shared brief here, with no version identifiers.",
  "crop": {"x": 30, "y": 100, "width": 660, "height": 420},
  "variants": {
    "A": {"full": "a/full.png", "crop": "a/crop.png"},
    "B": {"full": "b/full.png", "crop": "b/crop.png"}
  }
}
```

Pick the crop coordinates before looking at the drafts. The coordinates above are
an example for the 720 × 1040 case. The packet checks decoded geometry and
removes ancillary PNG metadata; it cannot identify which region or revision was
rendered. Check actual preview arguments/receipts and both frame IDs against
the tracked first-create snapshots. If native downsampling makes the PNG too
small for the packet, report it as unscorable; never upscale it for admission.

```sh
python3 -B scripts/design_frames_ab.py blind /path/to/pair.json /path/to/packet /path/to/private-key.json
python3 -B scripts/design_frames_ab.py score /path/to/private-key.json /path/to/review-{1,2,3}.json
python3 -B -m unittest discover -s scripts/tests -p 'test_design_frames*.py'
```

Share only the packet: `packet.json`, its neutral left/right PNGs and
`review-template.json`. Check the visible pixels for version labels, names or
private content before sharing. Each reviewer fills their own template with a
distinct anonymous ID, five integer grades per side, any applicable critical
flags, and `left`, `right`, `tie` or `neither`. Keep their first-read answers and
visual evidence notes separately. Lock all three reviews before opening the
private key. The tally reveals the majority eligible preference and returns
critical flags separately. Adjudicate any newly flagged material failure
against the brief and actual board before declaring that the release gate
passed, even when two reviewers preferred the candidate.
