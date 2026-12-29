//! Authenticated ingest, evidence API, and a local, escaped day view.
pub mod account;
pub mod admin_api;
mod agent;
mod agent_sql;
mod app;
mod connection_api;
mod connections;
pub mod control;
pub mod dashboard;
mod day_api;
pub mod disclosure;
pub mod fx;
pub mod guided_setup;
mod live;
pub mod mcp;
mod mcp_auth;
mod oauth;
pub mod ocr;
pub mod phone;
mod preferences;
pub mod processing;
pub mod pull;
pub mod push;
mod recording;
pub mod run_log;
mod runs_api;
mod settings_api;
mod setup;
mod setup_api;
mod signin;
pub mod sources;
use axum::{
    Extension, Json, Router,
    body::Bytes,
    extract::{DefaultBodyLimit, Path, Query, State},
    http::{HeaderMap, StatusCode},
    response::{IntoResponse, Response},
    routing::{get, post, put},
};
use chrono::{DateTime, Utc};
use disclosure::DisclosurePolicy;
use hx_schema::{Envelope, Interval, protocol::OcrMode};
use hx_store::{Store, Token, UploadBatch};
use serde::Deserialize;
use serde_json::{Value, json};

#[derive(Debug)]
pub struct ApiError(StatusCode, String);
impl IntoResponse for ApiError {
    fn into_response(self) -> Response {
        (self.0, Json(json!({"error":self.1}))).into_response()
    }
}
impl From<anyhow::Error> for ApiError {
    fn from(_: anyhow::Error) -> Self {
        Self(
            StatusCode::INTERNAL_SERVER_ERROR,
            "internal server error".into(),
        )
    }
}
impl From<sqlx::Error> for ApiError {
    fn from(_: sqlx::Error) -> Self {
        Self(
            StatusCode::INTERNAL_SERVER_ERROR,
            "database unavailable".into(),
        )
    }
}
type ApiResult<T> = Result<T, ApiError>;
fn bad(reason: impl ToString) -> ApiError {
    ApiError(StatusCode::BAD_REQUEST, reason.to_string())
}
pub async fn auth(store: &Store, headers: &HeaderMap, scope: &str) -> ApiResult<Token> {
    let secret = headers
        .get("authorization")
        .and_then(|v| v.to_str().ok())
        .and_then(|v| v.strip_prefix("Bearer "))
        .or_else(|| {
            headers
                .get("cookie")
                .and_then(|v| v.to_str().ok())
                .and_then(|s| {
                    s.split(';')
                        .map(str::trim)
                        .find_map(|s| s.strip_prefix("hx_token="))
                })
        })
        .ok_or(ApiError(
            StatusCode::UNAUTHORIZED,
            "sign in at /login or send a bearer token".into(),
        ))?;
    let token = if secret.starts_with("hxo_") && mcp_auth::ACTION.try_with(|_| ()).is_ok() {
        mcp_auth::login(store, secret).await?.map(|v| v.0)
    } else {
        store.authenticate(secret).await?
    }
    .ok_or(ApiError(StatusCode::UNAUTHORIZED, "invalid token".into()))?;
    // Agent bearers have the same owner capabilities in the app handlers
    // reached from run_action. Never expand a browser session or device login.
    if token.has("agent") && headers.contains_key("authorization") && scope == "read_raw" {
        return Ok(Token {
            scopes: vec!["read_raw".into(), "read_l3".into()],
            prefixes: [
                "source:",
                "macos-agent:",
                "macos-media:",
                "companion:",
                "ios:",
            ]
            .into_iter()
            .map(String::from)
            .collect(),
        });
    }
    if !token.has(scope) && !(scope == "read_l3" && token.has("read_raw")) {
        return Err(ApiError(StatusCode::FORBIDDEN, "scope required".into()));
    }
    Ok(token)
}
pub fn router(store: Store, policy: DisclosurePolicy) -> Router {
    Router::new()
        .route("/app", get(app::index))
        .route("/app/", get(app::index))
        .route("/app/{*path}", get(app::asset))
        .route("/v1/entries/stream", get(app::stream))
        .route("/v1/today", get(app::today))
        .route("/healthz", get(|| async { "ok\n" }))
        .route("/v1/pair", post(pair).layer(DefaultBodyLimit::max(4096)))
        .route("/login", get(dashboard::login).post(dashboard::sign_in))
        .route("/login/link", get(dashboard::sign_in_link))
        .route(
            "/connect",
            get(connections::page)
                .post(connections::connect)
                .layer(DefaultBodyLimit::max(96 * 1024)),
        )
        .route(
            "/connect/{id}",
            post(connections::switch).layer(DefaultBodyLimit::max(32 * 1024)),
        )
        .merge(sources::router())
        .merge(settings_api::router())
        .merge(admin_api::router())
        .merge(runs_api::router())
        .merge(setup_api::router())
        .merge(recording::router())
        .merge(day_api::router())
        .merge(phone::router())
        .merge(mcp_auth::router())
        .merge(account::router())
        .merge(connection_api::router())
        .route(
            "/connect/oauth",
            get(oauth::page)
                .post(oauth::start)
                .layer(DefaultBodyLimit::max(32 * 1024)),
        )
        .route(
            "/connect/oauth/finish",
            post(oauth::finish).layer(DefaultBodyLimit::max(32 * 1024)),
        )
        .route("/connect/oauth/callback", get(oauth::callback))
        .route("/connect/{id}/reconnect", post(connections::reconnect))
        .route("/agent-setup", get(connections::agent_setup))
        .route(
            "/agent-setup/{kind}/{id}",
            post(connections::configuration_switch),
        )
        .route("/agent-setup/{id}/retry", post(connections::retry_setup))
        .route("/v1/events", post(events))
        .route("/v1/device", get(device))
        .route(
            "/v1/ocr/{sha}",
            put(upload_ocr).layer(DefaultBodyLimit::max(1024 * 1024)),
        )
        .route("/v1/blobs/{sha256}", put(upload_blob).get(download_blob))
        .route("/v1/timeline", get(timeline))
        .route("/v1/search", get(search))
        .route("/v1/evidence/{id}", get(evidence))
        .route("/v1/entities", get(entities))
        .route("/v1/now", get(now))
        .route("/", get(dashboard::today))
        .route("/day/{day}", get(dashboard::day))
        .route("/evidence/{id}", get(dashboard::evidence_page))
        .route(
            "/revision/{revision}/evidence/{id}",
            get(dashboard::revision_evidence),
        )
        .route("/revision/{revision}/run", get(dashboard::run_page))
        .layer(DefaultBodyLimit::max(64 * 1024 * 1024))
        .layer(Extension(policy))
        .with_state(store)
}
// `serve` freezes the same negotiated mode for its worker and HTTP routes.
// Without an extension (embedded callers), resolve the normal helper capability.
async fn ocr_mode(mode: Option<Extension<OcrMode>>) -> ApiResult<OcrMode> {
    match mode {
        Some(Extension(mode)) => Ok(mode),
        None => Ok(ocr::mode().await?),
    }
}

