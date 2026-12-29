use crate::disclosure::{DisclosurePolicy, POLICY_VERSION};
use anyhow::Result;
use chrono::{Duration, Utc};
use hx_compile::Timeline;
use hx_interpret::{EvidenceItem, Provider};
use hx_jobs::{Deferred, Failure, Handler, Job};
use hx_schema::{Interval, Sensitivity};
use hx_store::Store;
use serde_json::json;

pub enum ProviderConfig {
    Stub,
    Fx,
    ClaudeCli { model: String },
}
impl ProviderConfig {
    /// Use fx by default. Synthetic development must explicitly select `stub`.
    pub fn from_env() -> Self {
        match std::env::var("HX_PROVIDER").as_deref() {
            Ok("fx") => Self::Fx,
            Ok("claude") => Self::ClaudeCli {
                model: std::env::var("HX_MODEL").unwrap_or_else(|_| "sonnet".into()),
            },
            Ok("stub") => Self::Stub,
            _ => Self::Fx,
        }
    }
}
pub enum AnyProvider {
    Stub(StubProvider),
    Fx,
    ClaudeCli(hx_interpret::providers::ClaudeCliProvider),
}
impl Provider for AnyProvider {
    fn tool_agent(&self) -> bool {
        matches!(self, Self::Fx | Self::ClaudeCli(_))
    }
    fn name(&self) -> String {
        match self {
            Self::Fx => "fx".into(),
            Self::Stub(p) => p.name(),
            Self::ClaudeCli(p) => p.name(),
        }
    }
    async fn complete(
        &self,
        system: &str,
        user: &str,
    ) -> Result<String, hx_interpret::InterpretError> {
        match self {
            Self::Fx => Err(hx_interpret::InterpretError::Provider(
                "fx requires the server broker".into(),
            )),
            Self::Stub(p) => p.complete(system, user).await,
            Self::ClaudeCli(p) => p.complete(system, user).await,
        }
    }
}
pub fn coordinator_provider(config: ProviderConfig) -> AnyProvider {
    match config {
        ProviderConfig::Fx => AnyProvider::Fx,
        ProviderConfig::Stub => AnyProvider::Stub(StubProvider),
        ProviderConfig::ClaudeCli { model } => {
            AnyProvider::ClaudeCli(hx_interpret::providers::ClaudeCliProvider { model })
        }
    }
}
pub struct StubProvider;
impl Provider for StubProvider {
    fn name(&self) -> String {
        "stub".into()
    }
    async fn complete(
        &self,
        _system: &str,
        _user: &str,
    ) -> Result<String, hx_interpret::InterpretError> {
        Ok(
            json!({"episodes":[],"tasks":[],"summary":"Stub provider: no inferred activity."})
                .to_string(),
        )
    }
}
pub async fn compile_window(store: &Store, w: Interval) -> Result<(Timeline, i64)> {
    let generation = store.generation(w).await?;
    let pending = store.pending_normalization(w).await?;
    if pending > 0 {
        return Err(Deferred::NormalizationPending.into());
    }
    let cached: Option<serde_json::Value> = store
        .cached_timeline(w.start, generation, hx_compile::COMPILER_VERSION)
        .await?;
    if let Some(timeline) = cached {
        return Ok((serde_json::from_value(timeline)?, generation));
    }
    let observations = store.observations(w, true).await?;
    let timeline = hx_compile::compile(&observations, w);
    if !store.save_timeline(&timeline, generation).await? {
        return Err(Deferred::InputChanged.into());
    }
    Ok((timeline, generation))
}
fn is_idle_input_bucket(e: &hx_schema::Envelope) -> bool {
    e.kind.as_str() == "input.bucket"
        && e.payload["keys"].as_u64().unwrap_or(0) == 0
        && e.payload["clicks"].as_u64().unwrap_or(0) == 0
        && e.payload["scroll_events"].as_u64().unwrap_or(0) == 0
        && e.payload["mouse_px"].as_u64().unwrap_or(0) == 0
}

