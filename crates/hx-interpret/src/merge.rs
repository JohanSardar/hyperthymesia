//! Deterministic cross-window episode continuation and merging.
//!
//! Per-window revisions remain immutable and independently verified against their
//! own captured evidence. When an episode in window `W_n` explicitly continues a
//! trailing episode from the immediately preceding window `W_{n-1}`, this module
//! verifies boundary continuity against the devices the episodes cite and merges the
//! verified stretches into a single canonical episode with combined intervals,
//! unified prose, full verified claims, and per-batch citation provenance.

use crate::validation::{normalized_apps, normalized_project};
use crate::{CheckFailure, Claim, Episode, Interpretation, PriorEpisode};
use chrono::{DateTime, Duration, Utc};
use hx_compile::{CoverageState, EvidenceId, Observation, Timeline};
use hx_schema::{Interval, Operation};
use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, BTreeSet};

#[cfg(test)]
mod tests;

/// A UTC time as the prompts and digests print it: `2026-01-01T09:00:00Z`.
pub fn utc(at: DateTime<Utc>) -> String {
    at.to_rfc3339_opts(chrono::SecondsFormat::AutoSi, true)
}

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
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub project: Option<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub apps: Vec<String>,
    pub claims: Vec<Claim>,
    pub evidence: Vec<EvidenceId>,
    pub citations: Vec<EpisodeCitation>,
    pub confidence: f32,
    pub revision_ids: Vec<i64>,
    pub sources: Vec<MergedEpisodeSource>,
    pub merged: bool,
}

impl MergedEpisode {
    /// Citations are built from `collect_episode_evidence` for each source. Only
    /// the last window's evidence identifies the device at the next seam.
    pub fn trailing_evidence(&self) -> Vec<EvidenceId> {
        let Some(last) = self.sources.last() else {
            return Vec::new();
        };
        self.citations
            .iter()
            .filter(|c| c.revision_id == last.revision_id)
            .map(|c| c.id)
            .collect()
    }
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

/// Why two stretches cannot be joined across a seam, in words a model or an
/// owner can act on. `interval` is the part of the record that shows the break.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct SeamGap {
    pub reason: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub interval: Option<Interval>,
}

fn seam_gap(reason: impl Into<String>, interval: Option<Interval>) -> Option<SeamGap> {
    Some(SeamGap {
        reason: reason.into(),
        interval,
    })
}

/// Times are shown and written in whole seconds. A hole shorter than that is
/// the recorder's own seam between two records, not a break in the work.
pub(crate) fn is_break(hole: Interval) -> bool {
    hole.len() >= Duration::seconds(1)
}

/// The parts of `whole` that none of `spans` cover.
pub(crate) fn holes(whole: Interval, spans: &[Interval]) -> Vec<Interval> {
    let mut spans: Vec<Interval> = spans.iter().filter_map(|s| s.intersect(&whole)).collect();
    spans.sort();
    let mut out = Vec::new();
    let mut from = whole.start;
    for span in spans {
        if from < span.start {
            out.push(Interval {
                start: from,
                end: span.start,
            });
        }
        from = from.max(span.end);
    }
    if from < whole.end {
        out.push(Interval {
            start: from,
            end: whole.end,
        });
    }
    out
}

fn first_hole(whole: Interval, spans: &[Interval]) -> Option<Interval> {
    holes(whole, spans).into_iter().find(|h| is_break(*h))
}

/// The first recorded break in the seam. Between two separated stretches only
/// the time that lies between them counts; where they touch, a break that
/// reaches the boundary counts at its full length.
fn hole_at(breaks: Vec<Interval>, probe: Interval, between: Interval) -> Option<Interval> {
    crate::validation::merged(breaks.into_iter())
        .into_iter()
        .filter(|b| b.intersect(&probe).is_some())
        .filter_map(|b| {
            if between.is_empty() {
                Some(b)
            } else {
                b.intersect(&between)
            }
        })
        .find(|b| is_break(*b))
}

