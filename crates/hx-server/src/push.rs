//! Apple push. It wakes the phone and says only that something changed: no app names
//! pass through Apple. The key belongs to whoever signed the iPhone app.
use crate::control::PushAddress;
use anyhow::{Context, Result, ensure};
use aws_lc_rs::{
    rand::SystemRandom,
    signature::{ECDSA_P256_SHA256_FIXED_SIGNING, EcdsaKeyPair},
};
use base64::{
    Engine,
    engine::general_purpose::{STANDARD, URL_SAFE_NO_PAD},
};
use serde::Deserialize;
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
    match send(to, version, background).await {
        Ok(sent) => sent,
        Err(e) => {
            tracing::error!("push failed: {e:#}");
            Sent::Failed
        }
    }
}

async fn send(to: &PushAddress, version: i64, background: bool) -> Result<Sent> {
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
