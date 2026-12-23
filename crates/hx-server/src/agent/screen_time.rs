//! `get_screen_time`: totals worked out from the hours a phone has sent.
//!
//! A day with no record is unknown, never zero. Every answer says which days it
//! rests on, because agents read a missing day as "no use" otherwise.
use super::{Fail, Phone, apps, device_input, device_required, hints, input_schema, output_schema};
use anyhow::{Context, Result};
use chrono::{DateTime, Datelike, NaiveDate, TimeZone, Timelike, Utc};
use chrono_tz::Tz;
use hx_store::Store;
use rmcp::model::Tool;
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};
use serde_json::json;
use std::collections::{BTreeMap, BTreeSet};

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
    names: BTreeMap<String, String>,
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
    /// Local times. Repeated clock hours carry the date and UTC offset.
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
    /// Pass as cursor for remaining rows or coverage intervals. Absent on the last page.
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
        names: BTreeMap::new(),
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
            let (name, id) = app
                .strip_suffix(')')
                .and_then(|a| a.rsplit_once(" ("))
                .unwrap_or((app, app));
            if name != id {
                hour.names.insert(id.into(), name.into());
            }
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

/// Add Apple's names to the model's copy only. Keep the original figures too.
pub(crate) async fn describe_hour(
    store: &Store,
    envelope: &hx_schema::Envelope,
) -> Result<serde_json::Value> {
    let mut payload = envelope.payload.clone();
    if payload["kind"] == "screen_time" {
        // An older or partial report can still be read as sent.
        if let Ok(hour) = parse(&serde_json::to_value(envelope)?) {
            // A digest reads the phone's own names and the existing Apple
            // catalog. It must not perform live lookups for each half-hour.
            let ids: Vec<_> = hour.apps.iter().map(|(id, _, _)| id).collect();
            let mut names: BTreeMap<String, String> = sqlx::query_as(
                "SELECT id,name FROM app_names WHERE name IS NOT NULL
                 AND id IN (SELECT value FROM json_each($1))",
            )
            .bind(sqlx::types::Json(ids))
            .fetch_all(&store.pool)
            .await?
            .into_iter()
            .collect();
            names.extend(hour.names);
            payload["app_names"] = json!(names);
            payload["hour_start"] = json!(hour.start);
        }
    }
    Ok(payload)
}

async fn hours(store: &Store, device: &str, before: i64) -> Result<Vec<Hour>> {
    // current_phone_events as of the first page. Apply the boundary to both
    // sides so a later revision cannot displace the one that page counted.
    let rows: Vec<String> = sqlx::query_scalar(
        "SELECT e.envelope FROM events e
         WHERE e.connector_instance=$1 AND e.source_key GLOB 'screen_time.*'
           AND e.kind='phone.activity' AND e.id < $2
           AND json_extract(e.envelope,'$.operation') <> 'delete'
           AND NOT EXISTS (
             SELECT 1 FROM events newer
             WHERE newer.connector_instance=e.connector_instance AND newer.source_key=e.source_key
               AND newer.id < $2
               AND (newer.observed_at,newer.revision) > (e.observed_at,e.revision)
           )
         ORDER BY e.source_start, e.id",
    )
    .bind(format!("ios:{device}"))
    .bind(before)
    .fetch_all(&store.pool)
    .await?;
    rows.iter()
        .map(|r| parse(&serde_json::from_str(r)?))
        .collect()
}

fn catalog(hours: &[Hour]) -> (BTreeSet<String>, BTreeMap<String, String>) {
    let ids = hours
        .iter()
        .flat_map(|h| h.apps.iter().map(|(id, ..)| id.clone()))
        .collect();
    let names = hours.iter().flat_map(|h| h.names.clone()).collect();
    (ids, names)
}

pub async fn known_apps(
    store: &Store,
    device: &str,
) -> Result<(BTreeSet<String>, BTreeMap<String, String>)> {
    Ok(catalog(&hours(store, device, i64::MAX).await?))
}

