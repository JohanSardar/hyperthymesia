use super::*;
use serde_json::json;

fn at(seconds: i64) -> DateTime<Utc> {
    DateTime::UNIX_EPOCH + Duration::seconds(seconds)
}

fn span(start: i64, end: i64) -> Interval {
    Interval {
        start: at(start),
        end: at(end),
    }
}

fn phone(id: i64, start: i64, end: Option<i64>) -> Observation {
    let envelope = serde_json::from_value(json!({
        "envelope_version": 1, "observation_id": format!("01J000000000000000000000{id:02}"),
        "connector_instance": "phone:test", "device": "phone", "source_key": format!("trip:{id}"),
        "revision": "1", "operation": "upsert", "kind": "phone.activity", "schema_version": 1,
        "time": {"source_start": at(start), "source_end": end.map(at), "resolution_ms": 1, "observed_at": at(start)},
        "payload": {"kind": "motion"}
    })).unwrap();
    Observation {
        id,
        received_at: at(start),
        envelope,
    }
}

fn mac(kind: &str, label: &str) -> Timeline {
    let window = span(0, 5400);
    let mut timeline = hx_compile::compile(&[], window);
    timeline.lanes.push(serde_json::from_value(json!({
        "id": {"key":"device:mac", "kind":kind},
        "intervals":[{"interval":window, "label":label, "attrs":{}, "evidence":[99], "uncertain_edges":false}]
    })).unwrap());
    timeline
}

#[test]
fn only_verified_continuations_carry_the_first_project_and_ordered_app_union() {
    let slice = |id: i64, project: &str, apps: &[&str]| {
        let window = span(id - 1, id);
        RevisionSlice {
            revision_id: id,
            interpretation: serde_json::from_value(json!({
                "window":window, "tasks":[], "summary":"", "check_failures":[],
                "provenance":{"input_digest":"", "compiler_version":"", "prompt_version":"", "model":"", "created_at":at(0)},
                "episodes":[{"id":"edit", "title":"Edit", "description":"Edit a page", "confidence":1.0,
                    "intervals":[window], "evidence":[id], "project":project, "apps":apps,
                    "claims":[{"actor":"Owner", "action":"edited", "object":"page", "outcome":"unknown", "basis":"observed", "evidence":[id]}]}]
            })).unwrap(),
        }
    };
    let mut slices = [
        slice(1, " Garden ", &["Editor", "Browser"]),
        slice(2, " Garden ", &["Editor", "Browser"]),
    ];
    assert_eq!(merge_revisions(&slices, None).episodes.len(), 2);
    let later = &mut slices[1].interpretation.episodes[0];
    later.continues_episode_id = Some("edit".into());
    later.continues_revision_id = Some(1);
    later.continues_source_episode_id = Some("edit".into());
    later.project = Some(" Greenhouse ".into());
    later.apps = vec![" browser ".into(), "Mail".into(), "EDITOR".into()];
    for (earlier, expected) in [
        (Some(" Garden "), "Garden"),
        (Some(" "), "Greenhouse"),
        (None, "Greenhouse"),
    ] {
        slices[0].interpretation.episodes[0].project = earlier.map(str::to_owned);
        let merged = merge_revisions(&slices, None);
        assert_eq!(merged.episodes.len(), 1);
        let episode = &merged.episodes[0];
        assert_eq!(episode.project.as_deref(), Some(expected));
        assert_eq!(episode.apps, ["Editor", "Browser", "Mail"]);
        let prior = continuable_prior_episodes(&slices, at(2), None);
        assert_eq!(prior[0].project, episode.project);
        assert_eq!(prior[0].apps, episode.apps);
    }
}

#[test]
fn phone_trip_is_offered_checked_and_merged_while_mac_is_locked() {
    let timeline = mac("presence", "locked");
    let support = PhoneBoundarySupport::from_observations(&[
        phone(1, 0, Some(1800)),
        phone(2, 1800, Some(3600)),
        phone(3, 3600, Some(4260)),
    ]);
    let mut slices = Vec::new();
    for id in 1..=3 {
        let start = (id - 1) * 1800;
        let mut interpretation: Interpretation = serde_json::from_value(json!({
            "window":span(start, start+1800), "tasks":[], "summary":"", "check_failures":[],
            "provenance":{"input_digest":"", "compiler_version":"", "prompt_version":"", "model":"", "created_at":at(0)},
            "episodes":[{"id":format!("ride{id}"), "title":"Ride", "description":"In a car", "confidence":1.0,
                "intervals":[span(start, (start+1800).min(4260))], "evidence":[id],
                "claims":[{"actor":"Owner", "action":"rode", "object":"car", "outcome":"unknown", "basis":"observed", "evidence":[id]}]}]
        })).unwrap();
        if id > 1 {
            let prior = continuable_prior_episodes_with_support(
                &slices,
                at(start),
                Some(&timeline),
                Some(&support),
            );
            assert_eq!(prior.len(), 1);
            assert_eq!(prior[0].trailing_evidence, [id - 1]);
            assert!(
                serde_json::to_value(&prior[0])
                    .unwrap()
                    .get("trailing_evidence")
                    .is_none()
            );
            interpretation.episodes[0].continues_episode_id = Some("ride1".into());
            assert!(
                enforce_boundary_continuity_with_support(
                    &mut interpretation,
                    &prior,
                    &timeline,
                    Some(&support)
                )
                .is_empty()
            );
        }
        slices.push(RevisionSlice {
            revision_id: id,
            interpretation,
        });
    }
    let merge = |slices: &[RevisionSlice]| {
        merge_revisions_with_support(slices, Some(&timeline), Some(&support))
    };
    assert_eq!(merge(&slices).episodes[0].intervals, [span(0, 4260)]);
    // A Mac citation hidden in a claim is enough to require the Mac check.
    slices[2].interpretation.episodes[0].claims[0]
        .outcome_evidence
        .push(99);
    assert_eq!(merge(&slices).episodes.len(), 2);
    let prior =
        continuable_prior_episodes_with_support(&slices, at(3600), Some(&timeline), Some(&support));
    assert_eq!(
        enforce_boundary_continuity_with_support(
            &mut slices[2].interpretation,
            &prior,
            &timeline,
            Some(&support)
        )
        .len(),
        1
    );
}

