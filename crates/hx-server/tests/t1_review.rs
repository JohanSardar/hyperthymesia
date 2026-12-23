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

#[tokio::test]
async fn owner_actions_and_phone_receipts() {
    let (_dir, store, router, agent, phone) = setup().await;
    let run = |args| tool(&router, &agent, "run_action", args);
    let names = tool(&router, &agent, "list_actions", json!({})).await;
    let actions = names["actions"].as_array().unwrap();
    assert_eq!(actions.len(), hx_agent_api::actions::catalog().count());
    let pending = run(json!({"name":"phone_entry","arguments":{"title":"Example","start":"2026-01-03T12:00:00Z"}})).await;
    assert_eq!(pending["status"], "pending", "{pending}");
    let id = &pending["record"]["id"];
    let uri = "/v1/phone/phone/operations";
    let get = || {
        router.clone().oneshot(
            Request::get(uri)
                .header("authorization", format!("Bearer {phone}"))
                .body(Body::empty())
                .unwrap(),
        )
    };
    let reply = get()
        .await
        .unwrap()
        .into_body()
        .collect()
        .await
        .unwrap()
        .to_bytes();
    let queued: Value = serde_json::from_slice(&reply).unwrap();
    assert_eq!(queued[0]["id"], *id);
    post(&router, uri, &phone, json!({"id":id,"status":"applied"})).await;
    let receipt = run(json!({"name":"phone_result","arguments":{"id":id}})).await;
    assert_eq!(receipt["status"], "applied", "{receipt}");
    assert_eq!(
        get()
            .await
            .unwrap()
            .into_body()
            .collect()
            .await
            .unwrap()
            .to_bytes(),
        "[]"
    );
    let link = run(
        json!({"name":"agent_link","arguments":{"name":"Test CLI","server":"http://localhost"}}),
    )
    .await;
    let url = url::Url::parse(link["record"]["link"].as_str().unwrap()).unwrap();
    let code = url
        .query_pairs()
        .find(|(k, _)| k == "code")
        .unwrap()
        .1
        .into_owned();
    let login = post(&router, "/v1/agent/connect", "", json!({"code":code})).await;
    assert!(store.redeem_agent_link(&code).await.unwrap().is_none());
    let cli = login["token"].as_str().unwrap();
    let update = tool(
        &router,
        cli,
        "run_action",
        json!({"name":"update_settings","arguments":{"appearance":"dark"}}),
    )
    .await;
    assert_eq!(
        update["record"]["settings"]["appearance"], "dark",
        "{update}"
    );
    let repeat =
        run(json!({"name":"update_settings","arguments":{"appearance":"light"},"cursor":"123"}))
            .await;
    assert_eq!(repeat["error"]["code"], "bad_input");
    assert_eq!(
        run(json!({"name":"settings"})).await["record"]["settings"]["appearance"],
        "dark"
    );
}

#[tokio::test]
async fn health_hour_replay_and_title_filter() {
    let (_dir, _store, router, agent, phone) = setup().await;
    let send = |revision: &str, value: i64| {
        post(
            &router,
            "/v1/phone/phone/events",
            &phone,
            json!({"events":[{
                "kind":"health","id":"health.hour.steps.100","revision":revision,
                "title":"Walk","summary":"Hourly steps","start":"2026-01-03T12:00:00Z","end":"2026-01-03T13:00:00Z",
                "observed_at":"2026-01-03T13:01:00Z","time_zone":"America/New_York",
                "measures":[{"metric":"HKQuantityTypeIdentifierStepCount","value":value,"unit":"count","category":"hourly"}]
            }]}),
        )
    };
    send("a", 123).await;
    send("a", 123).await;
    send("b", 139).await;
    let steps = tool(&router, &agent, "get_health", json!({"measure":"steps"})).await;
    assert_eq!(steps["coverage"]["records"], 1, "{steps}");
    assert_eq!(steps["coverage"]["totals"][0]["total"], 139.0);
    let all = tool(&router, &agent, "search", json!({"query":"Walk"})).await;
    assert_eq!(all["coverage"]["matching_records"], 2, "{all}");
    let titles = tool(
        &router,
        &agent,
        "search",
        json!({"query":"Walk","field":"window_title"}),
    )
    .await;
    assert_eq!(titles["coverage"]["matching_records"], 0, "{titles}");
}

