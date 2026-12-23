//! `get_screen_time`: totals worked out from the hours a phone has sent.
//!
//! A day with no record is unknown, never zero. Every answer says which days it
//! rests on, because agents read a missing day as "no use" otherwise.
use super::{Fail, Phone, apps, device_input, device_required, hints, input_schema, output_schema};
use anyhow::{Context, Result};
use chrono::{DateTime, Datelike, Days, NaiveDate, Timelike, Utc};
use chrono_tz::Tz;
use hx_store::Store;
use rmcp::model::Tool;
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};
use serde_json::json;
use std::collections::{BTreeMap, BTreeSet};

/// Claude Code saves an answer over 50,000 characters to a file instead of showing
/// it, and Codex shortens one well before that. Rows past this come with a cursor.
const PAGE_CHARS: usize = 30_000;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Default, Deserialize, Serialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum GroupBy {
    #[default]
    App,
    Category,
    Website,
    Day,
    HourOfDay,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Deserialize, Serialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum SortBy {
    Time,
    Pickups,
    Notifications,
    // Days and hours in clock order.
    Order,
}

#[derive(Debug, Default, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Input {
    pub device: Option<String>,
    #[serde(default, deserialize_with = "date")]
    start_date: Option<NaiveDate>,
    #[serde(default, deserialize_with = "date")]
    end_date: Option<NaiveDate>,
    start_hour: Option<u32>,
    end_hour: Option<u32>,
    apps: Option<Vec<String>>,
    #[serde(default)]
    group_by: GroupBy,
    sort_by: Option<SortBy>,
    limit: Option<usize>,
    cursor: Option<String>,
}

fn date<'de, D: serde::Deserializer<'de>>(input: D) -> Result<Option<NaiveDate>, D::Error> {
    let Some(text) = Option::<String>::deserialize(input)? else {
        return Ok(None);
    };
    text.parse()
        .map(Some)
        .map_err(|_| serde::de::Error::custom(format!("{text:?} is not a date like 2026-12-05")))
}

/// One clock hour as the phone reported it.
struct Hour {
    start: DateTime<Utc>,
    end: DateTime<Utc>,
    observed: DateTime<Utc>,
    total: Use,
    apps: Vec<(String, String, Use)>,
    sites: Vec<(String, Use)>,
    categories: Vec<(String, Use)>,
}

#[derive(Clone, Copy, Debug, Default)]
struct Use {
    seconds: i64,
    pickups: i64,
    notifications: i64,
}
impl std::ops::AddAssign for Use {
    fn add_assign(&mut self, o: Self) {
        self.seconds += o.seconds;
        self.pickups += o.pickups;
        self.notifications += o.notifications;
    }
}

#[derive(Debug, Serialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
enum Rests {
    Complete,
    Partial,
    None,
}

#[derive(Debug, Serialize, JsonSchema)]
struct Missing {
    from: NaiveDate,
    to: NaiveDate,
}

#[derive(Clone, Debug, Serialize, JsonSchema)]
struct PartDay {
    date: NaiveDate,
    /// Local clock times between which there is data.
    recorded_from: String,
    recorded_to: String,
}

#[derive(Debug, Serialize, JsonSchema)]
struct Coverage {
    /// complete: every day asked about has data. partial: some days are missing or cut
    /// short. none: nothing was recorded, so use is unknown.
    data: Rests,
    /// Say this to the user when data is not complete.
    summary: String,
    days_asked: usize,
    days_with_data: usize,
    /// Unknown, not zero.
    #[serde(skip_serializing_if = "Vec::is_empty")]
    days_without_data: Vec<Missing>,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    partly_recorded_days: Vec<PartDay>,
    /// When the phone last sent Screen Time.
    #[serde(skip_serializing_if = "Option::is_none")]
    phone_last_sent: Option<String>,
}

#[derive(Debug, Serialize, JsonSchema)]
struct Showing {
    start_date: NaiveDate,
    end_date: NaiveDate,
    hours: String,
    group_by: GroupBy,
    sort_by: SortBy,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    apps: Vec<String>,
}

#[derive(Debug, Serialize, JsonSchema)]
struct Total {
    /// The same as seconds, ready to say.
    time: String,
    seconds: i64,
    #[serde(skip_serializing_if = "Option::is_none")]
    pickups: Option<i64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    notifications: Option<i64>,
}
impl Total {
    fn new(u: Use, counts: bool) -> Self {
        Self {
            time: spoken(u.seconds),
            seconds: u.seconds,
            pickups: counts.then_some(u.pickups),
            notifications: counts.then_some(u.notifications),
        }
    }
}

