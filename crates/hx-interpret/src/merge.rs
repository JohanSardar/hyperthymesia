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
        // For any positive separation (> 0), require full observed coverage across the seam gap.
        if cur_start > prior_end {
            let bridge = Interval {
                start: prior_end,
                end: cur_start,
            };
            let observed_bridge: Vec<Interval> = cov_slice
                .iter()
                .filter(|c| c.state == CoverageState::Observed)
                .filter_map(|c| c.interval.intersect(&bridge))
                .collect();
            if hx_schema::union_len(&observed_bridge) < bridge.len() {
                return true;
            }
        }
    }

    // 4. For any positive separation (> 0), require verified foreground/activity coverage
    //    across the entire intervening stretch (a brief observed interruption is allowed,
    //    any uncited gap—even sub-second—is never bridged).
    if cur_start > prior_end {
        let bridge = Interval {
            start: prior_end,
            end: cur_start,
        };
        let has_focus_lane = timeline.lanes.iter().any(|l| l.id.kind == "focus");
        let activity_spans: Vec<Interval> = if has_focus_lane {
            timeline
                .lanes
                .iter()
                .filter(|l| l.id.kind == "focus")
                .flat_map(|l| &l.intervals)
                // An unclosed record's span is stretched to the next record: that
                // stretch is inferred, not recorded, so it cannot verify the gap.
                .filter(|s| !s.uncertain_edges)
                .filter_map(|s| s.interval.intersect(&bridge))
                .collect()
        } else {
            timeline
                .lanes
                .iter()
                .filter(|l| !matches!(l.id.kind.as_str(), "presence" | "attention"))
                .flat_map(|l| &l.intervals)
                .filter(|s| !s.uncertain_edges)
                .filter_map(|s| s.interval.intersect(&bridge))
                .collect()
        };
        if hx_schema::union_len(&activity_spans) < bridge.len() {
            return true;
        }
    }

    false
}

/// Find the offered prior episode a continuation points at. Before it is bound,
/// `target` is the id the model was shown; once bound it is the episode's own id
/// inside `revision`.
pub fn resolve_prior<'a>(
    prior_episodes: &'a [PriorEpisode],
    target: &str,
    revision: Option<i64>,
) -> Option<&'a PriorEpisode> {
    match revision {
        Some(revision) => prior_episodes
            .iter()
            .find(|p| p.revision_id == revision && p.source_episode_id == target)
            .or_else(|| {
                prior_episodes
                    .iter()
                    .find(|p| p.revision_id == revision && p.id == target)
            }),
        None => prior_episodes.iter().find(|p| p.id == target),
    }
}

/// Store a continuation against the exact prior revision and that revision's own
/// episode id, so a later merged view can never point it at another episode.
pub fn bind_continuation(episode: &mut Episode, prior: &PriorEpisode) {
    episode.continues_revision_id = Some(prior.revision_id);
    if !prior.source_episode_id.is_empty() {
        episode.continues_episode_id = Some(prior.source_episode_id.clone());
    }
}