async fn pair(
    State(store): State<Store>,
    request: Result<
        Json<hx_schema::protocol::PairRequest>,
        axum::extract::rejection::JsonRejection,
    >,
) -> ApiResult<Response> {
    // Refusals are uniform. Internal errors carry no body or credential detail
    // and invite a retry instead of telling the client its code is dead.
    let gone = || {
        ApiError(
            StatusCode::GONE,
            "pairing code expired or already used".into(),
        )
    };
    let Json(request) = request.map_err(|_| gone())?;
    let token = match store
        .redeem_pair_code(&request.code, &request.device_id)
        .await
    {
        Ok(Some(token)) => token,
        Ok(None) => return Err(gone()),
        Err(_) => return Ok(StatusCode::SERVICE_UNAVAILABLE.into_response()),
    };
    Ok((
        [(axum::http::header::CACHE_CONTROL, "no-store")],
        Json(hx_schema::protocol::PairResponse { token }),
    )
        .into_response())
}
async fn device(
    State(store): State<Store>,
    mode: Option<Extension<OcrMode>>,
    headers: HeaderMap,
) -> ApiResult<Json<hx_schema::protocol::DeviceResponse>> {
    auth(&store, &headers, "ingest").await?;
    Ok(Json(hx_schema::protocol::DeviceResponse {
        ocr: ocr_mode(mode).await?,
    }))
}