/// Only the fields for the chosen group_by are present.
#[derive(Debug, Default, Serialize, JsonSchema)]
struct Row {
    /// Bundle ID.
    #[serde(skip_serializing_if = "Option::is_none")]
    app_id: Option<String>,
    /// The app's name at Apple. Absent when Apple does not list it.
    #[serde(skip_serializing_if = "Option::is_none")]
    name: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    website: Option<String>,
    /// Apple's category.
    #[serde(skip_serializing_if = "Option::is_none")]
    category: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    date: Option<NaiveDate>,
    #[serde(skip_serializing_if = "Option::is_none")]
    weekday: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    hour: Option<String>,
    /// Only part of this day was recorded.
    #[serde(skip_serializing_if = "Option::is_none")]
    partly_recorded: Option<bool>,
    time: String,
    seconds: i64,
    #[serde(skip_serializing_if = "Option::is_none")]
    pickups: Option<i64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    notifications: Option<i64>,
}

#[derive(Debug, Serialize, JsonSchema)]
pub struct Output {
    device: String,
    time_zone: String,
    /// The phone's local time now.
    now: String,
    showing: Showing,
    coverage: Coverage,
    /// Say this too.
    #[serde(skip_serializing_if = "Option::is_none")]
    note: Option<String>,
    /// Everything in the range together. Absent when nothing was recorded.
    #[serde(skip_serializing_if = "Option::is_none")]
    total: Option<Total>,
    /// Time in the total that Apple gives to no app or category, so it is in no row.
    #[serde(skip_serializing_if = "Option::is_none")]
    unassigned: Option<String>,
    rows: Vec<Row>,
    /// How many rows there are in all.
    row_count: usize,
    /// Pass as cursor for the next rows. Absent on the last page.
    #[serde(skip_serializing_if = "Option::is_none")]
    next_cursor: Option<String>,
}

fn spoken(seconds: i64) -> String {
    let (h, m, s) = (seconds / 3600, seconds % 3600 / 60, seconds % 60);
    match (h, m) {
        (0, 0) => format!("{s}s"),
        (0, _) => format!("{m}m {s}s"),
        _ => format!("{h}h {m}m"),
    }
}

/// The phone writes each figure as text, such as `83 s · 3 pickups · 0 notifications · Social`.
fn parse(envelope: &serde_json::Value) -> Result<Hour> {
    let at =
        |v: &serde_json::Value| -> Result<DateTime<Utc>> { Ok(serde_json::from_value(v.clone())?) };
    let time = &envelope["time"];
    let mut hour = Hour {
        start: at(&time["source_start"])?,
        end: at(&time["source_end"])?,
        observed: at(&time["observed_at"])?,
        total: Use::default(),
        apps: vec![],
        sites: vec![],
        categories: vec![],
    };
    let details = envelope["payload"]["details"]
        .as_object()
        .context("Screen Time hour without details")?;
    let count = |text: &str| -> Result<i64> {
        text.split(' ')
            .next()
            .unwrap_or("")
            .parse()
            .with_context(|| format!("unreadable Screen Time figure in {}", hour.start))
    };
    for (key, value) in details {
        let value = value.as_str().context("Screen Time figure is not text")?;
        // A repeated name is saved as "name #2".
        let key = key.rsplit_once(" #").map_or(key.as_str(), |(name, n)| {
            if n.bytes().all(|b| b.is_ascii_digit()) {
                name
            } else {
                key
            }
        });
        let mut parts = value.splitn(4, " · ");
        let mut next = || parts.next().context("short Screen Time figure");
        if let Some(app) = key.strip_prefix("App: ") {
            let id = app
                .strip_suffix(')')
                .and_then(|a| a.rsplit_once(" ("))
                .map_or(app, |(_, id)| id);
            let figure = Use {
                seconds: count(next()?)?,
                pickups: count(next()?)?,
                notifications: count(next()?)?,
            };
            hour.apps.push((id.into(), next()?.into(), figure));
        } else if let Some(site) = key.strip_prefix("Website: ") {
            let seconds = count(next()?)?;
            hour.sites.push((
                site.into(),
                Use {
                    seconds,
                    ..Use::default()
                },
            ));
        } else if let Some(name) = key.strip_prefix("Category: ") {
            let name = name.strip_suffix(" (s)").unwrap_or(name);
            hour.categories.push((
                name.into(),
                Use {
                    seconds: count(value)?,
                    ..Use::default()
                },
            ));
        } else {
            match key {
                "Total (s)" => hour.total.seconds = count(value)?,
                "Pickups" => hour.total.pickups = count(value)?,
                "Notifications" => hour.total.notifications = count(value)?,
                _ => {}
            }
        }
    }
    // Apple times each category itself. Counts belong to its apps.
    for (_, category, figure) in &hour.apps {
        if let Some((_, total)) = hour.categories.iter_mut().find(|(c, _)| c == category) {
            total.pickups += figure.pickups;
            total.notifications += figure.notifications;
        }
    }
    Ok(hour)
}