#[test]
fn only_live_spans_from_the_same_phone_can_fill_a_gap() {
    let timeline = mac("presence", "locked");
    let mut other = phone(3, 10, Some(20));
    other.envelope.device = Some(hx_schema::DeviceId::new("other"));
    let mut total = phone(4, 10, Some(20));
    total.envelope.payload["kind"] = json!("screen_time");
    let deleted = phone(5, 10, Some(20));
    let mut tombstone = phone(6, 10, None);
    tombstone.envelope.source_key = deleted.envelope.source_key.clone();
    tombstone.envelope.revision = hx_schema::Revision::new("2");
    tombstone.envelope.operation = Operation::Delete;
    let support = PhoneBoundarySupport::from_observations(&[
        phone(1, 0, Some(10)),
        phone(2, 20, None),
        other,
        total,
        deleted,
        tombstone,
        phone(7, 10, Some(14)),
        phone(8, 15, Some(20)),
        phone(9, 14, None),
    ]);
    let gap = |ids: &[i64], start| {
        episode_boundary_gap(&timeline, Some(&support), &[1], Some(ids), at(10), start)
    };
    for ids in [&[][..], &[3], &[5], &[6], &[2, 99]] {
        assert!(gap(ids, at(10)).is_some());
    }
    assert!(gap(&[2], at(9)).is_some());
    assert!(gap(&[2], at(14)).is_none());
    assert_eq!(gap(&[2], at(20)).unwrap().interval, Some(span(14, 15)));
    assert!(
        episode_boundary_gap(
            &timeline,
            Some(&support),
            &[2],
            None,
            at(20),
            at(20) + Duration::milliseconds(999)
        )
        .is_none()
    );
}

#[test]
fn hourly_health_bucket_identifies_the_phone_but_only_motion_bridges_a_gap() {
    let timeline = mac("presence", "locked");
    let mut hourly = phone(3, 0, Some(3600));
    hourly.envelope.payload = json!({"kind":"health", "metric":"resting_energy"});
    let mut observations = vec![phone(1, 0, Some(10)), phone(2, 20, Some(30)), hourly];
    let support = PhoneBoundarySupport::from_observations(&observations);
    let gap = |support: &PhoneBoundarySupport, ids: &[i64], start| {
        episode_boundary_gap(&timeline, Some(support), &[1], Some(ids), at(10), at(start))
    };
    assert!(gap(&support, &[3], 10).is_none());
    assert_eq!(
        gap(&support, &[2], 20).unwrap().interval,
        Some(span(10, 20))
    );
    observations.push(phone(4, 10, Some(20)));
    let support = PhoneBoundarySupport::from_observations(&observations);
    assert!(gap(&support, &[2], 20).is_none());
}

#[test]
fn other_recordings_cannot_mask_a_suppressed_mac_seam() {
    use hx_compile::CoverageSpan;
    let mut timeline = mac("focus", "Editor");
    let support = PhoneBoundarySupport::from_observations(&[phone(1, 0, Some(10))]);
    let mac_gap = CoverageSpan {
        lane_key: "device:mac".into(),
        interval: span(9, 10),
        state: CoverageState::Suppressed,
        reason: Some("capture[focus]:paused or policy gap".into()),
    };
    for (lane, collector) in [
        ("device:other", "capture[focus]"),
        ("device:mac", "other[focus]"),
        ("device:phone", "capture[phone]"),
    ] {
        timeline.coverage = vec![
            mac_gap.clone(),
            CoverageSpan {
                lane_key: lane.into(),
                interval: span(0, 30),
                state: CoverageState::Observed,
                reason: Some(format!("{collector}:evidence")),
            },
        ];
        let gap = episode_boundary_gap(
            &timeline,
            Some(&support),
            &[1],
            Some(&[1, 99]),
            at(10),
            at(10),
        )
        .unwrap();
        assert_eq!(gap.reason, "recording was off or unknown at the seam");
        assert_eq!(gap.interval, Some(span(9, 10)));
        assert!(boundary_has_gap(&timeline, at(10), at(20)));
    }
    // Only the non-observed portion of the touching probe needs repair.
    timeline.coverage.push(CoverageSpan {
        state: CoverageState::Observed,
        reason: Some("capture[focus]:evidence".into()),
        ..mac_gap
    });
    assert!(!boundary_has_gap(&timeline, at(10), at(10)));

    // Without focus metadata the fallback must still keep devices separate.
    timeline.coverage.pop();
    timeline.coverage[0].state = CoverageState::Unknown;
    for coverage in &mut timeline.coverage {
        coverage.reason = None;
    }
    assert!(boundary_has_gap(&timeline, at(10), at(10)));
    assert!(boundary_has_gap(&timeline, at(10), at(20)));
}

