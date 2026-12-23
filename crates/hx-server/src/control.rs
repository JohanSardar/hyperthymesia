//! What agents want blocked on each phone, and what the phone says it did.
//!
//! The server stores the wanted state, not a queue of commands. Apple keeps only the
//! newest waiting push and may drop it, so one late check-in must still end in the
//! right place. A change is only ever confirmed by the phone's own report.
use anyhow::Result;
use chrono::{DateTime, Utc};
use hx_store::{Store, Ts};
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};
use sqlx::types::Json;
use std::{collections::BTreeSet, sync::LazyLock, time::Duration};
use tokio::sync::Notify;

/// Apple blocks at most this many apps per app that asks.
/// <https://developer.apple.com/documentation/managedsettings/applicationsettings/blockedapplications-swift.property>
pub const MAX_BLOCKED: usize = 50;

/// Wakes callers waiting on any phone. They read their own phone's row again.
static REPORTED: LazyLock<Notify> = LazyLock::new(Notify::new);

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct App {
    /// Bundle ID.
    pub id: String,
    /// The name people know the app by.
    pub name: String,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize, sqlx::Type)]
#[serde(rename_all = "snake_case")]
#[sqlx(rename_all = "snake_case")]
pub enum Kind {
    Block,
    Unblock,
}

#[derive(Clone, Debug, Serialize, sqlx::FromRow)]
pub struct Change {
    pub id: i64,
    pub kind: Kind,
    #[sqlx(json)]
    pub apps: Vec<App>,
    /// The agent login's name, or none when the phone's owner did it by hand.
    pub asked_by: Option<String>,
    #[serde(skip)]
    #[sqlx(try_from = "Ts")]
    pub at: DateTime<Utc>,
}

#[derive(Clone, Debug, sqlx::FromRow)]
pub struct Control {
    pub version: i64,
    #[sqlx(json)]
    pub wanted: Vec<App>,
    pub applied_version: i64,
    pub applied_at: Option<Ts>,
    /// Bundle IDs the phone last said are blocked on it.
    #[sqlx(json)]
    pub reported: BTreeSet<String>,
    #[sqlx(try_from = "Ts")]
    pub reported_at: DateTime<Utc>,
    pub problem: Option<Problem>,
    pub time_zone: String,
    pub push: Option<Json<PushAddress>>,
}

