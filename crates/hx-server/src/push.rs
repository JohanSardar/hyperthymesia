//! Apple push. It wakes the phone and says only that something changed: no app names
//! pass through Apple. The key belongs to whoever signed the iPhone app.
use crate::control::PushAddress;
use anyhow::{Context, Result, ensure};
use aws_lc_rs::{
    rand::SystemRandom,
    signature::{ECDSA_P256_SHA256_FIXED_SIGNING, EcdsaKeyPair},
};
use axum::{
    Json, Router,
    extract::State,
    http::{HeaderMap, StatusCode},
    routing::post,
};
use base64::{
    Engine,
    engine::general_purpose::{STANDARD, URL_SAFE_NO_PAD},
};
use serde::{Deserialize, Serialize};
use serde_json::json;
use std::{
    sync::{LazyLock, Mutex},
    time::{Duration, Instant},
};

/// Apple refuses a login older than an hour, and more than one new one per 20 minutes.
/// <https://developer.apple.com/documentation/usernotifications/establishing-a-token-based-connection-to-apns>
const LOGIN_LIFE: Duration = Duration::from_secs(40 * 60);

static LOGIN: Mutex<Option<(Instant, String)>> = Mutex::new(None);
static HTTP: LazyLock<reqwest::Client> = LazyLock::new(|| {
    reqwest::Client::builder()
        .redirect(reqwest::redirect::Policy::none())
        .timeout(Duration::from_secs(10))
        .build()
        .expect("push client")
});

#[derive(Debug, PartialEq, Eq)]
pub enum Sent {
    Yes,
    /// This server has no Apple push key.
    NoKey,
    /// Apple says the phone no longer has this app or notification permission.
    Gone,
    Failed,
}

fn login() -> Result<Option<String>> {
    let (Ok(path), Ok(key_id), Ok(team)) = (
        std::env::var("HX_APNS_KEY"),
        std::env::var("HX_APNS_KEY_ID"),
        std::env::var("HX_APNS_TEAM_ID"),
    ) else {
        return Ok(None);
    };
    let mut cached = LOGIN.lock().expect("push login lock");
    if let Some((made, login)) = &*cached
        && made.elapsed() < LOGIN_LIFE
    {
        return Ok(Some(login.clone()));
    }
    let pem = std::fs::read_to_string(&path).context("read the Apple push key")?;
    let body: String = pem.lines().filter(|l| !l.starts_with("-----")).collect();
    let key = EcdsaKeyPair::from_pkcs8(&ECDSA_P256_SHA256_FIXED_SIGNING, &STANDARD.decode(body)?)
        .map_err(|_| anyhow::anyhow!("the Apple push key is not a P-256 key"))?;
    let part = |v: serde_json::Value| URL_SAFE_NO_PAD.encode(v.to_string());
    let claims = format!(
        "{}.{}",
        part(json!({"alg":"ES256","kid":key_id})),
        part(json!({"iss":team,"iat":chrono::Utc::now().timestamp()}))
    );
    let signature = key
        .sign(&SystemRandom::new(), claims.as_bytes())
        .map_err(|_| anyhow::anyhow!("could not sign the Apple push login"))?;
    let login = format!("{claims}.{}", URL_SAFE_NO_PAD.encode(signature));
    *cached = Some((Instant::now(), login.clone()));
    Ok(Some(login))
}

/// Tell the phone that `version` is ready. Its notification extension fetches the
/// change and rewrites this text, which shows only when that fails.
pub async fn wake(to: &PushAddress, version: i64) -> Sent {
    if std::env::var_os("HX_PUSH_RELAY_URL").is_some() {
        return match via_relay(to, version).await {
            Ok(sent) => sent,
            Err(e) => {
                tracing::error!("push relay failed: {e:#}");
                Sent::Failed
            }
        };
    }
    direct_both(to, version).await
}

async fn via_relay(to: &PushAddress, version: i64) -> Result<Sent> {
    let origin = crate::account::origin("HX_PUSH_RELAY_URL")?;
    let token = std::env::var("HX_PUSH_RELAY_TOKEN")?;
    ensure!(!token.is_empty(), "missing relay registration");
    let wake = Wake {
        address: to.token.clone(),
        sandbox: to.sandbox,
        version,
    };
    ensure!(wake.valid(), "invalid push address");
    let reply = HTTP
        .post(format!("{origin}/wake"))
        .bearer_auth(token)
        .json(&wake)
        .send()
        .await?;
    Ok(match reply.status() {
        StatusCode::NO_CONTENT => Sent::Yes,
        StatusCode::GONE => Sent::Gone,
        _ => Sent::Failed,
    })
}

async fn direct_both(to: &PushAddress, version: i64) -> Sent {
    let (alert, background) = tokio::join!(deliver(to, version, false), deliver(to, version, true));
    if alert == Sent::Yes || background == Sent::Yes {
        Sent::Yes
    } else if alert == Sent::Gone || background == Sent::Gone {
        Sent::Gone
    } else {
        alert
    }
}

