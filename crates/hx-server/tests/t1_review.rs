use axum::{Router, body::Body, http::Request};
use http_body_util::BodyExt;
use hx_server::{
    control::{self, App, Asked, Kind},
    disclosure::DisclosurePolicy,
};
use hx_store::Store;
use serde_json::{Value, json};
use tower::ServiceExt;

async fn setup() -> (tempfile::TempDir, Store, Router, String, String) {
    let dir = tempfile::tempdir().unwrap();
    let store = Store::create(dir.path()).await.unwrap();
    let agent = store
        .create_token("Test agent", vec![], vec!["agent".into()])
        .await
        .unwrap();
    let phone = store
        .create_token(
            "Test phone",
            vec!["ios:phone".into()],
            vec!["ingest".into()],
        )
        .await
        .unwrap();
    let router = hx_server::router(store.clone(), DisclosurePolicy::default());
    (dir, store, router, agent, phone)
}

async fn post(router: &Router, path: &str, login: &str, body: Value) -> Value {
    let mut request = Request::post(path)
        .header("host", "localhost")
        .header("content-type", "application/json")
        .header("accept", "application/json, text/event-stream")
        .header("authorization", format!("Bearer {login}"));
    if path == "/mcp" {
        request = request
            .header("mcp-protocol-version", "2026-07-28")
            .header("mcp-method", "tools/call")
            .header("mcp-name", body["params"]["name"].as_str().unwrap());
    }
    let response = router
        .clone()
        .oneshot(request.body(Body::from(body.to_string())).unwrap())
        .await
        .unwrap();
    let status = response.status();
    let body = response.into_body().collect().await.unwrap().to_bytes();
    assert_eq!(status, 200, "{path}: {}", String::from_utf8_lossy(&body));
    serde_json::from_slice(&body).unwrap()
}

async fn tool(router: &Router, login: &str, name: &str, arguments: Value) -> Value {
    post(
        router,
        "/mcp",
        login,
        json!({
            "jsonrpc":"2.0","id":1,"method":"tools/call",
            "params":{
            "name":name,"arguments":arguments,"_meta":{
                "io.modelcontextprotocol/protocolVersion":"2026-07-28",
                "io.modelcontextprotocol/clientCapabilities":{}
            }
        }
        }),
    )
    .await["result"]["structuredContent"]
        .clone()
}

async fn report(router: &Router, phone: &str, applied: i64, blocked: &[&str]) -> Value {
    post(
        router,
        "/v1/phone/phone/control",
        phone,
        json!({
            "applied":applied,"blocked":blocked,"time_zone":"UTC"
        }),
    )
    .await
}

#[tokio::test]
async fn flanking_days_do_not_prove_unobserved_hours() {
    let (_dir, _store, router, agent, phone) = setup().await;
    report(&router, &phone, 0, &[]).await;
    let events: Vec<_> = ["2026-01-03", "2026-01-04", "2026-01-05"]
        .into_iter()
        .map(|day| {
            json!({
                "id":format!("screen_time.{day}T12:00:00Z"),"kind":"screen_time",
                "revision":"r1","start":format!("{day}T12:00:00Z"),"end":format!("{day}T13:00:00Z"),
                "observed_at":format!("{day}T13:00:00Z"),
                "title":"Screen Time","summary":"Only the noon hour was captured",
                "details":{"Total (s)":"35","Pickups":"2","Notifications":"1"}
            })
        })
        .collect();
    let ack = post(
        &router,
        "/v1/phone/phone/events",
        &phone,
        json!({"events":events}),
    )
    .await;
    assert_eq!(ack["accepted"].as_array().unwrap().len(), 3);
    let answer = tool(
        &router,
        &agent,
        "get_screen_time",
        json!({
            "start_date":"2026-01-04","end_date":"2026-01-04",
            "start_hour":0,"end_hour":5,"group_by":"hour_of_day"
        }),
    )
    .await;
    assert_eq!(answer["coverage"]["data"], "none", "{answer}");
    assert!(answer.get("total").is_none(), "{answer}");
}

#[tokio::test]
async fn future_end_of_requested_range_is_reported_as_unrecorded() {
    let (_dir, _store, router, agent, phone) = setup().await;
    report(&router, &phone, 0, &[]).await;
    let today = chrono::Utc::now().date_naive();
    let tomorrow = today.succ_opt().unwrap();
    let answer = tool(
        &router,
        &agent,
        "get_screen_time",
        json!({
            "start_date":today.pred_opt().unwrap(),"end_date":tomorrow,"group_by":"day"
        }),
    )
    .await;
    assert_eq!(
        answer["showing"]["end_date"],
        tomorrow.to_string(),
        "{answer}"
    );
    assert_eq!(
        answer["coverage"]["days_without_data"][0]["to"],
        tomorrow.to_string(),
        "{answer}"
    );
}

