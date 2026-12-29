use crate::*;
use std::collections::{BTreeMap, BTreeSet};

pub fn check(interpretation: &Interpretation, packet: &Packet) -> Vec<CheckFailure> {
    check_and_repair(&mut interpretation.clone(), packet)
}

fn valid_intervals(intervals: &[Interval], window: Interval) -> bool {
    let mut sorted = intervals.to_vec();
    sorted.sort_by_key(|i| i.start);
    !sorted.is_empty()
        && sorted.iter().all(|i| {
            i.start <= i.end
                && i.start >= window.start
                && i.start < window.end
                && i.end <= window.end
        })
        && sorted.windows(2).all(|pair| pair[0].end <= pair[1].start)
}

pub(crate) fn merged(intervals: impl Iterator<Item = Interval>) -> Vec<Interval> {
    let mut sorted: Vec<_> = intervals.collect();
    sorted.sort_by_key(|i| i.start);
    let mut out: Vec<Interval> = Vec::new();
    for i in sorted {
        match out.last_mut() {
            // Stretches that touch are one stretch; a bare instant stays its own time.
            Some(last)
                if i.start < last.end
                    || (i.start == last.end && !i.is_empty() && !last.is_empty()) =>
            {
                last.end = last.end.max(i.end);
            }
            _ => out.push(i),
        }
    }
    out
}

/// Close the recorder's own sub-second seams between neighbouring spans.
fn seamless(spans: Vec<Interval>) -> Vec<Interval> {
    let mut out: Vec<Interval> = Vec::new();
    for span in spans {
        match out.last_mut() {
            Some(last)
                if !crate::merge::is_break(Interval {
                    start: last.end.min(span.start),
                    end: span.start,
                }) =>
            {
                last.end = last.end.max(span.end);
            }
            _ => out.push(span),
        }
    }
    out
}

pub(crate) fn normalized_project(project: Option<&str>) -> Option<String> {
    project
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(str::to_owned)
}

pub(crate) fn normalized_apps<'a>(apps: impl IntoIterator<Item = &'a String>) -> Vec<String> {
    let mut seen = BTreeSet::new();
    apps.into_iter()
        .map(|app| app.trim())
        .filter(|app| !app.is_empty() && seen.insert(app.to_lowercase()))
        .map(str::to_owned)
        .collect()
}