/// A phone citation identifies its device even when it is a point or an
/// aggregate. Only explicit motion intervals can prove continuity over a gap.
#[derive(Debug, Default)]
pub struct PhoneBoundarySupport {
    devices: BTreeMap<EvidenceId, String>,
    motion: BTreeMap<String, Vec<Interval>>,
}

impl PhoneBoundarySupport {
    pub fn from_observations(observations: &[Observation]) -> Self {
        if !observations
            .iter()
            .any(|o| o.envelope.kind.as_str() == "phone.activity")
        {
            return Self::default();
        }
        let mut support = Self::default();
        for o in hx_compile::latest_observations(observations) {
            let e = &o.envelope;
            if e.kind.as_str() != "phone.activity" || e.operation == Operation::Delete {
                continue;
            }
            let device = e.device.as_ref().map_or_else(
                || format!("source:{}", e.connector_instance),
                |id| format!("device:{id}"),
            );
            if e.payload["kind"] == "motion"
                && let (Some(start), Some(end)) = (e.time.source_start, e.time.source_end)
                && end > start
            {
                support
                    .motion
                    .entry(device.clone())
                    .or_default()
                    .push(Interval { start, end });
            }
            support.devices.insert(o.id, device);
        }
        support
    }

    fn device(&self, evidence: &[EvidenceId]) -> Option<&str> {
        let device = self.devices.get(evidence.first()?)?;
        evidence
            .iter()
            .all(|id| self.devices.get(id) == Some(device))
            .then_some(device)
    }
}

/// Before the next episode is written, only the earlier citations are known.
/// Final validation and read-time merging always check both sets of citations.
pub fn episode_boundary_gap(
    timeline: &Timeline,
    phone: Option<&PhoneBoundarySupport>,
    prior_evidence: &[EvidenceId],
    cur_evidence: Option<&[EvidenceId]>,
    prior_end: DateTime<Utc>,
    cur_start: DateTime<Utc>,
) -> Option<SeamGap> {
    if cur_start >= prior_end
        && let Some(phone) = phone
        && let Some(device) = phone.device(prior_evidence)
        && cur_evidence.is_none_or(|ids| phone.device(ids) == Some(device))
    {
        let between = Interval {
            start: prior_end,
            end: cur_start,
        };
        if !is_break(between) {
            return None;
        }
        let spans = phone.motion.get(device).map_or(&[][..], Vec::as_slice);
        let hole = first_hole(between, spans)?;
        return seam_gap(
            "no recorded phone activity covers all of the time between the two stretches",
            Some(hole),
        );
    }
    let keys = cited_lane_keys(timeline, prior_evidence, cur_evidence);
    boundary_gap_for_keys(
        timeline,
        prior_end,
        cur_start,
        (!keys.is_empty()).then_some(&keys),
    )
}

fn base_lane_key(key: &str) -> &str {
    key.split(":source:").next().unwrap_or(key)
}

fn cited_lane_keys<'a>(
    timeline: &'a Timeline,
    prior_evidence: &[EvidenceId],
    cur_evidence: Option<&[EvidenceId]>,
) -> BTreeSet<&'a str> {
    let cited: BTreeSet<EvidenceId> = prior_evidence
        .iter()
        .chain(cur_evidence.into_iter().flatten())
        .copied()
        .collect();
    if cited.is_empty() {
        return BTreeSet::new();
    }
    let mut keys = BTreeSet::new();
    for lane in &timeline.lanes {
        if lane
            .intervals
            .iter()
            .any(|span| span.evidence.iter().any(|id| cited.contains(id)))
        {
            keys.insert(base_lane_key(&lane.id.key));
        }
    }
    for point in &timeline.points {
        if point.kind != "phone.activity" && cited.contains(&point.evidence) {
            keys.insert(base_lane_key(&point.lane_key));
        }
    }
    keys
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
    boundary_gap(timeline, prior_end, cur_start).is_some()
}

/// The same decision as [`boundary_has_gap`], with the reason for a refusal.
pub fn boundary_gap(
    timeline: &Timeline,
    prior_end: DateTime<Utc>,
    cur_start: DateTime<Utc>,
) -> Option<SeamGap> {
    boundary_gap_for_keys(timeline, prior_end, cur_start, None)
}

