//! Deterministic cross-window episode continuation and merging.
//!
//! Per-window revisions remain immutable and independently verified against their
//! own captured evidence. When an episode in window `W_n` explicitly continues a
//! trailing episode from the immediately preceding window `W_{n-1}`, this module
//! verifies boundary continuity (zero unknown or away gaps) and merges the
//! verified stretches into a single canonical episode with combined intervals,
//! unified prose, full verified claims, and per-batch citation provenance.

use crate::{CheckFailure, Claim, Episode, Interpretation, PriorEpisode};
use chrono::{DateTime, Duration, Utc};
use hx_compile::{CoverageState, EvidenceId, Timeline};
use hx_schema::Interval;
use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, BTreeSet};

/// Maximum separation (in seconds) between a prior episode's end and a
/// continuing episode's start across a 30-minute boundary. Even within this
/// bound, merging is forbidden if any unknown, suppressed, idle, or away gap
/// occurs between them.
pub const MAX_CONTINUATION_GAP_S: i64 = 300;

/// One immutable window revision entering the cross-window merger.
#[derive(Debug, Clone)]
pub struct RevisionSlice {
    pub revision_id: i64,
    pub interpretation: Interpretation,
}

/// Citation linking an evidence record to the exact contributing revision that saw it.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
pub struct EpisodeCitation {
    pub id: EvidenceId,
    pub revision_id: i64,
}

/// Traceability record for one per-window episode that contributed to a merged episode.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct MergedEpisodeSource {
    pub revision_id: i64,
    pub episode_id: String,
    pub window: Interval,
}

/// Canonical episode view after verifying and merging cross-boundary continuations.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct MergedEpisode {
    pub id: String,
    pub intervals: Vec<Interval>,
    pub start: DateTime<Utc>,
    pub end: DateTime<Utc>,
    pub title: String,
    pub description: String,
    pub claims: Vec<Claim>,
    pub evidence: Vec<EvidenceId>,
    pub citations: Vec<EpisodeCitation>,
    pub confidence: f32,
    pub revision_ids: Vec<i64>,
    pub sources: Vec<MergedEpisodeSource>,
    pub merged: bool,
}

/// Canonical task view referencing merged episodes.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct MergedTask {
    pub id: String,
    pub title: String,
    pub description: String,
    pub intervals: Vec<Interval>,
    pub start: DateTime<Utc>,
    pub end: DateTime<Utc>,
    pub episode_ids: Vec<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub goal: Option<String>,
    #[serde(default)]
    pub aliases: Vec<String>,
    pub confidence: f32,
    pub open: bool,
    pub revision_ids: Vec<i64>,
}

/// Unified merged timeline across a chronologically ordered sequence of revisions.
#[derive(Debug, Clone, PartialEq, Default, Serialize, Deserialize)]
pub struct MergedTimeline {
    pub episodes: Vec<MergedEpisode>,
    pub tasks: Vec<MergedTask>,
}

