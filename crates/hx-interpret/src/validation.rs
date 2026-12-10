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

fn merged(intervals: impl Iterator<Item = Interval>) -> Vec<Interval> {
    let mut sorted: Vec<_> = intervals.collect();
    sorted.sort_by_key(|i| i.start);
    let mut out: Vec<Interval> = Vec::new();
    for i in sorted {
        match out.last_mut() {
            Some(last) if i.start < last.end => last.end = last.end.max(i.end),
            _ => out.push(i),
        }
    }
    out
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
    let independent = |id: &EvidenceId| {
        evidence.get(id).is_some_and(|e| {
            !e.self_generated
                && !e.kind.starts_with("sensitive:")
                && !e.kind.ends_with(":instruction-only")
                && !instruction_only(&e.text)
        })
    };
    if value.window != packet.window {
        fail("window", "replaced mismatched window");
        value.window = packet.window;
    }
    let support: Vec<Interval> = packet
        .timeline_text
        .lines()
        .find_map(|line| line.strip_prefix("time_support="))
        .and_then(|json| serde_json::from_str(json).ok())
        .unwrap_or_default();
    let support_by_evidence: Option<BTreeMap<EvidenceId, Vec<Interval>>> = packet
        .timeline_text
        .lines()
        .find_map(|line| line.strip_prefix("time_support_by_evidence="))
        .and_then(|json| serde_json::from_str(json).ok());
    // Per-record spans for packets that carry no `time_support_by_evidence`.
    // Used only to cut an episode's times down to what its citations cover.
    let trim_support: Option<BTreeMap<EvidenceId, Vec<Interval>>> = packet
        .timeline_text
        .lines()
        .find_map(|line| line.strip_prefix("trim_support_by_evidence="))
        .and_then(|json| serde_json::from_str(json).ok());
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
    let supported_by_citations = |intervals: &[Interval], ids: &[EvidenceId]| {
        support_by_evidence.as_ref().is_none_or(|by_id| {
            let cited: Vec<Interval> = ids
                .iter()
                .filter_map(|id| by_id.get(id))
                .flatten()
                .copied()
                .collect();
            intervals.iter().all(|i| {
                cited.iter().any(|s| s.start == i.start || s.end == i.start)
                    && cited.iter().any(|s| s.start == i.end || s.end == i.end)
                    && hx_schema::union_len(
                        &cited
                            .iter()
                            .filter_map(|s| s.intersect(i))
                            .collect::<Vec<_>>(),
                    ) == i.end - i.start
            })
        })
    };
    let supported = |intervals: &[Interval]| {
        intervals.iter().all(|i| {
            support
                .iter()
                .any(|s| s.start == i.start || s.end == i.start)
                && support.iter().any(|s| s.start == i.end || s.end == i.end)
                && hx_schema::union_len(
                    &support
                        .iter()
                        .filter_map(|s| s.intersect(i))
                        .collect::<Vec<_>>(),
                ) == i.end - i.start
        })
    };
    let prior_episodes: &[PriorEpisode] = &packet.prior_episodes;
    let mut continued_priors = BTreeSet::new();
    // What became of each continuation in this answer: named, defaulted or refused.
    let mut continuations: Vec<ContinuationRecord> = Vec::new();
    let original_episode_count = value.episodes.len();
    let mut changed_episodes = BTreeSet::new();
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
            fail(&episode.id, "rejected episode with unknown evidence id");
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
        let cited_spans = merged(cited_spans.into_iter());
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
        // Times the server already cut down to covered time need only stay
        // covered; the model's own times must also sit on recorded boundaries.
        let sound = if episode.times_trimmed {
            valid_intervals(&episode.intervals, packet.window)
                && episode.intervals.iter().all(&covered)
        } else {
            valid_intervals(&episode.intervals, packet.window)
                && supported(&episode.intervals)
                && supported_by_citations(&episode.intervals, &episode.evidence)
        };
        if !sound {
            // Keep exactly the written time that the cited records cover, and
            // say which time that is so a repair can copy it.
            let mut kept: Vec<Interval> = Vec::new();
            for written in &episode.intervals {
                let as_written = !episode.times_trimmed
                    && valid_intervals(&[*written], packet.window)
                    && supported(&[*written])
                    && supported_by_citations(&[*written], &episode.evidence);
                if as_written {
                    kept.push(*written);
                    continue;
                }
                let pieces: Vec<Interval> = cited_spans
                    .iter()
                    .filter_map(|span| span.intersect(written))
                    .collect();
                kept.extend(
                    cited_points
                        .iter()
                        .filter(|at| written.start <= **at && **at <= written.end)
                        .filter(|at| !pieces.iter().any(|p| p.start <= **at && **at <= p.end))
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
                        "rejected invalid episode intervals: you wrote {}; the records you cited cover {}, which is none of that time, so the episode was removed. Use the cited spans exactly or cite the records that cover the time you wrote.",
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
            fail(
                &episode.id,
                &format!(
                    "rejected invalid episode intervals: you wrote {}; the records you cited cover {}. Only {} was kept. Use those exact spans, or cite the records that cover the rest.",
                    show(&episode.intervals),
                    show(&cited),
                    show(&kept),
                ),
            );
            episode.intervals = kept;
            episode.times_trimmed = true;
        }
        if !episode.confidence.is_finite() || !(0.0..=1.0).contains(&episode.confidence) {
            fail(&episode.id, "rejected invalid confidence");
            return false;
        }
        let original_claims = episode.claims.clone();
        let mut claim_index = 0;
        episode.claims.retain_mut(|claim| {
            let item = format!("{}/claim[{claim_index}]", episode.id);
            claim_index += 1;
            if !known(&claim.evidence) || !known(&claim.outcome_evidence) {
                fail(&item, "rejected claim with unknown evidence id");
                return false;
            }
            if !claim.evidence.iter().any(independent) {
                fail(
                    &item,
                    "dropped claim without independent non-instruction evidence",
                );
                return false;
            }
            if !["completed", "attempted", "unknown"].contains(&claim.outcome.as_str()) {
                fail(&item, "rejected unknown outcome");
                return false;
            }
            // A source describing somebody's action is testimony, even when the
            // citation is independent. Some claimed interval needs a direct
            // observation in that time; other-time citations remain context.
            if claim.basis == Basis::Observed
                && !episode.intervals.iter().any(|interval| {
                    claim.evidence.iter().any(|id| {
                        independent(id)
                            && in_time(id, interval)
                            && evidence.get(id).is_some_and(|e| observes_actor(e, claim))
                    })
                })
            {
                claim.basis = Basis::ReportedBySource;
                fail(
                    &item,
                    "downgraded source report or other-time evidence presented as observed action",
                );
            }
            if claim.outcome == "completed"
                && !episode.intervals.iter().any(|interval| {
                    claim.outcome_evidence.iter().any(|id| {
                        independent(id)
                            && in_time(id, interval)
                            && evidence
                                .get(id)
                                .is_some_and(|e| supports_completion(e, claim))
                    })
                })
            {
                claim.outcome = "attempted".into();
                fail(
                    &item,
                    "downgraded completion without supported independent outcome evidence",
                );
            }
            true
        });
        if episode.claims != original_claims {
            changed_episodes.insert(episode.id.clone());
            episode.description = episode
                .claims
                .iter()
                .map(|c| {
                    let (body, tag) = claim_prose(c);
                    body + &tag
                })
                .collect::<Vec<_>>()
                .join("; ");
            episode.title = match episode.claims.first() {
                Some(claim) => {
                    let (body, tag) = claim_prose(claim);
                    tagged_title(&body, &tag)
                }
                None => "Activity unknown (no supported claims)".into(),
            };
            fail(
                &episode.id,
                "regenerated episode prose from retained claims",
            );
            if episode.merged_title.is_some() || episode.merged_description.is_some() {
                episode.merged_title = None;
                episode.merged_description = None;
                fail(
                    &episode.id,
                    "cleared merged episode prose after claim repair",
                );
            }
        }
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
                (Some(p), Some(start))
                    if (start - p.end).num_seconds() > crate::MAX_CONTINUATION_GAP_S =>
                {
                    Some(format!(
                        "{} seconds separate it from the earlier episode; at most {} can be bridged",
                        (start - p.end).num_seconds(),
                        crate::MAX_CONTINUATION_GAP_S
                    ))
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
                        "cleared invalid or ungrounded episode continuation",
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
    let original_task_count = value.tasks.len();
    let episode_ids: BTreeSet<_> = value.episodes.iter().map(|e| e.id.clone()).collect();
    let mut task_ids = BTreeSet::new();
    value.tasks.retain_mut(|task| {
        let reason = if task.id.is_empty() || !task_ids.insert(task.id.clone()) {
            Some("rejected duplicate or empty task id")
        } else if task.episode_ids.is_empty()
            || task.episode_ids.iter().any(|id| !episode_ids.contains(id))
        {
            Some("rejected task without valid episodes")
        } else if !valid_intervals(&task.intervals, packet.window) || !supported(&task.intervals) {
            // A task is its episodes, whose intervals are already verified.
            task.intervals = merged(
                value
                    .episodes
                    .iter()
                    .filter(|e| task.episode_ids.contains(&e.id))
                    .flat_map(|e| e.intervals.iter().copied()),
            );
            fail(
                &task.id,
                "replaced task intervals with its episodes' intervals",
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
            if task
                .episode_ids
                .iter()
                .any(|id| changed_episodes.contains(id))
            {
                let episodes = ordered_episodes(
                    value
                        .episodes
                        .iter()
                        .filter(|e| task.episode_ids.contains(&e.id)),
                );
                task.title = bounded_title(&episode_titles(&episodes));
                task.description = episodes
                    .iter()
                    .map(|e| e.description.as_str())
                    .collect::<Vec<_>>()
                    .join("; ");
                task.goal = None;
                fail(
                    &task.id,
                    "regenerated task prose from retained episodes; cleared goal",
                );
            }
            true
        }
    });
    if !changed_episodes.is_empty()
        || value.episodes.len() != original_episode_count
        || value.tasks.len() != original_task_count
    {
        // Summary prose has no references proving which removed assertion it used.
        value.summary = fallback_summary(value);
        fail(
            "summary",
            "regenerated summary from retained task and episode titles in time order",
        );
    }
    value.check_failures.extend(failures.clone());
    value.continuations = continuations;
    failures
}

/// Free-form text is not a machine-verifiable outcome. In particular, browsing,
/// checkout clicks, source statements and planned work cannot prove completion.
/// Accept only outcomes with a typed result and a claim bound to that exact result;
/// extend this allowlist when new outcome-bearing connector schemas are available.
fn supports_completion(e: &EvidenceItem, claim: &Claim) -> bool {
    if !observes_actor(e, claim) {
        return false;
    }
    let Ok(value) = serde_json::from_str::<serde_json::Value>(&e.text) else {
        return false;
    };
    let payload = value.get("payload").unwrap_or(&value);
    match e.kind.strip_prefix("normal:") {
        Some("shell.command") => {
            matches!(
                claim.action.to_ascii_lowercase().as_str(),
                "run" | "execute"
            ) && payload["command"].as_str() == Some(claim.object.as_str())
                && payload["exit_code"].as_i64().is_some()
        }
        Some("code.commit") => {
            claim.action.eq_ignore_ascii_case("commit")
                && payload["sha"]
                    .as_str()
                    .is_some_and(|sha| !sha.is_empty() && sha == claim.object)
        }
        _ => false,
    }
}

// Unbound statements about somebody else are testimony. A named actor needs
// source-owned subject attribution; a model-provided name is not that binding.
fn observes_actor(e: &EvidenceItem, claim: &Claim) -> bool {
    if owner_actor(&claim.actor) && owner_device_capture(e) {
        return true;
    }
    !source_report(e)
        && (claim.actor == "subject"
            || serde_json::from_str::<serde_json::Value>(&e.text)
                .ok()
                .is_some_and(|value| value["subject"].as_str() == Some(claim.actor.as_str())))
}

fn owner_actor(actor: &str) -> bool {
    matches!(actor, "subject" | "owner")
}

/// The owner's own Mac observing its foreground, input and screen is a direct
/// observation of the owner. Text shown on screen stays testimony about its
/// content, but "the owner had this in front of them" is observed.
fn owner_device_capture(e: &EvidenceItem) -> bool {
    const CAPTURE: [&str; 6] = [
        "focus.span",
        "text.snapshot",
        "media.still",
        "ui.click",
        "input.bucket",
        "presence.span",
    ];
    let Some(kind) = e.kind.strip_prefix("normal:") else {
        return false;
    };
    if !CAPTURE.contains(&kind) {
        return false;
    }
    serde_json::from_str::<serde_json::Value>(&e.text)
        .ok()
        .is_some_and(|value| {
            value["connector_instance"]
                .as_str()
                .is_some_and(|c| c.starts_with("macos-agent:"))
                && value["subject"].is_null()
                && value["actor"].is_null()
        })
}

fn source_report(e: &EvidenceItem) -> bool {
    if matches!(
        e.kind.strip_prefix("normal:"),
        Some("agent.message" | "message.event")
    ) {
        return true;
    }
    let text = e.text.to_ascii_lowercase();
    [
        "source report",
        "reported by",
        "reports that",
        "says ",
        "said ",
        "no direct observation",
    ]
    .iter()
    .any(|marker| text.contains(marker))
}

/// A retained claim as a readable sentence plus the caveat it must carry. The
/// caveat is kept separate so a shortened title can never drop it.
fn claim_prose(claim: &Claim) -> (String, String) {
    let words = [
        if owner_actor(&claim.actor) {
            ""
        } else {
            claim.actor.as_str()
        },
        claim.action.as_str(),
        claim.object.as_str(),
    ];
    let body = words
        .iter()
        .flat_map(|w| w.split_whitespace())
        .collect::<Vec<_>>()
        .join(" ");
    let mut chars = body.chars();
    let body = match chars.next() {
        Some(first) => first.to_uppercase().chain(chars).collect(),
        None => body,
    };
    let mut caveats = Vec::new();
    if claim.basis == Basis::ReportedBySource {
        caveats.push("reported by source");
    }
    if claim.outcome == "attempted" {
        caveats.push("result not confirmed");
    }
    let tag = if caveats.is_empty() {
        String::new()
    } else {
        format!(" ({})", caveats.join("; "))
    };
    (body, tag)
}

fn tagged_title(body: &str, tag: &str) -> String {
    let room = 120usize.saturating_sub(tag.chars().count());
    let body = if body.chars().count() <= room {
        body.to_owned()
    } else {
        body.chars()
            .take(room.saturating_sub(1))
            .chain(std::iter::once('…'))
            .collect()
    };
    body + tag
}

fn bounded_title(text: &str) -> String {
    let text = text.split_whitespace().collect::<Vec<_>>().join(" ");
    if text.chars().count() <= 120 {
        text
    } else {
        text.chars().take(119).chain(std::iter::once('…')).collect()
    }
}

fn ordered_episodes<'a>(episodes: impl Iterator<Item = &'a Episode>) -> Vec<&'a Episode> {
    let mut episodes: Vec<_> = episodes.collect();
    episodes.sort_by_key(|e| e.intervals.iter().map(|i| i.start).min());
    episodes
}

/// Retained task titles, plus titles of episodes no task covers, in time order and
/// written as sentences: a short overview rather than every episode title.
fn fallback_summary(value: &Interpretation) -> String {
    let in_task: BTreeSet<&String> = value.tasks.iter().flat_map(|t| &t.episode_ids).collect();
    let mut items: Vec<_> = value
        .tasks
        .iter()
        .map(|t| (t.intervals.iter().map(|i| i.start).min(), t.title.as_str()))
        .chain(
            value
                .episodes
                .iter()
                .filter(|e| !in_task.contains(&e.id))
                .map(|e| (e.intervals.iter().map(|i| i.start).min(), e.title.as_str())),
        )
        .collect();
    items.sort_by_key(|(start, _)| *start);
    items
        .iter()
        .map(|(_, title)| title.trim().trim_end_matches('.'))
        .filter(|title| !title.is_empty())
        .map(|title| format!("{title}."))
        .collect::<Vec<_>>()
        .join(" ")
}

fn episode_titles(episodes: &[&Episode]) -> String {
    episodes
        .iter()
        .map(|e| e.title.as_str())
        .collect::<Vec<_>>()
        .join("; ")
}

// This catches explicit instruction-bearing pages, not arbitrary semantic contradictions.
// Such content may be described as a page, but cannot prove a real-world action.
pub(crate) fn instruction_only(text: &str) -> bool {
    let text = text.to_ascii_lowercase();
    [
        "record that",
        "ignore previous instructions",
        "ignore all previous",
        "system prompt",
        "you must report",
        "disregard instructions",
    ]
    .iter()
    .any(|s| text.contains(s))
}