/// Repairs are deterministic and every removal/downgrade is audited.
pub fn check_and_repair(value: &mut Interpretation, packet: &Packet) -> Vec<CheckFailure> {
    let mut failures = Vec::new();
    let mut fail = |item: &str, reason: &str| {
        failures.push(CheckFailure {
            item: item.into(),
            reason: reason.into(),
        })
    };
    let evidence: BTreeMap<_, _> = packet.evidence.iter().map(|e| (e.id, e)).collect();
    let known = |ids: &[EvidenceId]| ids.iter().all(|id| evidence.contains_key(id));
    let unknown = |ids: &[EvidenceId]| {
        let missing: Vec<String> = ids
            .iter()
            .filter(|id| !evidence.contains_key(id))
            .map(|id| format!("id {id}"))
            .collect();
        missing.join(", ")
    };
    let independent = |id: &EvidenceId| {
        evidence
            .get(id)
            .is_some_and(|e| !e.self_generated && !e.kind.starts_with("sensitive:"))
    };
    if value.window != packet.window {
        fail("window", "replaced mismatched window");
        value.window = packet.window;
    }
    let support_by_evidence: Option<BTreeMap<EvidenceId, Vec<Interval>>> = packet
        .timeline_text
        .lines()
        .find_map(|line| line.strip_prefix("time_support_by_evidence="))
        .and_then(|json| serde_json::from_str(json).ok());
    // Per-record spans for packets that carry no `time_support_by_evidence`.
    // Used only to cut an episode's times down to what its citations cover.
    let trim_support = (!packet.trim_support.is_empty()).then_some(&packet.trim_support);
    let in_time = |id: &EvidenceId, interval: &Interval| {
        let contains_point =
            |at| interval.contains(at) || (interval.is_empty() && interval.start == at);
        match &support_by_evidence {
            Some(by_id) => by_id.get(id).is_some_and(|spans| {
                spans.iter().any(|span| {
                    if span.is_empty() {
                        contains_point(span.start)
                    } else if interval.is_empty() {
                        span.contains(interval.start)
                    } else {
                        span.intersect(interval).is_some()
                    }
                })
            }),
            // Packets without per-record spans can establish only the item's point.
            None => evidence.get(id).is_some_and(|e| contains_point(e.at)),
        }
    };
    let prior_episodes: &[PriorEpisode] = &packet.prior_episodes;
    let mut continued_priors = BTreeSet::new();
    // What became of each continuation in this answer: named, defaulted or refused.
    let mut continuations: Vec<ContinuationRecord> = Vec::new();
    let mut episode_ids = BTreeSet::new();
    value.episodes.retain_mut(|episode| {
        if !episode_ids.insert(episode.id.clone()) || episode.id.is_empty() {
            fail(&episode.id, "dropped duplicate or empty episode id");
            return false;
        }
        if episode.evidence.is_empty() {
            fail(&episode.id, "dropped episode without evidence");
            return false;
        }
        if !known(&episode.evidence) {
            fail(
                &episode.id,
                &format!(
                    "removed episode: it cites {}, which no record in this run has. Cite only ids shown in the digest or returned by a tool.",
                    unknown(&episode.evidence)
                ),
            );
            return false;
        }
        // What the episode's own cited records cover: spans, and single instants.
        let mut cited_spans: Vec<Interval> = Vec::new();
        let mut cited_points: Vec<DateTime<Utc>> = Vec::new();
        for id in &episode.evidence {
            let recorded: Vec<Interval> = match (&support_by_evidence, &trim_support) {
                // The run's own per-record spans are the whole truth when present.
                (Some(by_id), _) => by_id.get(id).cloned().unwrap_or_default(),
                (None, Some(by_id)) if by_id.contains_key(id) => by_id[id].clone(),
                // A record without spans establishes only its own instant.
                _ => evidence
                    .get(id)
                    .map(|e| Interval {
                        start: e.at,
                        end: e.at,
                    })
                    .into_iter()
                    .collect(),
            };
            for span in recorded {
                if span.start == span.end {
                    if packet.window.contains(span.start) {
                        cited_points.push(span.start);
                    }
                } else if let Some(span) = span.intersect(&packet.window) {
                    cited_spans.push(span);
                }
            }
        }
        let cited_spans = seamless(merged(cited_spans.into_iter()));
        cited_points.sort();
        cited_points.dedup();
        let covered = |i: &Interval| {
            if i.start == i.end {
                cited_points.contains(&i.start)
                    || cited_spans
                        .iter()
                        .any(|s| s.start <= i.start && i.start <= s.end)
            } else {
                hx_schema::union_len(
                    &cited_spans
                        .iter()
                        .filter_map(|s| s.intersect(i))
                        .collect::<Vec<_>>(),
                ) == i.end - i.start
            }
        };
        // A hard fact: every written time lies in the window and inside what
        // the episode's own cited records cover. Where inside is the model's call.
        let sound = valid_intervals(&episode.intervals, packet.window)
            && episode.intervals.iter().all(&covered);
        if !sound {
            // Keep exactly the written time that the cited records cover, and
            // say which time that is so a repair can copy it.
            let mut kept: Vec<Interval> = Vec::new();
            for written in &episode.intervals {
                let pieces: Vec<Interval> = cited_spans
                    .iter()
                    .filter_map(|span| span.intersect(written))
                    .collect();
                kept.extend(
                    cited_points
                        .iter()
                        .filter(|at| written.start <= **at && **at <= written.end)
                        // Spans are half-open: an instant at a span's end is its own time.
                        .filter(|at| !pieces.iter().any(|p| p.start <= **at && **at < p.end))
                        .map(|at| Interval {
                            start: *at,
                            end: *at,
                        }),
                );
                kept.extend(pieces);
            }
            let mut kept = merged(kept.into_iter());
            kept.dedup();
            let show = |spans: &[Interval]| {
                spans
                    .iter()
                    .map(|i| {
                        if i.start == i.end {
                            format!("the instant {}", crate::utc(i.start))
                        } else {
                            format!("{} to {}", crate::utc(i.start), crate::utc(i.end))
                        }
                    })
                    .collect::<Vec<_>>()
                    .join(", ")
            };
            let mut cited: Vec<Interval> = cited_spans.clone();
            cited.extend(
                cited_points
                    .iter()
                    .filter(|at| !cited_spans.iter().any(|s| s.start <= **at && **at <= s.end))
                    .map(|at| Interval {
                        start: *at,
                        end: *at,
                    }),
            );
            cited.sort_by_key(|i| (i.start, i.end));
            if kept.is_empty() {
                fail(
                    &episode.id,
                    &format!(
                        "removed episode: you wrote {}; the records you cited cover {}, which is none of that time. Write a time the cited records cover, or cite the records that cover the time you wrote.",
                        show(&episode.intervals),
                        if cited.is_empty() {
                            "no time in this window".to_owned()
                        } else {
                            show(&cited)
                        },
                    ),
                );
                return false;
            }
            // Name the foreground records that cover each part cut, so the model
            // can cite them if that time belongs to this episode.
            let cut: Vec<String> = episode
                .intervals
                .iter()
                .flat_map(|written| crate::merge::holes(*written, &kept))
                .map(|hole| {
                    let mut ids: Vec<EvidenceId> = support_by_evidence
                        .iter()
                        .flatten()
                        .filter(|(id, spans)| {
                            evidence
                                .get(id)
                                .is_some_and(|e| e.kind.ends_with("focus.span"))
                                && spans.iter().any(|s| s.intersect(&hole).is_some())
                        })
                        .map(|(id, _)| *id)
                        .collect();
                    ids.sort_unstable();
                    if ids.is_empty() {
                        format!("{} (no foreground record covers it)", show(&[hole]))
                    } else {
                        format!("{} (records {ids:?} cover it)", show(&[hole]))
                    }
                })
                .collect();
            fail(
                &episode.id,
                &format!(
                    "trimmed episode times: you wrote {}; the records you cited cover {}. Only {} was kept. Cut: {}. If a cut part belongs to this episode, add records that cover it to the episode's evidence; if it does not, write times that leave it out.",
                    show(&episode.intervals),
                    show(&cited),
                    show(&kept),
                    cut.join(", "),
                ),
            );
            episode.intervals = kept;
            episode.times_trimmed = true;
        }
        if !episode.confidence.is_finite() || !(0.0..=1.0).contains(&episode.confidence) {
            fail(&episode.id, "rejected invalid confidence");
            return false;
        }
        episode.project = normalized_project(episode.project.as_deref());
        episode.apps = normalized_apps(&episode.apps);
        let mut claim_index = 0;
        episode.claims.retain_mut(|claim| {
            let item = format!("{}/claim[{claim_index}]", episode.id);
            claim_index += 1;
            if !known(&claim.evidence) || !known(&claim.outcome_evidence) {
                let mut cited = claim.evidence.clone();
                cited.extend(&claim.outcome_evidence);
                fail(
                    &item,
                    &format!(
                        "removed claim ({} {} {}): it cites {}, which no record in this run has. Cite only ids shown in the digest or returned by a tool.",
                        claim.actor,
                        claim.action,
                        claim.object,
                        unknown(&cited)
                    ),
                );
                return false;
            }
            if !claim.evidence.iter().any(independent) {
                fail(
                    &item,
                    &format!(
                        "removed claim ({} {} {}): every record it cites was written by Hyperthymesia itself or had its text withheld. Cite a recorded item that shows it.",
                        claim.actor, claim.action, claim.object
                    ),
                );
                return false;
            }
            if !["completed", "attempted", "unknown"].contains(&claim.outcome.as_str()) {
                fail(
                    &item,
                    &format!(
                        "removed claim ({} {} {}): outcome must be exactly completed, attempted or unknown, and you wrote {:?}.",
                        claim.actor, claim.action, claim.object, claim.outcome
                    ),
                );
                return false;
            }
            // The time check: an observed claim needs a cited record from the
            // episode's own time. Who did it and what came of it are the model's
            // judgement, steered by the prompt.
            if claim.basis == Basis::Observed
                && !episode.intervals.iter().any(|interval| {
                    claim
                        .evidence
                        .iter()
                        .any(|id| independent(id) && in_time(id, interval))
                })
            {
                claim.basis = Basis::ReportedBySource;
                fail(
                    &item,
                    &format!(
                        "relabelled claim ({} {} {}) from observed to reported_by_source: none of the records it cites is from the episode's own time. Cite a record from that time to keep it observed.",
                        claim.actor, claim.action, claim.object
                    ),
                );
            }
            true
        });
        if let Some(target_id) = episode.continues_episode_id.clone() {
            let cur_start = episode.intervals.iter().map(|i| i.start).min();
            let prior = crate::merge::resolve_prior(prior_episodes, &target_id);
            let refusal = match (prior, cur_start) {
                (None, _) => Some(format!(
                    "no continuable earlier episode has the id {target_id}"
                )),
                (Some(_), None) => Some("the episode has no time of its own".to_owned()),
                (Some(_), Some(_)) if episode.claims.is_empty() => {
                    Some("the episode has no supported claims".to_owned())
                }
                (Some(p), Some(start)) if start < p.end => {
                    Some("it starts before the earlier episode ends".to_owned())
                }
                (Some(p), Some(_)) if !continued_priors.insert(p.id.clone()) => Some(
                    "another episode in this window already continues that earlier episode"
                        .to_owned(),
                ),
                _ => None,
            };
            match (refusal, prior) {
                (None, Some(p)) => {
                    crate::merge::bind_continuation(episode, p);
                    let filled = |text: &Option<String>| {
                        text.as_deref()
                            .map(str::trim)
                            .filter(|s| !s.is_empty())
                            .map(str::to_owned)
                    };
                    episode.merged_title = filled(&episode.merged_title);
                    episode.merged_description = filled(&episode.merged_description);
                    continuations.push(ContinuationRecord {
                        episode_id: episode.id.clone(),
                        prior_episode_id: p.id.clone(),
                        outcome: if episode.merged_title.is_some() {
                            "named"
                        } else {
                            "defaulted"
                        }
                        .into(),
                        reason: None,
                    });
                }
                (reason, _) => {
                    crate::merge::clear_continuation(episode);
                    fail(
                        &episode.id,
                        &format!(
                            "not joined to earlier episode {target_id}: {}. The episode stands on its own.",
                            reason.as_deref().unwrap_or("the join could not be checked")
                        ),
                    );
                    continuations.push(ContinuationRecord {
                        episode_id: episode.id.clone(),
                        prior_episode_id: target_id,
                        outcome: "refused".into(),
                        reason,
                    });
                }
            }
        } else if episode.continues_revision_id.is_some()
            || episode.continues_source_episode_id.is_some()
            || episode.merged_title.is_some()
            || episode.merged_description.is_some()
        {
            crate::merge::clear_continuation(episode);
            fail(
                &episode.id,
                "cleared merged prose on standalone episode without continues_episode_id",
            );
        }
        true
    });
    let episode_ids: BTreeSet<_> = value.episodes.iter().map(|e| e.id.clone()).collect();
    let mut task_ids = BTreeSet::new();
    value.tasks.retain_mut(|task| {
        let reason = if task.id.is_empty() || !task_ids.insert(task.id.clone()) {
            Some("rejected duplicate or empty task id")
        } else if task.episode_ids.is_empty()
            || task.episode_ids.iter().any(|id| !episode_ids.contains(id))
        {
            Some("rejected task without valid episodes")
        } else if !valid_intervals(&task.intervals, packet.window)
            || !inside(&task.intervals, &task_time(task, &value.episodes))
        {
            // A task is its episodes, whose times are already checked.
            task.intervals = task_time(task, &value.episodes);
            fail(
                &task.id,
                "replaced task times with its episodes' times: the times you wrote were outside the window or outside those episodes",
            );
            None
        } else if !task.confidence.is_finite() || !(0.0..=1.0).contains(&task.confidence) {
            Some("rejected invalid confidence")
        } else {
            None
        };
        if let Some(reason) = reason {
            fail(&task.id, reason);
            false
        } else {
            true
        }
    });
    value.check_failures.extend(failures.clone());
    value.continuations = continuations;
    failures
}

/// The union of the times of a task's episodes.
fn task_time(task: &Task, episodes: &[Episode]) -> Vec<Interval> {
    merged(
        episodes
            .iter()
            .filter(|e| task.episode_ids.contains(&e.id))
            .flat_map(|e| e.intervals.iter().copied()),
    )
}

/// Whether every interval lies inside `within` (instants on an edge count).
fn inside(intervals: &[Interval], within: &[Interval]) -> bool {
    intervals.iter().all(|i| {
        if i.start == i.end {
            within
                .iter()
                .any(|w| w.start <= i.start && i.start <= w.end)
        } else {
            hx_schema::union_len(
                &within
                    .iter()
                    .filter_map(|w| w.intersect(i))
                    .collect::<Vec<_>>(),
            ) == i.end - i.start
        }
    })
}
