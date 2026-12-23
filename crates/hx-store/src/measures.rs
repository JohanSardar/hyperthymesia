//! Rebuildable numeric projection. Source intervals and revisions live in events.
use crate::WriteTransaction;
use serde::{Deserialize, Serialize};
use serde_json::Value;

#[derive(Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct Measure {
    pub metric: String,
    pub item: Option<String>,
    pub category: Option<String>,
    pub value: Option<f64>,
    pub unit: Option<String>,
}

fn legacy(key: &str, payload: &Value) -> Vec<Measure> {
    let d = &payload["details"];
    let mut rows = vec![];
    if key.starts_with("health.") {
        let workout = key.starts_with("health.workout.");
        let sleep = key.starts_with("health.sleep.");
        let (metric, text) = if sleep {
            ("sleep", d["Asleep (s)"].as_str())
        } else if workout {
            ("workout", d["Active (s)"].as_str())
        } else {
            (d["Type"].as_str().unwrap_or("sleep"), d["Value"].as_str())
        };
        let (number, unit) = text.unwrap_or("").split_once(' ').unwrap_or((
            text.unwrap_or(""),
            if workout || sleep { "s" } else { "count" },
        ));
        // Don't turn categorical labels or an ambiguous locale into zero.
        let value = number.parse::<f64>().ok().filter(|v| v.is_finite());
        rows.push(Measure {
            metric: metric.into(),
            item: payload["title"].as_str().map(String::from),
            category: None,
            value,
            unit: value.map(|_| unit.to_owned()),
        });
    } else if key.starts_with("screen_time.") {
        for (label, text) in d.as_object().into_iter().flatten() {
            let Some(text) = text.as_str() else { continue };
            let parts: Vec<_> = text.splitn(4, " · ").collect();
            let (kind, item, category) = if let Some(app) = label.strip_prefix("App: ") {
                ("app", Some(app), parts.get(3).copied())
            } else if let Some(site) = label.strip_prefix("Website: ") {
                ("website", Some(site), parts.get(1).copied())
            } else if let Some(group) = label.strip_prefix("Category: ") {
                ("category", None, Some(group.trim_end_matches(" (s)")))
            } else {
                ("total", None, None)
            };
            let names: &[&str] = match label.as_str() {
                "Pickups" => &["pickups"],
                "Notifications" => &["notifications"],
                "Pickups without an app" => &["unassigned_pickups"],
                "Total (s)" => &["seconds"],
                _ if kind == "app" => &["seconds", "pickups", "notifications"],
                _ if kind != "total" => &["seconds"],
                _ => continue,
            };
            for (name, part) in names.iter().zip(&parts) {
                if let Some(value) = part
                    .split_whitespace()
                    .next()
                    .and_then(|s| s.parse::<u64>().ok())
                {
                    rows.push(Measure {
                        metric: format!("{kind}.{name}"),
                        item: item.map(String::from),
                        category: category.map(String::from),
                        value: Some(value as f64),
                        unit: Some(if *name == "seconds" { "s" } else { "count" }.into()),
                    });
                }
            }
        }
    }
    rows
}

pub(crate) async fn project(
    tx: &mut WriteTransaction,
    id: i64,
    key: &str,
    payload: &Value,
) -> anyhow::Result<()> {
    if payload["kind"].is_null() {
        return Ok(());
    }
    let rows = if payload["measures"].is_array() {
        payload["measures"].clone()
    } else {
        serde_json::to_value(legacy(key, payload))?
    };
    sqlx::query("INSERT INTO measures(event_id,ordinal,metric,item,category,value,unit)
        SELECT $1,key,value->>'metric',value->>'item',value->>'category',value->>'value',value->>'unit'
        FROM json_each($2) WHERE json_type(value,'$.metric')='text'")
        .bind(id).bind(sqlx::types::Json(rows)).execute(&mut **tx).await?;
    Ok(())
}

pub(crate) async fn backfill(tx: &mut WriteTransaction) -> anyhow::Result<()> {
    let mut last = 0i64;
    loop {
        let events:Vec<(i64,String,sqlx::types::Json<Value>)>=sqlx::query_as("SELECT id,source_key,envelope FROM events WHERE kind='phone.activity' AND id>$1 ORDER BY id LIMIT 512").bind(last).fetch_all(&mut **tx).await?;
        if events.is_empty() {
            return Ok(());
        }
        for (id, key, envelope) in events {
            project(tx, id, &key, &envelope["payload"]).await?;
            last = id;
        }
    }
}