/// Returns `true` if merging across `[prior_end, cur_start)` would bridge an
/// unknown, unverified, suppressed, idle, locked, asleep, or away gap.
///
/// Strict evidence and gap accuracy always wins over smoothness: whenever a
/// boundary cannot be proven clean, this returns `true` so callers split.
pub fn boundary_has_gap(
    timeline: &Timeline,
    prior_end: DateTime<Utc>,
    cur_start: DateTime<Utc>,
) -> bool {
    if cur_start < prior_end {
        return true;
    }
    let gap_s = (cur_start - prior_end).num_seconds();
    if gap_s > MAX_CONTINUATION_GAP_S {
        return true;
    }
    let probe = if cur_start > prior_end {
        Interval {
            start: prior_end,
            end: cur_start,
        }
    } else {
        Interval {
            start: prior_end - Duration::seconds(1),
            end: prior_end + Duration::seconds(1),
        }
    };

    // 1. Attention lane: any unknown, probably_away, or locked_or_asleep overlap forbids merging.
    for span in timeline
        .lanes
        .iter()
        .filter(|l| l.id.kind == "attention")
        .flat_map(|l| &l.intervals)
    {
        if matches!(
            span.label.as_str(),
            "unknown" | "probably_away" | "locked_or_asleep"
        ) && span.interval.intersect(&probe).is_some()
        {
            return true;
        }
    }

    // 2. Presence lane: any idle, locked, asleep, or display_off overlap forbids merging.
    for span in timeline
        .lanes
        .iter()
        .filter(|l| l.id.kind == "presence")
        .flat_map(|l| &l.intervals)
    {
        if matches!(
            span.label.as_str(),
            "idle" | "locked" | "device_asleep" | "display_off"
        ) && span.interval.intersect(&probe).is_some()
        {
            return true;
        }
    }

    // 3. Collector coverage: focus coverage (when present) must be observed across probe,
    //    never suppressed or unknown without an overlapping observed span.
    let focus_cov: Vec<_> = timeline
        .coverage
        .iter()
        .filter(|c| c.reason.as_deref().is_some_and(|r| r.contains("[focus]")))
        .collect();
    let cov_slice = if !focus_cov.is_empty() {
        focus_cov
    } else {
        timeline.coverage.iter().collect()
    };
    if !cov_slice.is_empty() {
        let observed: Vec<Interval> = cov_slice
            .iter()
            .filter(|c| c.state == CoverageState::Observed)
            .filter_map(|c| c.interval.intersect(&probe))
            .collect();
        let has_bad = cov_slice
            .iter()
            .any(|c| c.state != CoverageState::Observed && c.interval.intersect(&probe).is_some());
        if has_bad && hx_schema::union_len(&observed) < probe.len() {
            return true;
        }
        // When there is a real separation (>1s), require observed coverage across it.
        if cur_start > prior_end + Duration::seconds(1)
            && hx_schema::union_len(&observed) + Duration::seconds(1) < probe.len()
        {
            return true;
        }
    }

    // 4. For any separation > 1s, require verified foreground/activity coverage across
    //    the intervening stretch (a brief observed interruption is allowed, an unrecorded
    //    blank gap is never bridged).
    if cur_start > prior_end + Duration::seconds(1) {
        let bridge = Interval {
            start: prior_end,
            end: cur_start,
        };
        let focus_spans: Vec<Interval> = timeline
            .lanes
            .iter()
            .filter(|l| l.id.kind == "focus")
            .flat_map(|l| &l.intervals)
            .filter_map(|s| s.interval.intersect(&bridge))
            .collect();
        let activity_spans = if !focus_spans.is_empty() {
            focus_spans
        } else {
            timeline
                .lanes
                .iter()
                .filter(|l| !matches!(l.id.kind.as_str(), "presence" | "attention"))
                .flat_map(|l| &l.intervals)
                .filter_map(|s| s.interval.intersect(&bridge))
                .collect()
        };
        if hx_schema::union_len(&activity_spans) + Duration::seconds(2) < bridge.len() {
            return true;
        }
    }

    false
}

/// Enforce boundary gap rules on a newly produced interpretation using the real
/// compiled boundary timeline spanning the seam between the previous and current windows.
pub fn enforce_boundary_continuity(
    interpretation: &mut Interpretation,
    prior_episodes: &[PriorEpisode],
    boundary_timeline: &Timeline,
) -> Vec<CheckFailure> {
    let by_id: BTreeMap<&str, &PriorEpisode> =
        prior_episodes.iter().map(|p| (p.id.as_str(), p)).collect();
    let mut failures = Vec::new();
    for episode in &mut interpretation.episodes {
        let Some(target) = episode.continues_episode_id.clone() else {
            continue;
        };
        let cur_start = episode.intervals.iter().map(|i| i.start).min();
        let valid = by_id.get(target.as_str()).is_some_and(|prior| {
            cur_start.is_some_and(|start| !boundary_has_gap(boundary_timeline, prior.end, start))
        });
        if !valid {
            episode.continues_episode_id = None;
            episode.merged_title = None;
            episode.merged_description = None;
            let failure = CheckFailure {
                item: episode.id.clone(),
                reason: "split continuation across unknown or away boundary gap".into(),
            };
            interpretation.check_failures.push(failure.clone());
            failures.push(failure);
        }
    }
    failures
}