/// Passive device capture (`focus.span`, `text.snapshot`, `media.still`, `media.chunk`,
/// `ocr.text`, `audio.state`) on a device that was locked, asleep, idle, or away for the
/// record's entire presence in `w` is not user activity and must not start an LLM run.
fn passive_capture_while_idle_or_away(
    timeline: &Timeline,
    o: &hx_compile::Observation,
    w: Interval,
) -> bool {
    if !matches!(
        o.envelope.kind.as_str(),
        "focus.span" | "text.snapshot" | "media.still" | "media.chunk" | "ocr.text" | "audio.state"
    ) {
        return false;
    }
    let Some(device) = &o.envelope.device else {
        return false;
    };
    let lane_key = format!("device:{device}");
    let start = o
        .envelope
        .time
        .source_start
        .unwrap_or(o.envelope.time.observed_at);
    let end = o.envelope.time.source_end.unwrap_or(start);
    let Some(span) = (if end > start {
        Interval { start, end }.intersect(&w)
    } else {
        w.contains(start).then_some(Interval { start, end: start })
    }) else {
        return true;
    };
    let covered_by = |lane_kind: &str, labels: &[&str]| {
        let matching: Vec<Interval> = timeline
            .lanes
            .iter()
            .filter(|l| l.id.key == lane_key && l.id.kind == lane_kind)
            .flat_map(|l| &l.intervals)
            .filter(|i| labels.contains(&i.label.as_str()))
            .filter_map(|i| {
                if span.is_empty() {
                    i.interval.contains(span.start).then_some(span)
                } else {
                    i.interval.intersect(&span)
                }
            })
            .collect();
        if span.is_empty() {
            !matching.is_empty()
        } else {
            hx_schema::union_len(&matching) == span.len()
        }
    };
    covered_by(
        "presence",
        &["idle", "locked", "device_asleep", "display_off"],
    ) || covered_by("attention", &["locked_or_asleep", "probably_away"])
}

/// Admission is based on the resolved in-window timeline and the same visible
/// projection fx uses. Lead-in context, housekeeping, idle/away-only windows,
/// and hidden/raw media cannot buy a run.
pub(crate) async fn admit_visible_window(store: &Store, w: Interval) -> Result<bool> {
    admit_window(store, w, false).await
}

async fn admit_window(store: &Store, w: Interval, include_passive: bool) -> Result<bool> {
    let (timeline, generation) = compile_window(store, w).await?;
    let ids: std::collections::HashSet<_> = timeline
        .lanes
        .iter()
        .flat_map(|l| &l.intervals)
        .flat_map(|i| i.evidence.iter().copied())
        .chain(timeline.points.iter().map(|p| p.evidence))
        .chain(
            timeline
                .aggregates
                .iter()
                .flat_map(|a| a.evidence.iter().copied()),
        )
        .collect();
    let broker = crate::mcp::Broker::new(
        store.clone(),
        crate::disclosure::current(store).await?,
        SensitiveEgress::from_env(),
        w,
    );
    for o in store.observations(w, true).await? {
        if ids.contains(&o.id)
            && !matches!(
                o.envelope.kind.as_str(),
                "collector.health" | "clock.calibration" | "presence.span"
            )
            && !is_idle_input_bucket(&o.envelope)
            && (include_passive || !passive_capture_while_idle_or_away(&timeline, &o, w))
            && !broker.project(o.id, &o.envelope).await?.is_empty()
        {
            return Ok(true);
        }
    }
    if !store.finish_empty(w, generation).await? {
        return Err(Deferred::InputChanged.into());
    }
    Ok(false)
}
pub async fn interpret_window<P: Provider>(
    store: &Store,
    w: Interval,
    provider: &P,
) -> Result<bool> {
    manual_interpretation(store, w, provider, false).await
}