fn boundary_gap_for_keys(
    timeline: &Timeline,
    prior_end: DateTime<Utc>,
    cur_start: DateTime<Utc>,
    relevant_keys: Option<&BTreeSet<&str>>,
) -> Option<SeamGap> {
    let between = Interval {
        start: prior_end.min(cur_start),
        end: prior_end.max(cur_start),
    };
    if cur_start < prior_end {
        return seam_gap(
            "this episode starts before the earlier one ends",
            Some(between),
        );
    }
    let probe = if cur_start > prior_end {
        between
    } else {
        Interval {
            start: prior_end - Duration::seconds(1),
            end: prior_end + Duration::seconds(1),
        }
    };
    let in_scope = |key: &str| relevant_keys.is_none_or(|keys| keys.contains(base_lane_key(key)));

    // Heuristic attention readings alone don't prove a break.
    for (kind, breaks) in [
        ("attention", &["locked_or_asleep"][..]),
        (
            "presence",
            &["idle", "locked", "device_asleep", "display_off"][..],
        ),
    ] {
        let spans: Vec<_> = timeline
            .lanes
            .iter()
            .filter(|l| l.id.kind == kind && in_scope(&l.id.key))
            .flat_map(|l| &l.intervals)
            .filter(|s| breaks.contains(&s.label.as_str()))
            .collect();
        // Neighbouring break readings are one break, whatever each is called.
        let whole = hole_at(spans.iter().map(|s| s.interval).collect(), probe, between);
        if let Some(whole) = whole {
            let mut labels: Vec<&str> = spans
                .iter()
                .filter(|s| s.interval.intersect(&whole).is_some())
                .map(|s| s.label.as_str())
                .collect();
            labels.sort_unstable();
            labels.dedup();
            return seam_gap(
                format!("{kind} is {} at the seam", labels.join(" and ")),
                Some(whole),
            );
        }
    }

    if let Some(gap) = recording_gap(timeline, probe, between, relevant_keys) {
        return Some(gap);
    }

    // Recording alone does not prove foreground activity.
    if cur_start > prior_end {
        let has_focus_lane = timeline
            .lanes
            .iter()
            .any(|l| l.id.kind == "focus" && in_scope(&l.id.key));
        let activity_spans: Vec<_> = timeline
            .lanes
            .iter()
            .filter(|l| {
                in_scope(&l.id.key)
                    && if has_focus_lane {
                        l.id.kind == "focus"
                    } else {
                        !matches!(l.id.kind.as_str(), "presence" | "attention")
                    }
            })
            .flat_map(|l| &l.intervals)
            // An unclosed record's inferred stretch cannot verify the gap.
            .filter(|s| !s.uncertain_edges)
            .filter_map(|s| s.interval.intersect(&between))
            .collect();
        if let Some(hole) = first_hole(between, &activity_spans) {
            return seam_gap(
                "no recorded activity covers all of the time between the two stretches",
                Some(hole),
            );
        }
    }
    None
}