async fn hours(store: &Store, device: &str) -> Result<Vec<Hour>> {
    let rows: Vec<String> = sqlx::query_scalar(
        "SELECT envelope FROM current_phone_events
         WHERE connector_instance=$1 AND source_key GLOB 'screen_time.*' ORDER BY source_start",
    )
    .bind(format!("ios:{device}"))
    .fetch_all(&store.pool)
    .await?;
    rows.iter()
        .map(|r| parse(&serde_json::from_str(r)?))
        .collect()
}

/// Every app ID this phone has ever reported.
pub async fn known_apps(store: &Store, device: &str) -> Result<BTreeSet<String>> {
    Ok(hours(store, device)
        .await?
        .into_iter()
        .flat_map(|h| h.apps.into_iter().map(|(id, ..)| id))
        .collect())
}

/// A day's recorded stretch, in local minutes from midnight.
#[derive(Clone, Copy)]
struct Span {
    from: u32,
    to: u32,
}
impl Span {
    fn whole(self) -> bool {
        self.from == 0 && self.to == 24 * 60
    }
    fn touches(self, hour: u32) -> bool {
        hour * 60 < self.to && (hour + 1) * 60 > self.from
    }
}

/// What part of each day was recorded. An hour without use leaves no record, so a
/// day counts as whole unless it borders a day with nothing at all.
fn spans(hours: &[Hour], tz: Tz) -> BTreeMap<NaiveDate, Span> {
    let minute = |t: DateTime<Utc>| {
        let local = t.with_timezone(&tz);
        (local.date_naive(), local.hour() * 60 + local.minute())
    };
    let mut days: BTreeMap<NaiveDate, Span> = BTreeMap::new();
    for hour in hours {
        let (day, from) = minute(hour.start);
        // The phone reads the current hour before it is over.
        let (end_day, to) = minute(hour.end.min(hour.observed.max(hour.start)));
        let to = if end_day == day { to } else { 24 * 60 };
        let span = days.entry(day).or_insert(Span { from, to });
        span.from = span.from.min(from);
        span.to = span.to.max(to);
    }
    let known: BTreeSet<NaiveDate> = days.keys().copied().collect();
    for (day, span) in &mut days {
        if day.pred_opt().is_some_and(|d| known.contains(&d)) {
            span.from = 0;
        }
        if day.succ_opt().is_some_and(|d| known.contains(&d)) {
            span.to = 24 * 60;
        }
    }
    days
}

fn clock(minutes: u32) -> String {
    format!("{:02}:{:02}", minutes / 60, minutes % 60)
}

fn list_days(missing: &[Missing]) -> String {
    missing
        .iter()
        .map(|m| {
            if m.from == m.to {
                m.from.to_string()
            } else {
                format!("{} to {}", m.from, m.to)
            }
        })
        .collect::<Vec<_>>()
        .join(", ")
}

