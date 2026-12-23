//! Optional, single-owner account login. The remote directory is only a routing hint.
use crate::{ApiError, ApiResult, app, bad};
use anyhow::{Context, Result, ensure};
use axum::{
    Json, Router,
    extract::State,
    http::{HeaderMap, StatusCode, header},
    response::{IntoResponse, Response},
    routing::{get, post},
};
use chrono::{Duration, Utc};
use hx_store::{Store, Ts, hash, valid_hash};
use serde::Deserialize;
use serde_json::{Value, json};
use url::Url;

pub(crate) const SESSION_LIFE: Duration = Duration::hours(12);

pub(crate) struct Config {
    pub(crate) origin: String,
    pub(crate) issuer: String,
    pub(crate) key: String,
}
pub(crate) fn origin(name: &str) -> Result<String> {
    let url = Url::parse(&std::env::var(name).context(name.to_owned())?)?;
    ensure!(
        url.host().is_some()
            && (url.scheme() == "https"
                || (url.scheme() == "http"
                    && matches!(url.host_str(), Some("127.0.0.1" | "localhost" | "[::1]"))))
            && url.path() == "/"
            && url.query().is_none()
            && url.fragment().is_none()
            && url.username().is_empty()
            && url.password().is_none(),
        "Expected HTTPS origin for {name}"
    );
    Ok(url.origin().ascii_serialization())
}
pub(crate) fn config() -> Result<Config> {
    let key = std::env::var("HX_SUPABASE_PUBLISHABLE_KEY")?;
    ensure!(
        key.starts_with("sb_publishable_"),
        "Use a Supabase publishable key"
    );
    Ok(Config {
        origin: origin("HX_ACCOUNT_ORIGIN")?,
        issuer: origin("HX_SUPABASE_URL")?,
        key,
    })
}
pub(crate) fn configured() -> bool {
    config().is_ok()
}
pub(crate) fn secret() -> Result<String> {
    let mut data = [0u8; 32];
    getrandom::fill(&mut data).map_err(|e| anyhow::anyhow!("{e}"))?;
    Ok(hex::encode(data))
}
pub async fn link(store: &Store) -> Result<String> {
    let cfg = config()?;
    let code = secret()?;
    let issued=sqlx::query("INSERT INTO account_owner(singleton,issuer,claim_hash,expires_at) VALUES(1,?,?,?) ON CONFLICT(singleton) DO UPDATE SET issuer=excluded.issuer,claim_hash=excluded.claim_hash,expires_at=excluded.expires_at WHERE subject IS NULL")
        .bind(cfg.issuer).bind(hash(code.as_bytes())).bind(Ts::from(Utc::now()+Duration::minutes(15))).execute(&store.pool).await?;
    ensure!(
        issued.rows_affected() == 1,
        "Already claimed. Sign in with the existing owner."
    );
    Ok(format!("{}/account#claim={code}", cfg.origin))
}
pub(crate) fn router() -> Router<Store> {
    Router::new()
        .route(
            "/account",
            get(|| async { app::serve_asset("account.html".into()).await }),
        )
        .route(
            "/account.js",
            get(|| async { app::serve_asset("account.js".into()).await }),
        )
        .route(
            "/account.css",
            get(|| async { app::serve_asset("account.css".into()).await }),
        )
        .route("/v1/account/config", get(settings))
        .route("/v1/account/session", post(exchange))
        .route("/v1/account/logout", post(logout))
        .layer(axum::middleware::map_response(
            |mut r: Response| async move {
                r.headers_mut().insert(
                    header::CACHE_CONTROL,
                    header::HeaderValue::from_static("no-store"),
                );
                r.headers_mut().insert(
                    header::REFERRER_POLICY,
                    header::HeaderValue::from_static("no-referrer"),
                );
                r.headers_mut().insert(
                    header::X_FRAME_OPTIONS,
                    header::HeaderValue::from_static("DENY"),
                );
                r
            },
        ))
}
async fn settings() -> ApiResult<Json<Value>> {
    let cfg = config().map_err(|_| bad("Account sign-in is not configured on this server."))?;
    Ok(Json(
        json!({"origin":cfg.origin,"url":cfg.issuer,"key":cfg.key}),
    ))
}
#[derive(Deserialize)]
struct Exchange {
    ticket: String,
    claim: Option<String>,
    verifier: Option<String>,
    device: Option<String>,
    #[serde(default)]
    history: bool,
}
fn denied() -> ApiError {
    ApiError(
        StatusCode::FORBIDDEN,
        "Use the owner's account or a fresh server claim link.".into(),
    )
}
fn unavailable() -> ApiError {
    ApiError(
        StatusCode::SERVICE_UNAVAILABLE,
        "Account service unavailable. Try again.".into(),
    )
}
async fn exchange(
    State(store): State<Store>,
    headers: HeaderMap,
    Json(input): Json<Exchange>,
) -> ApiResult<Response> {
    let cfg = config().map_err(|_| unavailable())?;
    let purpose = match (&input.device, &input.verifier) {
        (Some(device), Some(v)) if valid_hash(v) && valid_hash(device) && input.claim.is_none() => {
            format!("phone:{}", hash(v.as_bytes()))
        }
        (None, None)
            if headers.get(header::ORIGIN).and_then(|h| h.to_str().ok()) == Some(&cfg.origin) =>
        {
            "web".to_owned()
        }
        _ => return Err(denied()),
    };
    if !valid_hash(&input.ticket) {
        return Err(denied());
    }
    let result = reqwest::Client::builder()
        .redirect(reqwest::redirect::Policy::none())
        .build()
        .map_err(|_| unavailable())?
        .post(format!("{}/rest/v1/rpc/hx_consume", cfg.issuer))
        .header("apikey", &cfg.key)
        .json(&json!({"secret":input.ticket,"destination":cfg.origin,"purpose":purpose}))
        .send()
        .await
        .and_then(reqwest::Response::error_for_status)
        .map_err(|_| unavailable())?;
    let subject = result
        .json::<Option<String>>()
        .await
        .map_err(|_| unavailable())?
        .ok_or_else(denied)?;
    let mut tx = store.begin_write().await?;
    if let Some(code) = input.claim.filter(|c| valid_hash(c)) {
        sqlx::query("UPDATE account_owner SET subject=?,claim_hash=NULL,expires_at=NULL WHERE issuer=? AND subject IS NULL AND claim_hash=? AND expires_at>?")
            .bind(&subject).bind(&cfg.issuer).bind(hash(code.as_bytes())).bind(Ts::now()).execute(&mut *tx).await?;
    }
    let owner: bool = sqlx::query_scalar(
        "SELECT EXISTS(SELECT 1 FROM account_owner WHERE issuer=? AND subject=?)",
    )
    .bind(&cfg.issuer)
    .bind(&subject)
    .fetch_one(&mut *tx)
    .await?;
    if !owner {
        return Err(denied());
    }
    let token = secret()?;
    let reader = if input.history && input.device.is_some() {
        Some(secret()?)
    } else {
        None
    };
    let mut expiry = None;
    let response = if let Some(device) = input.device {
        let exists:bool=sqlx::query_scalar("SELECT EXISTS(SELECT 1 FROM device_tokens t,json_each(t.prefixes) p WHERE NOT t.revoked AND p.value=?)")
            .bind(format!("ios:{device}")).fetch_one(&mut *tx).await?;
        if exists {
            return Err(bad("This device is already registered."));
        }
        issue(
            &mut tx,
            &token,
            &format!("Account phone {device}"),
            json!([format!("ios:{device}")]),
            "ingest",
        )
        .await?;
        if let Some(key) = &reader {
            issue(
                &mut tx,
                key,
                &format!("Phone history {device}"),
                json!(["macos-agent:", "ios:"]),
                "read_raw",
            )
            .await?;
        }
        Json(json!({"token":token,"reader":reader,"owner":subject})).into_response()
    } else {
        issue(
            &mut tx,
            &token,
            "Account browser",
            json!(crate::desktop::OWNER_PREFIXES),
            "read_raw",
        )
        .await?;
        expiry = Some(Ts::from(Utc::now() + SESSION_LIFE));
        let secure = if cfg.origin.starts_with("https:") {
            "; Secure"
        } else {
            ""
        };
        (
            [(
                header::SET_COOKIE,
                format!(
                    "hx_token={token}; HttpOnly; SameSite=Strict; Path=/; Max-Age=43200{secure}"
                ),
            )],
            Json(json!({"owner":subject})),
        )
            .into_response()
    };
    sqlx::query("INSERT INTO account_sessions VALUES (?,?,?)")
        .bind(hash(token.as_bytes()))
        .bind(reader.map(|r| hash(r.as_bytes())))
        .bind(expiry)
        .execute(&mut *tx)
        .await?;
    tx.commit().await?;
    Ok(response)
}
async fn issue(
    conn: &mut sqlx::SqliteConnection,
    token: &str,
    name: &str,
    prefixes: Value,
    scope: &str,
) -> ApiResult<()> {
    sqlx::query("INSERT INTO device_tokens(hash,name,prefixes,scopes) VALUES(?,?,?,?)")
        .bind(hash(token.as_bytes()))
        .bind(name)
        .bind(prefixes.to_string())
        .bind(json!([scope]).to_string())
        .execute(conn)
        .await?;
    Ok(())
}
async fn logout(
    State(store): State<Store>,
    headers: HeaderMap,
    Json(_): Json<Value>,
) -> ApiResult<Response> {
    let bearer = headers
        .get(header::AUTHORIZATION)
        .and_then(|h| h.to_str().ok())
        .and_then(|s| s.strip_prefix("Bearer "));
    let cookie = headers
        .get(header::COOKIE)
        .and_then(|h| h.to_str().ok())
        .and_then(|s| {
            s.split(';')
                .find_map(|s| s.trim().strip_prefix("hx_token="))
        });
    if let Some(token) = bearer.or(cookie) {
        let mut tx = store.begin_write().await?;
        revoke_session(&mut tx, token).await?;
        tx.commit().await?;
    }
    Ok((
        [(
            header::SET_COOKIE,
            "hx_token=; HttpOnly; SameSite=Strict; Path=/; Max-Age=0",
        )],
        Json(json!({})),
    )
        .into_response())
}

pub(crate) async fn revoke_session(
    tx: &mut hx_store::WriteTransaction,
    token: &str,
) -> ApiResult<()> {
    sqlx::query("UPDATE device_tokens SET revoked=1 WHERE hash IN (SELECT token_hash FROM account_sessions WHERE token_hash=$1 UNION SELECT reader_hash FROM account_sessions WHERE token_hash=$1)").bind(hash(token.as_bytes())).execute(&mut **tx).await?;
    Ok(())
}
