# Regular chat scrolling

## Reproduce

Use an idle regular chat at the bottom in KeelDebug. Leave the window active and keep its dimensions unchanged. Start with the left sidebar closed and a single empty launcher in the closed right panel. Run `python3 tools/bench_transcript.py --panels`. Add `--quick` to run just the three mixed workloads. Omitting `--panels` tests the current layout.

The script adds transient Markdown, waits 1.5 seconds and scrolls by 96 logical pixels 110 times in each direction, targeting a 12 ms interval. It checks the scroll position changes, verifies the panel states, and checks that the original rows return after cleanup. The timed section includes GPUI wheel dispatch and CPU draw. For streaming it also includes publishing a short assistant delta every fourth step, 56 updates per layout. The running case uses the debug live state with fixed content. Both simulate the agent locally.

## Round 1 — Component virtualization & invalidation (prior baseline)

One pass per layout, 720 px chat viewport height. Entries are p95 milliseconds scrolling up / down. Lower is better. The original build had no streamed-delta benchmark and was measured with both panels closed. The right panel shows Changes.

| Workload | Original closed | Round 1 closed | Left | Right | Both |
|---|---:|---:|---:|---:|---:|
| 1,200 paragraphs | 7.53 / 7.29 | 5.74 / 3.83 | 6.77 / 5.54 | 6.62 / 6.07 | 7.01 / 5.45 |
| 10 tables × 60 rows | 10.69 / 8.98 | 6.71 / 5.85 | 8.93 / 7.45 | 8.52 / 8.10 | 8.69 / 7.73 |
| 5 tables × 120 rows | 76.33 / 8.76 | 6.61 / 6.88 | 8.45 / 7.62 | 9.23 / 8.25 | 7.65 / 7.80 |
| 35 code blocks × 300 lines | 7.21 / 6.62 | 4.53 / 4.00 | 4.99 / 4.47 | 5.27 / 4.78 | 6.12 / 4.92 |
| Mixed | 10.71 / 11.23 | 7.89 / 6.60 | 8.24 / 6.75 | 8.03 / 7.63 | 7.83 / 7.14 |
| Mixed with running indicator | 9.00 / 5.45 | 9.44 / 6.18 | 10.42 / 7.42 | 10.34 / 7.27 | 10.86 / 7.79 |
| Streaming with 1,200 extra paragraphs | — | 10.52 / 9.40 | 12.59 / 11.87 | 10.94 / 10.13 | 12.59 / 13.13 |

Mixed repeats six paragraphs, a 30-row table and a 150-line code block 15 times. Across the six comparable closed-panel workloads, frames over 16.67 ms fell from 35 to 10 out of 1,320. The worst upward frame in the 120-row table test went from 170.51 to 28.91 ms.

| Round 1 layout | Frames over 16.67 ms out of 1,540 | Streaming frames over 16.67 ms out of 220 | Worst frame (ms) |
|---|---:|---:|---:|
| Closed | 13 | 3 | 39.97 |
| Left | 12 | 4 | 39.60 |
| Right | 13 | 4 | 39.11 |
| Both | 15 | 3 | 43.16 |

## Round 2 — Running-agent regression, table spikes & sidebar isolation

Root causes found with per-frame traces and macOS `sample` CPU profiles:

1. **Scroll-layer bypass during running turns (`crates/ui/src/view/transcript_list.rs`)** — Requesting animation frames from a `canvas` inside `list` tripped `gpui-fast`'s `invalidate::animation_frame_requested`, dropping the list scroll layer with exponential retry backoff (`8..256` frames) even after scrolling away. Replaced with a visibility-gated timer (`16 ms` finite transitions, `33 ms` ambient live rows) that checks visible rows outside `render()` (avoiding `note_offset_read`), stops when no moving row is visible, and avoids per-row `rc.toggles` scans.
2. **Table `due_for_repaint` spikes (`crates/ui/src/transcript.rs`)** — During `gpui-fast`'s periodic full overscan repaint (`REPAINT_AFTER_ADDED = 4`), 14 table chunks (`112` rows / `448` cells) registered 448 separate `TextSelectionHandle` entities, subscriptions, hitboxes, `border_r_1` quads, and 14 nested `overflow_x_scroll` containers. Switched each chunk to one `SelectableFlow` (with `\t`/`\n` copy separators; chipped cells still fall back to `inline_text`), skipped nested `overflow_x_scroll` when the table fits horizontally, and batched internal column dividers into one `canvas` using clamped flex water-filling (`table_col_dividers`).
3. **Sidebar streaming redraws (`crates/ui/src/view/sidebar.rs`, `crates/ui/src/view/main_pane.rs`, `crates/ui/src/notify.rs`)** — `render_sidebar` accounted for 187 / 266 (70%) of `KeelWindow::render` layout samples during streaming. Isolated it behind a push-driven retained `SidebarView` keyed on `sidebar_sync_key`. (A follow-up sample showed `SidebarView` dropped to 49 samples, still hitting its fallback `host.update` path intermittently — see Caveats.)

### Clean-build comparison (720 px viewport, `Window active False`)

Before (Round 1 code after clean rebuild, chat `8f149c71`) vs Round 2 Build A (timer-driven animation + table optimization + `SidebarView`, chat `8f149c71`) vs Round 2 Build B (push-driven `SidebarView`, chat `fd832ee1`). Entries are p95 ms scrolling up / down; lower is better.

| Workload | Closed (Before → A → B) | Left (Before → A → B) | Right (Before → A → B) | Both (Before → A → B) |
|---|---:|---:|---:|---:|
| 1,200 paragraphs | 11.66/6.52 → 6.39/6.53 → 7.42/5.28 | 15.03/7.92 → 8.18/5.29 → 13.27/7.10 | 6.25/5.69 → 13.34/7.72 → 8.66/6.48 | 12.29/7.65 → 10.88/7.06 → 14.44/8.90 |
| 10 tables × 60 rows | 14.31/9.35 → 7.80/4.77 → 7.39/5.81 | 18.21/11.52 → 7.80/5.83 → 16.48/7.89 | 9.90/9.21 → 13.56/6.25 → 9.25/6.06 | 15.47/12.24 → 11.29/5.64 → 15.45/8.64 |
| 5 tables × 120 rows | 12.83/9.57 → 5.04/4.26 → 7.02/5.14 | 16.86/11.71 → 7.82/5.32 → 13.26/8.15 | 9.40/9.09 → 11.19/6.42 → 7.55/6.54 | 14.76/12.57 → 12.61/8.21 → 13.85/8.25 |
| 35 code blocks × 300 lines | 8.71/5.83 → 4.02/3.35 → 4.36/4.43 | 10.73/7.41 → 5.49/4.44 → 11.07/6.21 | 5.35/4.56 → 7.24/4.72 → 6.54/7.60 | 10.28/6.86 → 9.01/6.23 → 11.70/8.51 |
| Mixed | 12.48/7.90 → 4.57/4.91 → 6.43/6.17 | 15.40/9.66 → 7.53/6.98 → 10.60/8.26 | 7.73/8.30 → 12.74/7.32 → 7.72/6.96 | 15.51/10.51 → 11.69/7.05 → 12.74/8.67 |
| Running indicator | 14.17/8.98 → 7.34/5.67 → 7.08/5.74 | 13.81/9.45 → 9.50/6.64 → 12.33/6.91 | 9.02/6.33 → 9.12/5.65 → 12.21/6.91 | 14.65/4.28 → 12.56/7.08 → 15.31/8.47 |
| Streaming (+1,200 prose) | 17.64/13.08 → 7.74/8.80 → 14.00/12.44 | 24.37/20.11 → 14.48/13.68 → 20.52/20.31 | 11.25/10.95 → 13.94/11.77 → 13.81/12.17 | 12.29/12.01 → 21.71/21.29 → 10.63/13.78 |