/// Merge a chronologically ordered sequence of immutable window revisions into
/// unified episodes and tasks.
pub fn merge_revisions(revisions: &[RevisionSlice], timeline: Option<&Timeline>) -> MergedTimeline {
    let mut ordered: Vec<&RevisionSlice> = revisions.iter().collect();
    ordered.sort_by_key(|r| (r.interpretation.window.start, r.revision_id));

    let mut episodes: Vec<MergedEpisode> = Vec::new();
    let mut used_ids: BTreeSet<String> = BTreeSet::new();
    // Map (revision_id, local_episode_id) -> canonical merged episode id
    let mut ep_id_map: BTreeMap<(i64, String), String> = BTreeMap::new();
    // Lookup from eligible prior window episode identifiers (canonical id + previous local id)
    // to the index in `episodes`.
    let mut prev_window_end: Option<DateTime<Utc>> = None;
    let mut prev_lookup: BTreeMap<String, usize> = BTreeMap::new();

    for slice in &ordered {
        let rev_id = slice.revision_id;
        let window = slice.interpretation.window;
        let adjacent = prev_window_end == Some(window.start);
        let mut next_lookup: BTreeMap<String, usize> = BTreeMap::new();
        let mut continued_this_window: BTreeSet<usize> = BTreeSet::new();

        for ep in &slice.interpretation.episodes {
            let Some((ep_start, ep_end)) = episode_bounds(ep) else {
                continue;
            };
            let target_idx = ep
                .continues_episode_id
                .as_deref()
                .filter(|_| adjacent && !ep.claims.is_empty() && !ep.evidence.is_empty())
                .and_then(|target| prev_lookup.get(target).copied())
                .filter(|idx| !continued_this_window.contains(idx))
                .filter(|idx| {
                    let prior = &episodes[*idx];
                    if ep_start < prior.end
                        || (ep_start - prior.end).num_seconds() > MAX_CONTINUATION_GAP_S
                    {
                        return false;
                    }
                    timeline.is_none_or(|tl| !boundary_has_gap(tl, prior.end, ep_start))
                });

            if let Some(idx) = target_idx {
                continued_this_window.insert(idx);
                let target = &mut episodes[idx];
                let seam_coalesced =
                    coalesce_intervals(&target.intervals, &ep.intervals, window.start);
                target.intervals = seam_coalesced;
                target.start = target
                    .intervals
                    .iter()
                    .map(|i| i.start)
                    .min()
                    .unwrap_or(target.start);
                target.end = target
                    .intervals
                    .iter()
                    .map(|i| i.end)
                    .max()
                    .unwrap_or(ep_end);
                target.title =
                    choose_merged_title(&target.title, &ep.title, ep.merged_title.as_deref());
                target.description = choose_merged_description(
                    &target.description,
                    &ep.description,
                    ep.merged_description.as_deref(),
                );
                for claim in &ep.claims {
                    if !target.claims.contains(claim) {
                        target.claims.push(claim.clone());
                    }
                }
                for &id in &ep.evidence {
                    if !target.evidence.contains(&id) {
                        target.evidence.push(id);
                    }
                    let cite = EpisodeCitation {
                        id,
                        revision_id: rev_id,
                    };
                    if !target.citations.contains(&cite) {
                        target.citations.push(cite);
                    }
                }
                target.confidence = target.confidence.min(ep.confidence);
                if !target.revision_ids.contains(&rev_id) {
                    target.revision_ids.push(rev_id);
                }
                target.sources.push(MergedEpisodeSource {
                    revision_id: rev_id,
                    episode_id: ep.id.clone(),
                    window,
                });
                target.merged = target.sources.len() > 1;
                let canonical = target.id.clone();
                ep_id_map.insert((rev_id, ep.id.clone()), canonical.clone());
                next_lookup.insert(canonical, idx);
                next_lookup.insert(ep.id.clone(), idx);
            } else {
                let canonical = if used_ids.insert(ep.id.clone()) {
                    ep.id.clone()
                } else {
                    let disambiguated = format!("r{rev_id}:{}", ep.id);
                    used_ids.insert(disambiguated.clone());
                    disambiguated
                };
                let mut evidence = Vec::new();
                let mut citations = Vec::new();
                for &id in &ep.evidence {
                    if !evidence.contains(&id) {
                        evidence.push(id);
                    }
                    let cite = EpisodeCitation {
                        id,
                        revision_id: rev_id,
                    };
                    if !citations.contains(&cite) {
                        citations.push(cite);
                    }
                }
                let mut intervals = ep.intervals.clone();
                intervals.sort_by_key(|i| (i.start, i.end));
                let idx = episodes.len();
                episodes.push(MergedEpisode {
                    id: canonical.clone(),
                    intervals,
                    start: ep_start,
                    end: ep_end,
                    title: ep.title.clone(),
                    description: ep.description.clone(),
                    claims: ep.claims.clone(),
                    evidence,
                    citations,
                    confidence: ep.confidence,
                    revision_ids: vec![rev_id],
                    sources: vec![MergedEpisodeSource {
                        revision_id: rev_id,
                        episode_id: ep.id.clone(),
                        window,
                    }],
                    merged: false,
                });
                ep_id_map.insert((rev_id, ep.id.clone()), canonical.clone());
                next_lookup.insert(canonical, idx);
                next_lookup.insert(ep.id.clone(), idx);
            }
        }

        prev_window_end = Some(window.end);
        prev_lookup = next_lookup;
    }

    episodes.sort_by_key(|e| (e.start, e.end));
    let ep_by_id: BTreeMap<&str, &MergedEpisode> =
        episodes.iter().map(|e| (e.id.as_str(), e)).collect();

    // Merge tasks across revisions, remapping local episode_ids to canonical merged episode ids.
    let mut task_map: BTreeMap<String, (i64, MergedTask)> = BTreeMap::new();
    for slice in &ordered {
        let rev_id = slice.revision_id;
        for task in &slice.interpretation.tasks {
            let mapped_eps: Vec<String> = task
                .episode_ids
                .iter()
                .filter_map(|local_id| ep_id_map.get(&(rev_id, local_id.clone())).cloned())
                .collect();
            if mapped_eps.is_empty() && task.intervals.is_empty() {
                continue;
            }
            if let Some((latest_rev, existing)) = task_map.get_mut(&task.id) {
                for ep_id in mapped_eps {
                    if !existing.episode_ids.contains(&ep_id) {
                        existing.episode_ids.push(ep_id);
                    }
                }
                for alias in &task.aliases {
                    if !existing.aliases.contains(alias) {
                        existing.aliases.push(alias.clone());
                    }
                }
                existing.intervals = coalesce_intervals(
                    &existing.intervals,
                    &task.intervals,
                    slice.interpretation.window.start,
                );
                if !existing.revision_ids.contains(&rev_id) {
                    existing.revision_ids.push(rev_id);
                }
                existing.confidence = existing.confidence.min(task.confidence);
                if rev_id >= *latest_rev {
                    *latest_rev = rev_id;
                    existing.title = task.title.clone();
                    existing.description = task.description.clone();
                    existing.open = task.open;
                    if let Some(goal) = task
                        .goal
                        .as_deref()
                        .map(str::trim)
                        .filter(|s| !s.is_empty())
                    {
                        existing.goal = Some(goal.to_owned());
                    }
                }
            } else {
                let mut ep_ids = Vec::new();
                for ep_id in mapped_eps {
                    if !ep_ids.contains(&ep_id) {
                        ep_ids.push(ep_id);
                    }
                }
                let mut intervals = task.intervals.clone();
                intervals.sort_by_key(|i| (i.start, i.end));
                let start = intervals
                    .iter()
                    .map(|i| i.start)
                    .min()
                    .unwrap_or(slice.interpretation.window.start);
                let end = intervals
                    .iter()
                    .map(|i| i.end)
                    .max()
                    .unwrap_or(slice.interpretation.window.end);
                task_map.insert(
                    task.id.clone(),
                    (
                        rev_id,
                        MergedTask {
                            id: task.id.clone(),
                            title: task.title.clone(),
                            description: task.description.clone(),
                            intervals,
                            start,
                            end,
                            episode_ids: ep_ids,
                            goal: task
                                .goal
                                .as_deref()
                                .map(str::trim)
                                .filter(|s| !s.is_empty())
                                .map(str::to_owned),
                            aliases: task.aliases.clone(),
                            confidence: task.confidence,
                            open: task.open,
                            revision_ids: vec![rev_id],
                        },
                    ),
                );
            }
        }
    }

    let mut tasks: Vec<MergedTask> = task_map
        .into_values()
        .map(|(_, mut task)| {
            // Derive task intervals from its merged episodes when present so task spans
            // match verified merged episode intervals cleanly without bridging gaps.
            let from_eps: Vec<Interval> = task
                .episode_ids
                .iter()
                .filter_map(|id| ep_by_id.get(id.as_str()))
                .flat_map(|ep| ep.intervals.iter().copied())
                .collect();
            if !from_eps.is_empty() {
                task.intervals = union_touching(from_eps);
            } else {
                task.intervals = union_touching(task.intervals);
            }
            if let Some(s) = task.intervals.iter().map(|i| i.start).min() {
                task.start = s;
            }
            if let Some(e) = task.intervals.iter().map(|i| i.end).max() {
                task.end = e;
            }
            task
        })
        .collect();
    tasks.sort_by_key(|t| (t.start, t.end));

    MergedTimeline { episodes, tasks }
}

