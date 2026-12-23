use super::*;
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Block {
    pub device: Option<String>,
    pub apps: Vec<String>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Unblock {
    pub device: Option<String>,
    pub apps: Option<Vec<String>>,
    #[serde(default)]
    pub all: bool,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Ask {
    pub device: Option<String>,
    pub change_id: Option<i64>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum Status {
    Confirmed,
    WaitingForPhone,
    Failed,
    Replaced,
}

#[derive(Debug, Serialize, JsonSchema)]
pub struct Output {
    /// confirmed: the phone reported it is done. waiting_for_phone: not done yet.
    /// failed: the phone could not do it. replaced: a later change undid this one.
    pub status: Status,
    /// What happened and what to do next.
    pub message: String,
    /// Pass to get_action to follow this change.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub change_id: Option<i64>,
    pub device: String,
    /// The apps this change is about.
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub apps: Vec<App>,
    /// Every app blocked on the phone, as it last reported.
    pub blocked_now: Vec<App>,
    /// The phone's local time when it last reported its blocks.
    pub phone_last_reported: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub note: Option<String>,
    /// Wanted Screen Time rules with the latest phone result for each.
    pub rules: Vec<Value>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub result: Option<Value>,
}

pub fn tools(phones: &[Phone]) -> Vec<Tool> {
    vec![
        Tool::new(
            "block_apps",
            "Hide apps on the user's iPhone. A blocked app disappears from the phone, with its data kept, until unblock_apps brings it back. There is no timer. The phone needs no tap and shows a notification naming you.\n\nWaits up to 30 seconds for the phone. Only status confirmed means the phone applied the block. It cannot verify installation. For any other status, tell the user it has not happened yet. Repeating a request is safe. For categories, domains, schedules or limits use set_screen_time.",
            input_schema(
                json!({
                    "device":device_input(phones, "The phone's name."),
                    "apps":{
                        "type":"array",
                        "minItems":1,
                        "description":"The apps to hide: bundle IDs such as com.burbn.instagram, or names as get_screen_time returns them. Apps already blocked stay blocked.",
                        "items":{"type":"string"},
                    }
                }),
                if phones.len() > 1 { &["device", "apps"] } else { &["apps"] },
            ),
        )
        .with_title("Block apps")
        .with_raw_output_schema(output_schema::<Output>())
        .with_annotations(hints("Block apps", false)),
        Tool::new(
            "unblock_apps",
            "Bring blocked apps back on the user's iPhone. Give apps, or all: true for every blocked app.\n\nWaits up to 30 seconds for the phone. Only status confirmed means the apps are back. Repeating a request is safe.",
            input_schema(
                json!({
                    "device":device_input(phones, "The phone's name."),
                    "apps":{
                        "type":"array",
                        "items":{"type":"string"},
                        "minItems":1,
                        "description":"The apps to bring back, by bundle ID or name."
                    },
                    "all":{"type":"boolean","description":"Bring every blocked app back. Use instead of apps."}
                }),
                device_required(phones),
            ),
        )
        .with_title("Unblock apps")
        .with_raw_output_schema(output_schema::<Output>())
        .with_annotations(hints("Unblock apps", false)),
        Tool::new(
            "get_action",
            "Check any Screen Time or Health change, or see which apps are blocked now. Answers at once.\n\nGive change_id to follow one change. Give device alone for what is blocked on that phone.",
            input_schema(
                json!({
                    "device":device_input(phones, "The phone's name."),
                    "change_id":{"type":"integer","description":"From any phone control or Health write."}
                }),
                &[],
            ),
        )
        .with_title("Check blocked apps")
        .with_raw_output_schema(output_schema::<Output>())
        .with_annotations(hints("Check blocked apps", true)),
    ]
}
