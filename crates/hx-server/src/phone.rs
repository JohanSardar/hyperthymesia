//! Native iPhone sync. The phone pushes compact activity, then pulls requests
//! for one specific revision on its next sync. No general remote sensor access.
use crate::{ApiError, ApiResult, auth, bad};
use anyhow::{Result, ensure};
use axum::{
    Json, Router,
    extract::{DefaultBodyLimit, Path, State},
    http::{HeaderMap, StatusCode, header},
    response::Response,
    routing::{get, post},
};
use chrono::{DateTime, Utc};
use hx_schema::{
    ConnectorInstance, DeviceId, Envelope, Kind, ObservationId, ObservationTime, Operation,
    Revision, Sensitivity, SourceKey, UploadBatch,
    protocol::{PairRequest, PairResponse},
};
use hx_store::{Store, Token, Ts};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use ulid::Ulid;

pub fn router() -> Router<Store> {
    Router::new()
        .route(
            "/v1/phone/pair",
            post(pair).layer(DefaultBodyLimit::max(4096)),
        )
        .route("/v1/phone/{device}/events", post(events))
        .route("/v1/phone/{device}/pending", get(pending))
        .route("/v1/phone/{device}/answer", post(answer))
        .route(
            "/v1/phone/{device}/operations",
            get(operations).post(report_operation),
        )
        .route("/v1/phone/{device}/control", post(control))
        .layer(axum::middleware::map_response(
            |mut r: Response| async move {
                r.headers_mut().insert(
                    header::CACHE_CONTROL,
                    header::HeaderValue::from_static("no-store"),
                );
                r
            },
        ))
}

async fn pair(
    State(store): State<Store>,
    Json(p): Json<PairRequest>,
) -> ApiResult<Json<PairResponse>> {
    let token = store
        .redeem_phone_code(&p.code, &p.device_id)
        .await
        .map_err(|_| {
            ApiError(
                StatusCode::SERVICE_UNAVAILABLE,
                "pairing unavailable".into(),
            )
        })?
        .ok_or(ApiError(
            StatusCode::GONE,
            "phone pairing code unavailable".into(),
        ))?;
    Ok(Json(PairResponse { token }))
}

async fn authorize(store: &Store, headers: &HeaderMap, device: &str) -> ApiResult<(Token, String)> {
    let token = auth(store, headers, "ingest").await?;
    let connector = format!("ios:{device}");
    if device.contains(':') || !token.allows(&connector) {
        return Err(ApiError(StatusCode::FORBIDDEN, "wrong device".into()));
    }
    Ok((token, connector))
}