async fn upload_ocr(
    State(store): State<Store>,
    mode: Option<Extension<OcrMode>>,
    Path(sha): Path<String>,
    headers: HeaderMap,
    body: Bytes,
) -> ApiResult<StatusCode> {
    let token = auth(&store, &headers, "ingest").await?;
    if ocr_mode(mode).await? == OcrMode::Server {
        return Err(ApiError(StatusCode::CONFLICT, "server performs OCR".into()));
    }
    // Never return captured text in parse/validation errors or logs.
    let mut request: hx_schema::protocol::OcrRequest =
        serde_json::from_slice(&body).map_err(|_| bad("invalid OCR request"))?;
    if !hx_store::valid_hash(&sha) || !ocr::normalize_device_request(&mut request) {
        return Err(bad("invalid OCR request"));
    }
    match store.accept_device_ocr(&sha, &request, &token).await? {
        hx_store::DeviceOcrOutcome::Accepted => {}
        hx_store::DeviceOcrOutcome::NoOwnedStill => {
            return Err(ApiError(
                StatusCode::CONFLICT,
                "no authorized media.still".into(),
            ));
        }
        // Same answer for an unknown hash and another device's hash. A 5xx would
        // keep the client retrying this still and block everything behind it.
        hx_store::DeviceOcrOutcome::InvalidReference => return Err(bad("invalid OCR request")),
    }
    // The durable one-second loop publishes lineage. Its failures must never
    // turn a committed result into a permanent refusal at the client's boundary.
    Ok(StatusCode::OK)
}

