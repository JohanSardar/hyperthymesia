# Hyperthymesia Interpretation Harness: Spec

Status: 2026-12-23, written from the grill.

## 1. Goal

Hyperthymesia records continuous Mac and iPhone activity, then turns each 30-minute window into timeline episodes, tasks, and a summary. Today's live pipeline (`replica-v11` on `gpt-6.1-sol`) over-fragments work into micro-episodes, emits noisy standalone episodes for passive phone telemetry (such as stationary motion), and does not yet reason reliably across conflicting Mac and iPhone signals or run on `gpt-6.3-astra` fast mode.

This work builds an iterative, evidence-grounded improvement loop for the live interpretation harness and upgrades the live VPS pipeline to `gpt-6.3-astra` fast mode so timeline write-ups accurately reflect what the owner actually did across overlapping Mac and iPhone windows.

## 2. Principles

- **Timeline entries reflect the owner's actual life, not raw sensor noise.** Passive phone telemetry (stationary motion, brief pacing, wearing headphones) belongs as supporting presence or context, not standalone episodes, unless it represents a real physical activity (walking, leaving home, workout, commute, sleep, or active phone use).
- **Judgement stays with the model, not rigid code overrides.** Sensor conflicts (e.g., phone left at home vs. owner away while AI agents drive the Mac) are resolved by reasoning holistically across raw and high-level signals, not by hardcoded heuristics or word lists.
- **Plain uncertainty beats false certainty.** When conflicting signals cannot conclusively establish what happened, state the best reasoned interpretation and the uncertainty plainly in the description.
- **No fabricated guardrails or hidden restrictions.** Follow the owner's standing rule: do not invent extra permissions, blockers, or scope restrictions.
- **Diagnose before adding complexity.** Do not add a recurring memory system up front; only introduce or wire durable memory if real error analysis against ground truth shows missing cross-day context is causing material mistakes.
- **Evaluate on real data and hold out validation windows.** Iterate on real overlapping Mac + iPhone windows, sanity-check ground truth with the owner, and verify generalization on held-out windows before deploying.

## 3. What it does

### Coherent, specific episodes
- Each 30-minute window produces coherent activity episodes (typically 1–4 when focused, more only when genuinely switching activities) that capture what the owner was actually doing—specific projects, tools, browsing, or physical activities—with concrete details in the description rather than fragmenting every prompt or tab switch.
- Cross-window `continue_episode` joining continues to merge the same ongoing stretch of work across 30-minute boundaries while keeping genuine switches (such as a longer break or leaving the desk) separate.

### Cross-device presence and sensor conflict reasoning
- When the evidence indicates the owner is away from the Mac while AI agents continue running on it, autonomous agent activity is not credited as the owner's personal activity; it is omitted from personal episodes or only noted briefly as background context when the owner returns.
- Passive phone telemetry informs presence and context (e.g., wearing headphones while working, moving around between checks) without creating standalone noise episodes.

### Live model and harness runtime
- The live interpretation harness supports `fx` fast mode (`--fast`) and runs on `gpt-6.3-astra` in fast mode at `high` reasoning effort by default.
- The harness may be improved across prompt, digest formatting, MCP inspection tools, raw-signal access, or memory integration as warranted by real error analysis.

### Ground-truth evaluation loop
- A blind 3-model council (`gpt-6.3-astra`, `claude-opus-5-6`, `gemini-4-neon`) independently inspects raw and higher-level Mac + iPhone data for the target chunks without seeing harness output, then synthesizes a ground-truth reconstruction.
- The owner spot-checks Chunk 1's ground truth before the harness is optimized against it.
- Harness runs execute on a private copy of the VPS database across consecutive 30-minute windows exactly as they would run live.
- Comparisons focus on material discrepancies in the human-facing timeline (`episodes`, `summary`, and clearly broken `tasks`) plus real factual or attribution errors in `claims`, ignoring minor ~1-minute timestamp differences.

## 4. Scenarios

1. **Active multi-project afternoon with Mac + iPhone overlap (`2026-12-23 14:00–18:00 EST`, 8 windows):** The owner switches between Hyperthymesia, Reflex, Slugs, Devin, and X on the Mac while the iPhone records motion, headphones, and health events. The harness produces coherent project episodes with accurate specifics, folds passive motion/headphones into context, joins continuous work across window boundaries, and recovers previously missing windows (`17:00 EST`).
2. **Quiet/transition period (`2026-12-23 11:00–13:00 EST`, 4 windows):** The Mac has background or intermittent activity while the iPhone transitions from idle to active. The harness distinguishes owner presence from background/idle Mac activity without inventing work or noisy motion-only episodes.
3. **Held-out generalization (`2026-12-23 18:00–20:30 EST`, 5 windows):** After iterating on the training chunks, the harness runs untouched on the held-out evening stretch and matches the blind council's ground truth without overfitting.
4. **Live VPS rollout:** Once validated on training and held-out chunks and reviewed via `sol-loop`, the PR is merged to `main`, deployed to the live VPS with `gpt-6.3-astra` fast mode (`high` effort), and today's Dec 23 overlapping windows are re-run live.

## 5. Acceptance

- On a private copy of `2026-12-23 14:00–18:00 EST` and `11:00–13:00 EST`, the `gpt-6.3-astra` fast harness matches the owner-checked blind council ground truth with no material discrepancies (no wrong activities, no missed major projects, no passive-telemetry noise episodes, no false attribution of background agent work to the owner).
- On the held-out `2026-12-23 18:00–20:30 EST` chunk, the same harness generalizes cleanly with no material discrepancies.
- The changes pass `sol-loop` review, merge to `main`, deploy to the live VPS running `gpt-6.3-astra --fast` (`high` effort), and refresh the live Dec 23 overlapping windows cleanly.

## 6. Stack

- **Live harness model:** `gpt-6.3-astra` via `fx` with `--fast` and `high` reasoning effort (chosen by the owner for speed + strong cross-device reasoning).
- **Ground-truth council:** `gpt-6.3-astra`, `claude-opus-5-6`, and `gemini-4-neon` (chosen by the owner for multi-model independent reconstruction).

## 7. Not doing

- **No upfront recurring memory system:** Only added if error analysis against ground truth proves missing durable context causes material failures.
- **No strict claim-schema pedantry:** Structured `claims` are kept as-is and only flagged for genuine factual or actor-attribution errors.
- **No mutation of the live VPS database during experiments:** All evaluation and iteration runs execute on private database copies.