pub async fn manual_interpretation<P: Provider>(
    store: &Store,
    w: Interval,
    provider: &P,
    include_passive: bool,
) -> Result<bool> {
    interpret_window_key(
        store,
        w,
        provider,
        false,
        include_passive,
        &format!(
            "manual:{}",
            hx_store::hash(format!("{}:{}", w.start, Utc::now()).as_bytes())
        ),
    )
    .await
}
async fn interpret_window_key<P: Provider>(
    store: &Store,
    w: Interval,
    provider: &P,
    require_settled: bool,
    include_passive: bool,
    output_key: &str,
) -> Result<bool> {
    if !admit_window(store, w, include_passive).await? {
        return Ok(false);
    }
    if provider.tool_agent() {
        return crate::fx::interpret_window_with_settle(
            store,
            w,
            output_key,
            &crate::fx::Config::from_env(),
            require_settled,
        )
        .await;
    }
    let guard = interpretation_guard(store, w).await?;
    let result = async {
        let PreparedInput {
            packet,
            manifest,
            generation,
            namespaces,
        } = prepare_input(store, w, &provider.name()).await?;
        if require_settled {
            ensure_settled(store, w, generation).await?;
        }
        if let Some(stored) = store.canonical_manifest(w.start, generation).await?
            && manifest_identity(&stored) == manifest_identity(&manifest)
        {
            return Ok(false);
        }
        let guarded = GrantChecked {
            store,
            provider,
            namespaces: &namespaces,
            denied: Default::default(),
        };
        let result = hx_interpret::interpret(&packet, &guarded).await;
        // A failed repair normally retains the best answer. A grant failure
        // must instead defer the run, even if an earlier answer was usable.
        if let Some(error) = guarded.denied.into_inner() {
            return Err(error);
        }
        let mut interpretation = result.map_err(|error| {
            let category = match &error {
                hx_interpret::InterpretError::Provider(_) => Failure::Provider,
                hx_interpret::InterpretError::Parse(_) => Failure::ModelOutput,
            };
            anyhow::Error::new(error).context(category)
        })?;
        let failures = hx_interpret::check(&interpretation, &packet);
        if !failures.is_empty() {
            return Err(Failure::EvidenceChecks.into());
        }
        if !packet.prior_episodes.is_empty()
            || interpretation
                .episodes
                .iter()
                .any(|e| e.continues_episode_id.is_some())
        {
            let broker = crate::mcp::Broker::new(
                store.clone(),
                crate::disclosure::current(store).await?,
                SensitiveEgress::from_env(),
                w,
            );
            let (boundary, phone) = broker
                .boundary_context(Interval {
                    start: w.start - hx_store::WINDOW_DURATION,
                    end: w.end,
                })
                .await?;
            hx_interpret::enforce_boundary_continuity_with_support(
                &mut interpretation,
                &packet.prior_episodes,
                &boundary,
                Some(&phone),
            );
        }
        let mut value = serde_json::to_value(interpretation)?;
        value["input_manifest"] = manifest;
        Ok(store
            .publish_disclosed_revision_manifest(w, generation, value, output_key, &namespaces)
            .await
            .map_err(crate::disclosure::publish_error)?
            .1)
    }
    .await;
    drop(guard);
    result
}
/// Only records the server wrote itself. A window the owner has open on this
/// product is the owner's own activity like any other.
pub(crate) fn self_generated(e: &hx_schema::Envelope) -> bool {
    e.connector_instance.as_str().starts_with("hyperthymesia:")
}
struct GrantChecked<'a, P> {
    store: &'a Store,
    provider: &'a P,
    namespaces: &'a [String],
    denied: std::sync::OnceLock<anyhow::Error>,
}

impl<P: Provider> Provider for GrantChecked<'_, P> {
    fn name(&self) -> String {
        self.provider.name()
    }

    async fn complete(
        &self,
        system: &str,
        user: &str,
    ) -> Result<String, hx_interpret::InterpretError> {
        if let Err(error) = ensure_source_grants(self.store, self.namespaces).await {
            let _ = self.denied.set(error);
            return Err(hx_interpret::InterpretError::Provider(
                "source disclosure changed".into(),
            ));
        }
        self.provider.complete(system, user).await
    }
}