async fn events(
    State(store): State<Store>,
    headers: HeaderMap,
    body: Bytes,
) -> ApiResult<Json<hx_store::UploadAck>> {
    let token = auth(&store, &headers, "ingest").await?;
    let bytes = match headers
        .get("content-encoding")
        .and_then(|v| v.to_str().ok())
    {
        None | Some("identity") => body.to_vec(),
        Some("zstd") => {
            use std::io::Read;
            let decoder = zstd::stream::read::Decoder::new(body.as_ref()).map_err(bad)?;
            let mut bytes = Vec::new();
            decoder
                .take(64 * 1024 * 1024 + 1)
                .read_to_end(&mut bytes)
                .map_err(bad)?;
            if bytes.len() > 64 * 1024 * 1024 {
                return Err(bad("decoded batch too large"));
            }
            bytes
        }
        Some(_) => return Err(bad("unsupported content encoding")),
    };
    // Decode each item separately so one malformed envelope cannot discard its siblings.
    let value: Value = serde_json::from_slice(&bytes).map_err(bad)?;
    let items = value
        .get("envelopes")
        .and_then(Value::as_array)
        .ok_or(bad("envelopes array required"))?;
    let batch_id = serde_json::from_value(
        value
            .get("batch_id")
            .cloned()
            .ok_or(bad("batch_id required"))?,
    )
    .map_err(bad)?;
    let mut batch = UploadBatch {
        batch_id,
        envelopes: vec![],
    };
    let mut rejected = vec![];
    for item in items {
        match serde_json::from_value::<Envelope>(item.clone()) {
            Ok(e) => batch.envelopes.push(e),
            Err(e) => {
                let observation_id =
                    serde_json::from_value(item.get("observation_id").cloned().ok_or(bad(
                        format!("malformed envelope without observation_id: {e}"),
                    ))?)
                    .map_err(bad)?;
                rejected.push(hx_store::Rejected {
                    observation_id,
                    reason: e.to_string(),
                });
            }
        }
    }
    let mut ack = store.ingest(batch, &token).await?;
    ack.rejected.extend(rejected);
    Ok(Json(ack))
}
async fn upload_blob(
    State(store): State<Store>,
    Path(sha): Path<String>,
    headers: HeaderMap,
    body: Bytes,
) -> ApiResult<StatusCode> {
    auth(&store, &headers, "ingest").await?;
    if !hx_store::valid_hash(&sha) || hx_store::hash(&body) != sha {
        return Err(bad("sha256 mismatch"));
    }
    Ok(if store.upload_blob(&sha, &body).await? {
        StatusCode::CREATED
    } else {
        StatusCode::OK
    })
}
async fn download_blob(
    State(store): State<Store>,
    Path(sha): Path<String>,
    headers: HeaderMap,
) -> ApiResult<Response> {
    let token = auth(&store, &headers, "read_raw").await?;
    if !hx_store::valid_hash(&sha) {
        return Err(bad("invalid hash"));
    }
    let allowed: bool = store.blob_allowed(&sha, &token.prefixes).await?;
    if !allowed {
        return Err(ApiError(StatusCode::NOT_FOUND, "blob not found".into()));
    }
    let published: bool = store.blob_published(&sha).await?;
    if !published {
        return Err(ApiError(StatusCode::GONE, "evidence_expired".into()));
    }
    let bytes = tokio::fs::read(store.blob_path(&sha)?)
        .await
        .map_err(|_| ApiError(StatusCode::GONE, "evidence_expired".into()))?;
    Ok((
        [
            (axum::http::header::CONTENT_TYPE, "application/octet-stream"),
            (axum::http::header::CONTENT_DISPOSITION, "attachment"),
            (axum::http::header::X_CONTENT_TYPE_OPTIONS, "nosniff"),
        ],
        bytes,
    )
        .into_response())
}
#[derive(Deserialize)]
pub struct Range {
    pub from: DateTime<Utc>,
    pub to: DateTime<Utc>,
    pub level: Option<String>,
}
impl Range {
    pub fn window(&self) -> ApiResult<Interval> {
        if self.to <= self.from || self.to - self.from > chrono::Duration::days(31) {
            return Err(bad("range must be positive and at most 31 days"));
        }
        Ok(Interval {
            start: self.from,
            end: self.to,
        })
    }
}
/// The privacy classes in force now, with the owner's current source grants.
pub(crate) async fn reading_policy(
    store: &Store,
    policy: &DisclosurePolicy,
) -> ApiResult<DisclosurePolicy> {
    let mut policy = policy.clone();
    policy.source_grants = store.source_grants().await?;
    Ok(policy)
}
/// Whether this token may read one stored record. The raw permission is the
/// owner's and reads everything in its namespaces. The ordinary read permission
/// reads the types the privacy classes call "normal"; the stamp a recorder put
/// on the record does not decide.
pub(crate) fn may_read(
    token: &Token,
    policy: &DisclosurePolicy,
    envelope: &hx_schema::Envelope,
) -> bool {
    token.allows(envelope.connector_instance.as_str())
        && (token.has("read_raw")
            || policy.effective_class(envelope) == hx_schema::Sensitivity::Normal)
}
/// How many hits one search answer carries; `next` reads on from there.
pub(crate) const SEARCH_PAGE: usize = 100;
/// One page of full-text hits this token may read, newest first, and where to
/// read on from when there are more.
pub(crate) async fn search_page(
    store: &Store,
    token: &Token,
    policy: &DisclosurePolicy,
    q: &str,
    before: Option<&str>,
) -> ApiResult<(Vec<hx_store::SearchHit>, Option<String>)> {
    let mut cursor = match before {
        None => None,
        Some(text) => Some(
            text.split_once(':')
                .and_then(|(at, id)| {
                    Some((
                        DateTime::<Utc>::from_timestamp_micros(at.parse().ok()?)?,
                        id.parse::<i64>().ok()?,
                    ))
                })
                .ok_or_else(|| bad("before must be a `next` value from an earlier answer"))?,
        ),
    };
    let batch = SEARCH_PAGE as u32 + 1;
    let mut out = Vec::new();
    loop {
        let hits = store
            .query_hits(q, &token.prefixes, cursor, batch, true)
            .await?;
        let last_batch = hits.len() < batch as usize;
        for hit in hits {
            if out.len() == SEARCH_PAGE {
                // More hits lie past this page; the next answer starts with them.
                let next = cursor.map(|(at, id)| format!("{}:{id}", at.timestamp_micros()));
                return Ok((out, next));
            }
            cursor = Some((hit.at, hit.id));
            if serde_json::from_value::<hx_schema::Envelope>(hit.envelope.clone())
                .is_ok_and(|envelope| may_read(token, policy, &envelope))
            {
                out.push(hit);
            }
        }
        if last_batch {
            return Ok((out, None));
        }
    }
}
/// Merge authorized immutable revisions into canonical merged episodes and tasks,
/// verifying boundary continuity against `timeline` when provided.
pub(crate) fn merge_revision_values(
    revisions: &[(i64, Value)],
    timeline: Option<&hx_compile::Timeline>,
) -> hx_interpret::MergedTimeline {
    hx_interpret::merge_revisions(&revision_slices(revisions), timeline)
}