#[tokio::test]
async fn change_lookup_honors_explicit_phone() {
    let (_dir, store, router, agent, phone) = setup().await;
    let other = store
        .create_token(
            "Other phone",
            vec!["ios:other".into()],
            vec!["ingest".into()],
        )
        .await
        .unwrap();
    report(&router, &phone, 0, &[]).await;
    post(
        &router,
        "/v1/phone/other/control",
        &other,
        json!({
            "applied":0,"blocked":[],"time_zone":"UTC"
        }),
    )
    .await;
    let apps = [App {
        id: "com.example.app".into(),
        name: "Test app".into(),
    }];
    let Asked::Change { id, .. } = control::ask(&store, "phone", Kind::Block, &apps, "Test agent")
        .await
        .unwrap()
    else {
        panic!("expected change");
    };
    report(&router, &phone, id, &["com.example.app"]).await;
    let answer = tool(
        &router,
        &agent,
        "get_action",
        json!({
            "device":"Other phone","change_id":id
        }),
    )
    .await;
    assert!(answer.get("error").is_some(), "{answer}");
}

#[tokio::test]
async fn repeating_a_mismatched_change_notifies_phone() {
    let (_dir, store, router, _agent, phone) = setup().await;
    report(&router, &phone, 0, &[]).await;
    let apps = [App {
        id: "com.example.app".into(),
        name: "Test app".into(),
    }];
    let Asked::Change { id, .. } = control::ask(&store, "phone", Kind::Block, &apps, "Test agent")
        .await
        .unwrap()
    else {
        panic!("expected original change");
    };
    report(&router, &phone, id, &[]).await;
    let Asked::Change { tell_phone, .. } =
        control::ask(&store, "phone", Kind::Block, &apps, "Test agent")
            .await
            .unwrap()
    else {
        panic!("expected retry");
    };
    assert!(
        tell_phone,
        "retry suppressed despite a report with the requested app missing"
    );
}

#[tokio::test]
async fn replaced_offline_action_stays_replaced_after_later_block() {
    let (_dir, store, router, agent, phone) = setup().await;
    report(&router, &phone, 0, &[]).await;
    let app = "com.example.app";
    sqlx::query("INSERT INTO app_names(id,name) VALUES(?,'Test app')")
        .bind(app)
        .execute(&store.pool)
        .await
        .unwrap();
    let first = tool(&router, &agent, "block_apps", json!({"apps":[app]})).await;
    assert_eq!(first["status"], "waiting_for_phone", "{first}");
    let first_id = first["change_id"].as_i64().unwrap();
    let cancelled = tool(&router, &agent, "unblock_apps", json!({"apps":[app]})).await;
    assert_eq!(cancelled["status"], "waiting_for_phone", "{cancelled}");
    let lookup = json!({"change_id":first_id});
    let replaced = tool(&router, &agent, "get_action", lookup.clone()).await;
    assert_eq!(replaced["status"], "replaced", "{replaced}");

    let next = tool(&router, &agent, "block_apps", json!({"apps":[app]})).await;
    let version = next["change_id"].as_i64().unwrap();
    report(&router, &phone, version, &[app]).await;
    let answer = tool(&router, &agent, "get_action", lookup).await;
    assert_eq!(answer["status"], "replaced", "{answer}");
}

#[tokio::test]
async fn device_reported_name_works_without_an_app_store_listing() {
    let (_dir, store, router, agent, phone) = setup().await;
    report(&router, &phone, 0, &[]).await;
    sqlx::query(
        "INSERT INTO app_names(id,name) VALUES('com.apple.MobileSMS',NULL),('Messages',NULL)",
    )
    .execute(&store.pool)
    .await
    .unwrap();
    let ack = post(&router, "/v1/phone/phone/events", &phone, json!({"events":[{
        "id":"screen_time.2026-01-04T12:00:00Z","kind":"screen_time","revision":"r1",
        "start":"2026-01-04T12:00:00Z","end":"2026-01-04T13:00:00Z",
        "observed_at":"2026-01-04T13:00:00Z","title":"Screen Time","summary":"Messages",
        "details":{"Total (s)":"35","App: Messages (com.apple.MobileSMS)":"35 s · 2 pickups · 1 notifications · Social"}
    }]})).await;
    assert_eq!(ack["accepted"].as_array().unwrap().len(), 1);
    let answer = tool(
        &router,
        &agent,
        "get_screen_time",
        json!({
            "start_date":"2026-01-04","end_date":"2026-01-04","apps":["Messages"]
        }),
    )
    .await;
    assert_eq!(answer["total"]["seconds"], 35, "{answer}");
}

