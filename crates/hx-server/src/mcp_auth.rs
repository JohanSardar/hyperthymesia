//! One authorization server per account-linked home. Supabase proves the
//! identity. Only this home issues or accepts the resulting agent credentials.
mod client;
use crate::{
    ApiError, ApiResult,
    account::{self, secret},
    bad,
};
use axum::{
    Form, Json, Router,
    extract::{Query, Request, State},
    http::{HeaderMap, StatusCode, header},
    middleware::{self, Next},
    response::{IntoResponse, Redirect, Response},
    routing::{get, post},
};
use base64::{
    Engine,
    engine::general_purpose::{STANDARD, URL_SAFE_NO_PAD},
};
use chrono::{Duration, Utc};
use hx_store::{Store, Ts, hash};
use maud::html;
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use url::Url;

// OAuth is an MCP credential. Only an in-process MCP dispatch can use it
// with the shared app handlers. It is never accepted over their HTTP routes.
tokio::task_local! { pub static ACTION: (); }

pub fn router() -> Router<Store> {
    let mut routes = Router::new();
    if account::configured() {
        routes = routes
            .route("/.well-known/oauth-protected-resource/mcp", get(resource))
            .route("/.well-known/oauth-protected-resource", get(resource))
            .route("/.well-known/oauth-authorization-server", get(metadata))
            .route("/oauth/register", post(client::register))
            .route("/oauth/authorize", get(authorize).post(sign_in))
            .route("/oauth/token", post(token));
    }
    routes
        .merge(crate::agent::router())
        .layer(middleware::from_fn(boundary))
}
fn origin() -> ApiResult<String> {
    Ok(account::config()?.origin)
}
async fn boundary(req: Request, next: Next) -> Response {
    let h = req.headers();
    let Some(host) = h
        .get(header::HOST)
        .and_then(|v| v.to_str().ok())
        .or_else(|| req.uri().authority().map(|a| a.as_str()))
    else {
        return StatusCode::BAD_REQUEST.into_response();
    };
    let configured = account::config().ok().map(|c| c.origin);
    let expected = configured
        .clone()
        .or_else(|| account::origin("HX_MCP_ORIGIN").ok());
    let allowed = match &expected {
        Some(o) => o
            .split_once("://")
            .is_some_and(|(_, authority)| authority == host),
        // An existing accountless proxy has no canonical origin in the home.
        // Native clients authenticate with a bearer or single-use code. Never
        // derive OAuth URLs from Host or allow browser origins through this fallback.
        None => host.parse::<axum::http::uri::Authority>().is_ok_and(|a| {
            !host.contains('@')
                && !a.host().is_empty()
                && (matches!(a.host(), "localhost" | "127.0.0.1" | "[::1]")
                    || (!h.contains_key(header::ORIGIN)
                        && (h.contains_key(header::AUTHORIZATION)
                            || req.uri().path() == "/v1/agent/connect")))
        }),
    };
    let expected = expected.unwrap_or_else(|| format!("http://{host}"));
    if !allowed
        || req.uri().authority().is_some_and(|a| a.as_str() != host)
        || [header::HOST, header::ORIGIN, header::AUTHORIZATION]
            .iter()
            .any(|k| h.get_all(k).iter().count() > 1)
        || h.get(header::ORIGIN)
            .is_some_and(|v| v != expected.as_str())
    {
        return StatusCode::FORBIDDEN.into_response();
    }
    let mcp = req.uri().path() == "/mcp";
    let mut response = next.run(req).await;
    if mcp
        && response.status() == StatusCode::UNAUTHORIZED
        && let Some(o) = configured
    {
        let challenge = format!(
            "Bearer resource_metadata=\"{o}/.well-known/oauth-protected-resource/mcp\", scope=\"agent\""
        );
        response
            .headers_mut()
            .insert(header::WWW_AUTHENTICATE, challenge.parse().unwrap());
    }
    for (key, value) in [
        (header::CACHE_CONTROL, "no-store"),
        // no-referrer makes Safari send Origin: null on a same-origin form POST.
        (header::REFERRER_POLICY, "same-origin"),
        (header::X_FRAME_OPTIONS, "DENY"),
        (
            header::CONTENT_SECURITY_POLICY,
            "default-src 'none'; style-src 'unsafe-inline'; frame-ancestors 'none'; base-uri 'none'",
        ),
    ] {
        response
            .headers_mut()
            .insert(key, header::HeaderValue::from_static(value));
    }
    response
}
async fn resource() -> ApiResult<Json<Value>> {
    let o = origin()?;
    Ok(Json(
        json!({"resource":format!("{o}/mcp"),"authorization_servers":[o],"scopes_supported":["agent"],"bearer_methods_supported":["header"]}),
    ))
}
async fn metadata() -> ApiResult<Json<Value>> {
    let o = origin()?;
    Ok(Json(
        json!({"issuer":o,"authorization_endpoint":format!("{o}/oauth/authorize"),"token_endpoint":format!("{o}/oauth/token"),"registration_endpoint":format!("{o}/oauth/register"),
    "response_types_supported":["code"],"grant_types_supported":["authorization_code","refresh_token"],
    "scopes_supported":["agent"],"token_endpoint_auth_methods_supported":["none","client_secret_basic","client_secret_post"],
    "client_id_metadata_document_supported":true,"authorization_response_iss_parameter_supported":true,
    "code_challenge_methods_supported":["S256"]}),
    ))
}
#[derive(Deserialize, Serialize)]
struct Authorization {
    client_id: String,
    redirect_uri: String,
    resource: String,
    response_type: String,
    code_challenge: String,
    code_challenge_method: String,
    state: Option<String>,
    scope: Option<String>,
}
impl Authorization {
    async fn check(&self, store: &Store) -> ApiResult<String> {
        if self.resource != format!("{}/mcp", origin()?) {
            return Err(bad("invalid_target"));
        }
        if self.scope.as_ref().is_some_and(|s| s != "agent") {
            return Err(bad("invalid_scope"));
        }
        if self.response_type != "code"
            || self.code_challenge_method != "S256"
            || !URL_SAFE_NO_PAD
                .decode(&self.code_challenge)
                .is_ok_and(|b| b.len() == 32)
        {
            return Err(bad("invalid_request"));
        }
        let client = client::load(store, &self.client_id).await?;
        if !client.allows(&self.redirect_uri) {
            return Err(bad("invalid_redirect_uri"));
        }
        Ok(client.client_name.unwrap_or_else(|| "Unnamed agent".into()))
    }
    fn page(&self, name: &str, email: Option<&str>) -> Response {
        html!{
            (maud::DOCTYPE) html lang="en" {
            head {meta charset="utf-8";meta name="viewport" content="width=device-width,initial-scale=1";title {"Connect an agent"}
            style {"html{color-scheme:light dark;font:1.05rem/1.5 system-ui}body{max-width:30rem;margin:8vh auto;padding:0 1.2rem;overflow-wrap:anywhere}h1{line-height:1.2}input,button{display:block;box-sizing:border-box;width:100%;font:inherit;padding:.7rem;margin:.5rem 0 1rem;border:1px solid GrayText;border-radius:.55rem}button{background:#205ac2;color:white;border:none;cursor:pointer}dt{font-weight:600}dd{margin:0 0 .8rem}"}}
            body {main {
                h1 {"Connect " (name) "?"}
                p {"Signing in gives this agent access to everything you can read and do in this home."}
                dl {dt{"Client ID"}dd{bdi{(self.client_id)}}dt{"Return address"}dd{bdi{(self.redirect_uri)}}}
                @if client::loopback(&self.redirect_uri).is_some() {
                    p {"A local app will receive the code. Check that you started this connection on this device."}
                }
                form method="post" action="/oauth/authorize" {
                    input type="hidden" name="request" value=(json!(self).to_string());
                    @if let Some(address)=email {
                        p {"Enter the code sent to " (address) "."}
                        input type="hidden" name="email" value=(address);
                        label {"Email code" input name="code" autocomplete="one-time-code" required;}
                        button {"Sign in and connect"}
                    } @else {
                        label {"Home owner’s email" input type="email" name="email" autocomplete="email" required;}
                        button {"Send sign-in code"}
                    }
                }
            }}
        }}.into_response()
    }
}
async fn authorize(
    State(store): State<Store>,
    Query(a): Query<Authorization>,
) -> ApiResult<Response> {
    let name = a.check(&store).await?;
    Ok(a.page(&name, None))
}
#[derive(Deserialize)]
struct Login {
    request: String,
    email: String,
    code: Option<String>,
}