fn recording_gap(
    timeline: &Timeline,
    probe: Interval,
    between: Interval,
    relevant_keys: Option<&BTreeSet<&str>>,
) -> Option<SeamGap> {
    if timeline.coverage.is_empty() {
        return None;
    }
    let in_scope = |key: &str| relevant_keys.is_none_or(|keys| keys.contains(base_lane_key(key)));
    // Prefer focus on each device. The compiler labels coverage with
    // `installation[collector]:reason`; neither another installation nor a
    // phone heartbeat can repair a gap in that collector's recording.
    let focus_keys: BTreeSet<_> = timeline
        .coverage
        .iter()
        .filter(|c| {
            in_scope(&c.lane_key) && c.reason.as_deref().is_some_and(|r| r.contains("[focus]"))
        })
        .map(|c| c.lane_key.as_str())
        .collect();
    let mut collectors = BTreeMap::new();
    for c in &timeline.coverage {
        let reason = c.reason.as_deref().unwrap_or_default();
        let key = c.lane_key.as_str();
        if !in_scope(key)
            || reason.contains("[phone]")
            || (focus_keys.contains(key) && !reason.contains("[focus]"))
        {
            continue;
        }
        let collector = reason.rsplit_once(']').map(|(prefix, _)| prefix);
        let spans: &mut Vec<_> = collectors.entry((key, collector)).or_default();
        spans.push(c);
    }
    let mut unrecorded = None;
    for spans in collectors.values() {
        let observed: Vec<_> = spans
            .iter()
            .filter(|c| c.state == CoverageState::Observed)
            .filter_map(|c| c.interval.intersect(&probe))
            .collect();
        let bad_parts = crate::validation::merged(
            spans
                .iter()
                .filter(|c| c.state != CoverageState::Observed)
                .filter_map(|c| c.interval.intersect(&probe)),
        );
        for part in bad_parts {
            if let Some(hole) = first_hole(part, &observed) {
                return seam_gap("recording was off or unknown at the seam", Some(hole));
            }
        }
        if !between.is_empty() && unrecorded.is_none() {
            unrecorded = first_hole(between, &observed);
        }
    }
    if between.is_empty() {
        return None;
    }
    // Multiple installations on a device give its focus lanes a :source:
    // suffix, whereas coverage always uses the bare device key.
    let missing_focus = timeline
        .lanes
        .iter()
        .filter(|l| l.id.kind == "focus" && in_scope(&l.id.key))
        .any(|l| {
            let key = base_lane_key(&l.id.key);
            !collectors.keys().any(|(k, _)| *k == key)
        });
    if (collectors.is_empty() || missing_focus) && is_break(between) {
        unrecorded = Some(between);
    }
    seam_gap(
        "part of the time between the two stretches was not recorded",
        Some(unrecorded?),
    )
}

/// Find the offered prior episode a continuation points at. `target` is always
/// the id the model was shown in `prior_episodes`; nothing the model sends can
/// select an episode by any other name.
pub fn resolve_prior<'a>(
    prior_episodes: &'a [PriorEpisode],
    target: &str,
) -> Option<&'a PriorEpisode> {
    prior_episodes.iter().find(|p| p.id == target)
}

/// Record the exact prior revision and that revision's own episode id for an
/// accepted continuation, so a later merged view can never point it elsewhere.
pub fn bind_continuation(episode: &mut Episode, prior: &PriorEpisode) {
    episode.continues_revision_id = Some(prior.revision_id);
    episode.continues_source_episode_id = Some(prior.source_episode_id.clone());
}

/// Remove every trace of a continuation from an episode.
pub fn clear_continuation(episode: &mut Episode) {
    episode.continues_episode_id = None;
    episode.continues_revision_id = None;
    episode.continues_source_episode_id = None;
    episode.merged_title = None;
    episode.merged_description = None;
}

/// Enforce boundary gap rules on a newly produced interpretation using the real
/// compiled boundary timeline spanning the seam between the previous and current windows.
pub fn enforce_boundary_continuity(
    interpretation: &mut Interpretation,
    prior_episodes: &[PriorEpisode],
    boundary_timeline: &Timeline,
) -> Vec<CheckFailure> {
    enforce_boundary_continuity_with_support(
        interpretation,
        prior_episodes,
        boundary_timeline,
        None,
    )
}

pub fn enforce_boundary_continuity_with_support(
    interpretation: &mut Interpretation,
    prior_episodes: &[PriorEpisode],
    boundary_timeline: &Timeline,
    phone: Option<&PhoneBoundarySupport>,
) -> Vec<CheckFailure> {
    let mut failures = Vec::new();
    for episode in &mut interpretation.episodes {
        let Some(target) = episode.continues_episode_id.clone() else {
            continue;
        };
        let cur_start = episode.intervals.iter().map(|i| i.start).min();
        let reason = match (resolve_prior(prior_episodes, &target), cur_start) {
            (Some(prior), Some(start)) => {
                let Some(gap) = episode_boundary_gap(
                    boundary_timeline,
                    phone,
                    &prior.trailing_evidence,
                    Some(&collect_episode_evidence(episode)),
                    prior.end,
                    start,
                ) else {
                    bind_continuation(episode, prior);
                    continue;
                };
                gap.reason
            }
            (None, _) => format!("no continuable earlier episode has the id {target}"),
            (_, None) => "the episode has no time of its own".into(),
        };
        clear_continuation(episode);
        let failure = CheckFailure {
            item: episode.id.clone(),
            reason: "split continuation across unknown or away boundary gap".into(),
        };
        interpretation.check_failures.push(failure.clone());
        failures.push(failure);
        let record = crate::ContinuationRecord {
            episode_id: episode.id.clone(),
            prior_episode_id: target,
            outcome: "refused".into(),
            reason: Some(reason),
        };
        match interpretation
            .continuations
            .iter_mut()
            .find(|c| c.episode_id == record.episode_id)
        {
            Some(existing) => *existing = record,
            None => interpretation.continuations.push(record),
        }
    }
    failures
}

