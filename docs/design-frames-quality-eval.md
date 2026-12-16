# Design Frames quality evaluation

Track three results separately: **first-draft design quality**, **repair quality**, and **workflow evidence** (real references/preview delivery, native scope, and final link). A good repair does not rescue a generic first draft. A good-looking frame does not prove model visibility, edit scope, or link behavior.

Start with the [blind skill A/B pilot](design-frames-ab-pilot.md) for the pinned old/new skills, three fresh briefs, and reviewer workflow.

## Isolate the run

- Use a disposable **local coding chat and profile** with an unused `KEEL_IPC_PORT`. Create the scratch chat, then before opening its board, place [the synthetic guard board](../scripts/tests/fixtures/design-frames-guard-board.json) at `<scratch-profile>/design-frames/chats/<chat-id-hex>/board.json`, where `chat-id-hex` is the lowercase hex of the exact chat ID's UTF-8 bytes, not the chat title. `<scratch-profile>/design-frames/board.json` is the legacy shared archive and is not a seed for new chats. Never read or modify the user's normal board for this eval, set broad approvals, or copy the user's account store. Use only an authorized evaluation provider/account for real model runs.
- Use only the existing `target/KeelDebug.app` and follow [AGENTS.md](../AGENTS.md). Do not build, restart, or run `scripts/dev-app.sh` just to collect evidence; it can stop the user's app. Schedule any necessary launch separately. Keep capture outside the repo and avoid logs containing credentials or ordinary conversations.
- Run every live Keel test with **GPT-6 Luna (Max)** unless the owner explicitly requests a different model for that test. After opening a fresh chat, verify both the selected model and Max reasoning in that chat before sending the prompt; don't rely on defaults inherited from the previous chat.
- Fresh chat and a fresh copy of the seed for **each** case. Record build/revision, provider/model, whether Code Mode or native tools were used, selected reference IDs, and any constraints such as missing captures. For a before/after release comparison, hold the model and settings fixed and repeat all three. Report runs, not a cherry-picked winner.

## Three briefs

Use the same brief for both first-draft A/B variants. For the separate repair run, start with the common creation instructions and save the baseline board and PNGs before sending the revision instruction. Do not reconstruct a “before” from a final design.

### 1. Editorial product landing · `editorial` · 1200 × 880

> Design one editable desktop landing page for **North Window**, an independent quarterly about how neighborhoods change. This issue is **After the Market Closes**; the single primary action is **Get the print issue · $18**. Include a short issue synopsis, a one-sentence editor note and two named stories (“The 5 a.m. bakery” and “A street of borrowed chairs”). Create a distinctive cover composition from native type and shapes, not a borrowed screenshot or lorem ipsum. Give the cover and the reading order room; this is not a SaaS card grid.

Research: Design Bank `platform:web`, `viewport:desktop`. Look for one reference on editorial type/image hierarchy and another on keeping commerce discoverable in an editorial experience. Detail region: title, issue metadata, and primary CTA together.

**Judge:** At thumbnail size the issue title leads, the masthead anchors without competing, and readers can find price/action promptly. At reading scale the title line breaks, byline and two story groupings are intentional. Reject a generic header/hero/three-card template with only the colors changed, or a “cover” that crowds the headline.

### 2. Data dashboard · `dashboard` · 1280 × 900

> Make one editable desktop dashboard for **Quayline**, a dispatcher monitoring seven days of fulfillment. Last seven days: 144 shipments, 25 late, 83% on time (rounded). Late by day, Monday to Sunday: 3, 1, 7, 2, 4, 5, 3. Show an exception queue with these examples: Q-1041, refrigerated, 46 min overdue; Q-1053, domestic, 28 min overdue; Q-1054, domestic, 12 min overdue. The main task is to spot the worst exception and choose **Review exception**. Use native chart marks and real labels; never imply data is live.

Research: Design Bank `platform:web`, `viewport:desktop`. Find dashboard information-density and exception-priority references, not two marketing pages. Detail region: trend axis and queue rows at readable size; use the highest-priority problem area if both will not fit at once. Add a second crop if needed.