async fn sign_in(
    State(store): State<Store>,
    h: HeaderMap,
    Form(login): Form<Login>,
) -> ApiResult<Response> {
    let cfg = account::config()?;
    if h.get(header::ORIGIN)
        .is_none_or(|o| o != cfg.origin.as_str())
    {
        return Err(bad("invalid_origin"));
    }
    let a: Authorization =
        serde_json::from_str(&login.request).map_err(|_| bad("invalid_request"))?;
    let name = a.check(&store).await?;
    let (path, body) = match &login.code {
        None => ("otp", json!({"email":login.email,"create_user":false})),
        Some(code) => (
            "verify",
            json!({"type":"email","email":login.email,"token":code}),
        ),
    };
    let denied = || {
        ApiError(
            StatusCode::FORBIDDEN,
            "Sign in with the home owner’s email and a fresh code.".into(),
        )
    };
    let reply = reqwest::Client::builder()
        .redirect(reqwest::redirect::Policy::none())
        .build()
        .map_err(|_| denied())?
        .post(format!("{}/auth/v1/{path}", cfg.issuer))
        .header("apikey", &cfg.key)
        .json(&body)
        .send()
        .await
        .map_err(|_| denied())?;
    if !reply.status().is_success() {
        return Err(denied());
    }
    if login.code.is_none() {
        return Ok(a.page(&name, Some(&login.email)));
    }
    let user = reply.json::<Value>().await.map_err(|_| denied())?;
    let subject = user["user"]["id"].as_str().ok_or_else(denied)?;
    let mut tx = store.begin_write().await?;
    let owner: bool = sqlx::query_scalar(
        "SELECT EXISTS(SELECT 1 FROM account_owner WHERE issuer=? AND subject=?)",
    )
    .bind(&cfg.issuer)
    .bind(subject)
    .fetch_one(&mut *tx)
    .await?;
    if !owner {
        return Err(denied());
    }
    let code = secret()?;
    sqlx::query("DELETE FROM mcp_codes WHERE expires_at<=?")
        .bind(Ts::now())
        .execute(&mut *tx)
        .await?;
    sqlx::query("INSERT INTO mcp_codes VALUES(?,?,?)")
        .bind(hash(code.as_bytes()))
        .bind(json!([a, name]).to_string())
        .bind(Ts::from(Utc::now() + Duration::minutes(10)))
        .execute(&mut *tx)
        .await?;
    tx.commit().await?;
    let mut dest = Url::parse(&a.redirect_uri).map_err(|_| bad("invalid_redirect_uri"))?;
    dest.query_pairs_mut()
        .append_pair("code", &code)
        .append_pair("iss", &cfg.origin);
    if let Some(state) = a.state {
        dest.query_pairs_mut().append_pair("state", &state);
    }
    Ok(Redirect::to(dest.as_str()).into_response())
}