#[derive(Deserialize, Serialize)]
#[serde(rename_all = "snake_case")]
enum Source {
    Location,
    Motion,
    Health,
    Shortcut,
    Manual,
    ScreenTime,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Activity {
    id: String,
    revision: String,
    kind: Source,
    start: DateTime<Utc>,
    end: Option<DateTime<Utc>>,
    observed_at: Option<DateTime<Utc>>,
    title: String,
    summary: String,
    #[serde(default)]
    deleted: bool,
    /// Everything the phone recorded about the entry: coordinates, sleep
    /// stages, workout statistics, reading values, sources and devices.
    #[serde(default)]
    details: std::collections::BTreeMap<String, String>,
    measures: Option<Vec<hx_store::measures::Measure>>,
    time_zone: Option<String>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Batch {
    events: Vec<Activity>,
}

async fn events(
    State(store): State<Store>,
    Path(device): Path<String>,
    headers: HeaderMap,
    Json(batch): Json<Batch>,
) -> ApiResult<Json<Value>> {
    let (token, connector) = authorize(&store, &headers, &device).await?;
    let mut accepted = Vec::new();
    let mut envelopes = Vec::new();
    for event in batch.events {
        let mut time = ObservationTime::point(event.start);
        time.source_end = event.end;
        time.observed_at = event.observed_at.unwrap_or_else(Utc::now);
        let envelope = Envelope {
            envelope_version: hx_schema::ENVELOPE_VERSION,
            observation_id: ObservationId::generate(),
            connector_instance: ConnectorInstance::new(&connector),
            source_key: SourceKey::new(&event.id),
            revision: Revision::new(event.revision),
            operation: if event.deleted {
                Operation::Delete
            } else {
                Operation::Upsert
            },
            sequence: None,
            kind: Kind::new("phone.activity"),
            schema_version: 1,
            time,
            device: Some(DeviceId::new(&device)),
            actor: None,
            subject: None,
            resource: None,
            links: vec![],
            coverage: None,
            sensitivity: Sensitivity::Sensitive,
            payload: if event.deleted {
                json!({})
            } else {
                json!({"kind":event.kind,"title":event.title,"summary":event.summary,"end":event.end,"details":event.details,"measures":event.measures,"time_zone":event.time_zone})
            },
            blobs: vec![],
        };
        envelope.validate().map_err(bad)?;
        accepted.push(event.id);
        envelopes.push(envelope);
    }
    let ack = store
        .ingest(
            UploadBatch {
                batch_id: Ulid::generate(),
                envelopes,
            },
            &token,
        )
        .await?;
    if !ack.rejected.is_empty() {
        return Err(bad("phone upload rejected"));
    }
    Ok(Json(json!({"accepted":accepted})))
}

/// Local owner CLI. Payloads are deliberately summaries, with a single
/// evidence id as the handle for full context.
pub async fn summaries(store: &Store, from: DateTime<Utc>, to: DateTime<Utc>) -> Result<Value> {
    ensure!(to > from, "--to must follow --from");
    // Bound candidate IDs before selecting revisions. The view alone would
    // make SQLite walk the entire iOS namespace for a single day's lookup.
    let events: Vec<Value> = sqlx::query_scalar(
        "SELECT json_object('evidence',e.id,'device',e.device,
                 'start',json_extract(e.envelope,'$.time.source_start'),
                 'activity',json_extract(e.envelope,'$.payload'))
         FROM events x INDEXED BY phone_event_times
         CROSS JOIN current_phone_events e ON e.id=x.id
         WHERE x.kind='phone.activity' AND x.source_start < $2
           AND (x.source_start >= $1 OR x.source_end > $1)
         ORDER BY x.source_start,x.id",
    )
    .bind(Ts::from(from))
    .bind(Ts::from(to))
    .fetch_all(&store.pool)
    .await?;
    Ok(json!({"events":events,"detail":"hx-server phone --detail <evidence>"}))
}

pub(crate) async fn cached(store: &Store, id: i64) -> Result<Option<String>> {
    Ok(sqlx::query_scalar(
        "SELECT r.detail FROM phone_requests r JOIN current_phone_events e ON e.id=r.event_id
         WHERE e.id=$1 AND r.detail IS NOT NULL",
    )
    .bind(id)
    .fetch_optional(&store.pool)
    .await?)
}

/// An evidence ID identifies a revision, never just a source key. An edit or
/// tombstone withdraws pending requests for its predecessor automatically.
pub async fn request(store: &Store, id: i64) -> Result<Value> {
    if let Some(detail) = cached(store, id).await? {
        return Ok(json!({"status":"ready","detail":detail}));
    }
    let mut tx = store.begin_write().await?;
    sqlx::query(
        "INSERT INTO phone_requests(event_id,id)
         SELECT id,$2 FROM current_phone_events WHERE id=$1
         ON CONFLICT(event_id) DO NOTHING",
    )
    .bind(id)
    .bind(Ulid::generate().to_string())
    .execute(&mut *tx)
    .await?;
    let current: Option<Option<String>> = sqlx::query_scalar(
        "SELECT r.detail FROM phone_requests r JOIN current_phone_events e
         ON e.id=r.event_id WHERE e.id=$1",
    )
    .bind(id)
    .fetch_optional(&mut *tx)
    .await?;
    tx.commit().await?;
    Ok(match current {
        None => json!({"status":"unavailable"}),
        Some(None) => json!({"status":"pending","next":"Wait for the next iPhone sync."}),
        Some(Some(detail)) => json!({"status":"ready","detail":detail}),
    })
}

/// The phone says what is blocked on it and learns what should be.
async fn control(
    State(store): State<Store>,
    Path(device): Path<String>,
    headers: HeaderMap,
    Json(report): Json<crate::control::Report>,
) -> ApiResult<Json<crate::control::Wanted>> {
    authorize(&store, &headers, &device).await?;
    Ok(Json(crate::control::report(&store, &device, report).await?))
}

async fn pending(
    State(store): State<Store>,
    Path(device): Path<String>,
    headers: HeaderMap,
) -> ApiResult<Json<Value>> {
    let (_, connector) = authorize(&store, &headers, &device).await?;
    // An empty poll should scan no event history. Drive this join from
    // unanswered requests, then look up each precise revision by primary key.
    let requests: Vec<Value> = sqlx::query_scalar(
        "SELECT json_object('id',r.id,'event_id',e.source_key,'revision',e.revision)
         FROM phone_requests r INDEXED BY pending_phone_requests
         CROSS JOIN current_phone_events e ON r.event_id=e.id
         WHERE e.connector_instance=$1 AND r.detail IS NULL ORDER BY r.event_id",
    )
    .bind(connector)
    .fetch_all(&store.pool)
    .await?;
    Ok(Json(json!({"requests":requests})))
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Answer {
    id: String,
    detail: String,
}

async fn answer(
    State(store): State<Store>,
    Path(device): Path<String>,
    headers: HeaderMap,
    Json(a): Json<Answer>,
) -> ApiResult<Json<Value>> {
    let (_, connector) = authorize(&store, &headers, &device).await?;
    let mut tx = store.begin_write().await?;
    let result = sqlx::query(
        "UPDATE phone_requests SET detail=$3
         WHERE id=$1 AND (detail IS NULL OR detail=$3) AND EXISTS (
            SELECT 1 FROM current_phone_events
            WHERE connector_instance=$2 AND id=phone_requests.event_id)",
    )
    .bind(a.id)
    .bind(connector)
    .bind(a.detail)
    .execute(&mut *tx)
    .await?;
    if result.rows_affected() == 0 {
        return Err(ApiError(
            StatusCode::CONFLICT,
            "request no longer available".into(),
        ));
    }
    tx.commit().await?;
    Ok(Json(json!({"status":"ready"})))
}

async fn operations(
    State(store): State<Store>,
    Path(device): Path<String>,
    headers: HeaderMap,
) -> ApiResult<Json<Value>> {
    authorize(&store, &headers, &device).await?;
    let rows:Vec<Value>=sqlx::query_scalar("SELECT json_object('id',id,'action',action,'arguments',json(arguments)) FROM phone_operations WHERE device=$1 AND result IS NULL ORDER BY requested_at,id").bind(device).fetch_all(&store.pool).await?;
    Ok(Json(json!(rows)))
}
async fn report_operation(
    State(store): State<Store>,
    Path(device): Path<String>,
    headers: HeaderMap,
    Json(v): Json<Value>,
) -> ApiResult<Json<Value>> {
    let bearer = headers
        .get(header::AUTHORIZATION)
        .and_then(|h| h.to_str().ok())
        .and_then(|s| s.strip_prefix("Bearer "));
    let id = v["id"].as_str();
    if let Err(err) = authorize(&store, &headers, &device).await {
        // The original commit revoked this login. Only acknowledge a replay of
        // that same receipt, without granting access or running the action again.
        if let (StatusCode::UNAUTHORIZED, Some(token), Some(id)) = (err.0, bearer, id)
            && v["status"] == "applied"
        {
            let committed: Option<Value> = sqlx::query_scalar(
                "SELECT result FROM phone_operations WHERE device=$1 AND id=$2
                 AND action='phone_signout' AND signout_token_hash=$3",
            )
            .bind(&device)
            .bind(id)
            .bind(hx_store::hash(token.as_bytes()))
            .fetch_optional(&store.pool)
            .await?;
            if committed.as_ref() == Some(&v) {
                return Ok(Json(json!({"received":id})));
            }
        }
        return Err(err);
    }

    let id = id.ok_or_else(|| bad("Missing operation id"))?;
    let mut tx = store.begin_write().await?;
    let (action, finished): (String, bool) = sqlx::query_as(
        "SELECT action, result IS NOT NULL AND result->>'status' IS NOT 'signing_out'
         FROM phone_operations WHERE device=$1 AND id=$2",
    )
    .bind(&device)
    .bind(id)
    .fetch_optional(&mut *tx)
    .await?
    .ok_or_else(|| bad("Unknown phone operation"))?;

    // A duplicate must never replace the original receipt or revoke a later login.
    if !finished {
        let signout_hash = if action == "phone_signout" && v["status"] == "applied" {
            let token = bearer.ok_or_else(|| bad("Use the phone login."))?;
            crate::account::revoke_session(&mut tx, token).await?;
            Some(hx_store::hash(token.as_bytes()))
        } else {
            None
        };
        sqlx::query(
            "UPDATE phone_operations SET result=$2, signout_token_hash=$3,
             arguments=CASE WHEN action='phone_reader' THEN '{}' ELSE arguments END WHERE id=$1",
        )
        .bind(id)
        .bind(sqlx::types::Json(&v))
        .bind(signout_hash)
        .execute(&mut *tx)
        .await?;
    }
    tx.commit().await?;
    Ok(Json(json!({"received":id})))
}