/// Extract the trailing merged episodes from the immediately preceding window
/// (`prev_window.end == before`) that are eligible for continuation into `[before, ...)`.
pub fn continuable_prior_episodes(
    revisions: &[RevisionSlice],
    before: DateTime<Utc>,
    boundary_timeline: Option<&Timeline>,
) -> Vec<PriorEpisode> {
    let relevant: Vec<RevisionSlice> = revisions
        .iter()
        .filter(|r| r.interpretation.window.end <= before)
        .cloned()
        .collect();
    if relevant.is_empty() {
        return Vec::new();
    }
    let merged = merge_revisions(&relevant, boundary_timeline);
    let mut task_for_episode: BTreeMap<&str, (&str, Option<&str>)> = BTreeMap::new();
    for task in &merged.tasks {
        for ep_id in &task.episode_ids {
            task_for_episode.insert(ep_id.as_str(), (task.id.as_str(), task.goal.as_deref()));
        }
    }
    merged
        .episodes
        .into_iter()
        .filter(|ep| {
            let Some(last_source) = ep.sources.last() else {
                return false;
            };
            if last_source.window.end != before {
                return false;
            }
            if ep.end > before || (before - ep.end).num_seconds() > MAX_CONTINUATION_GAP_S {
                return false;
            }
            boundary_timeline.is_none_or(|tl| !boundary_has_gap(tl, ep.end, before))
        })
        .map(|ep| {
            let (task_id, goal) = task_for_episode
                .get(ep.id.as_str())
                .map(|(tid, g)| (Some((*tid).to_owned()), g.map(str::to_owned)))
                .unwrap_or((None, None));
            let claim_summaries = ep
                .claims
                .iter()
                .take(8)
                .map(|c| format!("{} {} {} ({})", c.actor, c.action, c.object, c.outcome))
                .collect();
            let revision_id = ep.sources.last().map(|s| s.revision_id).unwrap_or_default();
            PriorEpisode {
                id: ep.id,
                revision_id,
                intervals: ep.intervals,
                start: ep.start,
                end: ep.end,
                title: ep.title,
                description: ep.description,
                claim_summaries,
                task_id,
                goal,
            }
        })
        .collect()
}