/// Historical disclosure can take time. Recheck uncited and inherited source
/// inputs immediately before sending a prompt, not just at publication.
pub(crate) async fn ensure_source_grants(store: &Store, namespaces: &[String]) -> Result<()> {
    if namespaces.iter().any(|ns| ns.starts_with("source:")) {
        let grants = store.source_grants().await?;
        if namespaces
            .iter()
            .any(|ns| ns.starts_with("source:") && !grants.contains(ns))
        {
            return Err(Deferred::InputChanged.into());
        }
    }
    Ok(())
}

pub struct PreparedInput {
    pub packet: hx_interpret::Packet,
    pub manifest: serde_json::Value,
    pub generation: i64,
    pub namespaces: Vec<String>,
}
/// How `sensitive` evidence leaves the server for the LLM. `restricted` evidence never does.
#[derive(Debug, Clone, Copy, PartialEq, Eq, serde::Serialize)]
#[serde(rename_all = "snake_case")]
pub enum SensitiveEgress {
    /// Full text, like `normal` evidence.
    Full,
    /// Kind and time only; hx-interpret replaces the text.
    Redact,
}
impl SensitiveEgress {
    /// `HX_EGRESS_SENSITIVE=redact` withholds sensitive text; the default sends it in full.
    pub fn from_env() -> Self {
        match std::env::var("HX_EGRESS_SENSITIVE").as_deref() {
            Ok("redact") => Self::Redact,
            _ => Self::Full,
        }
    }
}
pub async fn prepare_input(
    store: &Store,
    w: Interval,
    provider_name: &str,
) -> Result<PreparedInput> {
    prepare_input_with(store, w, provider_name, SensitiveEgress::from_env()).await
}
pub async fn prepare_input_with(
    store: &Store,
    w: Interval,
    provider_name: &str,
    sensitive: SensitiveEgress,
) -> Result<PreparedInput> {
    prepare_input_with_policy(
        store,
        w,
        provider_name,
        sensitive,
        &crate::disclosure::current(store).await?,
    )
    .await
}
/// Explicit owner policy for deterministic replay without process-global env changes.
pub async fn prepare_input_with_policy(
    store: &Store,
    w: Interval,
    provider_name: &str,
    sensitive: SensitiveEgress,
    disclosure: &DisclosurePolicy,
) -> Result<PreparedInput> {
    let (_, generation) = compile_window(store, w).await?;
    let expanded = Interval {
        start: w.start - Duration::minutes(30),
        end: w.end,
    };
    let pending = store.pending_normalization(expanded).await?;
    if pending > 0 {
        return Err(Deferred::NormalizationPending.into());
    }
    let observations = store.observations(expanded, true).await?;
    // The store includes revisions outside the range so corrected visits
    // supersede their earlier times. Only include the current phone summary.
    let current_phone: std::collections::BTreeSet<_> = if observations
        .iter()
        .any(|o| o.envelope.kind.as_str() == "phone.activity")
    {
        hx_compile::latest_observations(&observations)
            .into_iter()
            .filter(|o| {
                let e = &o.envelope;
                let start = e.time.source_start.unwrap_or(e.time.observed_at);
                e.kind.as_str() == "phone.activity"
                    && e.connector_instance.as_str().starts_with("ios:")
                    && e.operation != hx_schema::Operation::Delete
                    && start < expanded.end
                    && (start >= expanded.start
                        || e.time.source_end.is_some_and(|end| end > expanded.start))
            })
            .map(|o| o.id)
            .collect()
    } else {
        Default::default()
    };
    let all: Vec<EvidenceItem> = observations
        .iter()
        .filter_map(|o| {
            // Every stored observation passed Store::ingest's token scope and namespace
            // checks. Policy grants apply only inside that authenticated boundary.
            if matches!(o.envelope.kind.as_str(), "policy.gap" | "media.chunk") {
                return None;
            }
            let is_source = o
                .envelope
                .connector_instance
                .as_str()
                .starts_with("source:");
            if is_source && sensitive == SensitiveEgress::Redact {
                return None;
            }
            let effective_class = disclosure.effective_class(&o.envelope);
            let class = match (effective_class, sensitive) {
                (Sensitivity::Normal, _) | (Sensitivity::Sensitive, SensitiveEgress::Full) => {
                    "normal"
                }
                (Sensitivity::Sensitive, SensitiveEgress::Redact) => "sensitive",
                (Sensitivity::Restricted, _) => return None,
            };
            (is_source
                || current_phone.contains(&o.id)
                || hx_schema::kinds::is_core(o.envelope.kind.as_str())
                || o.envelope
                    .connector_instance
                    .as_str()
                    .starts_with("companion:"))
            .then_some((o, class, effective_class))
        })
        .map(|(o, class, effective_class)| EvidenceItem {
            effective_class,
            id: o.id,
            at: o
                .envelope
                .time
                .source_start
                .unwrap_or(o.envelope.time.observed_at),
            kind: format!("{class}:{}", o.envelope.kind),
            text: json!({
                "connector_instance": o.envelope.connector_instance,
                "subject": o.envelope.subject,
                "resource": o.envelope.resource,
                "payload": o.envelope.payload,
            })
            .to_string(),
            self_generated: self_generated(&o.envelope),
        })
        .collect();
    // Stills are lineage sources for OCR text only; their own records never enter the packet.
    let (stills, mut evidence): (Vec<_>, Vec<_>) = all
        .into_iter()
        .partition(|e| e.kind.ends_with(":media.still"));
    evidence.extend(crate::ocr::derived_evidence_for_sources(store, &stills).await?);
    let broker = crate::mcp::Broker::new(store.clone(), disclosure.clone(), sensitive, w);
    let assertions = broker.prior_entities(w.start).await?;
    let entities: Vec<String> = assertions.iter().map(ToString::to_string).collect();
    let prior_ctx = broker.recent_context(w.start, true).await?;
    let projects = broker.project_memory(w.start).await?;
    let evidence_ids: std::collections::HashSet<_> = evidence.iter().map(|e| e.id).collect();
    // Derived OCR IDs refer to stills, not observations with the same ID.
    // Resolve them and inherited entity citations through the source lineage.
    let mut inputs = evidence_ids.clone();
    inputs.extend(
        assertions
            .iter()
            .flat_map(|v| v["evidence"].as_array().into_iter().flatten())
            .filter_map(serde_json::Value::as_i64),
    );
    let inputs: Vec<_> = inputs.into_iter().collect();
    let resolved = store.source_namespaces(&inputs, None).await?;
    if resolved.len() != inputs.len() {
        return Err(Deferred::InputChanged.into());
    }
    let mut namespaces: std::collections::BTreeSet<_> = resolved.into_iter().collect();
    // Compile only the public evidence projection: captured strings never bypass egress policy.
    let safe_observations: Vec<_> = observations
        .into_iter()
        .filter(|o| evidence_ids.contains(&o.id))
        .collect();
    let mut safe_timeline = hx_compile::compile(&safe_observations, expanded);
    safe_timeline.window = w;
    let mut packet = hx_interpret::build_packet_with_budget_prior_and_projects(
        &safe_timeline,
        &evidence,
        &entities,
        &prior_ctx.open_tasks,
        &prior_ctx.continuable_episodes,
        &projects.labels,
        hx_interpret::PacketBudget::default(),
    );
    packet.window = w;
    let timeline_hash = store
        .compiled_timeline_hash(w, generation)
        .await?
        .ok_or(Deferred::InputChanged)?;
    let (mut prior_revision_ids, project_namespaces) = projects.inputs(packet.known_projects.len());
    namespaces.extend(project_namespaces);
    if !packet.prior_episodes.is_empty() || !packet.open_tasks.is_empty() {
        prior_revision_ids.extend(prior_ctx.prior_revision_ids);
        namespaces.extend(prior_ctx.input_namespaces);
    }
    let namespaces: Vec<String> = namespaces.into_iter().collect();
    let prior_revision_ids: Vec<i64> = prior_revision_ids.into_iter().collect();
    let mut manifest = json!({"window":w,"timeline_hash":timeline_hash,"overlap_window":expanded,"input_generation":generation,"compiler_version":hx_compile::COMPILER_VERSION,"normalizer_version":"normalize/v1","prompt_version":hx_interpret::PROMPT_VERSION,"provider":provider_name,"sensitive_egress":sensitive,"disclosure_policy":{"version":POLICY_VERSION,"digest":disclosure.digest(),"policy":disclosure},"packet":packet,"input_namespaces":namespaces,"prior_revision_ids":prior_revision_ids});
    packet.input_digest = hx_store::hash(&serde_json::to_vec(&manifest)?);
    // Informational grants cannot change a packet or run identity.
    if !disclosure.source_grants.is_empty() {
        manifest["source_grants"] = json!(disclosure.source_grants);
    }
    Ok(PreparedInput {
        packet,
        manifest,
        generation,
        namespaces,
    })
}
pub struct Runner<P> {
    pub store: Store,
    pub provider: P,
}
impl<P: Provider> Handler for Runner<P> {
    async fn handle(&self, job: &Job) -> Result<()> {
        match job.kind.as_str() {
            "setup" => crate::setup::run(&self.store, job).await?,
            "pull" => {
                let recipe = job.payload["recipe"]
                    .as_str()
                    .ok_or_else(|| anyhow::anyhow!("pull job requires recipe"))?;
                let report = crate::pull::run(&self.store, recipe, Utc::now()).await?;
                tracing::info!(recipe, ?report, "source pull finished");
            }
            "normalize" => {
                if let Some(id) = job.payload["event_id"].as_i64() {
                    self.store.normalize(id).await?;
                } else {
                    let w = serde_json::from_value(job.payload["window"].clone())?;
                    self.store.normalize_window(w).await?;
                }
            }
            "compile" => {
                let w: Interval = serde_json::from_value(job.payload["window"].clone())?;
                if !admit_visible_window(&self.store, w).await? {
                    return Ok(());
                }
                let (_, generation) = compile_window(&self.store, w).await?;
                let state = self.store.interpretation_state(w).await?;
                self.store
                    .schedule_interpretations(w, generation, &state, interpret_settle_s())
                    .await?;
            }
            "interpret" => {
                let w: Interval = serde_json::from_value(job.payload["window"].clone())?;
                let revision24 = job.payload["revision24"].as_bool().unwrap_or(false);
                // The owner asked for this window again from the Runs page.
                if job.payload["rerun"].as_bool().unwrap_or(false) {
                    if !admit_visible_window(&self.store, w).await? {
                        return Ok(());
                    }
                    interpret_window_key(
                        &self.store,
                        w,
                        &self.provider,
                        true,
                        false,
                        &format!("rerun:{}:{}", job.id, ulid::Ulid::generate()),
                    )
                    .await?;
                    return Ok(());
                }
                let sweep_day = job
                    .payload
                    .get("sweep_day")
                    .cloned()
                    .map(serde_json::from_value::<chrono::NaiveDate>)
                    .transpose()?;
                if hx_store::manual_windows()?.contains(&w.start.timestamp_micros()) {
                    if let Some(day) = sweep_day {
                        self.store.cancel_unstarted_daily_sweep(w, day).await?;
                        self.store.schedule_daily_sweep(Utc::now()).await?;
                    }
                    return Ok(());
                }
                let ready_at: chrono::DateTime<Utc> = self
                    .store
                    .interpretation_ready_at(w.start, revision24, interpret_settle_s() as f64)
                    .await?;
                if ready_at > Utc::now() {
                    return Err(Deferred::Until(ready_at).into());
                }
                if !admit_visible_window(&self.store, w).await? {
                    if let Some(day) = sweep_day {
                        self.store.cancel_unstarted_daily_sweep(w, day).await?;
                        self.store.schedule_daily_sweep(Utc::now()).await?;
                    }
                    return Ok(());
                }
                let state = self.store.interpretation_state(w).await?;
                ensure_settled(&self.store, w, state.generation).await?;
                if revision24 {
                    // Jobs queued during the grace period may survive prolonged downtime.
                    if Utc::now() >= w.end + Duration::hours(48)
                        || state.revision24_finished
                        || state.canonical_revision.is_none()
                    {
                        return Ok(());
                    }
                    if !state.timeline_changed {
                        self.store.finish_revision24(w, state.generation).await?;
                        return Ok(());
                    }
                } else if let Some(day) = sweep_day {
                    // Rescues without a canonical revision spend the same daily start.
                    if !self.store.start_daily_sweep(w, day).await? {
                        return Ok(());
                    }
                } else if state.canonical_revision.is_some()
                    || Utc::now() >= w.end + Duration::hours(24)
                {
                    // Old first-run jobs, including pre-upgrade retries, cannot
                    // spend outside the capped sweep. Explicit calls bypass this handler.
                    return Ok(());
                }
                let result = interpret_window_key(
                    &self.store,
                    w,
                    &self.provider,
                    true,
                    false,
                    &format!("job:{}:{}", job.id, ulid::Ulid::generate()),
                )
                .await;
                if let (Some(day), Err(error)) = (sweep_day, &result)
                    && matches!(
                        error.downcast_ref::<Deferred>(),
                        Some(
                            Deferred::ProviderBusy
                                | Deferred::Until(_)
                                | Deferred::SpendingLimit(_)
                                | Deferred::NormalizationPending
                        )
                    )
                {
                    self.store.release_daily_sweep(w, day).await?;
                }
                result?;
                if self.store.generation(w).await? != state.generation {
                    return Err(Deferred::InputChanged.into());
                }
                if revision24 {
                    self.store.finish_revision24(w, state.generation).await?;
                }
            }
            _ => return Err(Failure::UnsupportedJob.into()),
        }
        Ok(())
    }
}
pub async fn schedule(store: &Store) -> Result<()> {
    // Retry bounded rounds after a cooldown, including interpretations whose
    // compilation is already clean or whose previous canonical view is stale.
    hx_jobs::revive_window_jobs(store).await?;
    crate::setup::reconcile(store).await?;
    let current = hx_store::window_at(Utc::now() - hx_store::WINDOW_DURATION);
    store.generation(current).await?;
    store.schedule_compilations().await?;
    store.schedule_daily_sweep(Utc::now()).await?;
    crate::pull::schedule(store, Utc::now()).await?;
    Ok(())
}

