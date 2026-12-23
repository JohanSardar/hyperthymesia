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

// Domain separation makes a phone pairing code unusable for a Mac or vice versa.
// Preserve existing Mac hashes, including outstanding codes across an upgrade.
fn pair_hash(code: &str, phone: bool) -> String {
    let code = code.to_ascii_lowercase();
    if phone {
        hash(format!("ios:{code}").as_bytes())
    } else {
        hash(code.as_bytes())
    }
}

impl Store {
    pub async fn create_pair_code(&self, name: &str) -> Result<String> {
        self.create_device_code(name, false).await
    }
    pub async fn create_phone_code(&self, name: &str) -> Result<String> {
        self.create_device_code(name, true).await
    }
    async fn create_device_code(&self, name: &str, phone: bool) -> Result<String> {
        ensure!(!name.trim().is_empty(), "a device name is required");
        let code = random_secret()?;
        let mut tx = self.begin_write().await?;
        sqlx::query("INSERT INTO pair_codes(hash,name,expires_at) VALUES($1,$2,$3)")
            .bind(pair_hash(&code, phone))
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
        self.redeem_device_code(code, device_id, false).await
    }
    pub async fn redeem_phone_code(&self, code: &str, device_id: &str) -> Result<Option<String>> {
        self.redeem_device_code(code, device_id, true).await
    }
    async fn redeem_device_code(
        &self,
        code: &str,
        device_id: &str,
        phone: bool,
    ) -> Result<Option<String>> {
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
        let code_hash = pair_hash(code, phone);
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
        let namespaces: &[&str] = if phone {
            &["ios"]
        } else {
            &[
                "macos-agent",
                "macos-media",
                "companion:browser",
                "companion:editor",
                "companion:shell",
            ]
        };
        let prefixes: Vec<_> = namespaces
            .iter()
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
    /// state. Keep account ownership, revocations and session expiry together.
    pub async fn carry_tokens(prior_state: &Path, restored_state: &Path) -> Result<()> {
        let mut prior = readonly(&prior_state.join("core.sqlite")).await?;
        let tokens: Vec<(String, String, String, String, i64)> =
            sqlx::query_as("SELECT hash,name,prefixes,scopes,revoked FROM device_tokens")
                .fetch_all(&mut prior)
                .await?;
        let accounts: bool = sqlx::query_scalar("SELECT EXISTS(SELECT 1 FROM sqlite_schema WHERE name='account_owner' AND type='table')")
            .fetch_one(&mut prior).await?;
        let mut sessions: Vec<(String, Option<String>, Option<i64>)> = Vec::new();
        let mut owner: Option<(String, String)> = None;
        if accounts {
            sessions =
                sqlx::query_as("SELECT token_hash,reader_hash,expires_at FROM account_sessions")
                    .fetch_all(&mut prior)
                    .await?;
            owner = sqlx::query_as(
                "SELECT issuer,subject FROM account_owner WHERE subject IS NOT NULL",
            )
            .fetch_optional(&mut prior)
            .await?;
        }
        prior.close().await?;
        if owner.is_some() || !sessions.is_empty() {
            // An older snapshot lacks the session table. Never copy expiring
            // credentials into it as permanent tokens.
            Self::migrate(restored_state).await?.pool.close().await;
        }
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
            if let Some((issuer,subject))=owner {
                sqlx::query("INSERT OR REPLACE INTO account_owner(singleton,issuer,subject) VALUES(1,?,?)")
                    .bind(issuer).bind(subject).execute(&mut *tx).await?;
            }
            for (token,reader,expires) in sessions {
                sqlx::query("INSERT OR REPLACE INTO account_sessions(token_hash,reader_hash,expires_at) VALUES(?,?,?)")
                    .bind(token).bind(reader).bind(expires).execute(&mut *tx).await?;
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
        sqlx::query("UPDATE device_tokens SET revoked=1 WHERE hash=(SELECT reader_hash FROM account_sessions WHERE token_hash=$1)")
            .bind(id).execute(&mut *tx).await?;
        tx.commit().await?;
        Ok(changed)
    }
}