#[test]
fn heuristic_attention_does_not_veto_recorded_focus_or_replace_it() {
    for label in ["unknown", "probably_away", "locked_or_asleep"] {
        let mut timeline = mac("attention", label);
        timeline.lanes.extend(mac("focus", "Editor").lanes);
        assert_eq!(
            boundary_has_gap(&timeline, at(10), at(20)),
            label == "locked_or_asleep"
        );
        timeline.lanes.last_mut().unwrap().intervals[0].uncertain_edges = true;
        assert!(boundary_has_gap(&timeline, at(10), at(20)));
    }
}

#[test]
fn unrelated_inactive_mac_does_not_veto_active_mac_join() {
    use hx_compile::CoverageSpan;
    let mut timeline = mac("focus", "Editor");
    timeline.coverage = vec![
        CoverageSpan {
            lane_key: "device:mac".into(),
            interval: span(0, 30),
            state: CoverageState::Observed,
            reason: Some("active[focus]:evidence".into()),
        },
        CoverageSpan {
            lane_key: "device:other-mac".into(),
            interval: span(0, 30),
            state: CoverageState::Unknown,
            reason: Some("other[focus]:unrecorded".into()),
        },
    ];
    assert!(episode_boundary_gap(&timeline, None, &[99], Some(&[99]), at(10), at(20)).is_none());
    assert!(episode_boundary_gap(&timeline, None, &[99], None, at(10), at(10)).is_none());
}

#[test]
fn sub_second_recording_and_motion_holes_do_not_split_a_seam() {
    use hx_compile::CoverageSpan;
    let mut timeline = mac("focus", "Editor");
    timeline.coverage = vec![
        CoverageSpan {
            lane_key: "device:mac".into(),
            interval: Interval {
                start: at(0),
                end: at(15),
            },
            state: CoverageState::Observed,
            reason: Some("capture[focus]:evidence".into()),
        },
        CoverageSpan {
            lane_key: "device:mac".into(),
            interval: Interval {
                start: at(15),
                end: at(15) + Duration::milliseconds(200),
            },
            state: CoverageState::Unknown,
            reason: Some("capture[focus]:seam".into()),
        },
        CoverageSpan {
            lane_key: "device:mac".into(),
            interval: Interval {
                start: at(15) + Duration::milliseconds(200),
                end: at(30),
            },
            state: CoverageState::Observed,
            reason: Some("capture[focus]:evidence".into()),
        },
    ];
    assert!(episode_boundary_gap(&timeline, None, &[99], Some(&[99]), at(10), at(20)).is_none());

    // Same 1-second tolerance applies to phone motion bridge holes.
    let mut m1 = phone(7, 10, Some(15));
    m1.envelope.time.source_end = Some(at(15));
    let mut m2 = phone(8, 15, Some(20));
    m2.envelope.time.source_start = Some(at(15) + Duration::milliseconds(200));
    let support = PhoneBoundarySupport::from_observations(&[
        phone(1, 0, Some(10)),
        phone(2, 20, Some(30)),
        m1,
        m2,
    ]);
    let locked = mac("presence", "locked");
    assert!(
        episode_boundary_gap(&locked, Some(&support), &[1], Some(&[2]), at(10), at(20)).is_none()
    );

    // Adjacent sub-second Unknown + Suppressed spans combine into a >= 1s hole at a touching seam.
    let mut combined = mac("focus", "Editor");
    combined.coverage = vec![
        CoverageSpan {
            lane_key: "device:mac".into(),
            interval: Interval {
                start: at(9) + Duration::milliseconds(400),
                end: at(10),
            },
            state: CoverageState::Unknown,
            reason: Some("capture[focus]:gap".into()),
        },
        CoverageSpan {
            lane_key: "device:mac".into(),
            interval: Interval {
                start: at(10),
                end: at(10) + Duration::milliseconds(600),
            },
            state: CoverageState::Suppressed,
            reason: Some("capture[focus]:paused".into()),
        },
    ];
    let gap = episode_boundary_gap(&combined, None, &[99], Some(&[99]), at(10), at(10)).unwrap();
    assert_eq!(gap.reason, "recording was off or unknown at the seam");
}
