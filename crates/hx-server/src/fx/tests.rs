use super::*;

#[test]
fn continuation_audit_prefers_final_decisions_and_keeps_only_relevant_refusals() {
    let at = chrono::DateTime::UNIX_EPOCH;
    let mut repaired: Interpretation = serde_json::from_value(json!({
        "window":{"start":at, "end":at}, "tasks":[], "summary":"", "check_failures":[],
        "provenance":{"input_digest":"", "compiler_version":"", "prompt_version":"", "model":"", "created_at":at},
        "episodes":[{"id":"ride", "title":"Ride", "description":"", "confidence":1.0,
            "intervals":[], "claims":[], "evidence":[], "continues_episode_id":"trip"}]
    })).unwrap();
    let refusal = |ep: &str, prior: &str, reason: &str| ContinuationRecord {
        episode_id: ep.into(),
        prior_episode_id: prior.into(),
        outcome: "refused".into(),
        reason: Some(reason.into()),
    };
    let named = ContinuationRecord {
        episode_id: "ride".into(),
        prior_episode_id: "trip".into(),
        outcome: "named".into(),
        reason: None,
    };
    repaired.continuations.push(named.clone());
    let lost = refusal("missing", "earlier", "removed");
    let latest = refusal("ride", "other", "latest");
    consolidate_continuations(
        &mut repaired,
        vec![lost.clone(), lost.clone()],
        vec![
            refusal("ride", "trip", "first attempt"),
            refusal("draft", "trip", "abandoned"),
            refusal("ride", "other", "first attempt"),
            latest.clone(),
        ],
    );
    assert_eq!(repaired.continuations, [named, lost, latest]);
}