/// Merge a chronologically ordered sequence of immutable window revisions into
/// unified episodes and tasks.
pub fn merge_revisions(revisions: &[RevisionSlice], timeline: Option<&Timeline>) -> MergedTimeline {
    merge_revisions_with_support(revisions, timeline, None)
}

pub fn merge_revisions_with_support(
    revisions: &[RevisionSlice],
    timeline: Option<&Timeline>,
    phone: Option<&PhoneBoundarySupport>,
) -> MergedTimeline {
    let mut ordered: Vec<&RevisionSlice> = revisions.iter().collect();
    ordered.sort_by_key(|r| (r.interpretation.window.start, r.revision_id));

    let mut merger = RevisionMerger::default();
    for slice in ordered {
        merger.push_with_support(slice, timeline, phone);
    }
    merger.finish()
}

/// Accumulate revisions in chronological order while keeping only one seam's
/// boundary data live. Canonical episode ids and task membership remain global.
#[derive(Default)]
pub struct RevisionMerger<'a> {
    ordered: Vec<&'a RevisionSlice>,
    episodes: Vec<MergedEpisode>,
    used_ids: BTreeSet<String>,
    ep_id_map: BTreeMap<(i64, String), String>,
    prev_lookup: BTreeMap<String, usize>,
}

impl<'a> RevisionMerger<'a> {
    /// Without boundary data, start a new stretch rather than trusting a link.
    pub fn push(
        &mut self,
        slice: &'a RevisionSlice,
        boundary: Option<(&Timeline, &PhoneBoundarySupport)>,
    ) {
        if let Some((timeline, phone)) = boundary {
            self.push_with_support(slice, Some(timeline), Some(phone));
        } else {
            self.prev_lookup.clear();
            self.push_with_support(slice, None, None);
        }
    }