/// Each entry is an actual reported clock hour. Keep the instant as the key:
/// two records can have the same local hour when clocks move back.
fn recorded(hours: &[Hour], tz: Tz) -> BTreeMap<NaiveDate, BTreeMap<DateTime<Utc>, DateTime<Utc>>> {
    let mut days = BTreeMap::<_, BTreeMap<_, _>>::new();
    for h in hours {
        let day = h.start.with_timezone(&tz).date_naive();
        days.entry(day)
            .or_default()
            .insert(h.start, h.end.min(h.observed));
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
    let now = Utc::now().with_timezone(&phone.zone);
    let bad_cursor = || {
        Fail::new(
            "bad_cursor",
            "That cursor is not from this question. Ask again without cursor to start over.",
        )
    };
    // Keep the first page's evidence, default date and time zone across
    // retries. Any of them can change which rows and intervals are on a page.
    let cursor = input.cursor.as_deref().unwrap_or("0");
    let (position, before, today, tz) = match cursor.split_once('@') {
        Some((position, snapshot)) => {
            let (before, date_and_zone) = snapshot.split_once(':').ok_or_else(bad_cursor)?;
            let (day, tz) = match date_and_zone.split_once(':') {
                Some((day, zone)) => (day, zone.parse::<Tz>().map_err(|_| bad_cursor())?),
                None => (date_and_zone, phone.zone),
            };
            (
                position,
                before.parse().map_err(|_| bad_cursor())?,
                day.parse().map_err(|_| bad_cursor())?,
                tz,
            )
        }
        None => {
            let before: i64 = sqlx::query_scalar("SELECT next_id FROM evidence_seq")
                .fetch_one(&store.pool)
                .await
                .context("Screen Time snapshot")?;
            (cursor, before, now.date_naive(), phone.zone)
        }
    };
    let (rows, intervals) = position.split_once(':').unwrap_or((position, "0"));
    let skip = rows.parse::<usize>().map_err(|_| bad_cursor())?;
    let details = intervals.parse::<usize>().map_err(|_| bad_cursor())?;
    let hours = hours(store, &phone.device, before).await?;
    let spans = recorded(&hours, tz);

    let start = input
        .start_date
        .or_else(|| spans.keys().next().copied())
        .unwrap_or(today);
    let end = input.end_date.unwrap_or(today.max(start));
    if end < start {
        return Err(Fail::new(
            "dates_reversed",
            format!("end_date {end} is before start_date {start}. Today on this phone is {today}."),
        ));
    }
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
    let (seen, phone_names) = catalog(&hours);
    let (asked, names) = if asked.is_empty() && input.group_by != GroupBy::App {
        (vec![], BTreeMap::new())
    } else {
        apps::resolve(store, &seen, &phone_names, &asked).await?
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
    let days_asked = (end - start).num_days() as usize + 1;
    let mut next_day = Some(start);
    for (&day, reports) in spans.range(start..=end) {
        let mut ranges: Vec<(DateTime<Utc>, DateTime<Utc>)> = vec![];
        for (&instant, &until) in reports {
            let local = instant.with_timezone(&tz);
            if !chosen(local.hour()) {
                continue;
            }
            match ranges.last_mut() {
                Some((_, last)) if *last >= instant => *last = (*last).max(until),
                _ => ranges.push((instant, until)),
            }
        }
        if ranges.is_empty() {
            continue;
        }
        covered.insert(day);
        // A skipped hour has no local instant. A repeated hour has two.
        let complete = (0..24).filter(|&h| chosen(h)).all(|hour| {
            let local = tz.from_local_datetime(&day.and_hms_opt(hour, 0, 0).unwrap());
            [local.earliest(), local.latest()]
                .into_iter()
                .flatten()
                .all(|start| {
                    reports
                        .get(&start.to_utc())
                        .is_some_and(|end| *end - start.to_utc() >= chrono::Duration::hours(1))
                })
        });
        if !complete {
            for (from, to) in ranges {
                let from = from.with_timezone(&tz);
                let to = to.with_timezone(&tz);
                let ambiguous = |t: DateTime<Tz>| {
                    matches!(
                        tz.from_local_datetime(&t.naive_local()),
                        chrono::LocalResult::Ambiguous(..)
                    )
                };
                let offsets = from.offset() != to.offset() || ambiguous(from) || ambiguous(to);
                let endpoint = |t: DateTime<Tz>| {
                    if offsets {
                        t.to_rfc3339_opts(chrono::SecondsFormat::AutoSi, false)
                    } else if t.date_naive() != day && t.time() == chrono::NaiveTime::MIN {
                        "24:00".into()
                    } else if t.second() != 0 || t.nanosecond() != 0 {
                        t.format("%H:%M:%S%.f").to_string()
                    } else {
                        t.format("%H:%M").to_string()
                    }
                };
                part.push(PartDay {
                    date: day,
                    recorded_from: endpoint(from),
                    recorded_to: endpoint(to),
                });
            }
        }
        if let Some(from) = next_day
            && from < day
        {
            missing.push(Missing {
                from,
                to: day.pred_opt().unwrap(),
            });
        }
        next_day = day.succ_opt();
    }
    if let Some(from) = next_day
        && from <= end
    {
        missing.push(Missing { from, to: end });
    }

    let mut total = Use::default();
    let mut groups: BTreeMap<String, (Use, Option<String>)> = BTreeMap::new();
    // Each measured hour contributes a row, including a measured zero for a
    // selected app. Missing hours contribute nothing.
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
    let detail_count = missing.len() + part.len();
    if skip > row_count
        || details > detail_count
        || (input.cursor.is_some() && skip == row_count && details == detail_count)
    {
        return Err(bad_cursor());
    }
    let limit = input.limit.unwrap_or(usize::MAX);
    if limit == 0 {
        return Err(Fail::new("bad_limit", "limit must be 1 or more."));
    }
    let mut rows = vec![];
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
        rows.push(row);
    }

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
            text += " Days without data are unknown, not zero. See days_without_data.";
        }
        if !part.is_empty() {
            text += " Some hours are missing. Totals cover recorded intervals only. See partly_recorded_days.";
        }
        text
    };
    let mut answer = Output {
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
        next_cursor: None,
    };
    // Coverage can be longer than the usage rows. Page both independently
    // while keeping the full-range totals and coverage summary on every page.
    let gaps = &mut answer.coverage.days_without_data;
    let partial = &mut answer.coverage.partly_recorded_days;
    partial.drain(..details.saturating_sub(gaps.len()));
    gaps.drain(..details.min(gaps.len()));
    const CLIENT_CHARS: usize = 50_000;
    let size = |value: &str| value.chars().count();
    let mut length = size(&serde_json::to_string(&answer).context("Screen Time answer")?);
    loop {
        let gaps = &mut answer.coverage.days_without_data;
        let partial = &mut answer.coverage.partly_recorded_days;
        let next_row = skip + answer.rows.len();
        let next_interval = details + gaps.len() + partial.len();
        let more = next_row < row_count || next_interval < detail_count;
        answer.next_cursor =
            more.then(|| format!("{next_row}:{next_interval}@{before}:{today}:{tz}"));
        let extra = answer
            .next_cursor
            .as_ref()
            .map_or(0, |c| r#","next_cursor":"""#.len() + c.len());
        if length + extra <= CLIENT_CHARS || answer.rows.len() + gaps.len() + partial.len() <= 1 {
            break;
        }
        // Deduct the field itself when its last entry moves to the next page.
        let (entry, punctuation) = if let Some(item) = partial.pop() {
            (
                serde_json::to_string(&item),
                if partial.is_empty() {
                    r#","partly_recorded_days":[]"#.len()
                } else {
                    1
                },
            )
        } else if let Some(item) = gaps.pop() {
            (
                serde_json::to_string(&item),
                if gaps.is_empty() {
                    r#","days_without_data":[]"#.len()
                } else {
                    1
                },
            )
        } else {
            (serde_json::to_string(&answer.rows.pop().unwrap()), 1)
        };
        length -= size(&entry.context("Screen Time page entry")?) + punctuation;
    }
    Ok(answer)
}