Notable Round 2 wins on retained passes:
- **Running indicator (closed):** `9.44 ms` (Round 1) / `9.00 ms` (original) → **`7.08–7.34 ms`** p95 (0 frames > 16.67 ms upward).
- **Large tables (`tables120`):** Round 1 closed `6.61 / 6.88 ms` (`max 28.91 / 39.97 ms`) → Build A **`5.04 / 4.26 ms`** (`max 16.19 / 22.74 ms`); Build B right open **`7.55 / 6.54 ms`** (`max 13.90 / 22.01 ms`, down from `39.11 ms`).
- **Build A closed & left:** only **5** frames > 16.67 ms out of 1,540 each (vs 13 / 12 in Round 1 and 23 / 58 in Before).
- **Build B right open:** only **4** frames > 16.67 ms out of 1,540 (0 > 16.67 ms in both streaming directions, `max 15.95 / 14.34 ms`).
- **Build B both open streaming:** **`3.72 ms` median / `10.63 ms` p95** upward (`0/110` frames > 16.67 ms, `max 14.71 ms`).

### Live OpenAI agent run (both side panels open)

In a new read-only chat (`faf07d18`, `openai/gpt-6-luna`) with a 967-row session (`live_stream` mixed fixture + `prose(800)` alongside the active turn), left sidebar open, and right Changes panel open (`status_end = Running`):

| Direction | Median | P95 | Max | Frames > 8.33 ms | Frames > 16.67 ms | Rows built |
|---|---:|---:|---:|---:|---:|---:|
| Up | 4.47 ms | 12.79 ms | 40.19 ms | 13 / 110 | 3 / 110 | 148 |
| Down | 4.28 ms | 10.38 ms | 22.02 ms | 8 / 110 | 1 / 110 | 83 |

*(Because `faf07d18` ran while OpenAI was actively executing its read-only tool turn, its `live_stream` rows were cleared before completion; no clean Round 1 live-OpenAI baseline exists because OpenAI returned HTTP 401 before sign-in.)*

## Round 3 — `SidebarView` ping-pong fix & `MessageActionsView` timer (final active-window results)

Two follow-up fixes finished the remaining Round 2 caveats:

1. **`MessageActionsView` hover fade off `window.request_animation_frame()` (`crates/ui/src/view/transcript_list.rs`)** — Replaced the hover fade's `window.request_animation_frame()` with a `16 ms` `fade_task` timer so held views inside `list` cannot trip `gpui-fast`'s `any_held_view` eligibility check and drop the scroll layer mid-scroll.
2. **`SidebarView` fallback ping-pong (`crates/ui/src/view/main_pane.rs`, `crates/ui/src/view/sidebar.rs`)** — Calling `cx.notify()` on `self.sidebar_view` inside `KeelWindow::render_sidebar_animated` ran while `draw_phase != DrawPhase::None`, which inserted `sidebar_view` into `inner.dirty_views` for the *next* frame (`f+1`) after `pending` was already consumed on frame `f`. That caused a perpetual `2:1` fallback ping-pong (`sb_renders/sb_fallbacks = 56/28` on `both` streaming, `61/31` and `60/30` on `left` streaming) latching `KeelWindow` on every streaming delta. Removing `cx.notify()` relies on `gpui-fast`'s write-during-render tracking (`written_since` on `sidebar_view`'s own `EntityId`) to rebuild `SidebarView` on the current frame without dirtying `f+1`.

### Active-window comparison (`Window active True`, 720 px viewport, chat `faf07d18`)

Entries are p95 ms scrolling up / down; lower is better.