    fn push_with_support(
        &mut self,
        slice: &'a RevisionSlice,
        timeline: Option<&Timeline>,
        phone: Option<&PhoneBoundarySupport>,
    ) {
        let Self {
            ordered,
            episodes,
            used_ids,
            ep_id_map,
            prev_lookup,
        } = self;
        let rev_id = slice.revision_id;
        let window = slice.interpretation.window;
        let adjacent = ordered
            .last()
            .is_some_and(|r| r.interpretation.window.end == window.start);
        let prev_rev_id = ordered.last().map(|r| r.revision_id);
        let mut next_lookup: BTreeMap<String, usize> = BTreeMap::new();
        let mut continued_this_window: BTreeSet<usize> = BTreeSet::new();

        for ep in &slice.interpretation.episodes {
            let Some((ep_start, ep_end)) = episode_bounds(ep) else {
                continue;
            };
            let ep_all_evidence = collect_episode_evidence(ep);
            // A continuation names one episode of the immediately preceding revision
            // by that revision's own ids; nothing else can be its target.
            let target_idx =
                ep.continues_source_episode_id
                    .as_deref()
                    .filter(|_| adjacent && !ep.claims.is_empty() && !ep.evidence.is_empty())
                    .filter(|_| {
                        ep.continues_episode_id.is_some()
                            && ep.continues_revision_id.is_some()
                            && ep.continues_revision_id == prev_rev_id
                    })
                    .and_then(|target| prev_lookup.get(target).copied())
                    .filter(|idx| !continued_this_window.contains(idx))
                    .filter(|idx| {
                        let prior = &episodes[*idx];
                        if ep.continues_revision_id.is_some_and(|req| {
                            prior.sources.last().map(|s| s.revision_id) != Some(req)
                        }) {
                            return false;
                        }
                        if ep_start < prior.end {
                            return false;
                        }
                        timeline.is_none_or(|tl| {
                            episode_boundary_gap(
                                tl,
                                phone,
                                &prior.trailing_evidence(),
                                Some(&ep_all_evidence),
                                prior.end,
                                ep_start,
                            )
                            .is_none()
                        })
                    });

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
                // The name for the whole stretch comes from the model's
                // continue_episode call. Without one, the earlier name stays.
                if let Some(title) = ep.merged_title.as_deref().map(str::trim)
                    && !title.is_empty()
                {
                    target.title = title.to_owned();
                }
                if let Some(description) = ep.merged_description.as_deref().map(str::trim)
                    && !description.is_empty()
                {
                    target.description = description.to_owned();
                }
                if target.project.is_none() {
                    target.project = normalized_project(ep.project.as_deref());
                }
                target.apps = normalized_apps(target.apps.iter().chain(&ep.apps));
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
                    project: normalized_project(ep.project.as_deref()),
                    apps: normalized_apps(&ep.apps),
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

        ordered.push(slice);
        *prev_lookup = next_lookup;
    }

    pub fn finish(self) -> MergedTimeline {
        finish_merge(self.ordered, self.episodes, self.ep_id_map)
    }
}

fn finish_merge(
    ordered: Vec<&RevisionSlice>,
    mut episodes: Vec<MergedEpisode>,
    ep_id_map: BTreeMap<(i64, String), String>,
) -> MergedTimeline {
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
    continuable_prior_episodes_with_support(revisions, before, boundary_timeline, None)
}

pub fn continuable_prior_episodes_with_support(
    revisions: &[RevisionSlice],
    before: DateTime<Utc>,
    boundary_timeline: Option<&Timeline>,
    phone: Option<&PhoneBoundarySupport>,
) -> Vec<PriorEpisode> {
    let relevant: Vec<RevisionSlice> = revisions
        .iter()
        .filter(|r| r.interpretation.window.end <= before)
        .cloned()
        .collect();
    if relevant.is_empty() {
        return Vec::new();
    }
    let merged = merge_revisions_with_support(&relevant, boundary_timeline, phone);
    let mut task_for_episode: BTreeMap<&str, (&str, Option<&str>)> = BTreeMap::new();
    for task in &merged.tasks {
        for ep_id in &task.episode_ids {
            task_for_episode.insert(ep_id.as_str(), (task.id.as_str(), task.goal.as_deref()));
        }
    }
    merged
        .episodes
        .into_iter()
        .filter_map(|ep| {
            let last_source = ep.sources.last()?;
            if last_source.window.end != before || ep.end > before {
                return None;
            }
            let trailing_evidence = ep.trailing_evidence();
            if boundary_timeline.is_some_and(|tl| {
                episode_boundary_gap(tl, phone, &trailing_evidence, None, ep.end, before).is_some()
            }) {
                return None;
            }
            let (task_id, goal) = task_for_episode
                .get(ep.id.as_str())
                .map(|(tid, g)| (Some((*tid).to_owned()), g.map(str::to_owned)))
                .unwrap_or((None, None));
            let claim_summaries = ep
                .claims
                .iter()
                .map(|c| format!("{} {} {} ({})", c.actor, c.action, c.object, c.outcome))
                .collect();
            Some(PriorEpisode {
                id: ep.id,
                revision_id: last_source.revision_id,
                source_episode_id: last_source.episode_id.clone(),
                trailing_evidence,
                intervals: ep.intervals,
                start: ep.start,
                end: ep.end,
                title: ep.title,
                description: ep.description,
                project: ep.project,
                apps: ep.apps,
                claim_summaries,
                claims: ep.claims,
                task_id,
                goal,
            })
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
