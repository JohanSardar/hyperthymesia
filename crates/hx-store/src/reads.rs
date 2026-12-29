//! Reads used by the server. Access policy and presentation stay with callers.
use super::*;
use sqlx::Result;
#[derive(Debug, sqlx::FromRow)]
pub struct CanonicalRevision {
    pub id: i64,
    pub input_generation: i64,
    pub interpretation: Value,
    pub has_agent_run: bool,
    #[sqlx(json)]
    pub input_namespaces: Vec<String>,
    #[sqlx(try_from = "Ts")]
    pub start_at: DateTime<Utc>,
    #[sqlx(try_from = "Ts")]
    pub end_at: DateTime<Utc>,
}
#[derive(Debug, sqlx::FromRow)]
pub struct RevisionRun {
    pub agent_run: Value,
    #[sqlx(json)]
    pub input_namespaces: Vec<String>,
    pub interpretation: Value,
}
#[derive(Debug, sqlx::FromRow)]
pub struct SourceRecord {
    pub id: i64,
    pub envelope: Value,
}
pub type PriorRevision = WindowRevision;
/// A written page with the window it covers.
#[derive(Debug, sqlx::FromRow)]
pub struct WindowRevision {
    pub id: i64,
    pub interpretation: Value,
    #[sqlx(json)]
    pub input_namespaces: Vec<String>,
    #[sqlx(try_from = "Ts")]
    pub start_at: DateTime<Utc>,
    #[sqlx(try_from = "Ts")]
    pub end_at: DateTime<Utc>,
}
/// One row of a paged scan, with the position to continue after.
#[derive(Debug, sqlx::FromRow)]
pub struct ScanRecord {
    pub id: i64,
    #[sqlx(try_from = "Ts")]
    pub received_at: DateTime<Utc>,
    pub envelope: Value,
    pub source_start: i64,
}
#[derive(Debug, sqlx::FromRow)]
pub struct EntityAssertion {
    pub entity: String,
    pub assertion: Value,
    #[sqlx(json)]
    pub evidence: Vec<i64>,
}
#[derive(Debug, sqlx::FromRow)]
pub struct EventRecord {
    pub id: i64,
    #[sqlx(try_from = "Ts")]
    pub received_at: DateTime<Utc>,
    pub envelope: Value,
}
impl Store {
    pub async fn digest_records(
        &self,
        start: DateTime<Utc>,
        end: DateTime<Utc>,
    ) -> Result<Vec<EventRecord>> {
        sqlx::query_as("WITH candidates AS (SELECT connector_instance,source_key FROM events WHERE source_start<$2 AND coalesce(source_end,source_start)>=$1) SELECT e.id,e.received_at,e.envelope FROM events e JOIN (SELECT DISTINCT connector_instance,source_key FROM candidates) c USING (connector_instance,source_key) ORDER BY e.source_start,e.id").bind(Ts::from(start)).bind(Ts::from(end)).fetch_all(&self.pool).await
    }
    /// Owner-facing historical lookup. Agent tools must use source_envelope_for_run.
    pub async fn source_envelope(&self, id: i64) -> Result<Option<Value>> {
        self.source_envelope_with_live_run(id, None).await
    }
    /// Historical disclosure only. Return the original envelope keyed by the
    /// cited ID (not the still's ID); never admit these snapshots to a run.
    pub async fn historical_sources(&self, ids: &[i64]) -> Result<Vec<SourceRecord>> {
        sqlx::query_as(
            "WITH cited AS (SELECT value FROM json_each($1))
             SELECT id,envelope FROM events WHERE id IN cited
             UNION ALL SELECT d.id,e.envelope FROM ocr_evidence d
                 JOIN events e ON e.id=d.source_event_id WHERE d.id IN cited
             UNION ALL SELECT id,envelope FROM live_snapshots WHERE id IN cited",
        )
        .bind(sqlx::types::Json(ids))
        .fetch_all(&self.pool)
        .await
    }
    pub async fn source_envelope_for_run(
        &self,
        id: i64,
        run_token: ulid::Ulid,
    ) -> Result<Option<Value>> {
        self.source_envelope_with_live_run(id, Some(run_token))
            .await
    }
    async fn source_envelope_with_live_run(
        &self,
        id: i64,
        run_token: Option<ulid::Ulid>,
    ) -> Result<Option<Value>> {
        sqlx::query_scalar("SELECT envelope FROM events WHERE id=$1 UNION ALL SELECT e.envelope FROM ocr_evidence d JOIN events e ON e.id=d.source_event_id WHERE d.id=$1 UNION ALL SELECT envelope FROM live_snapshots WHERE id=$1 AND ($2 IS NULL OR run_token=$2)").bind(id).bind(run_token.map(|token| token.to_string())).fetch_optional(&self.pool).await
    }
    /// Every record overlapping `[start, end)`, read a page at a time so a
    /// busy range is read whole.
    pub async fn attention_records(
        &self,
        start: DateTime<Utc>,
        end: DateTime<Utc>,
    ) -> Result<Vec<EventRecord>> {
        let mut out = Vec::new();
        let mut after = None;
        loop {
            let page = self.records_page(start, end, after).await?;
            let last = page.last().map(|row| (row.source_start, row.id));
            let full = page.len() == Self::SCAN_PAGE;
            out.extend(page.into_iter().map(|row| EventRecord {
                id: row.id,
                received_at: row.received_at,
                envelope: row.envelope,
            }));
            match last {
                Some(last) if full => after = Some(last),
                _ => return Ok(out),
            }
        }
    }
    /// Rows a paged scan reads at once.
    pub const SCAN_PAGE: usize = 2000;
    /// One page of the records overlapping `[start, end)` in time order,
    /// starting after the position of the last row already read.
    pub async fn records_page(
        &self,
        start: DateTime<Utc>,
        end: DateTime<Utc>,
        after: Option<(i64, i64)>,
    ) -> Result<Vec<ScanRecord>> {
        let (after_start, after_id) = after.unwrap_or((i64::MIN, i64::MIN));
        sqlx::query_as("SELECT id,received_at,envelope,source_start FROM events WHERE source_start<$2 AND coalesce(source_end,source_start)>=$1 AND (source_start>$3 OR (source_start=$3 AND id>$4)) ORDER BY source_start,id LIMIT $5").bind(Ts::from(start)).bind(Ts::from(end)).bind(after_start).bind(after_id).bind(Self::SCAN_PAGE as i64).fetch_all(&self.pool).await
    }
    pub async fn exploration_records(
        &self,
        start: DateTime<Utc>,
        end: DateTime<Utc>,
    ) -> Result<Vec<EventRecord>> {
        sqlx::query_as("SELECT id,received_at,envelope FROM events WHERE source_start<$2 AND coalesce(source_end,source_start)>=$1 ORDER BY source_start,id LIMIT 2000").bind(Ts::from(start)).bind(Ts::from(end)).fetch_all(&self.pool).await
    }
    pub async fn records_by_ids(&self, ids: &[i64]) -> Result<Vec<EventRecord>> {
        sqlx::query_as(
            "SELECT id,received_at,envelope FROM events WHERE id IN (SELECT value FROM json_each($1)) ORDER BY source_start,id",
        ).bind(sqlx::types::Json(ids)).fetch_all(&self.pool).await
    }
    pub async fn recent_entity_assertions(&self) -> Result<Vec<EntityAssertion>> {
        sqlx::query_as(
            "SELECT entity,assertion,evidence FROM entity_assertions ORDER BY id DESC LIMIT 100",
        )
        .fetch_all(&self.pool)
        .await
    }
    pub async fn latest_source_start(&self, ids: &[i64]) -> Result<Option<DateTime<Utc>>> {
        sqlx::query_scalar::<_, Option<Ts>>(
            "SELECT max(source_start) FROM events WHERE id IN (SELECT value FROM json_each($1))",
        )
        .bind(sqlx::types::Json(ids))
        .fetch_one(&self.pool)
        .await
        .map(|at| at.map(DateTime::<Utc>::from))
    }
    pub async fn prior_revisions(&self, before: DateTime<Utc>) -> Result<Vec<PriorRevision>> {
        sqlx::query_as("SELECT r.id,r.interpretation,r.input_namespaces,w.start_at,w.end_at FROM windows w JOIN revisions r ON r.id=w.canonical_revision WHERE w.end_at<=$1 AND w.end_at>$1-57600000000 ORDER BY w.end_at DESC LIMIT 32").bind(Ts::from(before)).fetch_all(&self.pool).await
    }
    /// Bound the number of revisions whose citations are resolved together.
    pub const REVISION_PAGE: usize = 32;