| Workload | Original closed | Round 1 closed | Final closed | Round 1 left | Final left | Round 1 right | Final right | Round 1 both | Final both |
|---|---:|---:|---:|---:|---:|---:|---:|---:|---:|
| 1,200 paragraphs | 7.53 / 7.29 | 5.74 / 3.83 | 5.05 / 4.25 | 6.77 / 5.54 | 6.33 / 4.64 | 6.62 / 6.07 | 5.49 / 4.92 | 7.01 / 5.45 | 5.49 / 5.17 |
| 10 tables × 60 rows | 10.69 / 8.98 | 6.71 / 5.85 | 5.58 / 5.02 | 8.93 / 7.45 | 5.59 / 5.03 | 8.52 / 8.10 | 6.04 / 4.95 | 8.69 / 7.73 | 6.43 / 5.27 |
| 5 tables × 120 rows | 76.33 / 8.76 | 6.61 / 6.88 | 5.81 / 5.31 | 8.45 / 7.62 | 5.90 / 5.27 | 9.23 / 8.25 | 5.92 / 5.25 | 7.65 / 7.80 | 6.10 / 5.77 |
| 35 code blocks × 300 lines | 7.21 / 6.62 | 4.53 / 4.00 | 5.00 / 5.01 | 4.99 / 4.47 | 4.90 / 5.80 | 5.27 / 4.78 | 5.01 / 4.95 | 6.12 / 4.92 | 5.20 / 5.29 |
| Mixed | 10.71 / 11.23 | 7.89 / 6.60 | 5.68 / 5.12 | 8.24 / 6.75 | 5.76 / 5.16 | 8.03 / 7.63 | 5.60 / 5.21 | 7.83 / 7.14 | 6.14 / 5.23 |
| Mixed with running indicator | 9.00 / 5.45 | 9.44 / 6.18 | 7.64 / 5.44 | 10.42 / 7.42 | 8.43 / 6.02 | 10.34 / 7.27 | 7.75 / 5.18 | 10.86 / 7.79 | 7.87 / 5.38 |
| Streaming (+1,200 prose) | — | 10.52 / 9.40 | 7.99 / 7.88 | 12.59 / 11.87 | 8.53 / 8.34 | 10.94 / 10.13 | 9.65 / 9.73 | 12.59 / 13.13 | 8.79 / 9.51 |

| Layout | Round 1 >16.67 ms (/1,540) | Final >16.67 ms (/1,540) | Round 1 streaming >16.67 ms (/220) | Final streaming >16.67 ms (/220) | Round 1 worst (ms) | Final worst (ms) | Final `sb_fallbacks` |
|---|---:|---:|---:|---:|---:|---:|---:|
| Closed | 13 | 5 | 3 | 0 | 39.97 | 22.80 | 0 |
| Left | 12 | 6 | 4 | 1 | 39.60 | 22.10 | 0 |
| Right | 13 | 4 | 4 | 0 | 39.11 | 19.20 | 0 |
| Both | 15 | 3 | 3 | 0 | 43.16 | 21.90 | 0 |

- Total frames > 16.67 ms across all 4 layouts dropped from **53 / 6,160** (Round 1) to **18 / 6,160** (**−66%**). Streaming frames > 16.67 ms dropped from **14 / 880** to **1 / 880** (**−93%**).
- `SidebarView` streaming redraws dropped from `61/31` & `60/30` (`left`) and `56/28` & `56/28` (`both`) to **`0/0`** on every streaming pass, and **`0` fallbacks** across all 56 / 56 benchmark passes (`2` total `sb_renders` out of 6,160 frames: 1 in `both mixed up`, 1 in `both running up`).
- Mid-scroll `Mode::Extend` flip (`~2,534` rows built on `prose1200 up`): **`flip_at = None` in all 56 / 56 layout passes** and **10 / 10 repeated `prose1200 up` passes** (5 closed, 5 both open). On `both` reps 2 and 4, a single fallback (`1/1`) unlatched cleanly on the next rep (`1/0`) with no `2:1` ping-pong.

## Caveats

- All timings measure CPU wheel+draw in a debug build (`opt-level = 0` for Keel crates), excluding GPU presentation and display sync. Release-mode builds (`dist-mac.sh` / `bundle-mac.sh`) were not run per build policy.
- Earlier `~2,534`-row flips occurred with `Window active False` and before `MessageActionsView`'s `window.request_animation_frame()` was replaced by a `16 ms` timer; under `Window active True` in Round 3, all 66 / 66 passes stayed clean (`flip_at = None`).
- Targeted tests (`cargo t --lib -- transcript code_block trace_view chat_timeline wheel_frame`) passed **146 / 146** before the Round 3 edits (`MessageActionsView` timer and `SidebarView` `cx.notify()` removal). Re-running them after the final `main_pane.rs` / `sidebar.rs` edit is paused pending authorization to clear `target/debug/incremental` because `target/` reached `8,641,244 KiB` (`8.24 GiB`), above the 8 GiB budget. `git diff --check` passed cleanly on the modified files.