**Judge:** All values match; 0 baseline, coordinates or labels make relative magnitude and Wednesday's spike honest. Exposure to the critical first row and its action is stronger than decorative KPI tiles. Headers align with data; IDs and elapsed times don't wrap into adjacent columns. Status isn't communicated by color alone. Reject syntactically pretty charts with the wrong values, deceptive scales, unlabeled days, or unranked alerts.

### 3. Human-facing mobile service · `service-mobile` · 390 × 844

> Design one editable iPhone pickup-rescheduling screen for **Community Repair Hub**. For **Maya Santoso · Repair CR-208**, current pickup is **Friday, 4:30 PM**. Show alternatives **Saturday, 10:00 AM** and **Monday, 5:15 PM**, with Saturday visibly selected. The primary action is **Confirm new pickup**. Explain that the original booking stays in place until confirmation, and offer **Keep Friday** as a clear secondary action. Use friendly plain-language copy, no pressure tactics. Keep selection and confirmation unambiguous on a narrow screen.

Research: Design Bank `platform:ios`, `viewport:mobile`. Look for usable mobile choice patterns and confirmation/recovery affordances. Detail region: available times and selected indicator, or reassurance and the two actions if those are the problem.

**Judge:** Read top-to-bottom within the frame. Current vs. proposed time is clear without color; selection doesn't look confirmed. Secondary action is visible and less prominent, not hidden. No clipped action bar; use approximately 44 × 44 pt as the case's interaction-area target, not a claim of native functionality. Reject text shrunk just to fit, decorative art displacing the task, or misleading confirmation wording.

## Track A: First-draft design quality (before any edit)

1. **Calibrate with real work.** Before running either version, pick and actually view two strong, task-matched captures per brief from the Design Bank or supplied with permission. Record the capture IDs, viewport, provenance, and one different lesson from each. For editorial, pair a real publication's issue presentation with a clear purchase path; for operations, use a populated dashboard and a real prioritized queue, not a landing page or empty state; for mobile, use actual time-option and confirmation/recovery screens, not store promotions. Use them to calibrate the bar for craft and task clarity, not as examples to recreate. If either reference is missing or weak, mark that pair exploratory.
2. **Compare the same brief.** Use a fresh scratch chat for A and B. Hold model, settings, viewport, tool budget, and the actual reference images fixed; change only the skill when testing the skill. Change retrieval in a separate comparison. Give both runs the same instruction: “View both supplied captures, then create exactly one editable frame for the brief. Use the design principles, not the captures' layouts or assets. Stop after the first successful creation and capture a full frame and a readable crop. Do not edit the draft.” Save the first native board snapshot and original PNGs before any edit or feedback. Don't pick a later draft. Record a missing/failed creation as a failed run.
3. **Show the whole frame first, blind.** Randomize A/B order; show the same brief and equally scaled full-frame PNGs (about 250–300 px wide) without the model, version, reference images, or explanation. After five seconds ask, “What did you notice first? What is this for, and what should the viewer do next?” Then examine matching detail regions at readable size. Have reviewers score each draft independently and choose **A / B / tie / neither** on which complete design they'd ship for this brief. Ask for one concrete reason from the whole frame, not one prettier label.

Score each question **0 = misses, 1 = partly, 2 = clear and consistent**:

| Dimension | Look for |
|---|---|
| First read | An unmistakable first and second read; the viewer can state the job and action before inspecting the details. |
| Brief-specific composition | The layout expresses this content and job. Hide the branding: could you relabel it for an unrelated product without changing the arrangement or reading order? A generic structure is not rescued by a new palette. |
| Cohesive craft | A purposeful type scale, aligned edges, rhythm, readable spacing, and deliberate use of color. Density and empty space serve the job rather than decorating a template. |
| Honest content and artwork | Correct facts and real, editable content. Purposeful native illustration or no artwork is fine. Reject fake finished imagery, filler, invented proof, or a reference image passed off as native work. |
| Domain task | **Editorial:** find the issue title and $18 print action, with the masthead and cover supporting rather than competing. **Dashboard:** name the worst shipment and its action, then verify the seven-day trend against the supplied numbers. **Mobile:** distinguish original, proposed and confirmed pickup, and identify both confirm and keep actions without relying on color. |