    /// Canonical candidates, not authorized labels. Fixed-duration windows have
    /// a unique, indexed start time; seek strictly behind the last one returned.
    pub async fn project_candidates(
        &self,
        before: DateTime<Utc>,
        after: Option<DateTime<Utc>>,
    ) -> Result<Vec<WindowRevision>> {
        sqlx::query_as(
            "SELECT r.id,r.interpretation,r.input_namespaces,w.start_at,w.end_at
             FROM windows w JOIN revisions r ON r.id=w.canonical_revision
             WHERE w.end_at <= $1 AND w.start_at < $2 AND EXISTS (
                 SELECT 1 FROM json_each(r.interpretation, '$.episodes') e
                 WHERE e.type='object' AND json_type(e.value, '$.project')='text'
                   AND trim(e.value->>'$.project', $3) <> ''
             ) ORDER BY w.start_at DESC LIMIT $4",
        )
        .bind(Ts::from(before))
        .bind(Ts::from(after.unwrap_or(before)))
        // SQLite trim defaults to ASCII space only. Match str::trim's
        // Unicode White_Space set, including tabs and non-breaking spaces.
        .bind(concat!(
            " \t\n\r\x0b\x0c\u{85}\u{a0}\u{1680}",
            "\u{2000}\u{2001}\u{2002}\u{2003}\u{2004}\u{2005}\u{2006}",
            "\u{2007}\u{2008}\u{2009}\u{200a}\u{2028}\u{2029}\u{202f}\u{205f}\u{3000}"
        ))
        .bind(Self::REVISION_PAGE as i64)
        .fetch_all(&self.pool)
        .await
    }
    /// Written pages for windows ending at or before `before`, newest first,
    /// with no limit on how far back they reach.
    pub async fn revisions_before(
        &self,
        before: DateTime<Utc>,
        limit: i64,
    ) -> Result<Vec<WindowRevision>> {
        sqlx::query_as("SELECT r.id,r.interpretation,r.input_namespaces,w.start_at,w.end_at FROM windows w JOIN revisions r ON r.id=w.canonical_revision WHERE w.end_at<=$1 ORDER BY w.end_at DESC LIMIT $2").bind(Ts::from(before)).bind(limit).fetch_all(&self.pool).await
    }
    /// Resolve input provenance without loading payloads. Only context-only
    /// reads may omit the run token and include historical live snapshots.
    pub async fn source_namespaces(
        &self,
        ids: &[i64],
        run_token: Option<ulid::Ulid>,
    ) -> Result<Vec<String>> {
        Ok(self
            .citation_namespaces(ids, run_token)
            .await?
            .into_iter()
            .map(|(_, ns)| ns)
            .collect())
    }

