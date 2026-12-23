//! `block_apps`, `unblock_apps` and `get_action`.
//!
//! An answer says confirmed only when the phone itself reported the result.
use super::{
    Door, Fail, Phone, apps, device_input, device_required, hints, input_schema, output_schema,
    screen_time,
};
use crate::{
    control::{self, App, Asked, Change, Control, Kind, MAX_BLOCKED},
    push::{self, Sent},
};
use rmcp::model::Tool;
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};
use serde_json::json;
use std::{collections::BTreeSet, time::Duration};

/// How long a tool waits for the phone. Codex gives up on a tool after 60 seconds.
const PATIENCE: Duration = Duration::from_secs(30);

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Block {
    device: Option<String>,
    apps: Vec<String>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Unblock {
    device: Option<String>,
    apps: Option<Vec<String>>,
    #[serde(default)]
    all: bool,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Ask {
    device: Option<String>,
    change_id: Option<i64>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
enum Status {
    Confirmed,
    WaitingForPhone,
    Failed,
    Replaced,
}

#[derive(Debug, Serialize, JsonSchema)]
pub struct Output {
    /// confirmed: the phone reported it is done. waiting_for_phone: not done yet.
    /// failed: the phone could not do it. replaced: a later change undid this one.
    status: Status,
    /// What happened and what to do next.
    message: String,
    /// Pass to get_action to follow this change.
    #[serde(skip_serializing_if = "Option::is_none")]
    change_id: Option<i64>,
    device: String,
    /// The apps this change is about.
    #[serde(skip_serializing_if = "Vec::is_empty")]
    apps: Vec<App>,
    /// Every app blocked on the phone, as it last reported.
    blocked_now: Vec<App>,
    /// The phone's local time when it last reported its blocks.
    phone_last_reported: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    note: Option<String>,
}

pub fn tools(phones: &[Phone]) -> Vec<Tool> {
    vec![
        Tool::new(
            "block_apps",
            "Hide apps on the user's iPhone. A blocked app disappears from the phone, with its data kept, until unblock_apps brings it back. There is no timer. The phone needs no tap and shows a notification naming you.\n\nWaits up to 30 seconds for the phone. Only status confirmed means the phone applied the block. It cannot verify installation. For any other status, tell the user it has not happened yet. Repeating a request is safe. To block a kind of app, such as social apps, choose the apps yourself and list them.",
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
            "Check whether the phone has done a block or unblock yet, or see which apps are blocked now. Answers at once.\n\nGive change_id to follow one change. Give device alone for what is blocked on that phone.",
            input_schema(
                json!({
                    "device":device_input(phones, "The phone's name."),
                    "change_id":{"type":"integer","description":"From block_apps or unblock_apps."}
                }),
                &[],
            ),
        )
        .with_title("Check blocked apps")
        .with_raw_output_schema(output_schema::<Output>())
        .with_annotations(hints("Check blocked apps", true)),
    ]
}

/// Where one change stands, going by what the phone reported rather than what was sent.
async fn judge(
    door: &Door,
    phone: &Phone,
    c: &Control,
    kind: Kind,
    apps: &[App],
    id: i64,
) -> Result<Status, Fail> {
    // Once a contrary request replaces this one, a subsequent change back
    // cannot retroactively confirm it.
    if id > 0
        && c.version > id
        && control::changes_after(&door.store, &phone.device, id)
            .await?
            .iter()
            .any(|later| {
                later.kind != kind && later.apps.iter().any(|a| apps.iter().any(|b| a.id == b.id))
            })
    {
        return Ok(Status::Replaced);
    }
    let on = kind == Kind::Block;
    Ok(
        if apps
            .iter()
            .any(|a| c.wanted.iter().any(|w| w.id == a.id) != on)
        {
            Status::Replaced
        } else if c.applied_version < id {
            Status::WaitingForPhone
        } else if c.problem.is_none() && apps.iter().all(|a| c.reported.contains(&a.id) == on) {
            Status::Confirmed
        } else {
            Status::Failed
        },
    )
}

fn names(apps: &[App]) -> String {
    match apps {
        [] => "Nothing".into(),
        [one] => one.name.clone(),
        [first @ .., last] => format!(
            "{} and {}",
            first
                .iter()
                .map(|a| a.name.as_str())
                .collect::<Vec<_>>()
                .join(", "),
            last.name
        ),
    }
}

const SCREEN_TIME_OFF: &str = "Hyperthymesia has no Screen Time access on the phone, so it cannot block anything. Ask the user to turn it on in Settings, Screen Time, Apps with Screen Time Access.";

fn not_ready(phone: &Phone) -> Fail {
    Fail::new(
        "phone_not_ready",
        format!(
            "Hyperthymesia on {0} cannot block apps yet, and nothing was changed. Ask the user to install the newest version on {0} and open it once.",
            phone.name
        ),
    )
}

fn output(
    phone: &Phone,
    c: &Control,
    status: Status,
    message: String,
    id: i64,
    apps: Vec<App>,
) -> Output {
    let named = |id: &String| App {
        id: id.clone(),
        name: c
            .wanted
            .iter()
            .chain(&apps)
            .find(|a| &a.id == id)
            .map_or_else(|| id.clone(), |a| a.name.clone()),
    };
    Output {
        status,
        message,
        change_id: (id > 0).then_some(id),
        device: phone.name.clone(),
        blocked_now: c.reported.iter().map(named).collect(),
        apps,
        phone_last_reported: c
            .reported_at
            .with_timezone(&phone.zone)
            .to_rfc3339_opts(chrono::SecondsFormat::Secs, false),
        note: None,
    }
}

fn say(phone: &Phone, c: &Control, status: Status, kind: Kind, apps: &[App]) -> String {
    let (names, phone) = (names(apps), &phone.name);
    match (status, kind) {
        (Status::Confirmed, Kind::Block) => format!("{phone} confirmed: {names} blocked."),
        (Status::Confirmed, Kind::Unblock) => format!("{phone} confirmed: {names} unblocked."),
        (Status::WaitingForPhone, _) => format!(
            "Not done yet: {phone} has not confirmed it. The phone does it when it is next online, and nothing needs asking again. Tell the user it is not confirmed, and check later with get_action."
        ),
        (Status::Replaced, _) => format!(
            "A later change undid this one, so it no longer applies. blocked_now shows what is blocked on {phone}."
        ),
        (Status::Failed, _) if c.problem.is_some() => SCREEN_TIME_OFF.into(),
        (Status::Failed, _) => format!(
            "{phone} answered, but its blocks do not match. blocked_now shows what is blocked."
        ),
    }
}

async fn change(door: &Door, phone: &Phone, kind: Kind, apps: Vec<App>) -> Result<Output, Fail> {
    let store = &door.store;
    let (id, tell_phone) = match control::ask(store, &phone.device, kind, &apps, &door.name).await?
    {
        Asked::Change { id, tell_phone } => (id, tell_phone),
        Asked::NotReady => return Err(not_ready(phone)),
        Asked::TooMany(n) => {
            return Err(Fail::new(
                "too_many_apps",
                format!(
                    "Apple blocks at most {MAX_BLOCKED} apps at once, and this would make {n}. Nothing was changed. Block fewer, or unblock some first."
                ),
            ));
        }
    };
    let load = async || -> Result<Control, Fail> {
        control::load(store, &phone.device)
            .await?
            .ok_or_else(|| not_ready(phone))
    };
    let mut unheard = false;
    if tell_phone {
        let sent = match load().await?.push {
            Some(to) => {
                let sent = push::wake(&to, id).await;
                if sent == Sent::Gone {
                    control::forget_push(store, &phone.device, &to.token).await?;
                }
                sent
            }
            None => Sent::Gone,
        };
        if sent == Sent::Yes {
            control::wait(store, &phone.device, id, PATIENCE).await?;
        } else {
            unheard = true;
        }
    }
    let c = load().await?;
    let status = judge(door, phone, &c, kind, &apps, id).await?;
    let message = if unheard && status == Status::WaitingForPhone {
        format!(
            "Not done yet: Hyperthymesia could not notify {0}. The change is saved and happens when Hyperthymesia next runs on {0}. Tell the user that opening it there does it at once.",
            phone.name
        )
    } else {
        say(phone, &c, status, kind, &apps)
    };
    Ok(output(phone, &c, status, message, id, apps))
}

/// The apps an agent named, with the names the phone will show.
async fn find(
    door: &Door,
    phone: &Phone,
    also: &[App],
    asked: &[String],
) -> Result<(Vec<App>, BTreeSet<String>), Fail> {
    let (used, mut phone_names) = screen_time::known_apps(&door.store, &phone.device).await?;
    // A name works on a phone that has not used the app, once any phone has.
    let mut seen = apps::named(&door.store).await?;
    seen.extend(used.iter().cloned());
    seen.extend(also.iter().map(|a| a.id.clone()));
    phone_names.extend(also.iter().map(|a| (a.id.clone(), a.name.clone())));
    let (ids, names) = apps::resolve(&door.store, &seen, &phone_names, asked).await?;
    let apps = ids
        .into_iter()
        .map(|id| App {
            name: names.get(&id).unwrap_or(&id).clone(),
            id,
        })
        .collect();
    Ok((apps, used))
}

pub async fn block(door: &Door, input: Block) -> Result<Output, Fail> {
    let phone = door.phone(input.device.as_deref())?;
    let (apps, used) = find(door, phone, &[], &input.apps).await?;
    if apps.is_empty() {
        return Err(Fail::new("no_apps", "Name at least one app to block."));
    }
    // Managed Settings accepts a bundle ID even if the app is absent.
    let unseen: Vec<&str> = apps
        .iter()
        .filter(|a| !used.contains(&a.id))
        .map(|a| a.id.as_str())
        .collect();
    let note = (!unseen.is_empty()).then(|| format!(
        "This phone has never reported {}. Confirmation verifies the block setting only. Installation is unknown.",
        unseen.join(", ")
    ));
    let mut out = change(door, phone, Kind::Block, apps).await?;
    out.note = note;
    Ok(out)
}

pub async fn unblock(door: &Door, input: Unblock) -> Result<Output, Fail> {
    let phone = door.phone(input.device.as_deref())?;
    let c = control::load(&door.store, &phone.device)
        .await?
        .ok_or_else(|| not_ready(phone))?;
    let apps: Vec<App> = match (input.apps, input.all) {
        (None, true) => {
            // A failed unblock can leave apps on the phone even when the
            // server already wants an empty list. Retry those settings too.
            let mut all = c.wanted.clone();
            let extra: BTreeSet<_> = c
                .reported
                .iter()
                .filter(|id| !c.wanted.iter().any(|a| a.id == **id))
                .cloned()
                .collect();
            if !extra.is_empty() {
                let names = apps::names(&door.store, &extra).await?;
                all.extend(extra.into_iter().map(|id| App {
                    name: names.get(&id).cloned().unwrap_or_else(|| id.clone()),
                    id,
                }));
            }
            all
        }
        (Some(asked), false) if !asked.is_empty() => find(door, phone, &c.wanted, &asked).await?.0,
        _ => {
            return Err(Fail::new("which_apps", "Give either apps or all: true.")
                .with("blocked_apps", &c.wanted));
        }
    };
    if apps.is_empty() {
        return status(
            door,
            Ask {
                device: input.device,
                change_id: None,
            },
        )
        .await;
    }
    let not_blocked: Vec<&str> = apps
        .iter()
        .filter(|a| !c.reported.contains(&a.id) && !c.wanted.iter().any(|w| w.id == a.id))
        .map(|a| a.name.as_str())
        .collect();
    let note = (!not_blocked.is_empty()).then(|| {
        format!(
            "Not blocked before this request: {}.",
            not_blocked.join(", ")
        )
    });
    let mut out = change(door, phone, Kind::Unblock, apps).await?;
    out.note = note;
    Ok(out)
}

pub async fn status(door: &Door, input: Ask) -> Result<Output, Fail> {
    let Some(id) = input.change_id else {
        let phone = door.phone(input.device.as_deref())?;
        let c = control::load(&door.store, &phone.device)
            .await?
            .ok_or_else(|| not_ready(phone))?;
        let wanted: BTreeSet<&String> = c.wanted.iter().map(|a| &a.id).collect();
        let (status, message) = if c.applied_version < c.version {
            (
                Status::WaitingForPhone,
                format!(
                    "{} has not confirmed the newest change yet. blocked_now is what it last reported; once it is online these will be blocked: {}.",
                    phone.name,
                    if c.wanted.is_empty() {
                        "nothing".into()
                    } else {
                        names(&c.wanted)
                    }
                ),
            )
        } else if c.problem.is_some() {
            (Status::Failed, SCREEN_TIME_OFF.into())
        } else if wanted != c.reported.iter().collect() {
            (
                Status::Failed,
                format!(
                    "{} answered, but its blocks do not match what was asked.",
                    phone.name
                ),
            )
        } else {
            (
                Status::Confirmed,
                format!("{} blocked on {}.", names(&c.wanted), phone.name),
            )
        };
        return Ok(output(phone, &c, status, message, 0, vec![]));
    };
    let unknown = || {
        Fail::new(
            "unknown_change",
            format!("There is no change {id}. Leave change_id out to see what is blocked now."),
        )
    };
    let (device, Change { kind, apps, .. }) = control::change(&door.store, id)
        .await?
        .ok_or_else(unknown)?;
    let phone = door
        .phones
        .iter()
        .find(|p| p.device == device)
        .ok_or_else(unknown)?;
    if let Some(name) = input.device
        && name != phone.name
    {
        return Err(Fail::new("change_device_mismatch", format!(
            "Change {id} belongs to {}, not {name}. Use that device or omit device to follow this change.", phone.name
        )).with("device", &phone.name));
    }
    let c = control::load(&door.store, &device)
        .await?
        .ok_or_else(unknown)?;
    let status = judge(door, phone, &c, kind, &apps, id).await?;
    let message = say(phone, &c, status, kind, &apps);
    Ok(output(phone, &c, status, message, id, apps))
}
