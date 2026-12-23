//! `/mcp`: the one address an agent connects to.
//!
//! A login is the only gate. Behind it an agent can read and do everything. The tools
//! are written for the agent that calls them. docs/maintainers/agent-access-research.md
//! says why they look this way.
//!
//! To add a tool: give its module a `tool` and a `run`, then name both in [`Door`].
mod apps;
mod blocks;
mod screen_time;

use crate::control;
use anyhow::Context;
use axum::{
    Json, Router,
    extract::{Request, State},
    http::StatusCode,
    response::{IntoResponse, Response},
    routing::post,
};
use chrono_tz::Tz;
use hx_store::Store;
use rmcp::{
    ErrorData, RoleServer, ServerHandler,
    model::{
        CacheScope, CallToolRequestParams, CallToolResponse, CallToolResult, Implementation,
        ListToolsResult, PaginatedRequestParams, ServerCapabilities, ServerConfig, Tool,
        ToolAnnotations,
    },
    service::RequestContext,
    transport::streamable_http_server::{
        StreamableHttpServerConfig, StreamableHttpService, session::never::NeverSessionManager,
    },
};
use schemars::{JsonSchema, Schema, generate::SchemaSettings, transform::transform_subschemas};
use serde::{Serialize, de::DeserializeOwned};
use serde_json::{Map, Value, json};
use std::sync::Arc;

pub fn router() -> Router<Store> {
    Router::new().route("/mcp", post(open))
}

fn refuse(status: StatusCode, message: &str) -> Response {
    (status, Json(json!({"error":message}))).into_response()
}

/// Bearer only: a browser's sign-in cookie must not let a web page act on a phone.
async fn open(State(store): State<Store>, request: Request) -> Response {
    let secret = request
        .headers()
        .get("authorization")
        .and_then(|v| v.to_str().ok())
        .and_then(|v| v.strip_prefix("Bearer "));
    let Some(secret) = secret else {
        return refuse(
            StatusCode::UNAUTHORIZED,
            "send this agent's login as a bearer token",
        );
    };
    let door = async {
        let (Some(token), Some(name)) = (
            store.authenticate(secret).await?,
            store.token_name(secret).await?,
        ) else {
            return Ok(None);
        };
        let phones = phones(&store).await?;
        anyhow::Ok(Some((
            token,
            Door {
                store,
                name,
                phones,
            },
        )))
    };
    let door = match door.await {
        Ok(Some((token, door))) if token.has("agent") => door,
        Ok(Some(_)) => {
            return refuse(
                StatusCode::FORBIDDEN,
                "this login is not an agent's: make one with `hx-server token create --name NAME --scopes agent`",
            );
        }
        Ok(None) => return refuse(StatusCode::UNAUTHORIZED, "this login is unknown or revoked"),
        Err(e) => {
            tracing::error!("agent login failed: {e:#}");
            return refuse(StatusCode::INTERNAL_SERVER_ERROR, "internal server error");
        }
    };
    let config = StreamableHttpServerConfig::default()
        .with_legacy_session_mode(false)
        .with_json_response(true)
        // A web page cannot know the bearer token, so the host and origin prove nothing more.
        .disable_allowed_hosts();
    StreamableHttpService::new(
        move || Ok(door.clone()),
        Arc::new(NeverSessionManager::default()),
        config,
    )
    .handle(request)
    .await
    .into_response()
}

#[derive(Clone)]
struct Phone {
    device: String,
    /// What the owner calls it, and what agents pass as `device`.
    name: String,
    zone: Tz,
    /// Whether it has ever sent Screen Time.
    sends_screen_time: bool,
}

/// The paired phones, by name.
async fn phones(store: &Store) -> anyhow::Result<Vec<Phone>> {
    let rows: Vec<(String, String)> = sqlx::query_as(
        "SELECT DISTINCT substr(p.value,5), coalesce(n.name,t.name)
         FROM device_tokens t, json_each(t.prefixes) p, json_each(t.scopes) s
         LEFT JOIN device_names n ON n.device=substr(p.value,5)
         WHERE t.revoked=0 AND s.value='ingest' AND p.value GLOB 'ios:?*'
         ORDER BY 2,1",
    )
    .fetch_all(&store.pool)
    .await?;
    let mut phones: Vec<Phone> = vec![];
    for (device, name) in rows {
        // A phone paired twice keeps its ID and has two logins.
        if phones.iter().any(|p| p.device == device) {
            continue;
        }
        let zone = match control::load(store, &device).await? {
            Some(c) => c.time_zone,
            None => iana_time_zone::get_timezone().context("this computer's time zone")?,
        };
        let sends_screen_time = sqlx::query_scalar(
            "SELECT EXISTS(SELECT 1 FROM events WHERE connector_instance=$1 AND source_key GLOB 'screen_time.*')",
        )
        .bind(format!("ios:{device}"))
        .fetch_one(&store.pool)
        .await?;
        phones.push(Phone {
            sends_screen_time,
            zone: zone.parse().unwrap_or(Tz::UTC),
            name,
            device,
        });
    }
    let names: Vec<String> = phones.iter().map(|p| p.name.clone()).collect();
    for phone in &mut phones {
        if names.iter().filter(|n| **n == phone.name).count() > 1 {
            phone.name = format!(
                "{} ({})",
                phone.name,
                phone.device.get(..4).unwrap_or(&phone.device)
            );
        }
    }
    Ok(phones)
}