    pub async fn citation_namespaces(
        &self,
        ids: &[i64],
        run_token: Option<ulid::Ulid>,
    ) -> Result<Vec<(i64, String)>> {
        sqlx::query_as(
            "WITH cited AS (SELECT value FROM json_each($1))
             SELECT id,connector_instance FROM events WHERE id IN cited
             UNION ALL SELECT d.id,e.connector_instance FROM ocr_evidence d
                 JOIN events e ON e.id=d.source_event_id WHERE d.id IN cited
             UNION ALL SELECT id,connector_instance FROM live_snapshots
                 WHERE id IN cited AND ($2 IS NULL OR run_token=$2)",
        )
        .bind(sqlx::types::Json(ids))
        .bind(run_token.map(|token| token.to_string()))
        .fetch_all(&self.pool)
        .await
    }
    /// Owner/context-only historical lookup. Citable tool results use the run variant.
    pub async fn source_namespace(&self, id: i64) -> Result<Option<String>> {
        self.source_namespace_with_live_run(id, None).await
    }
    pub async fn source_namespace_for_run(
        &self,
        id: i64,
        run_token: ulid::Ulid,
    ) -> Result<Option<String>> {
        self.source_namespace_with_live_run(id, Some(run_token))
            .await
    }
    async fn source_namespace_with_live_run(
        &self,
        id: i64,
        run_token: Option<ulid::Ulid>,
    ) -> Result<Option<String>> {
        sqlx::query_scalar("SELECT connector_instance FROM events WHERE id=$1 UNION ALL SELECT e.connector_instance FROM ocr_evidence d JOIN events e ON e.id=d.source_event_id WHERE d.id=$1 UNION ALL SELECT connector_instance FROM live_snapshots WHERE id=$1 AND ($2 IS NULL OR run_token=$2)").bind(id).bind(run_token.map(|token| token.to_string())).fetch_optional(&self.pool).await
    }
    pub async fn recent_source_records(&self) -> Result<Vec<SourceRecord>> {
        // Seek the next kind within this connector, then the next connector.
        // A single tuple inequality only seeks the first index column in SQLite
        // and still walks every earlier kind's history within that connector.
        sqlx::query_as("WITH RECURSIVE latest(id,connector_instance,kind) AS (
            SELECT id,connector_instance,kind FROM (SELECT id,connector_instance,kind FROM events INDEXED BY events_recent_source ORDER BY connector_instance,kind,source_start DESC,id DESC LIMIT 1)
            UNION ALL
            SELECT e.id,e.connector_instance,e.kind FROM latest previous JOIN events e ON e.id=coalesce((SELECT id FROM events INDEXED BY events_recent_source WHERE connector_instance=previous.connector_instance AND kind>previous.kind ORDER BY kind,source_start DESC,id DESC LIMIT 1),(SELECT id FROM events INDEXED BY events_recent_source WHERE connector_instance>previous.connector_instance ORDER BY connector_instance,kind,source_start DESC,id DESC LIMIT 1)) LIMIT 2000
        ) SELECT e.id,e.envelope FROM latest JOIN events e ON e.id=latest.id ORDER BY latest.connector_instance,latest.kind").fetch_all(&self.pool).await
    }
    pub async fn owner_utc_offset(&self) -> Result<Option<i32>> {
        sqlx::query_scalar(
        "SELECT envelope->'time'->>'utc_offset_min' FROM events WHERE envelope->'time'->>'utc_offset_min' IS NOT NULL ORDER BY id DESC LIMIT 1",
    ).fetch_optional(&self.pool).await
    }
    /// The UTC offset, in minutes, recorded nearest before `at`.
    pub async fn owner_utc_offset_at(&self, at: DateTime<Utc>) -> Result<Option<i32>> {
        sqlx::query_scalar(
        "SELECT envelope->'time'->>'utc_offset_min' FROM events WHERE source_start<$1 AND envelope->'time'->>'utc_offset_min' IS NOT NULL ORDER BY source_start DESC LIMIT 1",
    ).bind(Ts::from(at)).fetch_optional(&self.pool).await
    }
    pub async fn revision_run(&self, revision: i64) -> Result<Option<RevisionRun>> {
        sqlx::query_as("SELECT agent_run,input_namespaces,interpretation FROM revisions WHERE id=$1 AND agent_run IS NOT NULL").bind(revision).fetch_optional(&self.pool).await
    }
    pub async fn blob_allowed(&self, sha: &str, prefixes: &[String]) -> Result<bool> {
        sqlx::query_scalar("SELECT EXISTS(SELECT 1 FROM event_blobs eb JOIN events e ON e.id=eb.event_id WHERE eb.sha256=$1 AND EXISTS(SELECT 1 FROM json_each($2) p WHERE substr(e.connector_instance,1,length(p.value))=p.value))").bind(sha).bind(sqlx::types::Json(prefixes)).fetch_one(&self.pool).await
    }
    pub async fn blob_published(&self, sha: &str) -> Result<bool> {
        sqlx::query_scalar("SELECT published FROM blobs WHERE sha256=$1")
            .bind(sha)
            .fetch_one(&self.pool)
            .await
    }
    pub async fn canonical_revisions(
        &self,
        start: DateTime<Utc>,
        end: DateTime<Utc>,
        prefixes: &[String],
    ) -> Result<Vec<CanonicalRevision>> {
        sqlx::query_as("SELECT r.id,r.input_generation,r.interpretation,r.input_namespaces,r.agent_run IS NOT NULL AS has_agent_run,w.start_at,w.end_at FROM windows w JOIN revisions r ON r.id=w.canonical_revision WHERE w.start_at<$2 AND w.end_at>$1 AND NOT EXISTS(SELECT 1 FROM json_each(r.input_namespaces) n WHERE NOT EXISTS(SELECT 1 FROM json_each($3) p WHERE substr(n.value,1,length(p.value))=p.value)) ORDER BY w.start_at").bind(Ts::from(start)).bind(Ts::from(end)).bind(sqlx::types::Json(prefixes)).fetch_all(&self.pool).await
    }
    pub async fn visible_entities(&self, raw: bool, prefixes: &[String]) -> Result<Vec<Value>> {
        sqlx::query_scalar("SELECT json_object('id',a.id,'entity',a.entity,'assertion',json(a.assertion),'evidence',json(a.evidence)) FROM entity_assertions a WHERE ($1 OR sensitivity='normal') AND NOT EXISTS(SELECT 1 FROM events e WHERE e.id IN (SELECT value FROM json_each(a.evidence)) AND NOT EXISTS(SELECT 1 FROM json_each($2) p WHERE substr(e.connector_instance,1,length(p.value))=p.value))").bind(raw).bind(sqlx::types::Json(prefixes)).fetch_all(&self.pool).await
    }
}