/// The phone meant when none is named: the only one that has sent Screen Time.
pub fn only_phone(phones: &[Phone]) -> Option<&Phone> {
    let mut with = phones.iter().filter(|p| p.sends_screen_time);
    with.next().filter(|_| with.next().is_none())
}

pub fn tool(phones: &[Phone]) -> Tool {
    let mut device = String::from(
        "The phone’s name. A number in a phone name can refer to the iPhone model. For example, “on my 13” means iPhone 13.",
    );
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
        "Read how the user's iPhone was used, from Apple's Screen Time: time in apps, categories and websites, pickups and notifications. Returns totals for the days and hours you choose, already added up. Apps can overlap, so rows may not add up to total.\n\nOne call usually answers a question:\n- Time on Instagram this week: apps [\"com.burbn.instagram\"], start_date Monday's date.\n- Most-used apps after midnight: start_hour 0, end_hour 5.\n- Day with the most pickups: group_by day, sort_by pickups.\n- Bedtime scrolling: start_hour 22, end_hour 2.\n\nFor a date range, group_by day gives both the total and the daily breakdown in one call. An app filter gives the complete recorded app usage. A website query answers a separate question about browsing. Read coverage before answering. Days without data are unknown, not zero, and the user should hear about them.",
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
                "limit":{"type":"integer","minimum":1,"description":"Most rows to return. Leave out for all. Follow next_cursor for remaining rows and coverage intervals. A page with only coverage can have no rows."},
                "cursor":{"type":"string","description":"next_cursor from the last answer, with every other input the same."}
            }),
            required,
        ),
    )
    .with_title("Read Screen Time")
    .with_raw_output_schema(output_schema::<Output>())
    .with_annotations(hints("Read Screen Time", true))
}