fn revision_slices(revisions: &[(i64, Value)]) -> Vec<hx_interpret::RevisionSlice> {
    revisions
        .iter()
        .filter_map(|(id, interp)| {
            serde_json::from_value::<hx_interpret::Interpretation>(interp.clone())
                .ok()
                .map(|interpretation| hx_interpret::RevisionSlice {
                    revision_id: *id,
                    interpretation,
                })
        })
        .collect()
}

fn has_continuation(interpretation: &Value) -> bool {
    interpretation["episodes"]
        .as_array()
        .into_iter()
        .flatten()
        .any(|ep| {
            ep.get("continues_episode_id")
                .and_then(Value::as_str)
                .is_some()
        })
}

fn continues_any_of(interpretation: &Value, prev_rev_id: i64, prev_interp: &Value) -> bool {
    let prev_ids: std::collections::BTreeSet<&str> = prev_interp["episodes"]
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(|ep| ep.get("id").and_then(Value::as_str))
        .collect();
    interpretation["episodes"]
        .as_array()
        .into_iter()
        .flatten()
        .any(|ep| {
            // Bound continuations name the previous revision and its own episode id.
            ep.get("continues_revision_id").and_then(Value::as_i64) == Some(prev_rev_id)
                && ep
                    .get("continues_source_episode_id")
                    .and_then(Value::as_str)
                    .is_some_and(|target| prev_ids.contains(target))
        })
}

async fn load_merge_boundary(
    store: &Store,
    token: Option<&Token>,
    range: Interval,
) -> anyhow::Result<(hx_compile::Timeline, hx_interpret::PhoneBoundarySupport)> {
    let obs: Vec<_> = store
        .observations(range, true)
        .await?
        .into_iter()
        .filter(|o| token.is_none_or(|t| t.allows(o.envelope.connector_instance.as_str())))
        .collect();
    Ok((
        hx_compile::compile(&obs, range),
        hx_interpret::PhoneBoundarySupport::from_observations(&obs),
    ))
}