impl Store {
    /// Committed ingest order, including connector pulls that bypass HTTP ingest.
    pub async fn entry_log(
        &self,
        after: Option<i64>,
        prefixes: &[String],
    ) -> Result<Vec<EventRecord>> {
        let order = if after.is_none() { "DESC" } else { "ASC" };
        let mut query = sqlx::QueryBuilder::new(
            "SELECT id,received_at,envelope FROM events e WHERE id>$1 AND EXISTS(SELECT 1 FROM json_each($2) p WHERE e.connector_instance=p.value OR (substr(e.connector_instance,1,length(p.value))=p.value AND (p.value='' OR substr(p.value,-1)=':' OR substr(e.connector_instance,length(p.value)+1,1)=':'))) ORDER BY id ",
        );
        query.push(order).push(" LIMIT 100");
        let mut rows = query
            .build_query_as::<EventRecord>()
            .bind(after.unwrap_or(0))
            .bind(sqlx::types::Json(prefixes))
            .fetch_all(&self.pool)
            .await?;
        if after.is_none() {
            rows.reverse();
        }
        Ok(rows)
    }

    pub async fn today_figures(
        &self,
        start: DateTime<Utc>,
        end: DateTime<Utc>,
        prefixes: &[String],
    ) -> Result<Value> {
        let (entries, active): (i64, i64) = sqlx::query_as(
            "SELECT count(*),count(DISTINCT connector_instance) FROM events e WHERE received_at >= $1 AND received_at < $2 AND EXISTS(SELECT 1 FROM json_each($3) p WHERE e.connector_instance=p.value OR (substr(e.connector_instance,1,length(p.value))=p.value AND (p.value='' OR substr(p.value,-1)=':' OR substr(e.connector_instance,length(p.value)+1,1)=':')))",
        ).bind(Ts::from(start)).bind(Ts::from(end)).bind(sqlx::types::Json(prefixes)).fetch_one(&self.pool).await?;
        let last: Option<Ts> = sqlx::query_scalar(
            "SELECT max(last_pull_at) FROM sources s WHERE EXISTS(SELECT 1 FROM json_each($1) p WHERE s.connector_instance=p.value OR (substr(s.connector_instance,1,length(p.value))=p.value AND (p.value='' OR substr(p.value,-1)=':' OR substr(s.connector_instance,length(p.value)+1,1)=':')))",
        ).bind(sqlx::types::Json(prefixes)).fetch_one(&self.pool).await?;
        Ok(
            json!({"entries_today": entries, "active_sources": active, "last_pull_at": last.map(DateTime::<Utc>::from), "start":start, "end":end}),
        )
    }
}

