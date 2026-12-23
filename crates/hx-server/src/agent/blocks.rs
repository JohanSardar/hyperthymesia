use crate::{
    control::{self, App, Asked, Change, Control, Kind, MAX_BLOCKED},
    push::{self, Sent},
};
pub use hx_agent_api::blocks::{Ask, Block, Unblock};
use hx_agent_api::blocks::{Output, Status};

use super::{Door, Fail, Phone, apps, screen_time};
use std::{collections::BTreeSet, time::Duration};

/// How long a tool waits for the phone. Codex gives up on a tool after 60 seconds.
const PATIENCE: Duration = Duration::from_secs(30);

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
                matches!(later.kind, Kind::Block | Kind::Unblock | Kind::Remove)
                    && (later.kind == Kind::Block) != (kind == Kind::Block)
                    && later.apps.iter().any(|a| apps.iter().any(|b| a.id == b.id))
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
        rules: c.rules.iter().map(|r| json!(r)).collect(),
        result: None,
        note: None,
    }
}

fn say(phone: &Phone, c: &Control, status: Status, kind: Kind, apps: &[App]) -> String {
    let (names, phone) = (names(apps), &phone.name);
    match (status, kind) {
        (Status::Confirmed, Kind::Block) => format!("{phone} confirmed: {names} blocked."),
        (Status::Confirmed, Kind::Unblock) => format!("{phone} confirmed: {names} unblocked."),
        (Status::Confirmed, _) => format!("{phone} confirmed the change."),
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
        let (status, message) = if c.applied_version < c.version
            || c.rules.iter().any(|rule| rule.result.is_none())
        {
            (
                Status::WaitingForPhone,
                format!(
                    "{} has not confirmed every setting. See blocked_now and the individual rule results for its last report.",
                    phone.name
                ),
            )
        } else if c.problem.is_some() {
            (Status::Failed, SCREEN_TIME_OFF.into())
        } else if c
            .rules
            .iter()
            .any(|rule| rule.result.as_ref().is_some_and(|r| r["ok"] != true))
        {
            (
                Status::Failed,
                "Some Screen Time settings were not applied. See the phone result on each rule."
                    .into(),
            )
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
                if c.rules.is_empty() {
                    format!("{} blocked on {}.", names(&c.wanted), phone.name)
                } else {
                    format!(
                        "{} confirmed {} Screen Time rules. See each result for current activity and blocked_now for hidden apps.",
                        phone.name,
                        c.rules.len()
                    )
                },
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
    let (
        device,
        Change {
            kind,
            apps,
            result,
            retired_by,
            ..
        },
    ) = control::change(&door.store, id)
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
    if matches!(kind, Kind::Rule | Kind::Health | Kind::Remove) {
        let result = result.map(|r| r.0);
        let (status, message) = if retired_by.is_some() {
            (Status::Replaced, "This rule was removed.")
        } else if let Some(r) = &result {
            let status = if r["ok"] == true {
                Status::Confirmed
            } else {
                Status::Failed
            };
            (
                status,
                r["message"].as_str().unwrap_or("See the phone result."),
            )
        } else {
            (
                Status::WaitingForPhone,
                "Saved. The phone has not confirmed this change yet.",
            )
        };
        let mut out = output(phone, &c, status, message.into(), id, apps);
        if retired_by.is_none() {
            out.result = result;
        }
        return Ok(out);
    }
    let status = judge(door, phone, &c, kind, &apps, id).await?;
    let message = say(phone, &c, status, kind, &apps);
    Ok(output(phone, &c, status, message, id, apps))
}

use hx_agent_api::controls::{Edit, Schedule, Write};
use serde_json::{Value, json};

fn validate(s: &Schedule, phone: &Phone) -> Result<(), Fail> {
    use chrono::{NaiveDateTime, NaiveTime};
    let duration = if let (Ok(start), Ok(end)) = (
        NaiveTime::parse_from_str(&s.start, "%H:%M"),
        NaiveTime::parse_from_str(&s.end, "%H:%M"),
    ) {
        let minutes = (end - start).num_minutes();
        if minutes <= 0 {
            minutes + 1440
        } else {
            minutes
        }
    } else {
        let parse = |text: &str| {
            NaiveDateTime::parse_from_str(text, "%Y-%m-%dT%H:%M")
                .ok()
                .and_then(|t| t.and_local_timezone(phone.zone).earliest())
                .ok_or_else(|| {
                    Fail::new(
                        "invalid_schedule",
                        "Use phone local times HH:mm or yyyy-MM-ddTHH:mm for start and end.",
                    )
                })
        };
        (parse(&s.end)? - parse(&s.start)?).num_minutes()
    };
    if duration < 15 {
        return Err(Fail::new(
            "short_schedule",
            "Apple requires a Device Activity schedule of at least 15 minutes.",
        ));
    }
    Ok(())
}

pub async fn edit(door: &Door, input: Edit) -> Result<Output, Fail> {
    let phone = door.phone(input.device.as_deref())?;
    if let Some(schedule) = &input.schedule {
        validate(schedule, phone)?
    }
    let (kind, payload) = match (input.settings, input.remove, input.clear) {
        (Some(settings), None, false) if !settings.is_empty() => (
            Kind::Rule,
            json!({"settings":settings,"schedule":input.schedule,"threshold":input.threshold}),
        ),
        (None, remove, clear)
            if clear != remove.is_some()
                && input.schedule.is_none()
                && input.threshold.is_none() =>
        {
            (Kind::Remove, json!({"remove":remove,"clear":clear}))
        }
        _ => {
            return Err(Fail::new(
                "which_control",
                "Give settings to add a rule, remove with a rule ID, or clear: true.",
            ));
        }
    };
    submit(door, phone, kind, payload, None).await
}

pub async fn write(door: &Door, input: Write) -> Result<Output, Fail> {
    let phone = door.phone(input.device.as_deref())?;
    submit(
        door,
        phone,
        Kind::Health,
        Value::Object(input.sample),
        Some(&input.request_id),
    )
    .await
}

async fn submit(
    door: &Door,
    phone: &Phone,
    kind: Kind,
    payload: Value,
    key: Option<&str>,
) -> Result<Output, Fail> {
    use control::Submitted;
    let id = match control::submit(&door.store, &phone.device, &door.name, kind, payload, key)
        .await?
    {
        Submitted::Saved(id) => id,
        Submitted::NotReady => return Err(not_ready(phone)),
        Submitted::TooMany(n) => {
            return Err(Fail::new(
                "too_many_apps",
                format!("Apple permits at most {MAX_BLOCKED} hidden apps. This request names {n}."),
            ));
        }
        Submitted::UnknownRule => {
            return Err(Fail::new(
                "unknown_change",
                "No current rule has that ID. Check get_action for current rules.",
            ));
        }
        Submitted::Conflict => {
            return Err(Fail::new(
                "request_conflict",
                "That request_id already identifies a different Health entry. Use a new ID for a new entry.",
            ));
        }
    };
    let ask = || Ask {
        device: Some(phone.name.clone()),
        change_id: Some(id),
    };
    let answer = status(door, ask()).await?;
    if answer.status != Status::WaitingForPhone {
        return Ok(answer);
    }
    if let Some(to) = control::load(&door.store, &phone.device)
        .await?
        .and_then(|c| c.push)
    {
        match push::wake(&to, id).await {
            Sent::Gone => control::forget_push(&door.store, &phone.device, &to.token).await?,
            Sent::Yes => control::wait(&door.store, &phone.device, id, PATIENCE).await?,
            _ => {}
        }
    }
    status(door, ask()).await
}