#[tokio::test]
async fn recorded_hour_survives_the_fall_dst_transition() {
    let (_dir, _store, router, agent, phone) = setup().await;
    post(
        &router,
        "/v1/phone/phone/control",
        &phone,
        json!({
            "applied":0,"blocked":[],"time_zone":"America/New_York"
        }),
    )
    .await;
    let ack = post(
        &router,
        "/v1/phone/phone/events",
        &phone,
        json!({"events":[{
            "id":"screen_time.2026-11-01T05:00:00Z","kind":"screen_time","revision":"r1",
            "start":"2026-11-01T05:00:00Z","end":"2026-11-01T06:00:00Z",
            "observed_at":"2026-11-01T06:00:00Z","title":"Screen Time","summary":"First 1 AM hour",
            "details":{"Total (s)":"35","Pickups":"2","Notifications":"1"}
        }]}),
    )
    .await;
    assert_eq!(ack["accepted"].as_array().unwrap().len(), 1);
    let answer = tool(
        &router,
        &agent,
        "get_screen_time",
        json!({
            "start_date":"2026-11-01","end_date":"2026-11-01",
            "start_hour":1,"end_hour":2,"group_by":"hour_of_day"
        }),
    )
    .await;
    assert_eq!(answer["total"]["seconds"], 35, "{answer}");
}

#[tokio::test]
async fn omitted_limit_does_not_impose_a_hidden_row_limit() {
    let (_dir, _store, router, agent, phone) = setup().await;
    report(&router, &phone, 0, &[]).await;
    let events: Vec<_> = (0..20)
        .map(|hour| {
            let start = format!("2026-01-04T{hour:02}:00:00Z");
            let end = format!("2026-01-04T{:02}:00:00Z", hour + 1);
            let mut details = serde_json::Map::new();
            details.insert("Total (s)".into(), json!("1200"));
            for site in 0..40 {
                details.insert(
                    format!("Website: site-{hour}-{site}.example"),
                    json!("30 s · Productivity"),
                );
            }
            json!({
                "id":format!("screen_time.{start}"),"kind":"screen_time","revision":"r1",
                "start":start,"end":end,"observed_at":end,"title":"Screen Time",
                "summary":"Website usage","details":details
            })
        })
        .collect();
    let ack = post(
        &router,
        "/v1/phone/phone/events",
        &phone,
        json!({"events":events}),
    )
    .await;
    assert_eq!(ack["accepted"].as_array().unwrap().len(), 20);
    let args = json!({
        "start_date":"2026-01-04","end_date":"2026-01-04","group_by":"website"
    });
    let answer = tool(&router, &agent, "get_screen_time", args.clone()).await;
    assert_eq!(answer["row_count"], 800);
    let first = answer["rows"].as_array().unwrap().len();
    if let Some(cursor) = answer["next_cursor"].as_str() {
        let mut next_args = args;
        next_args["cursor"] = json!(cursor);
        let next = tool(&router, &agent, "get_screen_time", next_args).await;
        let remaining = next["rows"].as_array().unwrap().len();
        assert_eq!(first + remaining, 800);
        assert_eq!(
            first, 800,
            "{remaining} valid rows required another call at cursor {cursor}"
        );
    }
    assert_eq!(first, 800);
}

#[tokio::test]
async fn retry_unblock_all_resends_when_phone_still_reports_a_block() {
    let (_dir, _store, router, agent, phone) = setup().await;
    report(&router, &phone, 0, &["com.example.app"]).await;
    let first = tool(&router, &agent, "unblock_apps", json!({"all":true})).await;
    let id = first["change_id"].as_i64().unwrap();
    report(&router, &phone, id, &["com.example.app"]).await;
    let retry = tool(&router, &agent, "unblock_apps", json!({"all":true})).await;
    assert!(
        retry["change_id"].as_i64().is_some_and(|next| next > id),
        "first change {id}; retry must send a new revision: {retry}"
    );
}