/// Re-exec keeps environment selection realistic without mutating Rust's shared env.
#[test]
#[cfg(unix)]
fn configured_fx_is_isolated_and_rejects_bad_logins_before_launch() {
    use std::os::unix::fs::PermissionsExt;
    if let Ok(case) = std::env::var("HX_FX_TEST_CASE") {
        let runtime = tokio::runtime::Runtime::new().unwrap();
        runtime.block_on(async {
            let config = Config::from_env();
            let store = Store::create(
                std::path::PathBuf::from(std::env::var_os("HOME").unwrap()).join("state"),
            )
            .await
            .unwrap();
            let broker = Broker::new(
                store,
                DisclosurePolicy::default(),
                SensitiveEgress::from_env(),
                Interval {
                    start: "2026-01-01T00:00:00Z".parse().unwrap(),
                    end: "2026-01-01T04:00:00Z".parse().unwrap(),
                },
            );
            let result = run(&config, &broker, "synthetic instruction").await;
            if case == "default" {
                assert!(result.is_err());
                assert!(!config.binary.with_extension("called").exists());
            } else if let Some(reason) = case.strip_prefix("bad-") {
                let error = format!("{:#}", result.unwrap_err());
                assert!(
                    error.contains(reason.split(':').next().unwrap()),
                    "{case}: {error}"
                );
                assert!(!config.binary.with_extension("called").exists());
            } else {
                let result = result.unwrap_or_else(|error| {
                    panic!(
                        "{error:#}: {}",
                        std::fs::read_to_string(config.binary.with_extension("error"))
                            .unwrap_or_default()
                    )
                });
                assert_eq!(result["model"], std::env::var("HX_FX_MODEL").unwrap());
            }
        });
        return;
    }
    let mut failures = vec![];
    for case in [
        "default",
        "codex",
        "grok",
        "gateway",
        "bad-AI_GATEWAY_API_KEY",
        "bad-AI_GATEWAY_API_KEY:missing",
        "bad-credential",
        "bad-credential:missing",
        "bad-credential:symlink",
        "bad-provider",
        "bad-HX_FX_MODEL",
        "bad-HX_FX_EFFORT",
    ] {
        let dir = tempfile::tempdir().unwrap();
        let binary = dir.path().join("fake-fx");
        let script = r#"#!/usr/bin/python3
import json, os, pathlib, stat, sys, traceback
sys.excepthook = lambda kind, error, tb: pathlib.Path(__file__).with_suffix('.error').write_text(''.join(traceback.format_exception(kind, error, tb)))
pathlib.Path(__file__).with_suffix('.called').touch()
if '--version' in sys.argv:
 print('0.0.16'); sys.exit(0)
home = pathlib.Path(os.environ['HOME'])
assert home != pathlib.Path(__file__).parent
assert pathlib.Path.cwd().resolve() == (home/'work').resolve()
assert not {'VERCEL_OIDC_TOKEN','FX_AI_GATEWAY_API_KEY','UNRELATED_SECRET','HX_FX_MODEL'} & os.environ.keys()
assert os.environ['FX_DISABLE_KEYCHAIN'] == '1'
provider = os.environ['FX_PROVIDER']; model = os.environ['FX_MODEL']
assert provider == 'EXPECTED_PROVIDER'
settings_bytes = (home/'.fx/settings.json').read_bytes()
settings = json.loads(settings_bytes)
assert settings['provider'] == provider and settings['models'] == {provider: model}
assert sys.argv[sys.argv.index('--model')+1] == model
assert sys.argv[sys.argv.index('--effort')+1] == settings['effort']
assert settings['permission']['*'] == 'deny' and settings['context'] is False
assert settings['effort'] == 'low'
if provider == 'gateway':
 assert os.environ['AI_GATEWAY_API_KEY'] == 'synthetic-key'
 assert not list((home/'.fx').glob('*auth.json'))
else:
 assert 'AI_GATEWAY_API_KEY' not in os.environ
 name = 'grok-auth.json' if provider == 'grok' else 'chatgpt-auth.json'
 login = home/'.fx'/name
 assert stat.S_IMODE(login.stat().st_mode) == 0o600 and login.stat().st_nlink == 1
 assert json.loads(login.read_text()) == {}
 login.write_text('{"synthetic_refreshed":true}')
print(json.dumps({'exit_code':0,'model':model,'steps':2,'final_output':'synthetic answer','tool_calls':[]}))
"#;
        let provider = if case.contains("gateway") || case.contains("AI_GATEWAY") {
            "gateway"
        } else if case == "grok" {
            "grok"
        } else {
            "codex"
        };
        std::fs::write(&binary, script.replace("EXPECTED_PROVIDER", provider)).unwrap();
        std::fs::set_permissions(&binary, std::fs::Permissions::from_mode(0o700)).unwrap();
        let profile = dir.path().join(".fx");
        std::fs::create_dir(&profile).unwrap();
        let name = if provider == "grok" {
            "grok-auth.json"
        } else {
            "chatgpt-auth.json"
        };
        let credential = profile.join(name);
        std::fs::write(
            &credential,
            if case == "bad-credential" {
                "not json"
            } else {
                "{}"
            },
        )
        .unwrap();
        if case == "bad-credential:missing" {
            std::fs::remove_file(&credential).unwrap();
        } else if case == "bad-credential:symlink" {
            let target = profile.join("synthetic-target.json");
            std::fs::rename(&credential, &target).unwrap();
            std::os::unix::fs::symlink(target, &credential).unwrap();
        }
        let mut command = std::process::Command::new(std::env::current_exe().unwrap());
        command
            .args([
                "--exact",
                "fx::tests::configured_fx_is_isolated_and_rejects_bad_logins_before_launch",
                "--nocapture",
            ])
            .env_clear()
            .env("HOME", dir.path())
            .env("HX_FX_TEST_CASE", case)
            .env("HX_FX_BINARY", &binary)
            .env("UNRELATED_SECRET", "synthetic-canary")
            .env("VERCEL_OIDC_TOKEN", "synthetic-canary")
            .env("FX_AI_GATEWAY_API_KEY", "synthetic-canary")
            .env(
                "AI_GATEWAY_API_KEY",
                if case == "bad-AI_GATEWAY_API_KEY" {
                    " "
                } else {
                    "synthetic-key"
                },
            );
        if case == "bad-AI_GATEWAY_API_KEY:missing" {
            command.env_remove("AI_GATEWAY_API_KEY");
        }
        if case != "default" {
            command
                .env(
                    "HX_FX_PROVIDER",
                    if case == "bad-provider" {
                        "unknown"
                    } else {
                        provider
                    },
                )
                .env(
                    "HX_FX_MODEL",
                    if case == "bad-HX_FX_MODEL" {
                        " "
                    } else {
                        "synthetic-model"
                    },
                )
                .env(
                    "HX_FX_EFFORT",
                    if case == "bad-HX_FX_EFFORT" {
                        " "
                    } else {
                        "low"
                    },
                );
        }
        let output = command.output().unwrap();
        if !output.status.success() {
            failures.push(format!(
                "{case}: {}\n{}",
                String::from_utf8_lossy(&output.stdout),
                String::from_utf8_lossy(&output.stderr)
            ));
            continue;
        }
        if matches!(case, "codex" | "grok") {
            assert_eq!(
                std::fs::read_to_string(credential).unwrap(),
                "{\"synthetic_refreshed\":true}"
            );
        }
    }
    assert!(failures.is_empty(), "{}", failures.join("\n"));
}
#[test]
fn long_source_spans_only_support_the_start_but_meetings_keep_their_span() {
    let window = Interval {
        start: "2026-01-01T10:00:00Z".parse().unwrap(),
        end: "2026-01-01T14:00:00Z".parse().unwrap(),
    };
    for (connector, start, hours, extra_seconds, point) in [
        ("source:mail", window.start, 4, 1, true),
        ("source:mail", window.start, 4, 0, false),
        ("source:mail", window.start, 1, 0, false),
        (
            "source:mail",
            window.start - chrono::Duration::hours(1),
            6,
            0,
            true,
        ),
        ("editor:synthetic", window.start, 6, 0, false),
    ] {
        let end = start + chrono::Duration::hours(hours) + chrono::Duration::seconds(extra_seconds);
        let envelope = serde_json::from_value(json!({
            "envelope_version":1, "observation_id":"01J0000000000000000000000A",
            "connector_instance":connector, "source_key":"synthetic-item", "revision":"1",
            "operation":"upsert", "kind":"source.email", "schema_version":1,
            "time":{"source_start":start,"source_end":end,"observed_at":end,"resolution_ms":1},
            "links":[], "sensitivity":"normal", "payload":{"title":"Synthetic meeting"}, "blobs":[]
        }))
        .unwrap();
        let observations = [hx_compile::Observation {
            id: 1,
            received_at: end,
            envelope,
        }];
        let timeline = hx_compile::compile(&observations, window);
        let digest = hx_interpret::build_digest(
            &timeline,
            &observations,
            &[],
            hx_interpret::DigestConfig::default(),
        );
        let mut support = citation_support(&timeline, &observations, window);
        for (id, spans) in digest.support() {
            support.entry(id).or_default().extend(spans);
        }
        let expected = if point {
            Interval {
                start,
                end: start + chrono::Duration::seconds(1),
            }
        } else {
            Interval { start, end }.intersect(&window).unwrap()
        };
        if window.contains(start) {
            assert_eq!(
                digest.lines,
                vec![(expected, vec![1])],
                "{connector} {hours}h +{extra_seconds}s"
            );
            assert!(digest.text.contains(&format!(
                "{}-{} source.email",
                expected.start.format("%H:%M:%S"),
                expected.end.format("%H:%M:%S")
            )));
        } else {
            assert!(
                digest.lines.is_empty(),
                "an out-of-window start must not be clamped into the window"
            );
        }
        if point {
            assert!(
                support
                    .values()
                    .flatten()
                    .all(|s| s.start == start && s.end <= start + chrono::Duration::seconds(1)),
                "{support:?}"
            );
        } else {
            assert!(support[&1].contains(&expected));
        }
        let mut packet = hx_interpret::build_packet(
            &timeline,
            &[hx_interpret::EvidenceItem::classified(
                1,
                start,
                "normal:source.email",
                "Synthetic meeting",
                hx_schema::Sensitivity::Normal,
                false,
            )
            .unwrap()],
            &[],
            &[],
        );
        let spans: Vec<_> = support.values().flatten().collect();
        packet.timeline_text = format!(
            "time_support={}\ntime_support_by_evidence={}\n",
            serde_json::to_string(&spans).unwrap(),
            serde_json::to_string(&support).unwrap()
        );
        let claimed = if point { window } else { expected };
        let interpretation: hx_interpret::Interpretation = serde_json::from_value(json!({
                "window":window,"episodes":[{"id":"synthetic","intervals":[claimed],"title":"Synthetic meeting","description":"Source reported a meeting",
                "claims":[{"actor":"source","action":"reported","object":"meeting","outcome":"unknown","basis":"reported_by_source","evidence":[1]}],"evidence":[1],"confidence":0.5}],
                "tasks":[],"summary":"Synthetic meeting","check_failures":[],"provenance":{"input_digest":packet.input_digest,"compiler_version":timeline.compiler_version,"prompt_version":hx_interpret::PROMPT_VERSION,"model":"synthetic","created_at":window.start}
            })).unwrap();
        assert_eq!(
            hx_interpret::check(&interpretation, &packet).is_empty(),
            !point
        );
    }
}