fn episode_bounds(ep: &Episode) -> Option<(DateTime<Utc>, DateTime<Utc>)> {
    let start = ep.intervals.iter().map(|i| i.start).min()?;
    let end = ep.intervals.iter().map(|i| i.end).max()?;
    Some((start, end))
}

/// Coalesce intervals from `prior` and `next` ONLY where they overlap or touch
/// across the window boundary `seam` (within 1s quantization tolerance). Genuine
/// brief-interruption gaps inside or across windows stay disjoint.
fn coalesce_intervals(prior: &[Interval], next: &[Interval], seam: DateTime<Utc>) -> Vec<Interval> {
    let mut all: Vec<Interval> = prior.iter().chain(next.iter()).copied().collect();
    all.sort_by_key(|i| (i.start, i.end));
    let mut out: Vec<Interval> = Vec::new();
    for iv in all {
        match out.last_mut() {
            Some(last)
                if iv.start <= last.end
                    || (iv.start - last.end <= Duration::seconds(1)
                        && last.end <= seam
                        && iv.start >= seam - Duration::seconds(1)) =>
            {
                last.end = last.end.max(iv.end);
            }
            _ => out.push(iv),
        }
    }
    out
}

fn union_touching(mut all: Vec<Interval>) -> Vec<Interval> {
    all.sort_by_key(|i| (i.start, i.end));
    let mut out: Vec<Interval> = Vec::new();
    for iv in all {
        match out.last_mut() {
            Some(last) if iv.start <= last.end => last.end = last.end.max(iv.end),
            _ => out.push(iv),
        }
    }
    out
}

fn choose_merged_title(prior: &str, current: &str, model_merged: Option<&str>) -> String {
    if let Some(title) = model_merged.map(str::trim).filter(|s| !s.is_empty()) {
        return bound(title, 140);
    }
    if prior.eq_ignore_ascii_case(current) {
        return bound(prior, 140);
    }
    if current.is_empty() {
        return bound(prior, 140);
    }
    if prior.is_empty() {
        return bound(current, 140);
    }
    bound(&format!("{prior}; {current}"), 140)
}

fn choose_merged_description(prior: &str, current: &str, model_merged: Option<&str>) -> String {
    if let Some(desc) = model_merged.map(str::trim).filter(|s| !s.is_empty()) {
        return bound(desc, 1024);
    }
    if prior.is_empty() {
        return bound(current, 1024);
    }
    if current.is_empty() || prior == current {
        return bound(prior, 1024);
    }
    bound(&format!("{prior} {current}"), 1024)
}

fn bound(text: &str, max_chars: usize) -> String {
    let flat = text.split_whitespace().collect::<Vec<_>>().join(" ");
    if flat.chars().count() <= max_chars {
        flat
    } else {
        flat.chars()
            .take(max_chars.saturating_sub(1))
            .chain(std::iter::once('…'))
            .collect()
    }
}