async fn deliver(to: &PushAddress, version: i64, background: bool) -> Sent {
    match direct(to, version, background).await {
        Ok(sent) => sent,
        Err(e) => {
            tracing::error!("push failed: {e:#}");
            Sent::Failed
        }
    }
}

async fn direct(to: &PushAddress, version: i64, background: bool) -> Result<Sent> {
    let Some(login) = login()? else {
        return Ok(Sent::NoKey);
    };
    ensure!(
        !to.token.is_empty() && to.token.bytes().all(|b| b.is_ascii_hexdigit()),
        "malformed push address"
    );
    let host = if to.sandbox {
        "api.sandbox.push.apple.com"
    } else {
        "api.push.apple.com"
    };
    let request = HTTP
        .post(format!("https://{host}/3/device/{}", to.token))
        .bearer_auth(login)
        .header("apns-topic", &to.topic);
    let request = if background {
        request
            .header("apns-push-type", "background")
            .header("apns-priority", "5")
            .header("apns-collapse-id", "control-refresh")
            .json(&json!({"aps":{"content-available":1},"version":version}))
    } else {
        request
            .header("apns-push-type", "alert")
            .header("apns-priority", "10")
            // The app may apply the change first and show its own notification. The same
            // identifier makes this one replace it instead of repeating it.
            .header("apns-collapse-id", format!("control-{version}"))
            .json(&json!({
                "aps": {
                    "alert": {
                        "title": "An agent asked for a change",
                        "body": "Open Hyperthymesia to apply it.",
                    },
                    "mutable-content": 1,
                },
                "version": version,
            }))
    };
    let answer = request.send().await?;
    let status = answer.status();
    if status.is_success() {
        return Ok(Sent::Yes);
    }
    #[derive(Deserialize)]
    struct Refusal {
        reason: String,
    }
    let reason = answer
        .json::<Refusal>()
        .await
        .map_or_else(|_| "no reason".into(), |r| r.reason);
    tracing::error!("Apple refused a push: {status} {reason}");
    Ok(
        if ["Unregistered", "BadDeviceToken", "ExpiredToken"].contains(&reason.as_str()) {
            Sent::Gone
        } else {
            Sent::Failed
        },
    )
}

// The APNs environment is part of the address. The topic is fixed by the
// relay operator and cannot be selected by an untrusted home.
#[derive(Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
struct Wake {
    address: String,
    sandbox: bool,
    version: i64,
}
impl Wake {
    fn valid(&self) -> bool {
        !self.address.is_empty() && self.address.bytes().all(|c| c.is_ascii_hexdigit())
    }
}

#[derive(Clone)]
struct Relay {
    registrations: std::path::PathBuf,
    topic: String,
}

async fn forward(
    State(relay): State<Relay>,
    headers: HeaderMap,
    Json(wake): Json<Wake>,
) -> StatusCode {
    let Some(token) = headers
        .get("authorization")
        .and_then(|v| v.to_str().ok())
        .and_then(|s| s.strip_prefix("Bearer "))
        .filter(|v| !v.is_empty())
    else {
        return StatusCode::UNAUTHORIZED;
    };
    let Ok(registered) = tokio::fs::read_to_string(&relay.registrations).await else {
        return StatusCode::SERVICE_UNAVAILABLE;
    };
    if !wake.valid() {
        return StatusCode::BAD_REQUEST;
    }
    // Authorize the complete destination, including the APNs environment.
    // A registration for one home cannot wake another home's address.
    let address = wake.address.to_ascii_lowercase();
    let digest = hx_store::hash(format!("{token}:{}:{address}", u8::from(wake.sandbox)).as_bytes());
    if !registered.lines().any(|id| id == digest) {
        return StatusCode::UNAUTHORIZED;
    }
    let to = PushAddress {
        token: wake.address,
        topic: relay.topic,
        sandbox: wake.sandbox,
    };
    match direct_both(&to, wake.version).await {
        Sent::Yes => StatusCode::NO_CONTENT,
        Sent::Gone => StatusCode::GONE,
        _ => StatusCode::BAD_GATEWAY,
    }
}

/// Stateless, loopback-only service. Terminate HTTPS at a trusted ingress.
/// No tracing middleware, database, request log, or arbitrary APNs payload.
pub async fn serve_relay() -> Result<()> {
    let listen: std::net::SocketAddr = std::env::var("HX_PUSH_LISTEN")?.parse()?;
    ensure!(
        listen.ip().is_loopback(),
        "put the relay behind local TLS termination"
    );
    let relay = Relay {
        registrations: std::env::var("HX_PUSH_REGISTRATIONS")?.into(),
        topic: std::env::var("HX_APNS_TOPIC")?,
    };
    ensure!(login()?.is_some(), "configure the relay's APNs credentials");
    let listener = tokio::net::TcpListener::bind(listen).await?;
    let app = Router::new()
        .route("/wake", post(forward))
        .with_state(relay);
    axum::serve(listener, app).await?;
    Ok(())
}