#[test]
fn citations_support_raw_wall_times_clipped_to_the_window() {
    // A focus span opened before the window whose monotonic duration ends 3 ms
    // after its declared wall end, as real macOS spans do.
    let envelope: hx_schema::Envelope = serde_json::from_value(json!({
            "envelope_version": 1,
            "observation_id": "01J0000000000000000000000A",
            "connector_instance": "macos-agent:synthetic",
            "source_key": "focus:synthetic",
            "revision": "1",
            "operation": "upsert",
            "kind": "focus.span",
            "schema_version": 1,
            "time": {
                "source_start": "2026-01-01T09:58:00Z",
                "source_end": "2026-01-01T10:05:00Z",
                "resolution_ms": 0,
                "observed_at": "2026-01-01T10:05:00Z",
                "mono_start": {"domain": "mach_continuous", "boot_id": "synthetic-boot", "nanos": 0},
                "mono_end": {"domain": "mach_continuous", "boot_id": "synthetic-boot", "nanos": 420_003_000_000u64}
            },
            "links": [],
            "sensitivity": "normal",
            "payload": {"app_name": "Synthetic Browser", "app_bundle_id": "com.example.browser", "window_title": "Synthetic page", "pid": 1, "display": null},
            "blobs": []
        }))
        .unwrap();
    let window = Interval {
        start: "2026-01-01T10:00:00Z".parse().unwrap(),
        end: "2026-01-01T14:00:00Z".parse().unwrap(),
    };
    let observations = vec![hx_compile::Observation {
        id: 7,
        received_at: window.start,
        envelope,
    }];
    let timeline = hx_compile::compile(&observations, window);
    let support = citation_support(&timeline, &observations, window);
    let declared = Interval {
        start: window.start,
        end: "2026-01-01T10:05:00Z".parse().unwrap(),
    };
    assert!(support[&7].contains(&declared), "{:?}", support[&7]);
    assert!(support[&7].iter().all(|s| s.start >= window.start));

    // With no declared time and no compiled span, keep the broker's
    // observed_at point. This must not acquire a duration or use received_at.
    let mut untimed = observations[0].clone();
    untimed.id = 8;
    untimed.envelope.time.source_start = None;
    untimed.envelope.time.source_end = None;
    untimed.envelope.time.mono_start = None;
    untimed.envelope.time.mono_end = None;
    let support = citation_support(&timeline, std::slice::from_ref(&untimed), window);
    assert_eq!(
        support[&8],
        vec![Interval {
            start: untimed.envelope.time.observed_at,
            end: untimed.envelope.time.observed_at,
        }]
    );
    untimed.envelope.time.observed_at = window.start - chrono::Duration::seconds(1);
    assert!(!citation_support(&timeline, &[untimed], window).contains_key(&8));
}
#[test]
fn isolated_credential_refresh_survives_cleanup_and_serializes_jobs() {
    let dir = tempfile::tempdir().unwrap();
    let source = dir.path().join("synthetic-auth.json");
    std::fs::write(&source, b"{}").unwrap();
    let isolated = dir.path().join("synthetic-isolated.json");
    let lease = CredentialLease::acquire(&source, isolated.clone()).unwrap();
    let busy = CredentialLease::acquire(&source, dir.path().join("other.json"))
        .err()
        .unwrap();
    assert!(matches!(
        busy.downcast_ref::<hx_jobs::Deferred>(),
        Some(hx_jobs::Deferred::ProviderBusy)
    ));
    let busy = busy.context("fx codex credential unavailable; run fx login codex");
    assert_eq!(crate::run_log::problem(&busy), "busy");
    std::fs::write(&isolated, b"{\"synthetic\":true}").unwrap();
    drop(lease);
    assert_eq!(std::fs::read(&source).unwrap(), b"{\"synthetic\":true}");
    let _next = CredentialLease::acquire(&source, isolated).unwrap();
}