/// Keep the complete provenance with each authorized row, both in the
/// requested range and as a continuation crosses either boundary.
pub(crate) async fn authorized_revisions(
    store: &Store,
    range: Interval,
    token: Option<&Token>,
    disclosure_check: Option<(&DisclosurePolicy, processing::SensitiveEgress)>,
) -> anyhow::Result<Vec<hx_store::CanonicalRevision>> {
    let owner_prefixes = [String::new()];
    let prefixes: &[String] = token.map_or(&owner_prefixes, |t| t.prefixes.as_slice());
    let mut rows = store
        .canonical_revisions(range.start, range.end, prefixes)
        .await?;
    if let Some((policy, sensitive)) = disclosure_check {
        // A search may cover the entire history. Bound the evidence working set.
        let mut allowed = std::collections::BTreeMap::new();
        for page in rows.chunks(Store::REVISION_PAGE) {
            allowed.extend(
                disclosure::disclosed_inputs(
                    store,
                    policy,
                    sensitive,
                    page.iter()
                        .map(|row| (row.id, &row.interpretation, row.input_namespaces.as_slice())),
                )
                .await?,
            );
        }
        rows.retain_mut(|row| {
            let Some(namespaces) = allowed.remove(&row.id) else {
                return false;
            };
            row.input_namespaces = namespaces;
            true
        });
    }
    // Raw readers bypass model egress rules, but a scoped token still needs
    // the actual citation origins when legacy provenance is incomplete.
    if disclosure_check.is_none() && token.is_some_and(|t| !t.allows("")) {
        let mut unresolved = std::collections::BTreeSet::new();
        for page in rows.chunks_mut(Store::REVISION_PAGE) {
            let citations: Vec<_> = page
                .iter()
                .map(|row| mcp::revision_evidence(&row.interpretation))
                .collect();
            let ids: Vec<_> = citations.iter().flatten().copied().collect();
            let origins: std::collections::BTreeMap<_, _> = store
                .citation_namespaces(&ids, None)
                .await?
                .into_iter()
                .collect();
            for (row, ids) in page.iter_mut().zip(citations) {
                for id in ids {
                    let Some(ns) = origins.get(&id) else {
                        unresolved.insert(row.id);
                        break;
                    };
                    row.input_namespaces.push(ns.clone());
                }
                row.input_namespaces.sort();
                row.input_namespaces.dedup();
            }
        }
        rows.retain(|row| !unresolved.contains(&row.id));
    }
    if let Some(t) = token {
        rows.retain(|row| {
            row.input_namespaces.iter().all(|ns| t.allows(ns))
                && disclosure::input_namespaces(&row.interpretation).all(|ns| t.allows(ns))
        });
    }
    Ok(rows)
}

/// Resolve cross-boundary episode continuations across authorized adjacent
/// 30-minute windows before filtering merged episodes and tasks to `range`.
/// Returns `(merged_timeline, resolved_chain_namespaces)`.
pub(crate) async fn merge_revisions_with_chain(
    store: &Store,
    in_range: Vec<hx_store::CanonicalRevision>,
    range: Interval,
    token: Option<&Token>,
    disclosure_check: Option<(&DisclosurePolicy, processing::SensitiveEgress)>,
    base_boundary: Option<(&hx_compile::Timeline, &hx_interpret::PhoneBoundarySupport)>,
) -> anyhow::Result<(hx_interpret::MergedTimeline, Vec<String>)> {
    if in_range.is_empty() {
        return Ok((hx_interpret::MergedTimeline::default(), Vec::new()));
    }
    let mut chain = in_range;
    chain.sort_by_key(|row| (row.start_at, row.id));

    // Walk backward while the earliest window in the chain has a continuation.
    while let Some(first) = chain.first() {
        if !has_continuation(&first.interpretation) {
            break;
        }
        let previous = Interval {
            start: first.start_at - hx_store::WINDOW_DURATION,
            end: first.start_at,
        };
        let rows = authorized_revisions(store, previous, token, disclosure_check).await?;
        let Some(row) = rows.into_iter().find(|r| r.end_at == first.start_at) else {
            break;
        };
        if !continues_any_of(&first.interpretation, row.id, &row.interpretation) {
            break;
        }
        chain.insert(0, row);
    }

    // Walk forward while the next adjacent window continues an episode from the tail.
    while let Some(last) = chain.last() {
        let next = Interval {
            start: last.end_at,
            end: last.end_at + hx_store::WINDOW_DURATION,
        };
        let rows = authorized_revisions(store, next, token, disclosure_check).await?;
        let Some(row) = rows.into_iter().find(|r| r.start_at == last.end_at) else {
            break;
        };
        if !continues_any_of(&row.interpretation, last.id, &last.interpretation) {
            break;
        }
        chain.push(row);
    }

    let chain_range = Interval {
        start: chain
            .first()
            .map_or(range.start, |row| row.start_at.min(range.start)),
        end: chain
            .last()
            .map_or(range.end, |row| row.end_at.max(range.end)),
    };
    let expanded;
    let (timeline, phone) = if let Some(base) = base_boundary
        && chain_range == range
    {
        base
    } else {
        expanded = load_merge_boundary(store, token, chain_range).await?;
        (&expanded.0, &expanded.1)
    };
    let mut chain_namespaces = std::collections::BTreeSet::new();
    let pairs: Vec<(i64, Value)> = chain
        .into_iter()
        .map(|row| {
            chain_namespaces.extend(row.input_namespaces);
            chain_namespaces
                .extend(disclosure::input_namespaces(&row.interpretation).map(str::to_owned));
            (row.id, row.interpretation)
        })
        .collect();
    let mut merged = hx_interpret::merge_revisions_with_support(
        &revision_slices(&pairs),
        Some(timeline),
        Some(phone),
    );
    merged
        .episodes
        .retain(|ep| ep.intervals.iter().any(|iv| falls_in(iv, &range)));
    let kept_ep_ids: std::collections::BTreeSet<&str> =
        merged.episodes.iter().map(|e| e.id.as_str()).collect();
    merged.tasks.retain(|task| {
        task.episode_ids
            .iter()
            .any(|id| kept_ep_ids.contains(id.as_str()))
            || task.intervals.iter().any(|iv| falls_in(iv, &range))
    });
    Ok((merged, chain_namespaces.into_iter().collect()))
}