/// The same paired names on the owner's day page and in the write-up.
pub(crate) async fn phone_names(
    store: &Store,
) -> anyhow::Result<std::collections::BTreeMap<String, String>> {
    Ok(phones(store)
        .await?
        .into_iter()
        .map(|p| (p.device, p.name))
        .collect())
}

pub(crate) use screen_time::describe_hour;

/// An answer the agent can act on: what was wrong and what would be right.
#[derive(Debug)]
struct Fail(Map<String, Value>);
impl Fail {
    fn new(code: &str, message: impl Into<String>) -> Self {
        Self(Map::from_iter([
            ("code".into(), code.into()),
            ("message".into(), message.into().into()),
        ]))
    }
    fn with(mut self, key: &str, value: impl Serialize) -> Self {
        self.0.insert(key.into(), json!(value));
        self
    }
}
impl From<anyhow::Error> for Fail {
    fn from(e: anyhow::Error) -> Self {
        tracing::error!("agent tool failed: {e:#}");
        Self::new(
            "server_error",
            "Hyperthymesia could not answer. Try once more, then tell the user its server has a problem.",
        )
    }
}

#[derive(Clone)]
struct Door {
    store: Store,
    /// The login's name, such as "Claude Code". The phone shows it.
    name: String,
    phones: Vec<Phone>,
}

impl Door {
    fn phone(&self, name: Option<&str>) -> Result<&Phone, Fail> {
        let names: Vec<&str> = self.phones.iter().map(|p| p.name.as_str()).collect();
        match (name, self.phones.as_slice()) {
            (_, []) => Err(Fail::new(
                "no_phone",
                "No iPhone is connected to Hyperthymesia yet.",
            )),
            (None, [only]) => Ok(only),
            (None, _) => Err(Fail::new(
                "which_device",
                "There is more than one phone. Set device to one of valid_devices, or ask the user which one.",
            )
            .with("valid_devices", names)),
            (Some(name), phones) => phones.iter().find(|p| p.name == name).ok_or_else(|| {
                Fail::new("unknown_device", format!("No phone is called {name:?}."))
                    .with("valid_devices", names)
            }),
        }
    }
    fn tools(&self) -> Vec<Tool> {
        let mut tools = vec![screen_time::tool(&self.phones)];
        tools.extend(blocks::tools(&self.phones));
        tools
    }
    async fn call(&self, name: &str, input: Value) -> Result<Value, Fail> {
        match name {
            "get_screen_time" => {
                let input: screen_time::Input = parse(input)?;
                let phone = match (&input.device, screen_time::only_phone(&self.phones)) {
                    (None, Some(only)) => only,
                    (name, _) => self.phone(name.as_deref())?,
                };
                done(screen_time::run(&self.store, phone, input).await?)
            }
            "block_apps" => done(blocks::block(self, parse(input)?).await?),
            "unblock_apps" => done(blocks::unblock(self, parse(input)?).await?),
            _ => done(blocks::status(self, parse(input)?).await?),
        }
    }
}

fn parse<T: DeserializeOwned>(input: Value) -> Result<T, Fail> {
    serde_path_to_error::deserialize(input).map_err(|e| {
        let path = e.path().to_string();
        let why = e.inner();
        Fail::new(
            "bad_input",
            if path == "." {
                format!("{why}.")
            } else {
                format!("{path}: {why}.")
            },
        )
    })
}

fn done(output: impl Serialize) -> Result<Value, Fail> {
    Ok(serde_json::to_value(output).context("write a tool answer")?)
}

fn device_input(phones: &[Phone], description: &str) -> Value {
    let names: Vec<&str> = phones.iter().map(|p| p.name.as_str()).collect();
    let mut input = json!({"type":"string","description":description});
    // An empty list of choices is not a valid schema.
    if !names.is_empty() {
        input["enum"] = json!(names);
    }
    input
}

