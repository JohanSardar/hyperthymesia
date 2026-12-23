//! Contracts shared by the HTTP service, terminal client and stdio bridge.
use chrono_tz::Tz;
use rmcp::model::{Tool, ToolAnnotations};
use schemars::{JsonSchema, Schema, generate::SchemaSettings, transform::transform_subschemas};
use serde::{Deserialize, Serialize};
use serde_json::{Map, Value, json};
use std::sync::Arc;
pub mod actions;
pub mod blocks;
pub mod controls;
mod reads;
pub mod screen_time;

pub fn tools(phones: &[Phone]) -> Vec<Tool> {
    let mut tools = vec![screen_time::tool(phones)];
    let paired: Vec<_> = phones.iter().filter(|p| p.paired).cloned().collect();
    tools.extend(blocks::tools(&paired));
    tools.extend(controls::tools(&paired));
    tools.extend(reads::tools());
    tools.extend(actions::tools());
    tools
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct App {
    /// Bundle ID.
    pub id: String,
    /// The name people know the app by.
    pub name: String,
}

#[derive(Clone)]
pub struct Phone {
    pub device: String,
    /// What the owner calls it, and what agents pass as `device`.
    pub name: String,
    pub zone: Tz,
    /// Whether it has ever sent Screen Time.
    pub sends_screen_time: bool,
    pub paired: bool,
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

/// The CLI maps the same structured errors that MCP clients see.
pub fn exit_status(answer: &Value) -> u8 {
    match answer["error"]["code"].as_str() {
        Some("not_found" | "unknown_change" | "unknown_device" | "unknown_app") => 4,
        Some("unauthorized" | "forbidden") => 3,
        Some("server_error" | "action_failed") => 1,
        Some(_) => 2,
        None => match answer["status"].as_str() {
            Some("waiting_for_phone" | "pending" | "replaced" | "signing_out" | "locating") => 5,
            Some("failed") => 1,
            _ => 0,
        },
    }
}
pub fn error(code: &str, message: impl Into<String>) -> Map<String, Value> {
    Map::from_iter([
        ("code".into(), code.into()),
        ("message".into(), message.into().into()),
        ("retryable".into(), json!(code == "server_error")),
    ])
}
