//! One-use pairing credentials. Raw codes and tokens are returned once, never stored.
use crate::sqlite::readonly;
use crate::{Store, Ts, hash, random_secret, valid_hash};
use anyhow::{Result, ensure};
use chrono::{Duration, Utc};
use serde::Serialize;
use sqlx::{Connection, sqlite::SqliteJournalMode};
use std::path::Path;

/// Safe to display: `id` is a token hash, never the bearer secret.
#[derive(Serialize, sqlx::FromRow)]
pub struct TokenInfo {
    pub id: String,
    pub name: String,
    #[sqlx(json)]
    pub prefixes: Vec<String>,
    #[sqlx(json)]
    pub scopes: Vec<String>,
    pub revoked: bool,
}

/// Safe to display: only code hashes and metadata, with UTC microsecond times.
#[derive(Serialize, sqlx::FromRow)]
pub struct PairCodeInfo {
    pub id: String,
    pub name: String,
    pub expires_at: i64,
    pub used_at: Option<i64>,
    pub revoked: bool,
}

impl Store {
    pub async fn create_pair_code(&self, name: &str) -> Result<String> {
        ensure!(!name.trim().is_empty(), "a device name is required");
        let code = random_secret()?;
        let mut tx = self.begin_write().await?;
        sqlx::query("INSERT INTO pair_codes(hash,name,expires_at) VALUES($1,$2,$3)")
            .bind(hash(code.as_bytes()))
            .bind(name)
            .bind(Ts::from(Utc::now() + Duration::minutes(15)))
            .execute(&mut *tx)
            .await?;
        tx.commit().await?;
        Ok(code)
    }

    /// Reject malformed and obviously unavailable codes without taking a writer.
    /// The unlocked lookup is only a hint: recheck under the writer before
    /// consuming the code or issuing a token. A lost response burns the code.
    pub async fn redeem_pair_code(&self, code: &str, device_id: &str) -> Result<Option<String>> {
        if code.len() != 64
            || !code.bytes().all(|c| c.is_ascii_hexdigit())
            || device_id.is_empty()
            || device_id.len() > 255
            || matches!(device_id, "." | "..")
            || !device_id
                .bytes()
                .all(|b| b.is_ascii_alphanumeric() || b"._-".contains(&b))
        {
            return Ok(None);
        }
        let code_hash = hash(code.to_ascii_lowercase().as_bytes());
        let available: bool = sqlx::query_scalar("SELECT EXISTS(SELECT 1 FROM pair_codes WHERE hash=$1 AND used_at IS NULL AND NOT revoked AND expires_at>$2)")
            .bind(&code_hash).bind(Ts::now()).fetch_one(&self.pool).await?;
        if !available {
            return Ok(None);
        }
        let mut tx = self.begin_write().await?;
        let now = Ts::now();
        let name: Option<String> = sqlx::query_scalar(
            "SELECT name FROM pair_codes WHERE hash=$1 AND used_at IS NULL AND NOT revoked AND expires_at>$2",
        )
        .bind(&code_hash)
        .bind(now)
        .fetch_optional(&mut *tx)
        .await?;
        let Some(name) = name else { return Ok(None) };
        let prefixes: Vec<_> = [
            "macos-agent",
            "macos-media",
            "companion:browser",
            "companion:editor",
            "companion:shell",
        ]
        .into_iter()
        .map(|namespace| format!("{namespace}:{device_id}"))
        .collect();
        // Exact prefix membership, not starts_with: a legacy namespace-wide
        // token doesn't reserve a device. Any live exact prefix does.
        let claimed: bool = sqlx::query_scalar("SELECT EXISTS(SELECT 1 FROM device_tokens t,json_each(t.prefixes) p WHERE NOT t.revoked AND p.value IN (SELECT value FROM json_each($1)))")
            .bind(sqlx::types::Json(&prefixes)).fetch_one(&mut *tx).await?;
        if claimed {
            return Ok(None);
        }
        let secret = random_secret()?;
        let token_hash = hash(secret.as_bytes());
        sqlx::query(
            "INSERT INTO device_tokens(hash,name,prefixes,scopes) VALUES($1,$2,$3,'[\"ingest\"]')",
        )
        .bind(&token_hash)
        .bind(name)
        .bind(sqlx::types::Json(prefixes))
        .execute(&mut *tx)
        .await?;
        sqlx::query("UPDATE pair_codes SET used_at=$2,token_hash=$3 WHERE hash=$1")
            .bind(code_hash)
            .bind(now)
            .bind(token_hash)
            .execute(&mut *tx)
            .await?;
        tx.commit().await?;
        Ok(Some(secret))
    }