async fn seed_sparse_history(router: &Router, phone: &str) {
    let start = chrono::NaiveDate::from_ymd_opt(2026, 1, 1).unwrap();
    for batch in 0..4 {
        let mut events = Vec::new();
        for day in batch * 25..(batch + 1) * 25 {
            let date = start + chrono::Days::new(day);
            for hour in (0..24).step_by(3) {
                let from = format!("{date}T{hour:02}:00:00Z");
                let to = format!("{date}T{:02}:00:00Z", hour + 1);
                events.push(json!({
                    "id":format!("screen_time.{from}"),"kind":"screen_time","revision":"r1",
                    "start":from,"end":to,"observed_at":to,"title":"Screen Time",
                    "summary":"One hour of app use",
                    "details":{
                        "Total (s)":"30",
                        "App: Example (com.example.app)":"30 s · 0 pickups · 0 notifications · Productivity"
                    }
                }));
            }
        }
        let ack = post(
            router,
            "/v1/phone/phone/events",
            phone,
            json!({"events":events}),
        )
        .await;
        assert_eq!(ack["accepted"].as_array().unwrap().len(), 200);
    }
}

#[tokio::test]
async fn sparse_coverage_can_continue_with_a_single_aggregate_row() {
    let (_dir, _store, router, agent, phone) = setup().await;
    report(&router, &phone, 0, &[]).await;
    seed_sparse_history(&router, &phone).await;
    let answer = tool(
        &router,
        &agent,
        "get_screen_time",
        json!({
            "start_date":"2026-01-01","end_date":"2026-04-10","group_by":"app"
        }),
    )
    .await;
    assert_eq!(answer["row_count"], 1);
    assert_eq!(answer["total"]["seconds"], 24_000);
    let chars = answer.to_string().chars().count();
    assert!(
        chars <= 50_000,
        "{chars} chars with one short aggregate row; next_cursor={}",
        answer["next_cursor"]
    );
}

#[tokio::test]
async fn partial_coverage_distinguishes_the_two_one_am_hours() {
    let coverage = async |from: &str, to: &str| {
        let (_dir, _store, router, agent, phone) = setup().await;
        post(
            &router,
            "/v1/phone/phone/control",
            &phone,
            json!({
                "applied":0,"blocked":[],"time_zone":"America/New_York"
            }),
        )
        .await;
        let ack = post(
            &router,
            "/v1/phone/phone/events",
            &phone,
            json!({
                "events":[{
                    "id":format!("screen_time.{from}"),"kind":"screen_time","revision":"r1",
                    "start":from,"end":to,"observed_at":"2026-11-01T08:00:00Z",
                    "title":"Screen Time","summary":"One of the two 1 AM hours",
                    "details":{"Total (s)":"35","Pickups":"2","Notifications":"1"}
                }]
            }),
        )
        .await;
        assert_eq!(ack["accepted"].as_array().unwrap().len(), 1);
        let answer = tool(
            &router,
            &agent,
            "get_screen_time",
            json!({
                "start_date":"2026-11-01","end_date":"2026-11-01",
                "start_hour":1,"end_hour":2,"group_by":"hour_of_day"
            }),
        )
        .await;
        assert_eq!(answer["total"]["seconds"], 35);
        assert_eq!(answer["coverage"]["data"], "partial");
        answer["coverage"].clone()
    };
    let before_fallback = coverage("2026-11-01T05:00:00Z", "2026-11-01T06:00:00Z").await;
    let after_fallback = coverage("2026-11-01T06:00:00Z", "2026-11-01T07:00:00Z").await;
    assert_ne!(
        before_fallback, after_fallback,
        "the two UTC intervals must be distinguishable in coverage"
    );
}

#[tokio::test]
async fn coverage_cursor_does_not_skip_an_interval_when_the_phone_backfills_a_gap() {
    let (_dir, _store, router, agent, phone) = setup().await;
    report(&router, &phone, 0, &[]).await;
    seed_sparse_history(&router, &phone).await;

    let mut args = json!({
        "start_date":"2026-01-01","end_date":"2026-04-10","group_by":"app"
    });
    let page_one = tool(&router, &agent, "get_screen_time", args.clone()).await;
    args["cursor"] = page_one["next_cursor"].clone();
    assert!(args["cursor"].is_string());
    let expected_next = tool(&router, &agent, "get_screen_time", args.clone()).await
        ["coverage"]["partly_recorded_days"][0]
        .clone();
    assert!(expected_next.is_object());

    let events: Vec<_> = [1, 2]
        .into_iter()
        .map(|hour| {
            let from = format!("2026-01-01T{hour:02}:00:00Z");
            let to = format!("2026-01-01T{:02}:00:00Z", hour + 1);
            json!({
                "id":format!("screen_time.{from}"),"kind":"screen_time",
                "revision":"r1","start":from,"end":to,"observed_at":to,
                "title":"Screen Time","summary":"Previously unreported hour",
                "details":{"Total (s)":"30"}
            })
        })
        .collect();
    let ack = post(
        &router,
        "/v1/phone/phone/events",
        &phone,
        json!({"events":events}),
    )
    .await;
    assert_eq!(ack["accepted"].as_array().unwrap().len(), 2);

    let page_two = tool(&router, &agent, "get_screen_time", args).await;
    let partial = &page_two["coverage"]["partly_recorded_days"];
    assert!(
        partial
            .as_array()
            .is_some_and(|intervals| intervals.contains(&expected_next)),
        "silently skipped {expected_next}; first on page two: {}",
        partial[0]
    );
}