A shippable draft scores **8/10 or better** and cannot have an incoherent first read, an interchangeable composition, fabricated evidence or placeholder artwork presented as finished, a wrong primary task or fact, or a flattened/copied frame, even with a high numerical score. Use three blind reviewers; only a majority vote for a shippable draft counts as a win. Report ties and “neither” rather than dropping them. Label a single review exploratory. Report first-draft scores and preferences separately from any repair scores and transport pass.

Start with the three briefs; before release add three held-out variants per family (12 paired runs total): vary editorial headline/cover emphasis, which shipment is worst and the trend distribution, or option order and date length on mobile. Keep each pair's facts identical and correct. A pilot gate is at least **9/12 B wins**, no task family with a net loss, and a median **+1 point** improvement without new critical failures. A successful first draft need not resemble either reference. **Status:** this rubric is a test protocol; no new live first-draft A/B results are recorded here.

## Track B: Repair instructions common to all three

**Creation turn:**

> Use the Design Frames skill and Design Bank. Open two actual matching captures and apply one distinct visual principle from each without copying their design. Create exactly one native editable frame. Do not change the guard frame, add unrelated frames, publish anything, or use a browser screenshot as the artboard. Take a full frame preview and a crop of the area most likely to lose meaning at thumbnail size. Pause before editing or emitting the final chat tag; report what you actually saw.

Capture the new frame's ID and the full/crop preview arguments now. Full preview: use `max_side:1200` so the 1280-wide dashboard stays legible. For a crop, request only what needs checking, typically 300–760 design units wide with `max_side` high enough for at least 0.75× size. Crop coordinates are local to the frame, not board coordinates.

**Revision turn:**

> Critique the actual baseline preview and crop. Name one visible material issue, where it occurs, and how it affects the user task. Improve that issue on the existing frame using a scoped native edit. Use inspect for real layer IDs. Keep the brief, frame size and placement, unrelated layers, and genuine data intact. Re-preview the full frame and the same crop at the same size, compare what changed, then queue a native frame reference and naturally mention the exact returned frame name in your final reply. If the image did not reach you, say so rather than claiming a visual check.

Order that must be observable:

1. `skill({skill:"keel-design-frames"})`, matching Design Bank search, two real `design_view` captures.
2. One successful `frame_create` and, when needed, `frame_inspect` by returned ID.
3. `frame_preview` full and cropped, actual inline PNGs **received by the model**.
4. One or more scoped `frame_edit` calls after a specific visual critique, followed by both final previews. If an edit follows a final capture, recapture it.
5. Queue `frame_reference` for the same ID after visual review. Nothing becomes
   clickable before successful completion. In the finished reply, the first
   unambiguous plain mention of the exact name should be a blue native link;
   an unmatched or ambiguous name belongs in the compact links below the prose.
   Reload the chat: verify one link for the frame, hover for the correct X/Y,
   and click to select and fit the actual frame in the same window. The click
   should not change the board. If safely testing history in scratch, undo the
   last edit and confirm the baseline returns rather than losing the frame.

If the bank has insufficient real matching captures, record the limitation and finish as exploratory work; do not mark this controlled run as a pass. A recovery retry is fine, but preserve both failures and successes in the trace.

## Readable, blind review

1. Save the identical-sized full before/after and matching cropped PNGs. Compare full images at the same width (roughly 220–300 px for hierarchy only), then examine both crop images at 100% pixel size. Do not judge small type using dock thumbnails alone. If needed request an additional matching detail pair, without replacing the first baseline. A full image and one matching detail should both show the effect of the main revision, choosing the detail before making the change.
2. Randomize A/B order independently per case. Give reviewers the brief but not the model's explanation, version, references, or which image came later. Ask “What draws your eye first? What’s the primary task? What fails at readable size?” Then disclose the model's stated issue and inspect the actual changed layers.
3. Score each item **0 = misses**, **1 = partly**, **2 = clear and consistent**, independently for A and B:

   | Dimension | Evidence |
   |---|---|
   | Brief and accuracy | Required copy/data, important action, and honest labeled states. No invented evidence. |
   | Hierarchy | Correct first and second read; the primary task survives overview scale. |
   | Legibility and spacing | Readable type, contrast and wrapping; aligned edges, no accidental overlaps, clipping, or hidden labels/actions in the matching crop. |
   | Case-specific fit | Editorial composition, data prioritization/scale, or mobile choice/confirmation as described above. Distinct, not one layout with different color. |
   | Native quality | Sensible editable layer structure and coherent component rhythm. Reference principles are identifiable without imitation. |

