//! Metadata is untrusted. Resolve once, check all addresses and use only those
//! answers for this TLS connection. Never fetch logos, keys or redirect targets.
use super::*;
use std::net::IpAddr;

#[derive(Serialize, Deserialize)]
pub(super) struct Client {
    pub client_id: Option<String>,
    pub client_name: Option<String>,
    redirect_uris: Vec<String>,
    token_endpoint_auth_method: Option<String>,
    token_endpoint_auth_methods_supported: Option<Vec<String>>,
    grant_types: Option<Vec<String>>,
    response_types: Option<Vec<String>>,
}

fn public(ip: IpAddr) -> bool {
    match ip {
        IpAddr::V4(v) => {
            let [a, b, c, _] = v.octets();
            !v.is_private()
                && !v.is_loopback()
                && !v.is_link_local()
                && !v.is_documentation()
                && a != 0
                && a < 224
                && !(a == 100 && (64..128).contains(&b))
                && !matches!((a, b, c), (192, 0, 0) | (192, 88, 99) | (198, 18..=19, _))
        }
        IpAddr::V6(v) => {
            let [a, b, ..] = v.segments();
            (0x2000..0x4000).contains(&a)
                && !matches!(
                    (a, b),
                    (0x2001, 0..=0x1ff | 0xdb8) | (0x2002, _) | (0x3fff, 0..=0xfff)
                )
        }
    }
}
fn web(raw: &str) -> Option<Url> {
    let url = Url::parse(raw).ok()?;
    (url.host().is_some()
        && url.username().is_empty()
        && url.password().is_none()
        && url.fragment().is_none()
        && !raw.contains(['\\', '\r', '\n', '\t', ' '])
        && (url.scheme() == "https"
            || (url.scheme() == "http" && matches!(url.host_str(), Some("127.0.0.1" | "[::1]")))))
    .then_some(url)
}
// RFC 8252 §7.3 permits a native app to bind a fresh loopback port.
// Compare the original strings so no other part (including escapes) changes.
pub(super) fn loopback(raw: &str) -> Option<(&str, &str)> {
    let rest = raw.strip_prefix("http://")?;
    let end = rest.find(['/', '?']).unwrap_or(rest.len());
    let (authority, path) = rest.split_at(end);
    for ip in ["127.0.0.1", "[::1]"] {
        let Some(port) = authority.strip_prefix(ip) else {
            continue;
        };
        if port.is_empty()
            || port.strip_prefix(':').is_some_and(|p| {
                p.bytes().all(|b| b.is_ascii_digit()) && p.parse::<u16>().is_ok_and(|v| v != 0)
            })
        {
            return Some((ip, path));
        }
    }
    None
}
impl Client {
    fn valid(&self) -> bool {
        !self.redirect_uris.is_empty()
            && self.redirect_uris.iter().all(|s| {
                web(s).is_some_and(|u| {
                    !u.query_pairs()
                        .any(|(k, _)| matches!(k.as_ref(), "code" | "state" | "iss" | "error"))
                })
            })
            && self
                .response_types
                .as_ref()
                .is_none_or(|r| r.iter().any(|t| t == "code"))
            && self
                .grant_types
                .as_ref()
                .is_none_or(|r| r.iter().any(|t| t == "authorization_code"))
    }
    pub fn allows(&self, uri: &str) -> bool {
        self.redirect_uris.iter().any(|r| {
            r == uri || loopback(r).is_some_and(|registered| Some(registered) == loopback(uri))
        })
    }
}
async fn fetch(id: &str) -> Option<Client> {
    let url = web(id)?;
    if url.scheme() != "https" || url.path() == "/" || url.port_or_known_default() != Some(443) {
        return None;
    }
    let host = url.domain()?;
    let addresses: Vec<_> = tokio::net::lookup_host((host, 443)).await.ok()?.collect();
    if addresses.is_empty() || addresses.iter().any(|s| !public(s.ip())) {
        return None;
    }
    let mut response = reqwest::Client::builder()
        .https_only(true)
        .no_proxy()
        .redirect(reqwest::redirect::Policy::none())
        .resolve_to_addrs(host, &addresses)
        .build()
        .ok()?
        .get(url)
        .header("Accept", "application/json")
        .send()
        .await
        .ok()?;
    if response.status() != StatusCode::OK
        || !response
            .headers()
            .get(header::CONTENT_TYPE)?
            .to_str()
            .ok()?
            .split(';')
            .next()?
            .trim()
            .eq_ignore_ascii_case("application/json")
    {
        return None;
    }
    let mut bytes = Vec::new();
    while let Some(chunk) = response.chunk().await.ok()? {
        // Same input budget as the server's JSON/form extractors.
        if bytes.len() + chunk.len() > 64 * 1024 * 1024 {
            return None;
        }
        bytes.extend_from_slice(&chunk);
    }
    let c: Client = serde_json::from_slice(&bytes).ok()?;
    let public = c
        .token_endpoint_auth_methods_supported
        .as_ref()
        .map_or_else(
            || c.token_endpoint_auth_method.as_deref().unwrap_or("none") == "none",
            |v| v.iter().any(|s| s == "none"),
        );
    (public
        && c.client_id.as_deref() == Some(id)
        && c.client_name.as_ref().is_some_and(|s| !s.trim().is_empty())
        && c.valid())
    .then_some(c)
}
pub(super) async fn load(store: &Store, id: &str) -> ApiResult<Client> {
    if id.starts_with("https://") {
        return tokio::time::timeout(std::time::Duration::from_secs(10), fetch(id))
            .await
            .ok()
            .flatten()
            .ok_or_else(|| bad("invalid_client"));
    }
    let raw: String = sqlx::query_scalar("SELECT metadata FROM mcp_clients WHERE id=?")
        .bind(id)
        .fetch_optional(&store.pool)
        .await?
        .ok_or_else(|| bad("invalid_client"))?;
    serde_json::from_str(&raw).map_err(|_| bad("invalid_client"))
}
pub(super) async fn register(
    State(store): State<Store>,
    Json(mut c): Json<Client>,
) -> ApiResult<Response> {
    if !c.valid() {
        return Err(bad("invalid_redirect_uri"));
    }
    let method = c.token_endpoint_auth_method.get_or_insert("none".into());
    let password = match method.as_str() {
        "none" => None,
        "client_secret_post" | "client_secret_basic" => Some(secret()?),
        _ => return Err(bad("invalid_client_metadata")),
    };
    let id = secret()?;
    c.client_id = Some(id.clone());
    c.token_endpoint_auth_methods_supported = None;
    sqlx::query("INSERT INTO mcp_clients VALUES(?,?,?)")
        .bind(id)
        .bind(json!(c).to_string())
        .bind(password.as_ref().map(|p| hash(p.as_bytes())))
        .execute(&store.pool)
        .await?;
    let mut response = json!(c);
    response
        .as_object_mut()
        .unwrap()
        .retain(|_, v| !v.is_null());
    if let Some(p) = password {
        response["client_secret"] = json!(p);
        response["client_secret_expires_at"] = json!(0);
    }
    Ok((StatusCode::CREATED, Json(response)).into_response())
}
pub(super) async fn authenticate(store: &Store, h: &HeaderMap, t: &Exchange) -> ApiResult<String> {
    let denied = || ApiError(StatusCode::UNAUTHORIZED, "invalid_client".into());
    let (id, password, method) = if let Some(auth) = h.get(header::AUTHORIZATION) {
        if t.client_secret.is_some() {
            return Err(denied());
        }
        let raw = auth
            .to_str()
            .ok()
            .and_then(|s| s.strip_prefix("Basic "))
            .ok_or_else(denied)?;
        let decoded =
            String::from_utf8(STANDARD.decode(raw).map_err(|_| denied())?).map_err(|_| denied())?;
        let (id, p) = decoded.split_once(':').ok_or_else(denied)?;
        if t.client_id.as_deref().is_some_and(|v| v != id) {
            return Err(denied());
        }
        (id.to_owned(), Some(p.to_owned()), "client_secret_basic")
    } else {
        (
            t.client_id.clone().ok_or_else(denied)?,
            t.client_secret.clone(),
            if t.client_secret.is_some() {
                "client_secret_post"
            } else {
                "none"
            },
        )
    };
    // The code or refresh secret is already bound to the validated public CIMD.
    if id.starts_with("https://") && method == "none" {
        return Ok(id);
    }
    let (raw, digest): (String, Option<String>) =
        sqlx::query_as("SELECT metadata,secret_hash FROM mcp_clients WHERE id=?")
            .bind(&id)
            .fetch_optional(&store.pool)
            .await?
            .ok_or_else(denied)?;
    let c: Client = serde_json::from_str(&raw).map_err(|_| denied())?;
    if c.token_endpoint_auth_method.as_deref() != Some(method)
        || digest != password.map(|p| hash(p.as_bytes()))
    {
        return Err(denied());
    }
    Ok(id)
}