#[derive(Deserialize)]
struct Exchange {
    client_id: Option<String>,
    client_secret: Option<String>,
    grant_type: String,
    resource: String,
    code: Option<String>,
    code_verifier: Option<String>,
    redirect_uri: Option<String>,
    refresh_token: Option<String>,
    scope: Option<String>,
}
async fn token(
    State(store): State<Store>,
    h: HeaderMap,
    Form(t): Form<Exchange>,
) -> ApiResult<Json<Value>> {
    if t.resource != format!("{}/mcp", origin()?) {
        return Err(bad("invalid_target"));
    }
    if t.scope.as_deref().is_some_and(|s| s != "agent") {
        return Err(bad("invalid_scope"));
    }
    let client = client::authenticate(&store, &h, &t).await?;
    let mut tx = store.begin_write().await?;
    let invalid = || bad("invalid_grant");
    let login = match t.grant_type.as_str() {
        "authorization_code" => {
            let verifier = t.code_verifier.ok_or_else(invalid)?;
            if !(43..=128).contains(&verifier.len())
                || !verifier
                    .bytes()
                    .all(|b| b.is_ascii_alphanumeric() || b"-._~".contains(&b))
            {
                return Err(invalid());
            }
            let raw: String = sqlx::query_scalar(
                "DELETE FROM mcp_codes WHERE digest=? AND expires_at>? RETURNING request",
            )
            .bind(hash(t.code.ok_or_else(invalid)?.as_bytes()))
            .bind(Ts::now())
            .fetch_optional(&mut *tx)
            .await?
            .ok_or_else(invalid)?;
            let (a, name): (Authorization, String) =
                serde_json::from_str(&raw).map_err(|_| invalid())?;
            if a.client_id != client
                || a.resource != t.resource
                || Some(a.redirect_uri) != t.redirect_uri
                || a.code_challenge != URL_SAFE_NO_PAD.encode(Sha256::digest(verifier.as_bytes()))
            {
                return Err(invalid());
            }
            let id = secret()?;
            sqlx::query("INSERT INTO device_tokens(hash,name,prefixes,scopes) VALUES(?,?,'[]','[\"agent\"]')")
                .bind(&id).bind(format!("{name} ({client})")).execute(&mut *tx).await?;
            id
        }
        "refresh_token" => {
            let refresh = t.refresh_token.ok_or_else(invalid)?;
            sqlx::query_scalar(
                "DELETE FROM mcp_grants
                WHERE refresh_hash=? AND client=? AND resource=?
                AND login IN (SELECT hash FROM device_tokens WHERE NOT revoked) RETURNING login",
            )
            .bind(hash(refresh.as_bytes()))
            .bind(&client)
            .bind(&t.resource)
            .fetch_optional(&mut *tx)
            .await?
            .ok_or_else(invalid)?
        }
        _ => return Err(bad("unsupported_grant_type")),
    };
    let access = format!("hxo_{}", secret()?);
    let refresh = secret()?;
    let ttl = account::SESSION_LIFE;
    sqlx::query("INSERT INTO mcp_grants VALUES(?,?,?,?,?,?)")
        .bind(login)
        .bind(client)
        .bind(t.resource)
        .bind(hash(access.as_bytes()))
        .bind(hash(refresh.as_bytes()))
        .bind(Ts::from(Utc::now() + ttl))
        .execute(&mut *tx)
        .await?;
    tx.commit().await?;
    Ok(Json(
        json!({"access_token":access,"token_type":"Bearer","scope":"agent","expires_in":ttl.num_seconds(),"refresh_token":refresh}),
    ))
}

// Called from /mcp and its in-process action handlers. A grant cannot travel
// to another origin, even if the home was restored under a new hostname.
pub async fn login(
    store: &Store,
    secret: &str,
) -> anyhow::Result<Option<(hx_store::Token, String)>> {
    if !secret.starts_with("hxo_") {
        return Ok(store
            .authenticate(secret)
            .await?
            .zip(store.token_name(secret).await?));
    }
    let Ok(cfg) = account::config() else {
        return Ok(None);
    };
    let name:Option<String>=sqlx::query_scalar("SELECT name FROM device_tokens d JOIN mcp_grants g ON d.hash=g.login WHERE NOT revoked AND g.access_hash=? AND g.resource=? AND g.expires_at>?")
        .bind(hash(secret.as_bytes())).bind(format!("{}/mcp",cfg.origin)).bind(Ts::now()).fetch_optional(&store.pool).await?;
    Ok(name.map(|n| {
        (
            hx_store::Token {
                prefixes: vec![],
                scopes: vec!["agent".into()],
            },
            n,
        )
    }))
}