/// A stand-in `claude`: `body` runs after `--version` is answered.
#[cfg(unix)]
async fn claude_fixture(dir: &std::path::Path, body: &str) -> (Config, Broker) {
    use std::os::unix::fs::PermissionsExt;
    let binary = dir.join("claude");
    std::fs::write(
        &binary,
        format!("#!/usr/bin/python3\nimport json,sys\nif '--version' in sys.argv: print('2.1.357 (Claude Code)');sys.exit(0)\n{body}\n"),
    )
    .unwrap();
    std::fs::set_permissions(&binary, std::fs::Permissions::from_mode(0o700)).unwrap();
    let store = Store::create(dir.join("state")).await.unwrap();
    let mut preferences = crate::preferences::load(&store).await.unwrap();
    preferences.model = Some(crate::preferences::Model {
        provider: "claude".into(),
        model: "claude-sonnet-5-6".into(),
        effort: None,
        fast: false,
    });
    crate::preferences::save(&store, &preferences)
        .await
        .unwrap();
    let broker = Broker::new(
        store,
        DisclosurePolicy::default(),
        SensitiveEgress::Full,
        Interval {
            start: "2026-01-01T00:00:00Z".parse().unwrap(),
            end: "2026-01-01T00:30:00Z".parse().unwrap(),
        },
    );
    let mut config = Config::from_env();
    config.binary = binary;
    (config, broker)
}