#[tokio::test]
async fn review_screen_time_uses_numeric_seconds_before_rounding() {
    let (_dir, _store, router, agent, phone) = setup().await;
    report(&router, &phone, 0, &[]).await;
    let events: Vec<_> = (12..14)
        .map(|hour| {
            let start = format!("2026-01-03T{hour}:00:00Z");
            let end = format!("2026-01-03T{}:00:00Z", hour + 1);
            json!({
                "kind":"screen_time","id":format!("screen_time.{start}"),"revision":"a",
                "title":"Screen Time","summary":"Recorded usage","start":start,
                "end":end,"observed_at":end,
                "details":{"Total (s)":"1","Pickups":"0","Notifications":"0"},
                "measures":[
                    {"metric":"total.seconds","value":1.49,"unit":"s"},
                    {"metric":"total.pickups","value":0,"unit":"count"},
                    {"metric":"total.notifications","value":0,"unit":"count"}
                ]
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
    let answer = tool(
        &router,
        &agent,
        "get_screen_time",
        json!({
            "start_date":"2026-01-03","end_date":"2026-01-03","group_by":"day"
        }),
    )
    .await;
    let seconds = answer["total"]["seconds"].as_f64().unwrap();
    assert_eq!(
        seconds.round(),
        3.0,
        "two Apple observations of 1.49 s totaled {seconds} s"
    );
}

#[tokio::test]
async fn review_health_returns_stored_sleep_duration() {
    let (_dir, _store, router, agent, phone) = setup().await;
    let ack = post(
        &router,
        "/v1/phone/phone/events",
        &phone,
        json!({"events":[{
            "kind":"health","id":"health.sleep.42","revision":"a",
            "title":"Sleep","summary":"8h","start":"2026-01-03T00:00:00Z",
            "end":"2026-01-03T08:00:00Z","observed_at":"2026-01-03T08:01:00Z",
            "details":{"Asleep (s)":"28800.0","Source":"Apple Health","Stages":"Core"}
        }]}),
    )
    .await;
    assert_eq!(ack["accepted"].as_array().unwrap().len(), 1);
    let answer = tool(
        &router,
        &agent,
        "get_health",
        json!({
            "measure":"sleep","format":"records","time_zone":"UTC"
        }),
    )
    .await;
    assert_eq!(
        answer["rows"][0]["value"].as_f64(),
        Some(28_800.0),
        "stored sleep duration returned no numeric value"
    );
    assert_eq!(answer["rows"][0]["unit"], "s");
}

#[tokio::test]
async fn review_timeline_keeps_history_from_a_merged_device() {
    let (_dir, store, router, agent, phone) = setup().await;
    let previous = store
        .create_token(
            "Previous phone",
            vec!["ios:previous".into()],
            vec!["ingest".into()],
        )
        .await
        .unwrap();
    for (device, login) in [("phone", &phone), ("previous", &previous)] {
        let ack = post(&router, &format!("/v1/phone/{device}/events"), login, json!({"events":[{
            "kind":"manual","id":"manual.fixture","revision":"a","title":"Journal entry","summary":"",
            "start":"2026-01-03T00:00:00Z","observed_at":"2026-01-03T00:00:00Z"
        }]})).await;
        assert_eq!(ack["accepted"].as_array().unwrap().len(), 1);
    }
    let merged = tool(
        &router,
        &agent,
        "run_action",
        json!({
            "name":"merge","arguments":{"devices":["previous"],"into":"phone"}
        }),
    )
    .await;
    assert_eq!(merged["record"]["merged"], json!(["previous"]));
    let app = tool(&router, &agent, "run_action", json!({"name":"devices"})).await;
    assert_eq!(app["record"]["devices"][0]["records"], 2);
    let answer = tool(
        &router,
        &agent,
        "get_timeline",
        json!({"device":"Test phone","kind":"manual"}),
    )
    .await;
    assert_eq!(
        answer["coverage"]["matching_records"], 2,
        "filtered agent timeline omitted the merged device"
    );
}

#[tokio::test]
async fn review_timeline_cursor_survives_new_uploads() {
    let (_dir, _store, router, agent, phone) = setup().await;
    let upload = |day: u8| {
        let at = format!("2026-01-{day:02}T00:00:00Z");
        post(
            &router,
            "/v1/phone/phone/events",
            &phone,
            json!({"events":[{
                "kind":"manual","id":format!("manual.{day}"),"revision":"a",
                "title":format!("Entry {day}"),"summary":"","start":at,"observed_at":at
            }]}),
        )
    };
    upload(1).await;
    upload(2).await;
    let first = tool(
        &router,
        &agent,
        "get_timeline",
        json!({"kind":"manual","limit":1}),
    )
    .await;
    assert_eq!(first["rows"][0]["source_key"], "manual.2");
    let cursor = first["next_cursor"].as_str().expect("older entry to read");
    upload(3).await;
    let continued = tool(
        &router,
        &agent,
        "get_timeline",
        json!({
            "kind":"manual","limit":1,"cursor":cursor
        }),
    )
    .await;
    assert_eq!(
        continued["rows"][0]["source_key"], "manual.1",
        "continuation after a new upload repeated the previously returned activity"
    );
}

#[tokio::test]
async fn review_phone_signout_before_disconnect_is_unconfirmed() {
    let (_dir, _store, router, agent, phone) = setup().await;
    let pending = tool(
        &router,
        &agent,
        "run_action",
        json!({"name":"phone_signout"}),
    )
    .await;
    assert_eq!(pending["status"], "pending");
    let operation_id = &pending["record"]["id"];
    assert!(operation_id.is_string());
    post(
        &router,
        "/v1/phone/phone/operations",
        &phone,
        json!({"id":operation_id,"status":"signing_out"}),
    )
    .await;
    let receipt = tool(
        &router,
        &agent,
        "run_action",
        json!({
            "name":"phone_result","arguments":{"id":operation_id}
        }),
    )
    .await;
    assert_eq!(receipt["status"], "signing_out");
    assert_eq!(
        hx_agent_api::exit_status(&receipt),
        5,
        "the CLI marked a pre-sign-out receipt as done"
    );
}

#[tokio::test]
async fn review_archived_phone_keeps_screen_time_totals() {
    let (_dir, store, router, agent, phone) = setup().await;
    report(&router, &phone, 0, &[]).await;
    post(
        &router,
        "/v1/phone/phone/events",
        &phone,
        json!({"events":[{
            "kind":"screen_time","id":"screen_time.2026-01-03T12:00:00Z","revision":"a",
            "title":"Screen Time","summary":"Recorded usage","start":"2026-01-03T12:00:00Z",
            "end":"2026-01-03T13:00:00Z","observed_at":"2026-01-03T13:00:00Z",
            "details":{"Total (s)":"35","Pickups":"0","Notifications":"0"}
        }]}),
    )
    .await;
    let args = json!({"start_date":"2026-01-03","end_date":"2026-01-03","group_by":"day"});
    let before = tool(&router, &agent, "get_screen_time", args.clone()).await;
    assert_eq!(before["total"]["seconds"], 35);
    assert!(
        store
            .revoke_token(&hx_store::hash(phone.as_bytes()))
            .await
            .unwrap()
    );

    let history = tool(
        &router,
        &agent,
        "list_records",
        json!({"device":"phone","kind":"screen_time"}),
    )
    .await;
    assert_eq!(
        history["coverage"]["matching_records"], 1,
        "revoking a phone keeps uploaded history"
    );
    let after = tool(&router, &agent, "get_screen_time", args).await;
    assert_eq!(
        after["total"]["seconds"], 35,
        "archived Screen Time returned {}",
        after["error"]["code"]
    );
}

async fn review_upload_screen_time(router: &Router, device: &str, login: &str, seconds: u32) {
    let ack = post(
        router,
        &format!("/v1/phone/{device}/events"),
        login,
        json!({"events":[{
            "kind":"screen_time","id":"screen_time.2026-01-03T12:00:00Z","revision":"a",
            "title":"Screen Time","summary":"","start":"2026-01-03T12:00:00Z",
            "end":"2026-01-03T13:00:00Z","observed_at":"2026-01-03T13:00:00Z",
            "details":{"Total (s)":seconds.to_string(),"Pickups":"0","Notifications":"0"}
        }]}),
    )
    .await;
    assert_eq!(ack["accepted"].as_array().unwrap().len(), 1);
}

#[tokio::test]
async fn review_archived_phone_preserves_current_screen_time_default() {
    let (_dir, store, router, agent, phone) = setup().await;
    let archived = store
        .create_token(
            "Old phone",
            vec!["ios:old-phone".into()],
            vec!["ingest".into()],
        )
        .await
        .unwrap();
    review_upload_screen_time(&router, "phone", &phone, 35).await;
    review_upload_screen_time(&router, "old-phone", &archived, 74).await;
    assert!(
        store
            .revoke_token(&hx_store::hash(archived.as_bytes()))
            .await
            .unwrap()
    );

    let args = json!({"start_date":"2026-01-03","end_date":"2026-01-03","group_by":"day"});
    let mut archived_args = args.clone();
    archived_args["device"] = json!("Old phone");
    let historical = tool(&router, &agent, "get_screen_time", archived_args).await;
    assert_eq!(historical["total"]["seconds"], 74);

    let current = tool(&router, &agent, "get_screen_time", args).await;
    assert_eq!(
        current["total"]["seconds"], 35,
        "current default returned {}",
        current["error"]["code"]
    );
}

#[tokio::test]
async fn review_archived_phone_does_not_rename_paired_phone_for_controls() {
    let (_dir, store, router, agent, _phone) = setup().await;
    let archived = store
        .create_token(
            "Test phone",
            vec!["ios:old-phone".into()],
            vec!["ingest".into()],
        )
        .await
        .unwrap();
    review_upload_screen_time(&router, "old-phone", &archived, 74).await;
    assert!(
        store
            .revoke_token(&hx_store::hash(archived.as_bytes()))
            .await
            .unwrap()
    );

    let result = tool(
        &router,
        &agent,
        "run_action",
        json!({"name":"phone_settings","device":"Test phone"}),
    )
    .await;
    assert_eq!(
        result["status"], "pending",
        "existing device name returned {}",
        result["error"]["code"]
    );
}

#[tokio::test]
async fn review_timeline_cursor_keeps_pending_writeup_during_rerun() {
    let (_dir, store, router, agent, _) = setup().await;
    let older = hx_store::window_at("2026-01-03T12:00:00Z".parse().unwrap());
    let newer = hx_store::window_at("2026-01-04T12:00:00Z".parse().unwrap());
    let old_generation = store.generation(older).await.unwrap();
    let new_generation = store.generation(newer).await.unwrap();
    let (original, published) = store
        .publish_revision_key(
            older,
            old_generation,
            json!({"summary":"Original write-up"}),
            "review-original",
        )
        .await
        .unwrap();
    assert!(published);
    let (_, published) = store
        .publish_revision_key(
            newer,
            new_generation,
            json!({"summary":"Newer window"}),
            "review-newer",
        )
        .await
        .unwrap();
    assert!(published);

    let args = json!({"kind":"revision","limit":1});
    let first = tool(&router, &agent, "get_timeline", args.clone()).await;
    assert_eq!(first["coverage"]["matching_records"], 2);
    let cursor = first["next_cursor"]
        .as_str()
        .expect("older write-up on page two");
    let (rerun, published) = store
        .publish_revision_key(
            older,
            old_generation,
            json!({"summary":"Rerun write-up"}),
            "review-rerun",
        )
        .await
        .unwrap();
    assert!(published);
    let mut continued_args = args;
    continued_args["cursor"] = json!(cursor);
    let continued = tool(&router, &agent, "get_timeline", continued_args).await;
    assert!(
        [format!("revision:{original}"), format!("revision:{rerun}")]
            .iter()
            .any(|id| continued["rows"][0]["id"] == *id),
        "the older write-up disappeared from the traversal: {}",
        continued["rows"],
    );
}

#[tokio::test]
async fn t4_review_offline_undos_keep_each_apps_order() {
    let (_dir, _store, router, agent, phone) = setup().await;
    let a = "com.example.alfa";
    let b = "com.example.bravo";
    report(&router, &phone, 0, &[]).await;
    let block = tool(&router, &agent, "block_apps", json!({"apps":[a,b]})).await;
    let block_id = block["change_id"].as_i64().unwrap();
    report(&router, &phone, block_id, &[a, b]).await;

    // The owner undoes A while offline. The agent then unblocks and reblocks A.
    tool(&router, &agent, "unblock_apps", json!({"apps":[a]})).await;
    let reblock = tool(&router, &agent, "block_apps", json!({"apps":[a]})).await;
    let reblock_id = reblock["change_id"].as_i64().unwrap();
    assert!(reblock_id > block_id);

    // The owner next undoes B and reconnects. Each app keeps its own edit time.
    let wanted = post(
        &router,
        "/v1/phone/phone/control",
        &phone,
        json!({
            "applied":block_id,"blocked":[],"time_zone":"UTC",
            "by_hand":{"blocked":[],"unblocked":[a,b],"at":"2099-01-01T00:00:00Z",
                       "times":{(a):"2000-01-01T00:00:00Z",(b):"2099-01-01T00:00:00Z"}}
        }),
    )
    .await;
    assert_eq!(
        wanted["blocked"],
        json!([{"id":a,"name":a}]),
        "The newer agent change for A should win while the owner's undo of B should persist. Actual: {wanted}"
    );
}

#[tokio::test]
async fn t4_review_retry_remove_follows_original_action() {
    let (_dir, _store, router, agent, phone) = setup().await;
    report(&router, &phone, 0, &[]).await;
    let rule = tool(
        &router,
        &agent,
        "set_screen_time",
        json!({"settings":{"domains":["example.org"]}}),
    )
    .await;
    let id = rule["change_id"].as_i64().unwrap();
    let first = tool(&router, &agent, "set_screen_time", json!({"remove":id})).await;
    assert_eq!(first["status"], "waiting_for_phone", "{first}");
    let retry = tool(&router, &agent, "set_screen_time", json!({"remove":id})).await;
    assert_eq!(
        retry["change_id"], first["change_id"],
        "Retry after a lost response should follow the same removal. Actual: {retry}"
    );
}

#[tokio::test]
async fn t4_review_unblock_follows_confirmed_clear_all() {
    let (_dir, _store, router, agent, phone) = setup().await;
    let app = "com.example.alfa";
    report(&router, &phone, 0, &[]).await;
    let first_block = tool(&router, &agent, "block_apps", json!({"apps":[app]})).await;
    report(
        &router,
        &phone,
        first_block["change_id"].as_i64().unwrap(),
        &[app],
    )
    .await;
    let first_unblock = tool(&router, &agent, "unblock_apps", json!({"apps":[app]})).await;
    report(
        &router,
        &phone,
        first_unblock["change_id"].as_i64().unwrap(),
        &[],
    )
    .await;
    let second_block = tool(&router, &agent, "block_apps", json!({"apps":[app]})).await;
    let second_block_id = second_block["change_id"].as_i64().unwrap();
    report(&router, &phone, second_block_id, &[app]).await;

    let clear = tool(&router, &agent, "set_screen_time", json!({"clear":true})).await;
    let clear_id = clear["change_id"].as_i64().unwrap();
    assert!(clear_id > second_block_id, "{clear}");
    let cleared = post(
        &router,
        "/v1/phone/phone/control",
        &phone,
        json!({"applied":clear_id,"blocked":[],"time_zone":"UTC",
               "receipts":{(clear_id.to_string()):{"ok":true,"message":"Controls removed."}}}),
    )
    .await;
    assert_eq!(cleared["blocked"], json!([]));

    let now = tool(&router, &agent, "unblock_apps", json!({"apps":[app]})).await;
    assert_eq!(
        now["status"], "confirmed",
        "The phone already confirmed this app as unblocked: {now}"
    );
}

#[tokio::test]
async fn t4_review_unblock_follow_up_detects_reblock_after_pending_clear() {
    let (_dir, _store, router, agent, phone) = setup().await;
    let app = "com.example.alfa";
    report(&router, &phone, 0, &[]).await;
    let block = tool(&router, &agent, "block_apps", json!({"apps":[app]})).await;
    report(
        &router,
        &phone,
        block["change_id"].as_i64().unwrap(),
        &[app],
    )
    .await;

    let clear = tool(&router, &agent, "set_screen_time", json!({"clear":true})).await;
    assert_eq!(clear["status"], "waiting_for_phone", "{clear}");
    let unblock = tool(&router, &agent, "unblock_apps", json!({"apps":[app]})).await;
    assert_eq!(unblock["status"], "waiting_for_phone", "{unblock}");
    let follow = json!({"change_id":unblock["change_id"].as_i64().unwrap()});

    let reblock = tool(&router, &agent, "block_apps", json!({"apps":[app]})).await;
    assert_eq!(reblock["status"], "waiting_for_phone", "{reblock}");
    let lookup = tool(&router, &agent, "get_action", follow).await;
    assert_eq!(
        lookup["status"], "replaced",
        "The returned action ID must track the app unblock after a reblock: {lookup}"
    );
}