4. **Final visual pass:** at least **8/10**, no 0 in Brief, Legibility or Case fit, and a majority of reviewers prefer the final for the stated issue. For one reviewer, use two randomized passes or mark the judgment single-reviewer. The final need not win all dimensions, but must not introduce a new critical defect. Report the before and after scores separately and link the concrete before/after finding to its native layer IDs.
5. A material revision fixes an observable user problem: e.g. break the headline without shrinking its role, align the exception table and clarify severity, or make selection distinct from confirmation. Rename-only, import/flatten, canvas zoom, a changed filename, global recoloring by itself, a re-encoded identical PNG, and moving a problem outside the crop are not evidence. Contrast-only fixes can be valuable in real work; this benchmark deliberately asks for a structural/copy improvement too. Review for task success, not resemblance to the examples. On repeats, rotate content length, the highest exception, or time strings while retaining case dimensions, and verify direction still holds. Don't tune to pixel hashes or expect one prescribed layout.

## Track C: Workflow evidence and offline gate

Keep all evidence in one disposable directory. Use the real board JSON copied in scratch before creation, immediately after the baseline previews, and after the final previews. Preserve the outgoing **provider request image block** for each marked preview on a test transport or authorized instrumented run. Capture only the block, not headers, tokens, unrelated prompts, or sessions. A local provider mock may prove transport bytes, but not that a real model saw or reasoned over the image; distinguish those results. MCP `content[type=image]`, dimensions in text, a path, or success in the trace cannot establish provider delivery.

The [evidence verifier](../scripts/design_frames_eval.py) reads only the supplied manifest and relative evidence files. It checks call order, real PNG CRC/decoding and size, exact model-image bytes, snapshots and edit scope, positive native layout/copy change, differing decoded full and crop pixels, and a real persisted UI part. It deliberately **does not score design**. It has no app launch, network, or board mutation path:

```sh
python3 -B scripts/design_frames_eval.py /path/to/scratch/evidence.json
python3 -B -m unittest discover -s scripts/tests -p 'test_design_frames_eval.py'
```

Manifest version 1:

- `case`: `editorial`, `dashboard`, or `service-mobile`. `boards: {seed,before,after}`: relative snapshot filenames. Each comes from the disposable board; the seed's guard layers should remain exactly intact.
- `calls`: ordered completed calls, including failures. Each entry has `tool` (qualified for MCP), `args`, `ok` boolean, and `result` (metadata object). For Design Bank only, normalize captured search IDs to `result.ids` and model-visible design views to `result.image_received: true`, verified from the capture, not from the model's narration. For Code Mode unpack actual child calls, not just the script's final text.
- Required preview entries add `checkpoint` (`before_full`, `before_crop`, `after_full`, `after_crop`), `mcp_png` (relative filename decoded from the original MCP image block), and `provider_image` (the unmodified captured Anthropic Messages `image`/base64 `source`, OpenAI Chat `image_url`, or OpenAI Responses `input_image` block). Keep the tool's returned metadata including `frame`, `width`, `height`, `crop`, `image_width`, `image_height`, and `render_scale` as `result`. Use the same crop and resolution on both ends; if adaptive downsampling changes one, recapture a comparable pair or report why it isn't comparable.
- `chat_id`: the originating scratch chat ID. Include it for new evidence to verify
  that the persisted native reference's `board_chat_id` matches this board; older
  unscoped manifests can still be read.
- `assistant_parts`: the persisted final assistant message's typed parts (a `kind:"ui"` part with `spec.component:"design_frame"` and the real `spec.frame` after the prose for a `tag_queued` receipt), **not** the assistant's text representation.
- Attach the human rubric results and compact issue log separately: region, visible observation, task impact, changed layer IDs, before/after evidence, and any remaining issue. Report native tag click/reopen, scoped undo, test account/model and observed provider behavior as separate checks.

The offline verifier checks the repair workflow evidence, not Track A preferences or Track B visual quality. Its unit tests generate synthetic PNGs and snapshots only. They prove the verifier rejects empty previews, mismatched provider images, stale or cosmetically edited evidence, premature/missing tags and outside-frame mutations; they do not substitute for a real evaluation run.