/// One line of the app's day list: how much the Mac recorded on a local day.
#[derive(Debug, sqlx::FromRow, Serialize)]
pub struct DayCount {
    /// Start of a 15-minute UTC bucket, in Unix seconds.
    pub at: i64,
    pub records: i64,
    pub screen_text: i64,
    pub focus: i64,
}
/// A compile window and whether the AI has written an account of it.
#[derive(Debug, sqlx::FromRow, Serialize)]
pub struct WindowState {
    #[sqlx(try_from = "Ts")]
    pub start: DateTime<Utc>,
    #[sqlx(try_from = "Ts")]
    pub end: DateTime<Utc>,
    pub canonical_revision: Option<i64>,
    pub idle: bool,
}
/// Kind and app of a stored record, for labelling search hits.
#[derive(Debug, sqlx::FromRow, Serialize)]
pub struct RecordBrief {
    pub id: i64,
    pub kind: String,
    pub connector_instance: String,
    pub app: Option<String>,
    pub title: Option<String>,
}

impl Store {
    /// Record counts per 15-minute UTC bucket, oldest first, for connectors the
    /// prefixes allow (same boundary rule as `Token::allows`). Clients group the
    /// buckets into local days with their own time zone rules.
    pub async fn day_counts(&self, prefixes: &[String]) -> Result<Vec<DayCount>> {
        sqlx::query_as("SELECT source_start/900000000*900 AS at, count(*) AS records, sum(kind='text.snapshot') AS screen_text, sum(kind='focus.span') AS focus FROM events e WHERE EXISTS(SELECT 1 FROM json_each($1) p WHERE substr(e.connector_instance,1,length(p.value))=p.value AND (length(e.connector_instance)=length(p.value) OR p.value='' OR substr(p.value,-1)=':' OR substr(e.connector_instance,length(p.value)+1,1)=':')) GROUP BY at ORDER BY at")
            .bind(sqlx::types::Json(prefixes)).fetch_all(&self.pool).await
    }
    pub async fn window_states(
        &self,
        start: DateTime<Utc>,
        end: DateTime<Utc>,
    ) -> Result<Vec<WindowState>> {
        sqlx::query_as("SELECT start_at AS start,end_at AS end,canonical_revision,(canonical_revision IS NULL AND empty_generation IS NOT NULL AND empty_generation=generation) AS idle FROM windows WHERE start_at<$2 AND end_at>$1 ORDER BY start_at")
            .bind(Ts::from(start)).bind(Ts::from(end)).fetch_all(&self.pool).await
    }
    /// Screen text recorded on one device in `[start, end)`: Mac text records,
    /// then OCR text derived from older stills. Oldest first, at most `limit` each.
    pub async fn screen_text_between(
        &self,
        start: DateTime<Utc>,
        end: DateTime<Utc>,
        device: &str,
        limit: i64,
    ) -> Result<Vec<SourceRecord>> {
        let mut rows: Vec<SourceRecord> = sqlx::query_as("SELECT id,envelope FROM events INDEXED BY events_time WHERE source_start>=$1 AND source_start<$2 AND kind='text.snapshot' AND device=$3 ORDER BY source_start,id LIMIT $4")
            .bind(Ts::from(start)).bind(Ts::from(end)).bind(device).bind(limit).fetch_all(&self.pool).await?;
        rows.extend(sqlx::query_as::<_, SourceRecord>("SELECT d.id,d.envelope FROM events e INDEXED BY events_time JOIN ocr_derived d ON d.source_event_id=e.id WHERE e.source_start>=$1 AND e.source_start<$2 AND e.kind='media.still' AND e.device=$3 ORDER BY e.source_start,d.id LIMIT $4")
            .bind(Ts::from(start)).bind(Ts::from(end)).bind(device).bind(limit).fetch_all(&self.pool).await?);
        Ok(rows)
    }
    pub async fn record_briefs(&self, ids: &[i64]) -> Result<Vec<RecordBrief>> {
        sqlx::query_as("SELECT id,kind,connector_instance,coalesce(json_extract(envelope,'$.payload.app_name'),json_extract(envelope,'$.payload.surface'),json_extract(envelope,'$.payload.app_bundle_id')) AS app,json_extract(envelope,'$.payload.window_title') AS title FROM events WHERE id IN (SELECT value FROM json_each($1))")
            .bind(sqlx::types::Json(ids)).fetch_all(&self.pool).await
    }
}
