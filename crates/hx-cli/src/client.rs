use crate::{Error, Result, usage};
use reqwest::Client;
use serde_json::{Value, json};
use std::{env, fs, io::Write, path::PathBuf};
use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader};
use url::Url;

pub struct Home {
    client: Client,
    url: String,
    token: String,
}
fn path() -> Result<PathBuf> {
    if let Some(path) = env::var_os("HX_CONFIG") {
        return Ok(path.into());
    }
    let home = env::var_os("HOME").ok_or_else(|| usage("Set HX_CONFIG or HOME."))?;
    Ok(PathBuf::from(home).join(".config/hx/login.json"))
}
fn server(value: &str) -> Result<String> {
    let mut url = Url::parse(value).map_err(|_| usage("Supply an HTTP or HTTPS server URL."))?;
    if !matches!(url.scheme(), "http" | "https")
        || url.host().is_none()
        || !url.username().is_empty()
        || url.password().is_some()
    {
        return Err(usage(
            "Supply an HTTP or HTTPS server URL without credentials.",
        ));
    }
    url.set_query(None);
    url.set_fragment(None);
    Ok(url
        .as_str()
        .trim_end_matches('/')
        .trim_end_matches("/mcp")
        .to_owned())
}
fn client() -> Result<Client> {
    Ok(Client::builder()
        .redirect(reqwest::redirect::Policy::none())
        .build()?)
}
async fn response(r: reqwest::Response) -> Result<Value> {
    let code = r.status();
    if !code.is_success() {
        let message = r.text().await?;
        return Err(Error(
            match code.as_u16() {
                401 | 403 => 3,
                404 => 4,
                400 | 422 => 2,
                _ => 1,
            },
            format!("Server returned {code}. {message}"),
        ));
    }
    let bytes = r.bytes().await?;
    if bytes.is_empty() {
        return Ok(Value::Null);
    }
    serde_json::from_slice(&bytes).map_err(|e| Error(1, format!("Invalid server response. {e}")))
}
pub async fn connect(link: &str) -> Result<Value> {
    let invalid = || usage("Use hx connect 'hyperthymesia://agent?server=…&code=…'.");
    let url = Url::parse(link).map_err(|_| invalid())?;
    if url.scheme() != "hyperthymesia" || url.host_str() != Some("agent") {
        return Err(invalid());
    }
    let field = |name| {
        url.query_pairs()
            .find(|(k, _)| k == name)
            .map(|(_, v)| v.into_owned())
            .ok_or_else(invalid)
    };
    let address = server(&field("server")?)?;
    let path = path()?;
    let parent = path
        .parent()
        .filter(|p| !p.as_os_str().is_empty())
        .unwrap_or(std::path::Path::new("."));
    fs::create_dir_all(parent)?;
    let mut file = tempfile::NamedTempFile::new_in(parent)?;
    let auth = response(
        client()?
            .post(format!("{address}/v1/agent/connect"))
            .json(&json!({"code":field("code")?}))
            .send()
            .await?,
    )
    .await?;
    let token = auth["token"]
        .as_str()
        .ok_or_else(|| Error(1, "No login returned.".into()))?;
    writeln!(file, "{}", json!({"server":address,"token":token}))?;
    file.as_file().sync_all()?;
    file.persist(path).map_err(|e| e.error)?;
    Ok(json!({"connected":address}))
}
impl Home {
    pub fn load() -> Result<Self> {
        let token = env::var("HX_TOKEN").ok();
        let url = env::var("HX_URL").ok();
        let missing = || Error(3, "Use hx connect or set HX_TOKEN and HX_URL.".into());
        let (address, token) = match token {
            Some(t) => (
                server(&url.unwrap_or_else(|| "http://127.0.0.1:7377".into()))?,
                t,
            ),
            None => {
                let file = fs::File::open(path()?).map_err(|_| missing())?;
                #[cfg(unix)]
                {
                    use std::os::unix::fs::PermissionsExt;
                    if file.metadata()?.permissions().mode() & 0o077 != 0 {
                        return Err(Error(
                            3,
                            "Make the hx login file private (chmod 600).".into(),
                        ));
                    }
                }
                let config: Value = serde_json::from_reader(file).map_err(|_| missing())?;
                let saved = server(config["server"].as_str().ok_or_else(missing)?)?;
                if let Some(override_url) = url
                    && server(&override_url)? != saved
                {
                    return Err(Error(
                        3,
                        "HX_URL differs from the saved home. Set HX_TOKEN for that home.".into(),
                    ));
                }
                (
                    saved,
                    config["token"].as_str().ok_or_else(missing)?.to_owned(),
                )
            }
        };
        Ok(Self {
            client: client()?,
            url: format!("{address}/mcp"),
            token: token.trim().into(),
        })
    }
    pub async fn rpc(&self, request: &Value, version: &str) -> Result<Value> {
        let mut post = self
            .client
            .post(&self.url)
            .bearer_auth(&self.token)
            .header("accept", "application/json, text/event-stream")
            .header("MCP-Protocol-Version", version);
        if let Some(method) = request["method"].as_str() {
            post = post.header("MCP-Method", method);
        }
        if let Some(name) = request["params"]["name"].as_str() {
            post = post.header("MCP-Name", name);
        }
        response(post.json(request).send().await?).await
    }
    pub async fn tool(&self, name: &str, args: &Value) -> Result<Value> {
        let request = json!({"jsonrpc":"2.0","id":1,"method":"tools/call","params":{"name":name,"arguments":args}});
        let mut reply = self.rpc(&request, "2025-11-25").await?;
        let result = reply["result"]["structuredContent"].take();
        if result.is_null() {
            return Err(Error(1, format!("MCP call failed. {}", reply["error"])));
        }
        Ok(result)
    }
    pub async fn bridge(&self) -> Result<()> {
        let mut lines = BufReader::new(tokio::io::stdin()).lines();
        let mut stdout = tokio::io::stdout();
        let mut version = "2025-11-25".to_string();
        while let Some(line) = lines.next_line().await? {
            let reply = match serde_json::from_str::<Value>(&line) {
                Ok(request) => {
                    let reply = self.rpc(&request, &version).await;
                    if request.get("id").is_none() {
                        continue;
                    }
                    match reply {
                        Ok(r) => {
                            if request["method"] == "initialize"
                                && let Some(v) = r["result"]["protocolVersion"].as_str()
                            {
                                version = v.to_string();
                            }
                            r
                        }
                        Err(e) => {
                            json!({"jsonrpc":"2.0","id":request["id"],"error":{"code":-32000,"message":e.1}})
                        }
                    }
                }
                Err(_) => {
                    json!({"jsonrpc":"2.0","id":null,"error":{"code":-32700,"message":"Parse error"}})
                }
            };
            stdout.write_all(format!("{reply}\n").as_bytes()).await?;
            stdout.flush().await?;
        }
        Ok(())
    }
}
