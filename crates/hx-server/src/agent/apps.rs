//! Apps by bundle ID, with the names Apple gives them.
//!
//! The lookup sends Apple the bundle IDs and nothing else. Each app is asked about
//! once and kept. Without an answer everything still works, by ID.
use super::Fail;
use anyhow::Result;
use hx_store::Store;
use serde::Deserialize;
use std::{
    collections::{BTreeMap, BTreeSet},
    sync::LazyLock,
    time::Duration,
};

const LOOKUP: &str = "https://itunes.apple.com/lookup";
/// Keeps one address well under the length servers accept.
const PER_LOOKUP: usize = 100;

static HTTP: LazyLock<reqwest::Client> = LazyLock::new(|| {
    reqwest::Client::builder()
        .timeout(Duration::from_secs(5))
        .build()
        .expect("app lookup client")
});

/// The names Apple lists for these IDs. IDs without one are left out.
pub async fn names(store: &Store, ids: &BTreeSet<String>) -> Result<BTreeMap<String, String>> {
    let mut known: BTreeMap<String, Option<String>> = sqlx::query_as(
        "SELECT id,name FROM app_names WHERE id IN (SELECT value FROM json_each($1))",
    )
    .bind(sqlx::types::Json(ids))
    .fetch_all(&store.pool)
    .await?
    .into_iter()
    .collect();
    let new: Vec<&String> = ids.iter().filter(|id| !known.contains_key(*id)).collect();
    for part in new.chunks(PER_LOOKUP) {
        match look_up(part).await {
            Ok(found) => {
                let mut tx = store.begin_write().await?;
                for (id, name) in &found {
                    sqlx::query("INSERT OR IGNORE INTO app_names(id,name) VALUES($1,$2)")
                        .bind(id)
                        .bind(name)
                        .execute(&mut *tx)
                        .await?;
                }
                tx.commit().await?;
                known.extend(found);
            }
            Err(e) => tracing::warn!("Apple app lookup failed: {e:#}"),
        }
    }
    Ok(known
        .into_iter()
        .filter_map(|(id, name)| Some((id, name?)))
        .collect())
}

async fn look_up(ids: &[&String]) -> Result<Vec<(String, Option<String>)>> {
    #[derive(Deserialize)]
    struct Answer {
        results: Vec<Listing>,
    }
    #[derive(Deserialize)]
    #[serde(rename_all = "camelCase")]
    struct Listing {
        bundle_id: Option<String>,
        track_name: Option<String>,
    }
    let list: Vec<&str> = ids.iter().map(|id| id.as_str()).collect();
    let answer: Answer = HTTP
        .get(LOOKUP)
        .query(&[("bundleId", list.join(","))])
        .send()
        .await?
        .error_for_status()?
        .json()
        .await?;
    Ok(list
        .into_iter()
        .map(|id| {
            let name = answer
                .results
                .iter()
                .find(|l| {
                    l.bundle_id
                        .as_ref()
                        .is_some_and(|b| b.eq_ignore_ascii_case(id))
                })
                .and_then(|l| l.track_name.clone());
            (id.to_owned(), name)
        })
        .collect())
}

/// Every app any phone has reported that Apple has a name for.
pub async fn named(store: &Store) -> Result<BTreeSet<String>> {
    Ok(
        sqlx::query_scalar("SELECT id FROM app_names WHERE name IS NOT NULL")
            .fetch_all(&store.pool)
            .await?
            .into_iter()
            .collect(),
    )
}

/// Turn what an agent wrote into bundle IDs. It may give an ID, or the exact name of an
/// app in `seen`. Returns the names too.
pub async fn resolve(
    store: &Store,
    seen: &BTreeSet<String>,
    phone_names: &BTreeMap<String, String>,
    asked: &[String],
) -> Result<(Vec<String>, BTreeMap<String, String>), Fail> {
    let mut ids = seen.clone();
    ids.extend(asked.iter().filter(|s| s.contains('.')).cloned());
    let mut names = phone_names.clone();
    names.extend(self::names(store, &ids).await?);
    let mut found: Vec<String> = vec![];
    for text in asked {
        let text = text.trim();
        let id = if seen.contains(text) || names.contains_key(text) {
            text.to_owned()
        } else {
            let same: Vec<&String> = seen
                .iter()
                .filter(|id| {
                    id.eq_ignore_ascii_case(text)
                        || names.get(*id).is_some_and(|n| n.eq_ignore_ascii_case(text))
                })
                .collect();
            match same.as_slice() {
                [only] => (*only).clone(),
                // Every bundle ID with an owner has a dot in it. A bare word is a name
                // that nothing here can turn into an ID.
                [] if text.contains('.') => text.to_owned(),
                _ => return Err(unknown(text, seen, &names)),
            }
        };
        if !found.contains(&id) {
            found.push(id);
        }
    }
    Ok((found, names))
}

fn unknown(text: &str, seen: &BTreeSet<String>, names: &BTreeMap<String, String>) -> Fail {
    let word = text.to_lowercase();
    let close: BTreeMap<&String, Option<&String>> = seen
        .iter()
        .map(|id| (id, names.get(id)))
        .filter(|(id, name)| {
            id.to_lowercase().contains(&word)
                || name.is_some_and(|n| n.to_lowercase().contains(&word))
        })
        .collect();
    let fail = Fail::new(
        "unknown_app",
        format!(
            "No single app seen here is called {text:?}. Use its bundle ID, such as com.burbn.instagram.{}",
            if close.is_empty() {
                ""
            } else {
                " similar_apps lists the closest ones."
            }
        ),
    );
    if close.is_empty() {
        fail
    } else {
        fail.with("similar_apps", close)
    }
}