fn input_schema(properties: Value, required: &[&str]) -> Arc<Map<String, Value>> {
    let Value::Object(schema) = json!({
        "type":"object",
        "properties":properties,
        "required":required,
        "additionalProperties":false,
    }) else {
        unreachable!("an object")
    };
    Arc::new(schema)
}

/// With one phone there is nothing to choose.
fn device_required(phones: &[Phone]) -> &'static [&'static str] {
    if phones.len() > 1 { &["device"] } else { &[] }
}

/// Some clients drop a whole tool over `null` types or `const`, so neither is used.
/// Optional fields are simply absent.
fn plain(schema: &mut Schema) {
    if let Some(schema) = schema.as_object_mut() {
        if let Some(Value::Array(types)) = schema.get_mut("type") {
            types.retain(|t| t != "null");
            if let [only] = types.as_slice() {
                let only = only.clone();
                schema.insert("type".into(), only);
            }
        }
        if let Some(Value::Array(any)) = schema.get_mut("anyOf") {
            any.retain(|s| s != &json!({"type":"null"}));
            if let [Value::Object(only)] = any.as_slice() {
                let only = only.clone();
                schema.remove("anyOf");
                for (key, value) in only {
                    schema.entry(key).or_insert(value);
                }
            }
        }
        schema.remove("format");
    }
    transform_subschemas(&mut plain, schema);
}

fn output_schema<T: JsonSchema>() -> Arc<Map<String, Value>> {
    let schema = SchemaSettings::draft2020_12()
        .for_serialize()
        .with(|s| {
            s.inline_subschemas = true;
            s.meta_schema = None;
        })
        .with_transform(plain)
        .into_generator()
        .into_root_schema_for::<T>();
    let mut schema = schema.as_object().cloned().unwrap_or_default();
    schema.remove("title");
    Arc::new(schema)
}

fn hints(title: &str, read_only: bool) -> ToolAnnotations {
    // Nothing is lost by a block, and asking twice changes nothing.
    ToolAnnotations::from_raw(
        Some(title.into()),
        Some(read_only),
        Some(false),
        Some(true),
        Some(false),
    )
}

impl ServerHandler for Door {
    fn get_info(&self) -> ServerConfig {
        // Codex reads the first 512 characters on their own, so what matters most is first.
        let mut text = String::from(
            "Hyperthymesia connects you to the user's iPhone. get_screen_time answers questions about time in apps, categories and websites, pickups and notifications. Coverage includes all reports from the selected phone. If coverage.data is none, answer unknown directly. A different device’s records cannot fill that gap. block_apps hides apps on the phone and unblock_apps brings them back. Say it worked only when status is confirmed.",
        );
        let names: Vec<&str> = self.phones.iter().map(|p| p.name.as_str()).collect();
        text += &match names.as_slice() {
            [] => " No phone is connected yet.".to_string(),
            [only] => format!(" The phone is {only}."),
            names => format!(" Phones: {}.", names.join(", ")),
        };
        ServerConfig::new(ServerCapabilities::builder().enable_tools().build())
            .with_server_info(
                Implementation::new("hyperthymesia", env!("CARGO_PKG_VERSION"))
                    .with_title("Hyperthymesia"),
            )
            .with_instructions(text)
    }

    async fn list_tools(
        &self,
        _: Option<PaginatedRequestParams>,
        _: RequestContext<RoleServer>,
    ) -> Result<ListToolsResult, ErrorData> {
        // The list names this user's phones, so no shared cache may keep it.
        Ok(ListToolsResult::with_all_items(self.tools())
            .with_ttl_ms(0)
            .with_cache_scope(CacheScope::Private))
    }

    fn get_tool(&self, name: &str) -> Option<Tool> {
        self.tools().into_iter().find(|t| t.name == name)
    }

    async fn call_tool(
        &self,
        request: CallToolRequestParams,
        _: RequestContext<RoleServer>,
    ) -> Result<CallToolResponse, ErrorData> {
        if self.get_tool(&request.name).is_none() {
            let names: Vec<_> = self.tools().into_iter().map(|t| t.name).collect();
            return Err(ErrorData::invalid_params(
                format!(
                    "There is no tool called {}. The tools are {}.",
                    request.name,
                    names.join(", ")
                ),
                None,
            ));
        }
        let input = Value::Object(request.arguments.unwrap_or_default());
        Ok(CallToolResponse::Complete(
            match self.call(&request.name, input).await {
                Ok(answer) => CallToolResult::structured(answer),
                Err(Fail(error)) => CallToolResult::structured_error(json!({"error":error})),
            },
        ))
    }
}