pub async fn timeline_value(
    store: &Store,
    token: &Token,
    policy: &DisclosurePolicy,
    w: Interval,
    level: &str,
) -> ApiResult<Value> {
    if !["raw", "lanes", "episodes", "tasks"].contains(&level) {
        return Err(bad("unknown level"));
    }
    if ["raw", "lanes"].contains(&level) && !token.has("read_raw") {
        return Err(ApiError(StatusCode::FORBIDDEN, "read_raw required".into()));
    }
    let observations: Vec<_> = store
        .observations(w, level != "raw")
        .await?
        .into_iter()
        .filter(|o| token.allows(o.envelope.connector_instance.as_str()))
        .collect();
    let observed = observations
        .iter()
        .map(|o| o.envelope.time.observed_at)
        .max();
    let visible: Vec<_> = observations
        .iter()
        .filter(|o| {
            token.has("read_raw")
                || (o.envelope.sensitivity == hx_schema::Sensitivity::Normal
                    && hx_schema::kinds::is_core(o.envelope.kind.as_str()))
        })
        .cloned()
        .collect();
    let compiled = hx_compile::compile(&visible, w);
    let boundary_compiled = if token.has("read_raw") {
        None
    } else {
        Some(hx_compile::compile(&observations, w))
    };
    // Prose cannot be selectively redacted: require every namespace and cited
    // record to be visible. The owner's read_raw scope deliberately bypasses disclosure.
    let mut policy = policy.clone();
    policy.source_grants = store.source_grants().await?;
    let disclosure_check =
        (!token.has("read_raw")).then_some((&policy, processing::SensitiveEgress::from_env()));
    let merge_inputs = authorized_revisions(store, w, Some(token), disclosure_check).await?;
    let mut revisions = vec![];
    let mut interpreted = None;
    for row in &merge_inputs {
        interpreted = interpreted.max(Some(row.end_at));
        revisions.push(json!({"revision_id":row.id,"input_generation":row.input_generation,"interpretation":row.interpretation,"has_agent_run":row.has_agent_run}));
    }
    let phone = hx_interpret::PhoneBoundarySupport::from_observations(&observations);
    let (merged, _) = merge_revisions_with_chain(
        store,
        merge_inputs,
        w,
        Some(token),
        disclosure_check,
        Some((boundary_compiled.as_ref().unwrap_or(&compiled), &phone)),
    )
    .await?;
    let mut out = json!({
        "observed_through": observed,
        "interpreted_through": interpreted,
        "coverage": compiled.coverage,
        "revisions": revisions,
        "episodes": merged.episodes,
        "tasks": merged.tasks,
    });
    if level == "raw" {
        out["observations"] = serde_json::to_value(observations).map_err(|e| bad(e.to_string()))?;
    }
    if level == "lanes" {
        out["timeline"] = serde_json::to_value(compiled).map_err(|e| bad(e.to_string()))?;
    }
    Ok(out)
}
async fn timeline(
    State(store): State<Store>,
    Extension(policy): Extension<DisclosurePolicy>,
    headers: HeaderMap,
    Query(range): Query<Range>,
) -> ApiResult<Json<Value>> {
    let scope = if matches!(range.level.as_deref(), Some("raw" | "lanes")) {
        "read_raw"
    } else {
        "read_l3"
    };
    let token = auth(&store, &headers, scope).await?;
    Ok(Json(
        timeline_value(
            &store,
            &token,
            &policy,
            range.window()?,
            range.level.as_deref().unwrap_or("episodes"),
        )
        .await?,
    ))
}
#[derive(Deserialize)]
struct Search {
    q: String,
    /// The `next` value of an earlier answer, to read on from there.
    before: Option<String>,
}
async fn search(
    State(store): State<Store>,
    Extension(policy): Extension<DisclosurePolicy>,
    headers: HeaderMap,
    Query(q): Query<Search>,
) -> ApiResult<Json<Value>> {
    let token = auth(&store, &headers, "read_l3").await?;
    let policy = reading_policy(&store, &policy).await?;
    let (hits, next) = search_page(&store, &token, &policy, &q.q, q.before.as_deref()).await?;
    let results: Vec<Value> = hits
        .into_iter()
        .map(|hit| json!({"id":hit.id,"text":hit.text,"at":hit.at}))
        .collect();
    Ok(Json(json!({"results":results,"next":next})))
}
pub async fn authorized_evidence(store: &Store, token: &Token, id: i64) -> ApiResult<Value> {
    let v = store
        .evidence(id)
        .await?
        .ok_or(ApiError(StatusCode::NOT_FOUND, "evidence not found".into()))?;
    if !token.allows(v["envelope"]["connector_instance"].as_str().unwrap_or("")) {
        return Err(ApiError(StatusCode::NOT_FOUND, "evidence not found".into()));
    }
    if v["sensitivity"] != "normal" && !token.has("read_raw") {
        return Err(ApiError(StatusCode::FORBIDDEN, "read_raw required".into()));
    }
    Ok(v)
}
async fn evidence(
    State(store): State<Store>,
    headers: HeaderMap,
    Path(id): Path<i64>,
) -> ApiResult<Json<Value>> {
    let token = auth(&store, &headers, "read_l3").await?;
    Ok(Json(authorized_evidence(&store, &token, id).await?))
}
async fn entities(State(store): State<Store>, headers: HeaderMap) -> ApiResult<Json<Value>> {
    let token = auth(&store, &headers, "read_l3").await?;
    let values: Vec<Value> = store
        .visible_entities(token.has("read_raw"), &token.prefixes)
        .await?;
    Ok(Json(json!({"entities":values})))
}
async fn now(
    State(store): State<Store>,
    Extension(policy): Extension<DisclosurePolicy>,
    headers: HeaderMap,
) -> ApiResult<Json<Value>> {
    let token = auth(&store, &headers, "read_l3").await?;
    let now = Utc::now();
    Ok(Json(
        timeline_value(
            &store,
            &token,
            &policy,
            Interval {
                start: now - chrono::Duration::hours(4),
                end: now,
            },
            "episodes",
        )
        .await?,
    ))
}

pub mod desktop;

/// Whether an interval falls in a half-open range. An instant counts when the
/// range holds it, including at the range's own start.
fn falls_in(interval: &hx_schema::Interval, range: &hx_schema::Interval) -> bool {
    if interval.start == interval.end {
        range.contains(interval.start)
    } else {
        interval.start < range.end && interval.end > range.start
    }
}
