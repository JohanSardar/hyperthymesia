use super::*;
use chrono::NaiveDate;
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
    pub start_date: Option<NaiveDate>,
    #[serde(default, deserialize_with = "date")]
    pub end_date: Option<NaiveDate>,
    pub start_hour: Option<u32>,
    pub end_hour: Option<u32>,
    pub apps: Option<Vec<String>>,
    #[serde(default)]
    pub group_by: GroupBy,
    pub sort_by: Option<SortBy>,
    pub limit: Option<usize>,
    pub cursor: Option<String>,
}

fn date<'de, D: serde::Deserializer<'de>>(input: D) -> Result<Option<NaiveDate>, D::Error> {
    let Some(text) = Option::<String>::deserialize(input)? else {
        return Ok(None);
    };
    text.parse()
        .map(Some)
        .map_err(|_| serde::de::Error::custom(format!("{text:?} is not a date like 2026-12-05")))
}

#[derive(Debug, Serialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum Rests {
    Complete,
    Partial,
    None,
}

#[derive(Debug, Serialize, JsonSchema)]
pub struct Missing {
    pub from: NaiveDate,
    pub to: NaiveDate,
}

#[derive(Clone, Debug, Serialize, JsonSchema)]
pub struct PartDay {
    pub date: NaiveDate,
    /// Local times. Repeated clock hours carry the date and UTC offset.
    pub recorded_from: String,
    pub recorded_to: String,
}

#[derive(Debug, Serialize, JsonSchema)]
pub struct Coverage {
    /// complete: every day asked about has data. partial: some days are missing or cut
    /// short. none: nothing was recorded, so use is unknown.
    pub data: Rests,
    /// Say this to the user when data is not complete.
    pub summary: String,
    pub days_asked: usize,
    pub days_with_data: usize,
    /// Unknown, not zero.
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub days_without_data: Vec<Missing>,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub partly_recorded_days: Vec<PartDay>,
    /// When the phone last sent Screen Time.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub phone_last_sent: Option<String>,
}

#[derive(Debug, Serialize, JsonSchema)]
pub struct Showing {
    pub start_date: NaiveDate,
    pub end_date: NaiveDate,
    pub hours: String,
    pub group_by: GroupBy,
    pub sort_by: SortBy,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub apps: Vec<String>,
}

#[derive(Debug, Serialize, JsonSchema)]
pub struct Total {
    /// The same as seconds, ready to say.
    pub time: String,
    pub seconds: i64,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub pickups: Option<i64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub notifications: Option<i64>,
}
/// Only the fields for the chosen group_by are present.
#[derive(Debug, Default, Serialize, JsonSchema)]
pub struct Row {
    /// Bundle ID.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub app_id: Option<String>,
    /// The app's name at Apple. Absent when Apple does not list it.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub name: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub website: Option<String>,
    /// Apple's category.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub category: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub date: Option<NaiveDate>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub weekday: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub hour: Option<String>,
    /// Only part of this day was recorded.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub partly_recorded: Option<bool>,
    pub time: String,
    pub seconds: i64,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub pickups: Option<i64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub notifications: Option<i64>,
}

#[derive(Debug, Serialize, JsonSchema)]
pub struct Output {
    pub recorded_data: String,
    pub device: String,
    pub time_zone: String,
    /// The phone's local time now.
    pub now: String,
    pub showing: Showing,
    pub coverage: Coverage,
    /// Say this too.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub note: Option<String>,
    /// Everything in the range together. Absent when nothing was recorded.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub total: Option<Total>,
    /// Time in the total that Apple gives to no app or category, so it is in no row.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub unassigned: Option<String>,
    pub rows: Vec<Row>,
    /// How many rows there are in all.
    pub row_count: usize,
    /// Pass as cursor for remaining rows or coverage intervals. Absent on the last page.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub next_cursor: Option<String>,
}

/// Preserve the paired-phone default when historical devices are also listed.
pub fn only_phone(phones: &[Phone]) -> Option<&Phone> {
    let paired = phones.iter().any(|p| p.paired);
    let current = phones.iter().filter(|p| p.paired == paired);
    let mut with = current.clone().filter(|p| p.sends_screen_time);
    if let Some(first) = with.next() {
        return with.next().is_none().then_some(first);
    }
    let mut all = current;
    all.next().filter(|_| all.next().is_none())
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