pub async fn run(store: &Store, phone: &Phone, input: Input) -> Result<Output, Fail> {
    let tz = phone.zone;
    let now = Utc::now().with_timezone(&tz);
    let today = now.date_naive();
    let hours = hours(store, &phone.device).await?;
    let spans = spans(&hours, tz);

    let start = input
        .start_date
        .or_else(|| spans.keys().next().copied())
        .unwrap_or(today);
    if start > today {
        return Err(Fail::new(
            "date_in_future",
            format!("start_date {start} is in the future. Today on this phone is {today}."),
        ));
    }
    let end = input.end_date.unwrap_or(today);
    if end < start {
        return Err(Fail::new(
            "dates_reversed",
            format!("end_date {end} is before start_date {start}. Today on this phone is {today}."),
        ));
    }
    let end = end.min(today);
    let (from_hour, to_hour) = (input.start_hour.unwrap_or(0), input.end_hour.unwrap_or(24));
    if from_hour > 23 || !(1..=24).contains(&to_hour) || from_hour == to_hour {
        return Err(Fail::new(
            "bad_hours",
            "start_hour must be 0 to 23 and end_hour 1 to 24, and they must differ. Midnight to 5 AM is start_hour 0, end_hour 5.",
        ));
    }
    let chosen = |hour: u32| {
        if from_hour < to_hour {
            (from_hour..to_hour).contains(&hour)
        } else {
            hour >= from_hour || hour < to_hour
        }
    };
    let counts = input.group_by != GroupBy::Website;
    let sort_by = input.sort_by.unwrap_or(match input.group_by {
        GroupBy::Day | GroupBy::HourOfDay => SortBy::Order,
        _ => SortBy::Time,
    });
    if !counts && matches!(sort_by, SortBy::Pickups | SortBy::Notifications) {
        return Err(Fail::new(
            "not_recorded",
            "Apple counts pickups and notifications for apps, not websites. Use sort_by time, or group_by app.",
        ));
    }
    let asked = input.apps.unwrap_or_default();
    if !counts && !asked.is_empty() {
        return Err(Fail::new(
            "not_recorded",
            "Apple does not say which app a website was opened in. Use apps or group_by website, not both.",
        ));
    }
    let seen: BTreeSet<String> = hours
        .iter()
        .flat_map(|h| h.apps.iter().map(|(id, ..)| id.clone()))
        .collect();
    let (asked, names) = if asked.is_empty() && input.group_by != GroupBy::App {
        (vec![], BTreeMap::new())
    } else {
        apps::resolve(store, &seen, &asked).await?
    };
    let wanted =
        (!asked.is_empty()).then(|| asked.iter().map(String::as_str).collect::<BTreeSet<_>>());
    let never: Vec<&str> = asked
        .iter()
        .map(String::as_str)
        .filter(|id| !seen.contains(*id))
        .collect();
    let note = (!never.is_empty()).then(|| {
        format!(
            "{} has never reported {}: it was not used on any recorded day, or the ID is wrong.",
            phone.name,
            never.join(", ")
        )
    });

    // Which of the days asked about have anything recorded in the chosen hours.
    let mut covered = BTreeSet::new();
    let mut part = vec![];
    let mut missing: Vec<Missing> = vec![];
    let mut days_asked = 0;
    let mut day = start;
    while day <= end {
        days_asked += 1;
        match spans.get(&day) {
            Some(span) if (0..24).any(|h| chosen(h) && span.touches(h)) => {
                covered.insert(day);
                let gap =
                    (0..24).any(|h| chosen(h) && (h * 60 < span.from || (h + 1) * 60 > span.to));
                if !span.whole() && gap {
                    part.push(PartDay {
                        date: day,
                        recorded_from: clock(span.from),
                        recorded_to: clock(span.to),
                    });
                }
            }
            _ => match missing.last_mut() {
                Some(m) if m.to.succ_opt() == Some(day) => m.to = day,
                _ => missing.push(Missing { from: day, to: day }),
            },
        }
        day = day + Days::new(1);
    }

    let mut total = Use::default();
    let mut groups: BTreeMap<String, (Use, Option<String>)> = BTreeMap::new();
    // A recorded day or hour without use of these apps is a real zero.
    match input.group_by {
        GroupBy::Day => groups.extend(
            covered
                .iter()
                .map(|d| (d.to_string(), (Use::default(), None))),
        ),
        GroupBy::HourOfDay if !covered.is_empty() => groups.extend(
            (0..24)
                .filter(|h| chosen(*h) && covered.iter().any(|d| spans[d].touches(*h)))
                .map(|h| (clock(h * 60), (Use::default(), None))),
        ),
        _ => {}
    }
    for hour in &hours {
        let local = hour.start.with_timezone(&tz);
        if !covered.contains(&local.date_naive()) || !chosen(local.hour()) {
            continue;
        }
        let apps: Vec<_> = hour
            .apps
            .iter()
            .filter(|(id, ..)| wanted.as_ref().is_none_or(|w| w.contains(id.as_str())))
            .collect();
        let sum = if wanted.is_some() {
            let mut sum = Use::default();
            apps.iter().for_each(|(_, _, u)| sum += *u);
            sum
        } else {
            hour.total
        };
        total += sum;
        let mut add = |key: String, u: Use, category: Option<&String>| {
            let group = groups.entry(key).or_default();
            group.0 += u;
            if group.1.is_none() {
                group.1 = category.cloned();
            }
        };
        match input.group_by {
            GroupBy::App => apps
                .iter()
                .for_each(|(id, category, u)| add(id.clone(), *u, Some(category))),
            GroupBy::Category if wanted.is_some() => apps
                .iter()
                .for_each(|(_, category, u)| add(category.clone(), *u, None)),
            GroupBy::Category => hour
                .categories
                .iter()
                .for_each(|(name, u)| add(name.clone(), *u, None)),
            GroupBy::Website => hour
                .sites
                .iter()
                .for_each(|(site, u)| add(site.clone(), *u, None)),
            GroupBy::Day => add(local.date_naive().to_string(), sum, None),
            GroupBy::HourOfDay => add(clock(local.hour() * 60), sum, None),
        }
    }

    let listed: i64 = groups.values().map(|(u, _)| u.seconds).sum();
    let unassigned = (matches!(input.group_by, GroupBy::App | GroupBy::Category)
        && wanted.is_none()
        && total.seconds > listed)
        .then(|| spoken(total.seconds - listed));

    let mut groups: Vec<_> = groups.into_iter().collect();
    // Stable, so equal rows keep their name or clock order on every page.
    groups.sort_by_key(|(_, (u, _))| {
        std::cmp::Reverse(match sort_by {
            SortBy::Time => u.seconds,
            SortBy::Pickups => u.pickups,
            SortBy::Notifications => u.notifications,
            SortBy::Order => 0,
        })
    });
    let row_count = groups.len();
    let skip: usize = match &input.cursor {
        None => 0,
        Some(c) => c.parse().ok().filter(|n| *n < row_count).ok_or_else(|| {
            Fail::new(
                "bad_cursor",
                "That cursor is not from this question. Ask again without cursor to start over.",
            )
        })?,
    };
    let limit = input.limit.unwrap_or(usize::MAX);
    if limit == 0 {
        return Err(Fail::new("bad_limit", "limit must be 1 or more."));
    }
    let mut rows = vec![];
    let mut size = 0;
    for (key, (u, category)) in groups.into_iter().skip(skip).take(limit) {
        let mut row = Row {
            time: spoken(u.seconds),
            seconds: u.seconds,
            pickups: counts.then_some(u.pickups),
            notifications: counts.then_some(u.notifications),
            category,
            ..Row::default()
        };
        match input.group_by {
            GroupBy::App => {
                row.name = names.get(&key).cloned();
                row.app_id = Some(key);
            }
            GroupBy::Category => row.category = Some(key),
            GroupBy::Website => row.website = Some(key),
            GroupBy::HourOfDay => {
                row.hour = Some(key);
            }
            GroupBy::Day => {
                let date: NaiveDate = key.parse().context("day key")?;
                row.weekday = Some(date.weekday().to_string());
                row.partly_recorded = part.iter().any(|p| p.date == date).then_some(true);
                row.date = Some(date);
            }
        }
        size += serde_json::to_string(&row).context("row")?.len();
        if size > PAGE_CHARS && !rows.is_empty() {
            break;
        }
        rows.push(row);
    }
    let next = skip + rows.len();

    let last = hours.iter().map(|h| h.observed).max();
    let sent = last.map(|t| {
        t.with_timezone(&tz)
            .to_rfc3339_opts(chrono::SecondsFormat::Secs, false)
    });
    let summary = if covered.is_empty() {
        match &sent {
            None => format!(
                "{} has never sent Screen Time, so its use is unknown.",
                phone.name
            ),
            Some(_) => format!(
                "No Screen Time was recorded for {}. Use is unknown, not zero. {} has data from {} to {}.",
                list_days(&missing),
                phone.name,
                spans.keys().next().unwrap_or(&today),
                spans.keys().next_back().unwrap_or(&today),
            ),
        }
    } else if missing.is_empty() && part.is_empty() {
        format!("All {days_asked} days have data.")
    } else {
        let mut text = format!("Rests on {} of {days_asked} days.", covered.len());
        if !missing.is_empty() {
            text += &format!(" No data for {}: unknown, not zero.", list_days(&missing));
        }
        for p in &part {
            text += &format!(
                " {} was recorded only from {} to {}.",
                p.date, p.recorded_from, p.recorded_to
            );
        }
        text
    };
    Ok(Output {
        device: phone.name.clone(),
        time_zone: tz.to_string(),
        now: now.to_rfc3339_opts(chrono::SecondsFormat::Secs, false),
        showing: Showing {
            start_date: start,
            end_date: end,
            hours: if chosen(0) && chosen(12) && chosen(23) && from_hour == 0 && to_hour == 24 {
                "all day".into()
            } else {
                format!("{} to {}", clock(from_hour * 60), clock(to_hour * 60))
            },
            group_by: input.group_by,
            sort_by,
            apps: asked,
        },
        coverage: Coverage {
            data: if covered.is_empty() {
                Rests::None
            } else if missing.is_empty() && part.is_empty() {
                Rests::Complete
            } else {
                Rests::Partial
            },
            summary,
            days_asked,
            days_with_data: covered.len(),
            days_without_data: missing,
            partly_recorded_days: part,
            phone_last_sent: sent,
        },
        note,
        total: (!covered.is_empty()).then(|| Total::new(total, true)),
        unassigned,
        rows,
        row_count,
        next_cursor: (next < row_count).then(|| next.to_string()),
    })
}