#[tokio::test]
async fn review_claude_rejected_model_is_reported_as_model() {
    let mut problems = vec![];
    // First text is what Claude Code 2.1.357 really prints for an unknown model.
    for text in [
        "There's an issue with the selected model (claude-nonexistent-9). It may not exist or you may not have access to it. Run --model to pick a different model.",
        "model_not_found",
    ] {
        let dir = tempfile::tempdir().unwrap();
        let body = format!(
            "print(json.dumps({{'is_error':True,'api_error_status':404,'api_error_type':'not_found_error','num_turns':1,'result':{text:?}}}));sys.exit(1)"
        );
        let (config, broker) = claude_fixture(dir.path(), &body).await;
        let error = run(&config, &broker, "synthetic").await.unwrap_err();
        problems.push(crate::run_log::problem(&error));
    }
    assert_eq!(problems, ["model", "model"]);
}

#[tokio::test]
async fn review_claude_overload_is_not_a_plan_usage_limit() {
    let dir = tempfile::tempdir().unwrap();
    let (config, broker) = claude_fixture(dir.path(), "print(json.dumps({'is_error':True,'api_error_status':529,'num_turns':1,'result':'API Error: 529 Overloaded'}));sys.exit(1)").await;
    let error = run(&config, &broker, "synthetic").await.unwrap_err();
    assert_ne!(crate::run_log::problem(&error), "usage_limit", "{error:#}");
}

#[tokio::test]
async fn review_claude_plan_runs_do_not_spend_the_dollar_limit() {
    let dir = tempfile::tempdir().unwrap();
    let (config, mut broker) = claude_fixture(dir.path(), "print(json.dumps({'is_error':False,'num_turns':1,'result':'ok','total_cost_usd':1.5,'usage':{'input_tokens':5,'output_tokens':5}}))").await;
    let store = broker.store.clone();
    let mut preferences = crate::preferences::load(&store).await.unwrap();
    preferences.spend_limit_usd = Some(1.0);
    crate::preferences::save(&store, &preferences)
        .await
        .unwrap();
    let log = crate::run_log::RunLog::start(
        &store,
        crate::run_log::Start {
            kind: "pass",
            job_id: None,
            window_start: None,
            label: None,
            provider: "claude",
            model: "claude-sonnet-5-6",
            effort: "",
        },
    )
    .await
    .unwrap();
    broker.run_log = Some(log.clone());
    run(&config, &broker, "synthetic").await.unwrap();
    log.finish("done", None, None).await;
    crate::run_log::check_spending(&store)
        .await
        .expect("a subscription run costs $0, so the next pass must not be held");
}