/// Enforce boundary gap rules on a newly produced interpretation using the real
/// compiled boundary timeline spanning the seam between the previous and current windows.
pub fn enforce_boundary_continuity(
    interpretation: &mut Interpretation,
    prior_episodes: &[PriorEpisode],
    boundary_timeline: &Timeline,
) -> Vec<CheckFailure> {
    let mut failures = Vec::new();
    for episode in &mut interpretation.episodes {
        let Some(target) = episode.continues_episode_id.clone() else {
            continue;
        };
        let cur_start = episode.intervals.iter().map(|i| i.start).min();
        let prior =
            resolve_prior(prior_episodes, &target, episode.continues_revision_id).filter(|prior| {
                cur_start
                    .is_some_and(|start| !boundary_has_gap(boundary_timeline, prior.end, start))
            });
        if let Some(prior) = prior {
            bind_continuation(episode, prior);
        } else {
            episode.continues_episode_id = None;
            episode.continues_revision_id = None;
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
    let mut prev_rev_id: Option<i64> = None;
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
            // A continuation names one episode of the immediately preceding revision
            // by that revision's own ids; nothing else can be its target.
            let target_idx = ep
                .continues_episode_id
                .as_deref()
                .filter(|_| adjacent && !ep.claims.is_empty() && !ep.evidence.is_empty())
                .filter(|_| {
                    ep.continues_revision_id.is_some() && ep.continues_revision_id == prev_rev_id
                })
                .and_then(|target| prev_lookup.get(target).copied())
                .filter(|idx| !continued_this_window.contains(idx))
                .filter(|idx| {
                    let prior = &episodes[*idx];
                    if ep
                        .continues_revision_id
                        .is_some_and(|req| prior.sources.last().map(|s| s.revision_id) != Some(req))
                    {
                        return false;
                    }
                    if ep_start < prior.end
                        || (ep_start - prior.end).num_seconds() > MAX_CONTINUATION_GAP_S
                    {
                        return false;
                    }
                    timeline.is_none_or(|tl| !boundary_has_gap(tl, prior.end, ep_start))
                });

            let ep_all_evidence = collect_episode_evidence(ep);
            if let Some(idx) = target_idx {
                continued_this_window.insert(idx);
                let target = &mut episodes[idx];
                let seam_coalesced = coalesce_intervals(&target.intervals, &ep.intervals);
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
                let has_completed = target
                    .claims
                    .iter()
                    .chain(&ep.claims)
                    .any(|c| c.outcome == "completed");
                let corpus = episode_grounding_corpus(
                    &target.title,
                    &target.description,
                    &target.claims,
                    &ep.title,
                    &ep.description,
                    &ep.claims,
                );
                let corpus_refs: Vec<&str> = corpus.iter().map(String::as_str).collect();
                let verified_merged_title = ep
                    .merged_title
                    .as_deref()
                    .filter(|t| merged_prose_grounded(t, &corpus_refs, has_completed));
                let verified_merged_desc = ep
                    .merged_description
                    .as_deref()
                    .filter(|d| merged_prose_grounded(d, &corpus_refs, has_completed));
                target.title = choose_merged_title(&target.title, &ep.title, verified_merged_title);
                target.description = choose_merged_description(
                    &target.description,
                    &ep.description,
                    verified_merged_desc,
                );
                for claim in &ep.claims {
                    if !target.claims.contains(claim) {
                        target.claims.push(claim.clone());
                    }
                }
                for id in ep_all_evidence {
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
                ep_id_map.insert((rev_id, ep.id.clone()), canonical);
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
                for id in ep_all_evidence {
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
                ep_id_map.insert((rev_id, ep.id.clone()), canonical);
                next_lookup.insert(ep.id.clone(), idx);
            }
        }

        prev_window_end = Some(window.end);
        prev_rev_id = Some(rev_id);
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
                existing.intervals = coalesce_intervals(&existing.intervals, &task.intervals);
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
            let source_episode_id = ep
                .sources
                .last()
                .map(|s| s.episode_id.clone())
                .unwrap_or_default();
            PriorEpisode {
                id: ep.id,
                revision_id,
                source_episode_id,
                intervals: ep.intervals,
                start: ep.start,
                end: ep.end,
                title: ep.title,
                description: ep.description,
                claim_summaries,
                claims: ep.claims,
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

fn collect_episode_evidence(ep: &Episode) -> Vec<EvidenceId> {
    let mut ids = Vec::new();
    for &id in &ep.evidence {
        if !ids.contains(&id) {
            ids.push(id);
        }
    }
    for claim in &ep.claims {
        for &id in claim.evidence.iter().chain(&claim.outcome_evidence) {
            if !ids.contains(&id) {
                ids.push(id);
            }
        }
    }
    ids
}

fn episode_grounding_corpus(
    prior_title: &str,
    prior_desc: &str,
    prior_claims: &[Claim],
    cur_title: &str,
    cur_desc: &str,
    cur_claims: &[Claim],
) -> Vec<String> {
    let mut out = vec![
        prior_title.to_owned(),
        prior_desc.to_owned(),
        cur_title.to_owned(),
        cur_desc.to_owned(),
    ];
    for c in prior_claims.iter().chain(cur_claims) {
        out.push(c.actor.clone());
        out.push(c.action.clone());
        out.push(c.object.clone());
        if c.outcome != "unknown" {
            out.push(c.outcome.clone());
        }
    }
    out
}

fn stem_word(word: &str) -> &str {
    for suffix in [
        "ation", "tion", "ment", "ing", "ied", "ed", "es", "er", "or", "al", "s",
    ] {
        if let Some(base) = word.strip_suffix(suffix)
            && base.len() >= 4
        {
            return base;
        }
    }
    word
}

fn is_prose_stopword(word: &str) -> bool {
    matches!(
        word,
        "the"
            | "and"
            | "for"
            | "with"
            | "from"
            | "into"
            | "onto"
            | "over"
            | "under"
            | "across"
            | "through"
            | "between"
            | "around"
            | "within"
            | "after"
            | "before"
            | "during"
            | "while"
            | "then"
            | "since"
            | "until"
            | "about"
            | "that"
            | "this"
            | "these"
            | "those"
            | "was"
            | "were"
            | "has"
            | "have"
            | "had"
            | "been"
            | "being"
            | "are"
            | "its"
            | "their"
            | "his"
            | "her"
            | "our"
            | "your"
            | "who"
            | "what"
            | "when"
            | "where"
            | "which"
            | "still"
            | "also"
            | "both"
            | "more"
            | "most"
            | "some"
            | "each"
            | "such"
            | "same"
            | "other"
            | "brief"
            | "briefly"
            | "short"
            | "continue"
            | "continued"
            | "continuing"
            | "follow"
            | "followed"
            | "session"
            | "stretch"
            | "interval"
            | "intervals"
            | "window"
            | "windows"
            | "part"
            | "parts"
            | "work"
            | "worked"
            | "working"
            | "minute"
            | "minutes"
            | "hour"
            | "hours"
    )
}

fn prose_tokens(text: &str) -> Vec<String> {
    text.split(|c: char| !c.is_ascii_alphanumeric())
        .filter(|w| w.len() >= 3)
        .map(str::to_ascii_lowercase)
        .collect()
}

/// Words that deny, exclude or contrast. They are never filler: one of them can
/// turn a verified statement into its opposite while every other word stays grounded.
fn polarity_words(text: &str) -> BTreeSet<String> {
    text.to_lowercase()
        .replace("n't", " not ")
        .replace("n\u{2019}t", " not ")
        .split(|c: char| !c.is_alphanumeric())
        .filter(|w| {
            matches!(
                *w,
                "no" | "not"
                    | "never"
                    | "none"
                    | "nor"
                    | "neither"
                    | "nothing"
                    | "nobody"
                    | "nowhere"
                    | "without"
                    | "cannot"
                    | "non"
                    | "un"
                    | "hardly"
                    | "barely"
                    | "scarcely"
                    | "but"
                    | "except"
                    | "instead"
                    | "unless"
                    | "despite"
                    | "although"
                    | "though"
                    | "however"
                    | "yet"
            )
        })
        .map(str::to_owned)
        .collect()
}

/// Verify that `prose` introduces no ungrounded factual content beyond the
/// verified claims, episode titles/descriptions, and cited evidence in `corpus`.
pub fn merged_prose_grounded(prose: &str, corpus: &[&str], has_completed_claim: bool) -> bool {
    let trimmed = prose.trim();
    if trimmed.is_empty() {
        return false;
    }
    // A denial or exception is allowed only where the verified text itself has it.
    let verified_polarity: BTreeSet<String> = corpus
        .iter()
        .flat_map(|text| polarity_words(text))
        .collect();
    if !polarity_words(trimmed).is_subset(&verified_polarity) {
        return false;
    }
    let mut verified_words: BTreeSet<String> = BTreeSet::new();
    let mut verified_stems: BTreeSet<String> = BTreeSet::new();
    for text in corpus {
        for tok in prose_tokens(text) {
            let stem = stem_word(&tok).to_owned();
            verified_words.insert(tok);
            verified_stems.insert(stem);
        }
    }
    if verified_words.is_empty() {
        return false;
    }
    let mut content_count = 0usize;
    for tok in prose_tokens(trimmed) {
        if is_prose_stopword(&tok) || tok.chars().all(|c| c.is_ascii_digit()) {
            continue;
        }
        content_count += 1;
        let stem = stem_word(&tok);
        let grounded = verified_words.contains(&tok)
            || verified_stems.contains(stem)
            || (stem.len() >= 5
                && verified_stems.iter().any(|s| {
                    s.len() >= 5 && (s.starts_with(stem) || stem.starts_with(s.as_str()))
                }));
        if !grounded {
            return false;
        }
        if !has_completed_claim
            && matches!(
                tok.as_str(),
                "bought"
                    | "purchased"
                    | "paid"
                    | "sold"
                    | "submitted"
                    | "deployed"
                    | "booked"
                    | "ordered"
                    | "completed"
            )
            && !verified_words.contains(&tok)
        {
            return false;
        }
    }
    content_count > 0
}

/// Coalesce intervals from `prior` and `next` ONLY where verified intervals
/// touch or overlap (`iv.start <= last.end`). Any positive gap stays disjoint.
fn coalesce_intervals(prior: &[Interval], next: &[Interval]) -> Vec<Interval> {
    let mut all: Vec<Interval> = prior.iter().chain(next.iter()).copied().collect();
    all.sort_by_key(|i| (i.start, i.end));
    let mut out: Vec<Interval> = Vec::new();
    for iv in all {
        match out.last_mut() {
            Some(last) if iv.start <= last.end => {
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