/// The phone meant when none is named: the only one that has sent Screen Time.
pub fn only_phone(phones: &[Phone]) -> Option<&Phone> {
    let mut with = phones.iter().filter(|p| p.sends_screen_time);
    with.next().filter(|_| with.next().is_none())
}

pub fn tool(phones: &[Phone]) -> Tool {
    let mut device = String::from("The phone's name.");
    if phones.len() > 1 {
        if let Some(only) = only_phone(phones) {
            device += &format!(" Leave out for {}.", only.name);
        }
        for phone in phones.iter().filter(|p| !p.sends_screen_time) {
            device += &format!(" {} has never sent Screen Time.", phone.name);
        }
    }
    let required = match only_phone(phones) {
        Some(_) => &[],
        None => device_required(phones),
    };
    Tool::new(
        "get_screen_time",
        "Read how the user's iPhone was used, from Apple's Screen Time: time in apps, categories and websites, pickups and notifications. Returns totals for the days and hours you choose, already added up. Apps can overlap, so rows may not add up to total.\n\nOne call usually answers a question:\n- Time on Instagram this week: apps [\"com.burbn.instagram\"], start_date Monday's date.\n- Most-used apps after midnight: start_hour 0, end_hour 5.\n- Day with the most pickups: group_by day, sort_by pickups.\n- Bedtime scrolling: start_hour 22, end_hour 2.\n\nRead coverage before answering. Days without data are unknown, not zero, and the user should hear about them.",
        input_schema(
            json!({
                "device":device_input(phones, &device),
                "start_date":{"type":"string","description":"First day, YYYY-MM-DD in the phone's time zone. Leave out to start at the first day recorded."},
                "end_date":{"type":"string","description":"Last day, included. Leave out for today."},
                "start_hour":{"type":"integer","minimum":0,"maximum":23,"description":"Count only from this local hour each day. Default 0."},
                "end_hour":{"type":"integer","minimum":1,"maximum":24,"description":"Count only up to this local hour. Default 24. Lower than start_hour means past midnight."},
                "apps":{"type":"array","items":{"type":"string"},"description":"Count only these apps. Bundle IDs such as com.burbn.instagram, or names as this tool returns them. Leave out for the whole phone."},
                "group_by":{"type":"string","enum":["app","category","website","day","hour_of_day"],"description":"What each row is. Default app."},
                "sort_by":{"type":"string","enum":["time","pickups","notifications","order"],"description":"Largest first, or order for clock order. Default order for day and hour_of_day, time for the rest."},
                "limit":{"type":"integer","minimum":1,"description":"Most rows to return. Leave out for all."},
                "cursor":{"type":"string","description":"next_cursor from the last answer, with every other input the same."}
            }),
            required,
        ),
    )
    .with_title("Read Screen Time")
    .with_raw_output_schema(output_schema::<Output>())
    .with_annotations(hints("Read Screen Time", true))
}