#[tokio::test]
async fn review_claude_honours_the_step_limit() {
    let dir = tempfile::tempdir().unwrap();
    // Like the real CLI: --max-turns stops the run, nothing else does.
    let (mut config, broker) = claude_fixture(dir.path(), "a=sys.argv\nn=int(a[a.index('--max-turns')+1]) if '--max-turns' in a else 500\nprint(json.dumps({'is_error':n<500,'subtype':'success' if n==500 else 'error_max_turns','num_turns':n,'result':'ok' if n==500 else None}));sys.exit(n<500)").await;
    config.max_steps = 5;
    let steps = run(&config, &broker, "synthetic")
        .await
        .map(|v| v["steps"].as_u64().unwrap())
        .unwrap_or(0);
    assert!(
        steps <= 5,
        "HX_FX_MAX_STEPS=5 but the run took {steps} steps"
    );
}

#[tokio::test]
async fn review_doctor_rejects_a_signed_out_claude() {
    let dir = tempfile::tempdir().unwrap();
    let (config, broker) = claude_fixture(dir.path(), "if sys.argv[1:3]==['auth','status']: print(json.dumps({'loggedIn':False}))\nelse: print(json.dumps({'is_error':True,'result':'Not logged in · Please run /login'}))\nsys.exit(1)").await;
    let selection = Selection::for_store(&broker.store).await.unwrap();
    let result = doctor_selection(&config, &selection, None).await;
    assert!(
        result.is_err(),
        "doctor says the login check passed for a signed-out claude"
    );
}

#[cfg(unix)]
fn review_reexec(name: &str, home: &std::path::Path, env: &[(&str, &str)]) -> bool {
    if std::env::var_os("HX_REVIEW_CHILD").is_some() {
        return true;
    }
    let output = std::process::Command::new(std::env::current_exe().unwrap())
        .args(["--exact", &format!("fx::tests::{name}"), "--nocapture"])
        .env_clear()
        .env("HOME", home)
        .env("HX_REVIEW_CHILD", "1")
        .envs(env.iter().copied())
        .output()
        .unwrap();
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    false
}

#[test]
fn review_signed_out_claude_is_not_signed_in() {
    let dir = tempfile::tempdir().unwrap();
    // Claude Code 2.1.357 writes this file on its first run, before any login.
    std::fs::write(
        dir.path().join(".claude.json"),
        r#"{"firstStartTime":"2026-12-24T18:17:00Z"}"#,
    )
    .unwrap();
    if review_reexec("review_signed_out_claude_is_not_signed_in", dir.path(), &[]) {
        assert!(!login_present("claude"), "signed_in is true with no login");
    }
}

#[test]
fn review_hx_provider_claude_survives_saved_settings_without_a_model() {
    let dir = tempfile::tempdir().unwrap();
    if review_reexec(
        "review_hx_provider_claude_survives_saved_settings_without_a_model",
        dir.path(),
        &[("HX_PROVIDER", "claude")],
    ) {
        tokio::runtime::Runtime::new().unwrap().block_on(async {
            let store = Store::create(dir.path().join("state")).await.unwrap();
            // What saving any other setting stored for an HX_PROVIDER=claude install before this change.
            crate::preferences::save(&store, &Default::default())
                .await
                .unwrap();
            let selection = Selection::for_store(&store).await.map(|s| s.provider);
            assert_eq!(selection.map_err(|e| format!("{e:#}")), Ok("claude".into()));
        });
    }
}

#[tokio::test]
async fn review_claude_parallel_lookups_are_not_a_turn_overrun() {
    let dir = tempfile::tempdir().unwrap();
    // Claude Code 2.1.348 and 2.1.357, real output for `--max-turns 3` and one
    // message with 8 parallel tool calls: success, and num_turns is 9.
    let (mut config, broker) = claude_fixture(dir.path(), "a=sys.argv\nassert a[a.index('--max-turns')+1]=='3'\nprint(json.dumps({'is_error':False,'subtype':'success','num_turns':9,'result':'the finished page'}))").await;
    config.max_steps = 3;
    let answer = run(&config, &broker, "synthetic").await;
    assert_eq!(
        answer
            .map(|v| v["final_output"].clone())
            .map_err(|e| format!("{e:#}")),
        Ok(json!("the finished page"))
    );
}