/// Why the phone could not do what was asked.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize, sqlx::Type)]
#[serde(rename_all = "snake_case")]
#[sqlx(rename_all = "snake_case")]
pub enum Problem {
    ScreenTimeOff,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct PushAddress {
    pub token: String,
    /// The app's bundle ID, which Apple calls the topic.
    pub topic: String,
    /// Development builds use Apple's sandbox.
    pub sandbox: bool,
}

/// What a phone sends on every contact.
#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Report {
    applied: i64,
    blocked: BTreeSet<String>,
    problem: Option<Problem>,
    /// What the owner changed on the phone since it last reached this server.
    by_hand: Option<ByHand>,
    /// List the changes after this one, for the phone's notification.
    since: Option<i64>,
    time_zone: String,
    push: Option<PushAddress>,
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ByHand {
    blocked: BTreeSet<String>,
    unblocked: BTreeSet<String>,
    at: DateTime<Utc>,
}

/// Where things should stand, in answer to every report.
#[derive(Debug, Serialize)]
pub struct Wanted {
    version: i64,
    blocked: Vec<App>,
    changes: Vec<Change>,
}

pub async fn load(store: &Store, device: &str) -> Result<Option<Control>> {
    Ok(
        sqlx::query_as("SELECT * FROM phone_control WHERE device=$1")
            .bind(device)
            .fetch_optional(&store.pool)
            .await?,
    )
}

pub async fn change(store: &Store, id: i64) -> Result<Option<(String, Change)>> {
    let device: Option<String> = sqlx::query_scalar("SELECT device FROM control_log WHERE id=$1")
        .bind(id)
        .fetch_optional(&store.pool)
        .await?;
    let Some(device) = device else {
        return Ok(None);
    };
    let change = sqlx::query_as("SELECT * FROM control_log WHERE id=$1")
        .bind(id)
        .fetch_one(&store.pool)
        .await?;
    Ok(Some((device, change)))
}

pub async fn changes_after(store: &Store, device: &str, id: i64) -> Result<Vec<Change>> {
    Ok(
        sqlx::query_as("SELECT * FROM control_log WHERE device=$1 AND id>$2 ORDER BY id")
            .bind(device)
            .bind(id)
            .fetch_all(&store.pool)
            .await?,
    )
}

async fn log(
    tx: &mut sqlx::SqliteConnection,
    device: &str,
    kind: Kind,
    apps: &[App],
    asked_by: Option<&str>,
) -> Result<i64> {
    Ok(sqlx::query_scalar(
        "INSERT INTO control_log(device,kind,apps,asked_by,at) VALUES($1,$2,$3,$4,$5) RETURNING id",
    )
    .bind(device)
    .bind(kind)
    .bind(Json(apps))
    .bind(asked_by)
    .bind(Ts::now())
    .fetch_one(tx)
    .await?)
}

pub enum Asked {
    /// The change to follow, and whether the phone still has to be told. ID 0 means
    /// no change ever asked for this, because it was already so.
    Change { id: i64, tell_phone: bool },
    /// Apple's limit: this many would be blocked.
    TooMany(usize),
    /// This phone's app has never checked in for control.
    NotReady,
}

/// Record what an agent wants. Asking again for the same thing changes nothing.
pub async fn ask(
    store: &Store,
    device: &str,
    kind: Kind,
    apps: &[App],
    asked_by: &str,
) -> Result<Asked> {
    let mut tx = store.begin_write().await?;
    let row: Option<Control> = sqlx::query_as("SELECT * FROM phone_control WHERE device=$1")
        .bind(device)
        .fetch_optional(&mut *tx)
        .await?;
    let Some(row) = row else {
        return Ok(Asked::NotReady);
    };
    let ids: BTreeSet<&str> = apps.iter().map(|a| a.id.as_str()).collect();
    let mut wanted = row.wanted.clone();
    wanted.retain(|a| !ids.contains(a.id.as_str()));
    if kind == Kind::Block {
        wanted.extend(apps.iter().cloned());
        if wanted.len() > MAX_BLOCKED {
            return Ok(Asked::TooMany(wanted.len()));
        }
    }
    let same = |a: &[App], b: &[App]| {
        a.iter().map(|a| &a.id).collect::<BTreeSet<_>>()
            == b.iter().map(|a| &a.id).collect::<BTreeSet<_>>()
    };
    if same(&wanted, &row.wanted) {
        // Follow the change that already asked for this.
        let id = sqlx::query_scalar(
            "SELECT coalesce(max(l.id),0) FROM control_log l, json_each(l.apps) a, json_each($3) i
             WHERE l.device=$1 AND l.kind=$2 AND a.value->>'id'=i.value",
        )
        .bind(device)
        .bind(kind)
        .bind(Json(&ids))
        .fetch_one(&mut *tx)
        .await?;
        let pending = row.applied_version < id;
        let satisfied = row.problem.is_none()
            && ids
                .iter()
                .all(|id| row.reported.contains(*id) == (kind == Kind::Block));
        if pending || satisfied {
            return Ok(Asked::Change {
                id,
                tell_phone: pending,
            });
        }
        // A failed or mismatched report already acknowledged the old version.
        // Give the retry a new version so wait() needs a fresh phone report.
    }
    let id = log(&mut tx, device, kind, apps, Some(asked_by)).await?;
    sqlx::query("UPDATE phone_control SET version=$2,wanted=$3 WHERE device=$1")
        .bind(device)
        .bind(id)
        .bind(Json(&wanted))
        .execute(&mut *tx)
        .await?;
    tx.commit().await?;
    Ok(Asked::Change {
        id,
        tell_phone: true,
    })
}

/// A phone's report. Changes the owner made on the phone win over what was asked
/// before them, so an unblock by hand is never undone by an older block.
pub async fn report(store: &Store, device: &str, r: Report) -> Result<Wanted> {
    let mut tx = store.begin_write().await?;
    let now = Ts::now();
    let row: Option<Control> = sqlx::query_as("SELECT * FROM phone_control WHERE device=$1")
        .bind(device)
        .fetch_optional(&mut *tx)
        .await?;
    let named = |id: &String, known: &[App]| App {
        name: known
            .iter()
            .find(|a| &a.id == id)
            .map_or_else(|| id.clone(), |a| a.name.clone()),
        id: id.clone(),
    };
    let (mut version, mut wanted, fresh) = match &row {
        // First contact: whatever is already blocked stays, and counts as wanted.
        None => (0, r.blocked.iter().map(|id| named(id, &[])).collect(), true),
        // An older report that arrives late must not undo a newer one.
        Some(row) => (
            row.version,
            row.wanted.clone(),
            r.applied >= row.applied_version,
        ),
    };
    if let (Some(row), Some(hand)) = (&row, r.by_hand) {
        let later: Vec<Change> = sqlx::query_as(
            "SELECT * FROM control_log WHERE device=$1 AND at>$2 AND asked_by IS NOT NULL",
        )
        .bind(device)
        .bind(Ts::from(hand.at))
        .fetch_all(&mut *tx)
        .await?;
        for (kind, ids) in [(Kind::Unblock, hand.unblocked), (Kind::Block, hand.blocked)] {
            let apps: Vec<App> = ids
                .iter()
                .filter(|id| wanted.iter().any(|a| &a.id == *id) != (kind == Kind::Block))
                .filter(|id| !later.iter().any(|c| c.apps.iter().any(|a| &a.id == *id)))
                .map(|id| named(id, &row.wanted))
                .collect();
            if apps.is_empty() {
                continue;
            }
            version = log(&mut tx, device, kind, &apps, None).await?;
            wanted.retain(|w| !apps.iter().any(|a| a.id == w.id));
            if kind == Kind::Block {
                wanted.extend(apps);
            }
        }
    }
    if fresh {
        sqlx::query(
            "INSERT INTO phone_control(device,version,wanted,applied_version,applied_at,reported,reported_at,problem,time_zone,push)
             VALUES($1,$2,$3,$4,$5,$6,$5,$7,$8,$9)
             ON CONFLICT(device) DO UPDATE SET version=excluded.version, wanted=excluded.wanted,
              applied_at=CASE WHEN applied_version=excluded.applied_version THEN applied_at ELSE excluded.applied_at END,
              applied_version=excluded.applied_version, reported=excluded.reported, reported_at=excluded.reported_at,
              problem=excluded.problem, time_zone=excluded.time_zone, push=excluded.push",
        )
        .bind(device)
        .bind(version)
        .bind(Json(&wanted))
        .bind(r.applied)
        .bind(now)
        .bind(Json(&r.blocked))
        .bind(r.problem)
        .bind(&r.time_zone)
        .bind(r.push.map(Json))
        .execute(&mut *tx)
        .await?;
    }
    let changes = match r.since {
        Some(since) => {
            sqlx::query_as("SELECT * FROM control_log WHERE device=$1 AND id>$2 AND asked_by IS NOT NULL ORDER BY id")
                .bind(device)
                .bind(since)
                .fetch_all(&mut *tx)
                .await?
        }
        None => vec![],
    };
    tx.commit().await?;
    REPORTED.notify_waiters();
    Ok(Wanted {
        version,
        blocked: wanted,
        changes,
    })
}

/// Forget an address Apple says is gone, unless the phone has sent a new one since.
pub async fn forget_push(store: &Store, device: &str, token: &str) -> Result<()> {
    let mut tx = store.begin_write().await?;
    sqlx::query("UPDATE phone_control SET push=NULL WHERE device=$1 AND push->>'token'=$2")
        .bind(device)
        .bind(token)
        .execute(&mut *tx)
        .await?;
    tx.commit().await?;
    Ok(())
}

/// Wait for the phone to report on this change, for at most `limit`.
pub async fn wait(store: &Store, device: &str, id: i64, limit: Duration) -> Result<()> {
    let deadline = tokio::time::Instant::now() + limit;
    loop {
        // Listen before looking, so a report between the two is not missed.
        let reported = REPORTED.notified();
        tokio::pin!(reported);
        reported.as_mut().enable();
        if load(store, device)
            .await?
            .is_none_or(|c| c.applied_version >= id)
            || tokio::time::timeout_at(deadline, reported).await.is_err()
        {
            return Ok(());
        }
    }
}