#[tokio::test]
async fn a_subminute_capture_is_not_reported_as_a_zero_length_interval() {
    let (_dir, _store, router, agent, phone) = setup().await;
    report(&router, &phone, 0, &[]).await;
    let ack = post(
        &router,
        "/v1/phone/phone/events",
        &phone,
        json!({"events":[{
            "id":"screen_time.2026-01-04T12:00:00Z","kind":"screen_time",
            "revision":"r1","start":"2026-01-04T12:00:00Z","end":"2026-01-04T13:00:00Z",
            "observed_at":"2026-01-04T12:00:40Z","title":"Screen Time",
            "summary":"Capture in the first minute of the current hour",
            "details":{"Total (s)":"30"}
        }]}),
    )
    .await;
    assert_eq!(ack["accepted"].as_array().unwrap().len(), 1);
    let answer = tool(
        &router,
        &agent,
        "get_screen_time",
        json!({"start_date":"2026-01-04","end_date":"2026-01-04","group_by":"day"}),
    )
    .await;
    assert_eq!(answer["total"]["seconds"], 30);
    let interval = &answer["coverage"]["partly_recorded_days"][0];
    assert!(
        interval["recorded_from"].is_string()
            && interval["recorded_to"].is_string()
            && interval["recorded_from"] != interval["recorded_to"],
        "40 seconds of coverage were represented as {interval}"
    );
}

#[tokio::test]
async fn coverage_cursor_keeps_the_time_zone_when_a_phone_travels() {
    let (_dir, _store, router, agent, phone) = setup().await;
    let report_zone = |zone: &'static str| {
        post(
            &router,
            "/v1/phone/phone/control",
            &phone,
            json!({"applied":0,"blocked":[],"time_zone":zone}),
        )
    };
    report_zone("America/New_York").await;
    let events: Vec<_> = [("2026-09-02", 5), ("2026-09-04", 5), ("2026-09-04", 8)]
        .into_iter()
        .map(|(date, hour)| {
            let from = format!("{date}T{hour:02}:00:00Z");
            let to = format!("{date}T{:02}:00:00Z", hour + 1);
            json!({
                "id":format!("screen_time.{from}"),"kind":"screen_time",
                "revision":"r1","start":from,"end":to,"observed_at":to,
                "title":"Screen Time","summary":"Captured hour",
                "details":{"Total (s)":"30"}
            })
        })
        .collect();
    let ack = post(
        &router,
        "/v1/phone/phone/events",
        &phone,
        json!({"events":events}),
    )
    .await;
    assert_eq!(ack["accepted"].as_array().unwrap().len(), 3);
    let args = json!({
        "start_date":"2026-09-02","end_date":"2026-09-04",
        "start_hour":1,"end_hour":2,"group_by":"day","limit":1
    });
    let first = tool(&router, &agent, "get_screen_time", args.clone()).await;
    assert_eq!(first["total"]["seconds"], 60);
    assert_eq!(first["rows"][0]["date"], "2026-09-02");
    let mut follow = args.clone();
    follow["cursor"] = first["next_cursor"].clone();
    assert!(follow["cursor"].is_string(), "{first}");
    let expected = tool(&router, &agent, "get_screen_time", follow.clone()).await;
    assert_eq!(expected["rows"][0]["date"], "2026-09-04");

    report_zone("America/Los_Angeles").await;
    let fresh = tool(&router, &agent, "get_screen_time", args).await;
    assert_eq!(fresh["time_zone"], "America/Los_Angeles");
    assert_eq!(fresh["total"]["seconds"], 30);
    let resumed = tool(&router, &agent, "get_screen_time", follow).await;
    for field in ["time_zone", "coverage", "rows", "total"] {
        assert_eq!(resumed[field], expected[field], "{field}: {resumed}");
    }
}