fn interpret_settle_s() -> i64 {
    std::env::var("HX_INTERPRET_SETTLE_S")
        .ok()
        .and_then(|s| s.parse::<i64>().ok())
        .filter(|s| *s >= 0)
        .unwrap_or(120)
}

// A file lock under the data dir serializes manual runs and lease recovery as well
// as queue workers. Dropping/cancelling the future releases it, including on crashes.
pub(crate) async fn interpretation_guard(
    store: &Store,
    window: Interval,
) -> Result<hx_store::InterpretationGuard> {
    store
        .try_interpretation_guard(window)
        .await?
        .ok_or_else(|| Deferred::ProviderBusy.into())
}

pub(crate) fn manifest_identity(manifest: &serde_json::Value) -> serde_json::Value {
    json!({"input_generation":manifest["input_generation"],
        "prompt_version":manifest["prompt_version"],"provider":manifest["provider"],
        "known_projects":manifest["packet"]["known_projects"],
        "sensitive_egress":manifest["sensitive_egress"],
        "disclosure_policy":{"digest":manifest["disclosure_policy"]["digest"]}})
}

// Recheck after preparing input: ingest/OCR may have raced the queue readiness
// check. Never send a newly prepared generation before its own settle period.
pub(crate) async fn ensure_settled(store: &Store, w: Interval, generation: i64) -> Result<()> {
    let row = store
        .settled_generation(w.start, interpret_settle_s() as f64)
        .await?;
    if row.generation != generation {
        return Err(Deferred::InputChanged.into());
    }
    let ready_at = row.ready_at;
    if ready_at > Utc::now() {
        return Err(Deferred::Until(ready_at).into());
    }
    Ok(())
}