    pub async fn list_pair_codes(&self) -> Result<Vec<PairCodeInfo>> {
        Ok(sqlx::query_as("SELECT hash AS id,name,expires_at,used_at,revoked FROM pair_codes ORDER BY expires_at,hash")
            .fetch_all(&self.pool).await?)
    }

    pub async fn revoke_pair_code(&self, id: &str) -> Result<bool> {
        ensure!(valid_hash(id), "use the full code ID from pair list");
        let mut tx = self.begin_write().await?;
        let changed = sqlx::query("UPDATE pair_codes SET revoked=1 WHERE hash=$1")
            .bind(id)
            .execute(&mut *tx)
            .await?
            .rows_affected()
            == 1;
        tx.commit().await?;
        Ok(changed)
    }

    /// API keys and paired devices are credentials, not history: a restore keeps
    /// them as they are now, so a Mac paired after the backup keeps uploading and a
    /// key revoked since stays revoked. Runs before the server opens the restored
    /// state, so it checks no schema version: every version has this table.
    pub async fn carry_tokens(prior_state: &Path, restored_state: &Path) -> Result<()> {
        let mut prior = readonly(&prior_state.join("core.sqlite")).await?;
        let tokens: Vec<(String, String, String, String, i64)> =
            sqlx::query_as("SELECT hash,name,prefixes,scopes,revoked FROM device_tokens")
                .fetch_all(&mut prior)
                .await?;
        prior.close().await?;
        let store =
            Self::connect(&restored_state.join("core.sqlite"), SqliteJournalMode::Wal).await?;
        let result = async {
            let mut tx = store.begin_write().await?;
            for (hash, name, prefixes, scopes, revoked) in tokens {
                sqlx::query(
                    "INSERT INTO device_tokens(hash,name,prefixes,scopes,revoked) VALUES($1,$2,$3,$4,$5) \
                     ON CONFLICT(hash) DO UPDATE SET name=excluded.name, prefixes=excluded.prefixes, scopes=excluded.scopes, revoked=excluded.revoked",
                )
                .bind(hash)
                .bind(name)
                .bind(prefixes)
                .bind(scopes)
                .bind(revoked)
                .execute(&mut *tx)
                .await?;
            }
            tx.commit().await
        }
        .await;
        store.pool.close().await;
        result
    }

    pub async fn list_tokens(&self) -> Result<Vec<TokenInfo>> {
        Ok(sqlx::query_as(
            "SELECT hash AS id,name,prefixes,scopes,revoked FROM device_tokens ORDER BY name,hash",
        )
        .fetch_all(&self.pool)
        .await?)
    }

    /// Use the full ID from `list_tokens`, avoiding ambiguous names or prefixes.
    pub async fn revoke_token(&self, id: &str) -> Result<bool> {
        ensure!(valid_hash(id), "use the full token ID from token list");
        let mut tx = self.begin_write().await?;
        let changed = sqlx::query("UPDATE device_tokens SET revoked=1 WHERE hash=$1")
            .bind(id)
            .execute(&mut *tx)
            .await?
            .rows_affected()
            == 1;
        tx.commit().await?;
        Ok(changed)
    }
}
