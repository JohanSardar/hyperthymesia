use crate::{
    config::{Config, Profile, support_dir},
    envelope::Producer,
    outbox::Outbox,
    policy::Policy,
    upload::LiveUploader,
};
use anyhow::{Context, Result};
use hx_macos_sys::{Focus, NativeEvent};
use hx_schema::{kinds::*, *};
use std::{
    io::{BufRead, Write},
    sync::{
        Arc,
        atomic::{AtomicBool, Ordering},
        mpsc,
    },
    time::{Duration, Instant},
};
#[derive(Default)]
pub struct RunOptions {
    pub dry_run: bool,
    pub duration_s: Option<u64>,
    pub paused: Option<Arc<AtomicBool>>,
    pub stop: Option<Arc<AtomicBool>>,
    pub menu_bar: bool,
}
pub(crate) struct Submission {
    pub envelope: Envelope,
    pub reply: Option<mpsc::SyncSender<bool>>,
    pub focus: Option<Focus>,
    pub secure: bool,
    pub blobs: Vec<(BlobRef, Vec<u8>)>,
}
struct Companion {
    event: CompanionEvent,
    reply: mpsc::SyncSender<bool>,
}
pub fn status() -> Result<serde_json::Value> {
    let cfg = Config::load()?;
    let p = hx_macos_sys::permissions();
    let power = hx_macos_sys::power();
    let latest_health = std::fs::read(support_dir().join("health.json"))
        .ok()
        .and_then(|b| serde_json::from_slice::<serde_json::Value>(&b).ok());
    Ok(
        serde_json::json!({"health":latest_health,"permissions":p,"profile":Profile::select(power,&cfg),"secure_input":hx_macos_sys::secure_input(),"collectors":{"focus":"available","presence":"available","text":if p.accessibility {"available"}else {"permission_denied"},"ui":if p.accessibility && p.input {"available"}else {"permission_denied"},"clock":"available","input":if p.input {"available"}else {"permission_denied"},"media":if p.screen {"not_started"}else {"permission_denied"}}}),
    )
}
pub(crate) fn screen_warning(health: Option<&serde_json::Value>, paused: bool) -> Option<String> {
    if paused {
        return None;
    }
    let media = health?.get("media")?;
    match media["status"].as_str()? {
        "paused" | "stopped" => None,
        "permission_denied" => Some("Screen Recording permission is off. Enable it in System Settings > Privacy & Security > Screen Recording.".into()),
        "failed" => {
            let detail = media["detail"].as_str().unwrap_or("The capture service stopped.");
            let lower = detail.to_lowercase();
            Some(if lower.contains("file") || lower.contains("folder") || lower.contains("writer") || lower.contains("permission denied") || lower.contains("disk") {
                "Cannot save screen text. Check free disk space and app permissions. Retrying automatically.".into()
            } else {
                format!("Screenshot capture stopped: {}. Retrying automatically.", detail.chars().take(180).collect::<String>())
            })
        }
        "running" => {
            let observed = media["observed_at"].as_str().and_then(|s| chrono::DateTime::parse_from_rfc3339(s).ok());
            if observed.is_none_or(|at| (chrono::Utc::now() - at.with_timezone(&chrono::Utc)).num_seconds() >= 55) {
                Some("Screenshot capture is not responding. Waiting for it to recover.".into())
            } else { None }
        }
        _ => None,
    }
}
fn upload_warning(health: &serde_json::Value) -> Option<String> {
    match health["upload"]["dropped"].as_u64()? {
        0 => None,
        n => Some(format!(
            "The server refused {n} records. They are saved on this Mac."
        )),
    }
}
fn save_health(
    dir: &std::path::Path,
    latest: &serde_json::Map<String, serde_json::Value>,
) -> Result<()> {
    std::fs::write(dir.join("health.json.tmp"), serde_json::to_vec(latest)?)?;
    std::fs::rename(dir.join("health.json.tmp"), dir.join("health.json"))?;
    Ok(())
}
fn upload_health(outbox: &Outbox) -> Result<serde_json::Value> {
    let dropped = outbox.dead_letter_count()?;
    Ok(
        serde_json::json!({"collector":"upload","status":if dropped == 0 {"running"} else {"failed"},
        "dropped":dropped,"observed_at":chrono::Utc::now(),
        "detail":if dropped == 0 {None} else {Some("The server refused some records. They are saved locally for inspection.")}}),
    )
}
fn io_worker(
    config: Config,
    rx: tokio::sync::mpsc::Receiver<Submission>,
    stop: Arc<AtomicBool>,
    recording: Arc<AtomicBool>,
    controls: crate::controls::Controls,
) -> Result<()> {
    let result = io_worker_recording(
        config,
        rx,
        stop.clone(),
        support_dir(),
        recording,
        Some(controls),
    );
    if result.is_err() {
        stop.store(true, Ordering::Relaxed);
    }
    result
}
#[cfg(any(test, feature = "e2e-harness"))]
pub(crate) fn io_worker_at(
    config: Config,
    rx: tokio::sync::mpsc::Receiver<Submission>,
    stop: Arc<AtomicBool>,
    dir: std::path::PathBuf,
) -> Result<()> {
    io_worker_recording(config, rx, stop, dir, Arc::new(AtomicBool::new(true)), None)
}
fn io_worker_recording(
    config: Config,
    rx: tokio::sync::mpsc::Receiver<Submission>,
    stop: Arc<AtomicBool>,
    dir: std::path::PathBuf,
    recording: Arc<AtomicBool>,
    controls: Option<crate::controls::Controls>,
) -> Result<()> {
    let rt = tokio::runtime::Runtime::new()?;
    rt.block_on(async move {
        std::fs::create_dir_all(&dir)?;use std::os::unix::fs::PermissionsExt;std::fs::set_permissions(&dir,std::fs::Permissions::from_mode(0o700))?;
        let policy=Policy::new(&config)?;
        let mut outbox=Outbox::open(&dir.join("outbox.sqlite"),config.event_budget_bytes,config.media_budget_bytes)?;
        outbox.reconcile(Producer::new(config.device_id.clone())?.time())?;
        let mut latest_health=serde_json::Map::new();
        latest_health.insert("upload".into(),upload_health(&outbox)?);
        save_health(&dir,&latest_health)?;
        let mut uploader=LiveUploader::new(&config)?;let mut rx=rx;let mut next=tokio::time::Instant::now()+uploader.delay();
        let mut reload = tokio::time::interval(Duration::from_secs(1));
        reload.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Skip);
        let mut background_workers=tokio::task::JoinSet::new();
        if let Some(controls) = controls {
            background_workers.spawn(crate::controls::sync(controls, dir.clone(), config.clone(), recording.clone()));
        }
        loop {tokio::select! {
            _=reload.tick()=>match uploader.reload(&dir) {
                Ok(true) => next=tokio::time::Instant::now(),
                Ok(false) => {},
                Err(e) => eprintln!("cannot reload pairing config: {e}"),
            },
            item=rx.recv()=>match item {Some(Submission {mut envelope,reply,focus,secure,blobs})=>{
                if envelope.kind.as_str()=="collector.health" {envelope.payload["queue_age_ms"]=serde_json::json!(outbox.queue_age_ms()?);
                    if let Some(name)=envelope.payload["collector"].as_str(){let mut payload=envelope.payload.clone();payload["observed_at"]=serde_json::json!(envelope.time.observed_at);latest_health.insert(name.into(),payload);save_health(&dir,&latest_health)?;}
                }
                if !recording.load(Ordering::Relaxed) && envelope.kind.as_str() != "collector.health" {
                    if let Some(reply) = reply { let _=reply.send(true); }
                    continue;
                }
                if let Err(e)=envelope.validate() {eprintln!("dropped invalid {} record: {e}",envelope.kind.as_str());if let Some(reply)=reply {let _=reply.send(false);}continue;}
                let result=crate::policy::persist(&mut outbox,&policy,focus.as_ref(),secure,&envelope,&blobs);if let Some(reply)=reply {let _=reply.send(matches!(&result,Ok(true)));}
                if let Err(e)=result {eprintln!("outbox: {e}");stop.store(true,Ordering::Relaxed);return Err(e);}},None=>break},
            ()=tokio::time::sleep_until(next)=>{
                let sent=uploader.once(&mut outbox).await;
                if let Err(e)=&sent {eprintln!("upload retained for retry: {e}");}
                latest_health.insert("upload".into(),upload_health(&outbox)?);save_health(&dir,&latest_health)?;
                // A backlog from a stretch without the server goes up batch after
                // batch, so the activity behind it arrives without a long wait.
                next=tokio::time::Instant::now()+if matches!(sent, Ok(true)) && outbox.full_batch_waiting()? {Duration::ZERO} else {uploader.delay()};}
        }}
        Ok(())
    })
}
fn socket_listener(
    tx: mpsc::SyncSender<Companion>,
    stop: Arc<AtomicBool>,
) -> Result<std::thread::JoinHandle<()>> {
    use std::os::unix::fs::PermissionsExt;
    use std::os::unix::net::{UnixListener, UnixStream};
    let dir = support_dir();
    std::fs::create_dir_all(&dir)?;
    std::fs::set_permissions(&dir, std::fs::Permissions::from_mode(0o700))?;
    let path = dir.join("agent.sock");
    if path.exists() {
        anyhow::ensure!(UnixStream::connect(&path).is_err(), "agent already running");
        std::fs::remove_file(&path)?;
    }
    let listener = UnixListener::bind(&path)?;
    std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o600))?;
    listener.set_nonblocking(true)?;
    Ok(std::thread::spawn(move || {
        while !stop.load(Ordering::Relaxed) {
            match listener.accept() {
                Ok((mut socket, _)) => {
                    let _ = socket.set_read_timeout(Some(Duration::from_secs(1)));
                    let _ = socket.set_write_timeout(Some(Duration::from_secs(1)));
                    let mut reader = std::io::BufReader::new(match socket.try_clone() {
                        Ok(s) => s,
                        Err(_) => continue,
                    });
                    loop {
                        let mut line = Vec::new();
                        let result = std::io::Read::take(
                            &mut reader,
                            (crate::native_messaging::MAX_FRAME + 1) as u64,
                        )
                        .read_until(b'\n', &mut line);
                        if !matches!(result,Ok(n) if n>0) {
                            break;
                        }
                        if line.len() > crate::native_messaging::MAX_FRAME
                            || line.last() != Some(&b'\n')
                        {
                            let _ =
                                socket.write_all(b"{\"ok\":false,\"error\":\"frame too large\"}\n");
                            break;
                        }
                        let ok = serde_json::from_slice(&line).ok().is_some_and(|event| {
                            let (reply, rx) = mpsc::sync_channel(1);
                            tx.try_send(Companion { event, reply }).is_ok()
                                && rx.recv_timeout(Duration::from_secs(5)).unwrap_or(false)
                        });
                        if writeln!(socket, "{{\"ok\":{ok}}}").is_err() {
                            break;
                        }
                    }
                }
                Err(e) if e.kind() == std::io::ErrorKind::WouldBlock => {
                    std::thread::sleep(Duration::from_millis(50))
                }
                Err(_) => break,
            }
        }
        let _ = std::fs::remove_file(path);
    }))
}
/// Apps such as Chrome answer accessibility queries slowly while busy.
const TITLE_WAIT: Duration = Duration::from_millis(75);
const TITLE_WAIT_ON_SWITCH: Duration = Duration::from_millis(300);

/// A slow answer keeps the open window's last title instead of recording a
/// blank one, which would also split one visit into many untitled spans.
fn resolve_title(
    answer: Option<Option<String>>,
    current: &Focus,
    previous: Option<&Focus>,
) -> Option<String> {
    match answer {
        Some(title) => title,
        None => previous
            .filter(|p| p.pid == current.pid && p.bundle_id == current.bundle_id)
            .and_then(|p| p.title.clone()),
    }
}

fn focus_payload(focus: &Focus, allowed: bool) -> CorePayload {
    CorePayload::FocusSpan(FocusSpan {
        app_bundle_id: if allowed {
            focus.bundle_id.clone()
        } else {
            "excluded".into()
        },
        app_name: if allowed {
            focus.name.clone()
        } else {
            "Policy gap".into()
        },
        window_title: if allowed { focus.title.clone() } else { None },
        pid: if allowed { Some(focus.pid) } else { None },
        display: None,
    })
}
fn health(
    p: &mut Producer,
    collector: &str,
    status: CollectorStatus,
    detail: Option<String>,
    dropped: u64,
) -> Envelope {
    let last = p.last_for(collector);
    p.core(
        format!("health:{collector}:{}", ulid::Ulid::generate()),
        "0",
        Operation::Observe,
        CorePayload::CollectorHealth(CollectorHealth {
            collector: collector.into(),
            status,
            last_sequence: last.map(|v| v.0),
            last_observed_at: last.map(|v| v.1),
            queue_age_ms: Some(0),
            dropped,
            detail,
        }),
    )
}
fn close_span(span: &Envelope, p: &mut Producer) -> Envelope {
    let end = p.time();
    close_span_at(span, p, end)
}
fn close_span_at(span: &Envelope, p: &mut Producer, end: ObservationTime) -> Envelope {
    let mut closed = p.core(
        span.source_key.to_string(),
        "1",
        Operation::Upsert,
        span.core_payload().expect("core span").expect("valid span"),
    );
    closed.time = span.time.clone();
    let uncertain = end
        .source_start
        .zip(span.time.source_start)
        .is_some_and(|(end, start)| end < start)
        || end
            .mono_start
            .as_ref()
            .zip(span.time.mono_start.as_ref())
            .is_some_and(|(end, start)| end.nanos < start.nanos);
    closed.time.source_end = end
        .source_start
        .map(|end| span.time.source_start.map_or(end, |start| end.max(start)));
    closed.time.mono_end = end.mono_start.map(|mut end| {
        if let Some(start) = &span.time.mono_start {
            end.nanos = end.nanos.max(start.nanos);
        }
        end
    });
    if uncertain {
        closed.coverage = Some(Coverage {
            scope: format!("{}:notification_order_uncertain", closed.kind),
            completeness: Completeness::Unknown,
        });
    }
    closed.time.observed_at = end.observed_at;
    closed
}
/// "Until tomorrow" ends at the next local midnight.
fn next_midnight(now: chrono::DateTime<chrono::Utc>) -> chrono::DateTime<chrono::Utc> {
    use chrono::TimeZone;
    let tomorrow = now.with_timezone(&chrono::Local).date_naive() + chrono::Duration::days(1);
    chrono::Local
        .from_local_datetime(&tomorrow.and_hms_opt(0, 0, 0).expect("midnight"))
        .earliest()
        .map_or(now + chrono::Duration::hours(24), |t| {
            t.with_timezone(&chrono::Utc)
        })
}
/// "14:30", "tomorrow" or "tomorrow 09:00", in local time.
fn pause_label(until: chrono::DateTime<chrono::Utc>) -> String {
    let local = until.with_timezone(&chrono::Local);
    let today = chrono::Local::now().date_naive();
    if local.date_naive() == today {
        local.format("%H:%M").to_string()
    } else if until == next_midnight(chrono::Utc::now()) {
        "tomorrow".into()
    } else if local.date_naive() == today + chrono::Duration::days(1) {
        local.format("tomorrow %H:%M").to_string()
    } else {
        local.format("%a %H:%M").to_string()
    }
}
/// Current grants for the app's setup page; never holds content.
fn write_permissions(granted: crate::controls::Granted) {
    let dir = support_dir();
    let value = serde_json::json!({
        "accessibility": granted.accessibility,
        "screen": granted.screen,
        "input": granted.input,
        "at": chrono::Utc::now().to_rfc3339_opts(chrono::SecondsFormat::Secs, true),
    });
    let tmp = dir.join(".permissions.json.tmp");
    let written = serde_json::to_vec(&value)
        .map_err(std::io::Error::other)
        .and_then(|bytes| std::fs::write(&tmp, bytes))
        .and_then(|()| std::fs::rename(&tmp, dir.join("permissions.json")));
    if let Err(error) = written {
        eprintln!("permission state not written: {error}");
    }
}
/// Opens the setup guide for the permissions that are off.
fn fix_permissions(granted: crate::controls::Granted) {
    let steps: Vec<&str> = [
        ("accessibility", granted.accessibility),
        ("input", granted.input),
        ("screen", granted.screen),
    ]
    .into_iter()
    .filter_map(|(id, on)| (!on).then_some(id))
    .collect();
    if !steps.is_empty()
        && let Err(error) = crate::setup::request_guide(&support_dir().join("setup"), &steps)
    {
        eprintln!("cannot start the setup guide: {error}");
    }
}
pub fn run(options: RunOptions) -> Result<()> {
    anyhow::ensure!(
        !cfg!(feature = "e2e-harness"),
        "e2e-harness cannot run capture; use hx-agent-app"
    );
    let cfg = Config::load()?;
    let policy = Policy::new(&cfg)?;
    let mut producer = Producer::new(cfg.device_id.clone())?;
    let main_loop = hx_macos_sys::MainLoop::new().context("capture must run on the main thread")?;
    let stop = options
        .stop
        .unwrap_or_else(|| Arc::new(AtomicBool::new(false)));
    let paused = options
        .paused
        .unwrap_or_else(|| Arc::new(AtomicBool::new(false)));
    let quit_requested = Arc::new(AtomicBool::new(false));
    let controls = crate::controls::Controls::load(&support_dir());
    let mut menu = if options.menu_bar {
        hx_macos_sys::notifications_init();
        hx_macos_sys::MenuBar::new(stop.clone(), quit_requested.clone())
    } else {
        None
    };
    if let Some(menu) = &mut menu {
        menu.set_paired(!cfg.token.is_empty());
        menu.update(None);
    }
    // Nothing but health is recorded until the server's Recording switch is
    // known: its answer, or what it last said when it cannot be reached.
    let recording = Arc::new(AtomicBool::new(options.dry_run));
    let (tx, rx) = tokio::sync::mpsc::channel(1024);
    let (companion_tx, companion_rx) = mpsc::sync_channel(128);
    let socket = if options.dry_run {
        None
    } else {
        Some(socket_listener(companion_tx, stop.clone())?)
    };
    // Own the singleton socket before the I/O worker reconciles a previous run.
    // A rejected duplicate launch must never close a live agent's intervals.
    let worker = if options.dry_run {
        drop(rx);
        None
    } else {
        let cfg = cfg.clone();
        let stop = stop.clone();
        {
            let recording = recording.clone();
            let controls = controls.clone();
            Some(std::thread::spawn(move || {
                io_worker(cfg, rx, stop, recording, controls)
            }))
        }
    };
    let capture_context = Arc::new(std::sync::Mutex::new(None::<Focus>));
    let live_media_health = Arc::new(std::sync::Mutex::new(None));
    let media_stop = stop.clone();
    let media = if options.dry_run {
        None
    } else {
        let tx = tx.clone();
        let cfg = cfg.clone();
        let context = capture_context.clone();
        let paused = paused.clone();
        let live = live_media_health.clone();
        let recording = recording.clone();
        Some(std::thread::spawn(move || {
            crate::media::run(
                cfg,
                tx,
                context,
                crate::media::CaptureSwitch { paused, recording },
                media_stop,
                live,
            )
        }))
    };
    // The Recording switch as this loop acts on it. It follows `recording` only
    // together with the pause and the rules that came in the same answer.
    let switched_on = std::cell::Cell::new(options.dry_run);
    let emit = |envelope: Envelope, reply: Option<mpsc::SyncSender<bool>>| {
        if !switched_on.get() && envelope.kind.as_str() != "collector.health" {
            if let Some(r) = reply {
                let _ = r.send(true);
            }
            Ok(())
        } else if options.dry_run {
            let result = (|| -> Result<()> {
                let mut out = std::io::stdout().lock();
                serde_json::to_writer(&mut out, &envelope)?;
                writeln!(out)?;
                out.flush()?;
                Ok(())
            })();
            if let Some(r) = reply {
                let _ = r.send(result.is_ok());
            }
            result
        } else {
            match tx.try_send(Submission {
                envelope,
                reply,
                focus: capture_context.lock().expect("capture context").clone(),
                secure: hx_macos_sys::secure_input(),
                blobs: vec![],
            }) {
                Ok(()) => Ok(()),
                Err(_) => {
                    anyhow::bail!("capture handoff full; stopping to avoid silent loss")
                }
            }
        }
    };
    let emit_gap = |e: Envelope| -> Result<()> {
        emit(e.clone(), None)?;
        for connector in [
            format!("macos-media:{}", cfg.device_id),
            format!("companion:browser:{}", cfg.device_id),
            format!("companion:editor:{}", cfg.device_id),
            format!("companion:shell:{}", cfg.device_id),
        ] {
            let mut copy = e.clone();
            copy.observation_id = ObservationId::generate();
            copy.connector_instance = ConnectorInstance::new(connector);
            emit(copy, None)?;
        }
        Ok(())
    };
    emit(producer.calibration(), None)?;
    let mut input = hx_macos_sys::InputTap::start();
    let start = Instant::now();
    let mut last_tick = Instant::now() - Duration::from_secs(1);
    let mut last_health = Instant::now() - Duration::from_secs(45);
    let mut last_text_at = Instant::now();
    let mut focus: Option<Focus> = None;
    let mut awaiting_site = false;
    let mut focus_span: Option<Envelope> = None;
    let mut presence_span: Option<Envelope> = None;
    let mut ax_observer: Option<hx_macos_sys::AxObserver> = None;
    let mut locked = hx_macos_sys::session_locked().unwrap_or(false);
    let mut sleeping = false;
    let mut display_off = hx_macos_sys::display_asleep();
    let mut last_state = None;
    let mut last_text_hash = String::new();
    let ax = crate::accessibility::Worker::start();
    let mut ax_dropped = 0u64;
    let mut buckets = crate::input::Buckets::new(hx_macos_sys::continuous_nanos());
    let mut policy_gap = crate::gap::PolicyGap::default();
    let mut last_gap_update = Instant::now();
    let mut last_permissions = hx_macos_sys::permissions();
    let mut menu_health_check = Instant::now() - Duration::from_secs(1);
    let mut onboarding = crate::first_run::Onboarding::new(support_dir());
    let mut menu_health = None;
    let mut menu_upload = None;
    // A pause is treated like an excluded app: no app, title, text, clicks,
    // input counts or presence are kept, only the content-free gap marker.
    let mut paused_now = false;
    let mut recorded = options.dry_run;
    let mut was_off = false;
    let mut pause_checked = Instant::now() - Duration::from_secs(1);
    let mut granted_now = crate::controls::Granted::default();
    let mut permissions_written: Option<(crate::controls::Granted, Instant)> = None;
    let mut ax_checked = Instant::now() - Duration::from_secs(5);
    let mut ax_live = true;
    let mut front_app: Option<(String, String)> = None;
    let mut front_site: Option<String> = None;
    let own_bundle = "com.hyperthymesia.agent";
    let result = (|| -> Result<()> {
        while !stop.load(Ordering::Relaxed)
            && options
                .duration_s
                .is_none_or(|s| start.elapsed() < Duration::from_secs(s))
        {
            main_loop.pump(Duration::from_millis(50));
            if media
                .as_ref()
                .is_some_and(std::thread::JoinHandle::is_finished)
            {
                anyhow::bail!("screen capture worker stopped unexpectedly");
            }
            let mut pause_changed = false;
            if let Some(menu) = &mut menu {
                while let Some(request) = menu.take_request() {
                    use hx_macos_sys::MenuRequest::*;
                    let now = chrono::Utc::now();
                    match request {
                        Pause15Minutes => controls.pause(Some(now + chrono::Duration::minutes(15))),
                        PauseHour => controls.pause(Some(now + chrono::Duration::hours(1))),
                        PauseUntilTomorrow => controls.pause(Some(next_midnight(now))),
                        Resume => controls.pause(None),
                        ToggleNeverRecord => {
                            if let Some((bundle, name)) = &front_app {
                                controls.toggle_never_record(bundle, name);
                                pause_changed = true;
                            }
                        }
                        ToggleNeverRecordSite => {
                            if let Some(site) = &front_site {
                                controls.toggle_never_record_site(site);
                                pause_changed = true;
                            }
                        }
                        FixPermissions => fix_permissions(granted_now),
                    }
                    pause_checked = Instant::now() - Duration::from_secs(1);
                }
                match hx_macos_sys::take_notification_click().as_deref() {
                    Some("permissions") => fix_permissions(granted_now),
                    Some(page) => menu.request_page(page),
                    None => {}
                }
                if menu_health_check.elapsed() >= Duration::from_secs(1) {
                    menu_health = live_media_health.lock().expect("screen health").clone();
                    menu_upload = std::fs::read(support_dir().join("health.json"))
                        .ok()
                        .and_then(|bytes| serde_json::from_slice(&bytes).ok())
                        .as_ref()
                        .and_then(upload_warning);
                    menu_health_check = Instant::now();
                }
                let warning = screen_warning(menu_health.as_ref(), paused.load(Ordering::Relaxed))
                    .filter(|_| granted_now.screen)
                    .or_else(|| menu_upload.clone());
                onboarding.update(menu, warning.as_deref());
            }
            let on = recording.load(Ordering::Acquire);
            let starting = on && !recorded;
            if on != switched_on.replace(on) {
                pause_checked = Instant::now() - Duration::from_secs(1);
                if starting {
                    recorded = true;
                    emit(producer.calibration(), None)?;
                    // What was already open while the switch was being asked for
                    // counts, unless the switch was off or the answer brought a
                    // pause or a never-record rule that covers it.
                    let off = was_off || controls.paused_until().is_some();
                    if off
                        || focus.as_ref().is_some_and(|f| {
                            policy.excludes_native(f) || !crate::policy::current_site_allowed(f)
                        })
                    {
                        (focus, focus_span) = (None, None);
                    } else if let Some(f) = &mut focus {
                        // Don't split the span on the next poll if no rule needs its URL.
                        f.url = crate::policy::focus_url(f.url.take(), recorded);
                    }
                    if off {
                        (presence_span, last_state) = (None, None);
                    }
                    for span in [&focus_span, &presence_span].into_iter().flatten() {
                        emit(span.clone(), None)?;
                    }
                }
            }
            if !on {
                was_off = controls.switched_off();
            }
            if pause_checked.elapsed() >= Duration::from_secs(1) {
                pause_checked = Instant::now();
                let until = controls.paused_until();
                if until.is_some() != paused_now {
                    paused_now = until.is_some();
                    paused.store(paused_now, Ordering::Relaxed);
                    pause_changed = true;
                    if paused_now && let Some(span) = presence_span.take() {
                        emit(close_span(&span, &mut producer), None)?;
                    }
                    last_state = None;
                }
                let mut p = hx_macos_sys::permissions();
                // A real query every 5 s catches a revoked Accessibility grant.
                if p.accessibility && ax_checked.elapsed() >= Duration::from_secs(5) {
                    ax_checked = Instant::now();
                    ax_live = hx_macos_sys::accessibility_live();
                }
                p.accessibility &= ax_live;
                let screen_denied = live_media_health
                    .lock()
                    .expect("screen health")
                    .as_ref()
                    .is_some_and(|h| h["status"] == "permission_denied");
                granted_now = crate::controls::Granted {
                    accessibility: p.accessibility,
                    screen: p.screen && !screen_denied,
                    input: p.input,
                };
                // The app's setup page reads this to update its permission cards live.
                if !options.dry_run
                    && permissions_written.is_none_or(|(written, at)| {
                        written != granted_now || at.elapsed() >= Duration::from_secs(30)
                    })
                {
                    permissions_written = Some((granted_now, Instant::now()));
                    write_permissions(granted_now);
                }
                if !options.dry_run {
                    let notify = controls.permission_notices();
                    for name in controls
                        .permissions_seen(granted_now)
                        .into_iter()
                        .filter(|_| notify)
                    {
                        hx_macos_sys::notify(
                            &format!("lost-{name}-{}", ulid::Ulid::generate()),
                            &format!("{name} was turned off"),
                            "Hyperthymesia can’t record your day fully until it’s back on. Click to turn it on.",
                            "permissions",
                        );
                    }
                }
                if let Some(menu) = &mut menu {
                    menu.set_recording(match until {
                        Some(until) => hx_macos_sys::Recording::Paused(pause_label(until)),
                        None if controls.switched_off() => hx_macos_sys::Recording::Off,
                        None => hx_macos_sys::Recording::On,
                    });
                    menu.set_missing(
                        [
                            ("Accessibility", granted_now.accessibility),
                            ("Screen Recording", granted_now.screen),
                            ("Input Monitoring", granted_now.input),
                        ]
                        .into_iter()
                        .filter_map(|(name, on)| (!on).then_some(name))
                        .collect(),
                    );
                    menu.set_app(
                        front_app
                            .as_ref()
                            .map(|(bundle, name)| (name.clone(), controls.never_records(bundle))),
                    );
                    menu.set_site(
                        front_site
                            .as_ref()
                            .map(|site| (site.clone(), controls.never_records_site(site))),
                    );
                }
            }
            if pause_changed {
                // Reopen the focus span under the new rules.
                focus = None;
            }
            let mut changed = ax_observer.as_ref().is_some_and(|o| o.take_changed());
            while let Some(signal) = main_loop.pop() {
                let event = signal.event;
                let mut event_time = producer.time();
                let sample_now = event_time.mono_start.as_ref().expect("native stamp").nanos;
                event_time.source_start = Some(
                    event_time.observed_at
                        - chrono::Duration::nanoseconds(
                            sample_now.saturating_sub(signal.nanos).min(i64::MAX as u64) as i64,
                        ),
                );
                event_time.mono_start.as_mut().expect("native stamp").nanos = signal.nanos;
                match event {
                    NativeEvent::Activation => {
                        changed = true;
                        if let Some(mut activated) = signal.focus {
                            let (title, page) = ax
                                .window(&activated, TITLE_WAIT_ON_SWITCH)
                                .unwrap_or_default();
                            activated.title = title;
                            activated.url = crate::policy::focus_url(page, recorded);
                            if let Some(span) = focus_span.take() {
                                emit(
                                    close_span_at(&span, &mut producer, event_time.clone()),
                                    None,
                                )?;
                            }
                            let allowed = !paused_now && !policy.excludes_native(&activated);
                            if let Some(gap) =
                                policy_gap.observe(!allowed, event_time.clone(), &mut producer)
                            {
                                emit_gap(gap)?;
                            }
                            let mut span = producer.core(
                                format!("focus:{}", ulid::Ulid::generate()),
                                "0",
                                Operation::Upsert,
                                focus_payload(&activated, allowed),
                            );
                            span.time = event_time.clone();
                            if !allowed {
                                span.coverage = Some(Coverage {
                                    scope: "excluded_focus:content_suppressed".into(),
                                    completeness: Completeness::Unknown,
                                });
                            }
                            emit(span.clone(), None)?;
                            focus_span = Some(span);
                            focus = Some(activated);
                            ax_observer = focus.as_ref().and_then(hx_macos_sys::AxObserver::new);
                            last_text_at = Instant::now() - Duration::from_secs(3600);
                            last_text_hash.clear();
                        }
                    }
                    NativeEvent::Lock => locked = true,
                    NativeEvent::Unlock => locked = false,
                    NativeEvent::Sleep => sleeping = true,
                    NativeEvent::Wake => {
                        sleeping = false;
                        buckets.reset(hx_macos_sys::continuous_nanos());
                        emit(producer.calibration(), None)?;
                        input = hx_macos_sys::InputTap::start();
                        ax_observer = focus.as_ref().and_then(hx_macos_sys::AxObserver::new);
                        changed = true;
                    }
                    NativeEvent::DisplaySleep => display_off = true,
                    NativeEvent::DisplayWake => display_off = false,
                    _ => {}
                }
                if matches!(
                    event,
                    NativeEvent::Lock
                        | NativeEvent::Unlock
                        | NativeEvent::Sleep
                        | NativeEvent::Wake
                        | NativeEvent::DisplaySleep
                        | NativeEvent::DisplayWake
                ) {
                    let state = if sleeping {
                        DeviceState::DeviceAsleep
                    } else if locked {
                        DeviceState::Locked
                    } else if display_off {
                        DeviceState::DisplayOff
                    } else if hx_macos_sys::idle_seconds() >= cfg.idle_threshold_s as f64 {
                        DeviceState::Idle
                    } else {
                        DeviceState::Active
                    };
                    if !paused_now && last_state != Some(state) {
                        if let Some(span) = presence_span.take() {
                            emit(
                                close_span_at(&span, &mut producer, event_time.clone()),
                                None,
                            )?;
                        }
                        let mut span = producer.core(
                            format!("presence:{}", ulid::Ulid::generate()),
                            "0",
                            Operation::Upsert,
                            CorePayload::PresenceSpan(PresenceSpan {
                                state,
                                idle_threshold_s: Some(cfg.idle_threshold_s),
                            }),
                        );
                        span.time = event_time;
                        emit(span.clone(), None)?;
                        presence_span = Some(span);
                        last_state = Some(state);
                    }
                }
            }
            let tick = last_tick.elapsed() >= Duration::from_secs(1);
            if tick || changed || starting || awaiting_site {
                awaiting_site = false;
                let mut current = hx_macos_sys::frontmost();
                if let Some(f) = current.as_mut() {
                    let window = ax.window(f, TITLE_WAIT);
                    // An unanswered poll doesn't establish a change of site.
                    // Leave the existing visit open, suspend content and ask
                    // again with a fresh request on the next loop.
                    awaiting_site = window.is_none()
                        && crate::policy::sites_active()
                        && hx_macos_sys::is_browser(&f.bundle_id)
                        && focus.as_ref().is_some_and(|old| {
                            old.pid == f.pid && old.bundle_id == f.bundle_id && old.url.is_some()
                        });
                    let (title, page) = window
                        .map(|(title, page)| (Some(title), page))
                        .unwrap_or_default();
                    f.title = resolve_title(title, f, focus.as_ref());
                    if f.bundle_id != own_bundle && !f.bundle_id.is_empty() {
                        front_app = Some((f.bundle_id.clone(), f.name.clone()));
                        front_site = page
                            .as_deref()
                            .filter(|_| hx_macos_sys::is_browser(&f.bundle_id))
                            .and_then(crate::policy::site_of);
                    }
                    f.url = crate::policy::focus_url(page, recorded);
                }
                // A rule can change while the window stays put. Close the
                // old span under its original policy and reopen it now.
                let allowed = current
                    .as_ref()
                    .is_some_and(|f| !paused_now && policy.allows_focus(f));
                if !awaiting_site
                    && (current != focus || (current.is_some() && allowed == policy_gap.is_open()))
                {
                    if current.is_none()
                        && let Some(gap) = policy_gap.observe(false, producer.time(), &mut producer)
                    {
                        emit_gap(gap)?;
                    }
                    if let Some(span) = focus_span.take() {
                        emit(close_span(&span, &mut producer), None)?;
                    }
                    if let Some(f) = &current {
                        if let Some(gap) =
                            policy_gap.observe(!allowed, producer.time(), &mut producer)
                        {
                            emit_gap(gap)?;
                        }
                        let mut span = producer.core(
                            format!("focus:{}", ulid::Ulid::generate()),
                            "0",
                            Operation::Upsert,
                            focus_payload(f, allowed),
                        );
                        if !allowed {
                            span.coverage = Some(Coverage {
                                scope: "excluded_focus:content_suppressed".into(),
                                completeness: Completeness::Unknown,
                            });
                        }
                        emit(span.clone(), None)?;
                        focus_span = Some(span);
                    }
                    ax_observer = current.as_ref().and_then(hx_macos_sys::AxObserver::new);
                    if let Some(observer) = &ax_observer
                        && !observer.unsupported.is_empty()
                    {
                        emit(
                            health(
                                &mut producer,
                                "text",
                                CollectorStatus::Running,
                                Some(format!(
                                    "AX notification registration errors {:?}; bounded polling remains active",
                                    observer.unsupported
                                )),
                                ax_dropped,
                            ),
                            None,
                        )?;
                    }
                    focus = current;
                    last_text_at = Instant::now() - Duration::from_secs(3600);
                    last_text_hash.clear();
                }
            }
            if tick
                && last_gap_update.elapsed() >= Duration::from_secs(10)
                && let Some(gap) = policy_gap.observe(
                    paused_now || focus.as_ref().is_some_and(|f| policy.excludes_native(f)),
                    producer.time(),
                    &mut producer,
                )
            {
                emit_gap(gap)?;
                last_gap_update = Instant::now();
            }
            let content_allowed = switched_on.get()
                && !awaiting_site
                && !paused.load(Ordering::Relaxed)
                && !locked
                && !sleeping
                && !display_off
                && !hx_macos_sys::secure_input()
                && focus.as_ref().is_some_and(|f| policy.allows_focus(f));
            *capture_context.lock().expect("capture context") =
                if content_allowed { focus.clone() } else { None };
            while let Ok(c) = companion_rx.try_recv() {
                if content_allowed && policy.allows_payload(&c.event.payload) {
                    match producer.companion(c.event) {
                        Ok(e) => emit(e, Some(c.reply))?,
                        Err(_) => {
                            let _ = c.reply.send(false);
                        }
                    }
                } else {
                    let _ = c.reply.send(false);
                }
            }
            let profile = Profile::select(hx_macos_sys::power(), &cfg);
            if content_allowed
                && last_text_at.elapsed() >= Duration::from_secs(profile.screen_text_pace_s())
            {
                last_text_at = Instant::now();
                if let Some(f) = &focus
                    && ax
                        .request
                        .try_send(crate::accessibility::Request::Text(f.clone()))
                        .is_err()
                {
                    ax_dropped += 1;
                }
            }
            while let Ok(sample) = ax.samples.try_recv() {
                if !content_allowed || focus.as_ref() != Some(&sample.focus) {
                    continue;
                }
                let payload = match sample.observation {
                    crate::accessibility::Observation::Text(text) => {
                        let hash = sha256_hex(text.text.as_bytes());
                        if hash == last_text_hash {
                            continue;
                        }
                        last_text_hash = hash.clone();
                        CorePayload::TextSnapshot(TextSnapshot {
                            surface: sample.focus.bundle_id.clone(),
                            source: TextSource::Accessibility,
                            text: text.text,
                            text_sha256: hash,
                            completeness: if text.truncated {
                                Completeness::Truncated
                            } else {
                                Completeness::Partial
                            },
                            visible: None,
                        })
                    }
                    crate::accessibility::Observation::Click(hit, lag) => {
                        CorePayload::UiClick(UiClick {
                            app_bundle_id: sample.focus.bundle_id.clone(),
                            role: hit.role,
                            label: hit.label,
                            sample_lag_ms: lag,
                        })
                    }
                };
                let mut e = producer.core(
                    format!("ax:{}", ulid::Ulid::generate()),
                    "0",
                    Operation::Observe,
                    payload,
                );
                e.time.source_start = Some(sample.observed_at);
                e.time.observed_at = sample.observed_at;
                e.time.mono_start.as_mut().expect("native stamp").nanos = sample.nanos;
                emit(e, None)?;
            }
            if let Some(tap) = &input {
                while let Some(event) = tap.pop() {
                    buckets.push(event);
                    if matches!(event.kind, 1 | 3 | 25)
                        && content_allowed
                        && let Some(f) = &focus
                        && ax
                            .request
                            .try_send(crate::accessibility::Request::Click(f.clone(), event))
                            .is_err()
                    {
                        ax_dropped += 1;
                    }
                }
            }
            if tick {
                last_tick = Instant::now();
                let state = if sleeping {
                    DeviceState::DeviceAsleep
                } else if locked {
                    DeviceState::Locked
                } else if display_off {
                    DeviceState::DisplayOff
                } else if hx_macos_sys::idle_seconds() >= cfg.idle_threshold_s as f64 {
                    DeviceState::Idle
                } else {
                    DeviceState::Active
                };
                if !paused_now && last_state != Some(state) {
                    if let Some(span) = presence_span.take() {
                        emit(close_span(&span, &mut producer), None)?;
                    }
                    let span = producer.core(
                        format!("presence:{}", ulid::Ulid::generate()),
                        "0",
                        Operation::Upsert,
                        CorePayload::PresenceSpan(PresenceSpan {
                            state,
                            idle_threshold_s: Some(cfg.idle_threshold_s),
                        }),
                    );
                    emit(span.clone(), None)?;
                    presence_span = Some(span);
                    last_state = Some(state);
                }
                if input.is_some() {
                    let now = producer.time();
                    let now_nanos = now.mono_start.as_ref().expect("native clock").nanos;
                    for (start, bucket) in buckets.complete(now_nanos) {
                        if paused_now {
                            continue;
                        }
                        let mut e = producer.core(
                            format!(
                                "input:{}:{start}",
                                now.mono_start.as_ref().expect("native clock").boot_id
                            ),
                            "0",
                            Operation::Observe,
                            CorePayload::InputBucket(bucket),
                        );
                        e.time.source_start = Some(
                            now.observed_at
                                - chrono::Duration::nanoseconds((now_nanos - start) as i64),
                        );
                        e.time.source_end = e
                            .time
                            .source_start
                            .map(|s| s + chrono::Duration::seconds(1));
                        let mut stamp = now.mono_start.clone().expect("native clock");
                        stamp.nanos = start;
                        e.time.mono_start = Some(stamp.clone());
                        stamp.nanos += 1_000_000_000;
                        e.time.mono_end = Some(stamp);
                        emit(e, None)?;
                    }
                }
            }
            let permissions = hx_macos_sys::permissions();
            let screen_lost = last_permissions.screen && !permissions.screen;
            // Report revocation even if media is blocked finalizing an encoder.
            if screen_lost && !options.dry_run {
                let mut denied = health(
                    &mut producer,
                    "media",
                    CollectorStatus::PermissionDenied,
                    Some("PermissionDenied: use explicit onboard command".into()),
                    0,
                );
                denied.connector_instance =
                    ConnectorInstance::new(format!("macos-media:{}", cfg.device_id));
                emit(denied, None)?;
            }
            let permission_change = permissions.accessibility != last_permissions.accessibility
                || permissions.input != last_permissions.input
                || permissions.screen != last_permissions.screen;
            if permission_change {
                input = hx_macos_sys::InputTap::start();
                last_permissions = permissions;
            }
            if last_health.elapsed() >= Duration::from_secs(45) || permission_change {
                last_health = Instant::now();
                for (collector, granted, implemented) in [
                    ("focus", true, true),
                    ("presence", true, true),
                    ("text", permissions.accessibility, true),
                    (
                        "ui",
                        permissions.accessibility && permissions.input,
                        input.is_some(),
                    ),
                    ("clock", true, true),
                    ("input", permissions.input, input.is_some()),
                    ("media", permissions.screen, !options.dry_run),
                ] {
                    if collector == "media" && !options.dry_run {
                        continue;
                    }
                    let status = if !granted {
                        CollectorStatus::PermissionDenied
                    } else if !implemented {
                        CollectorStatus::Failed
                    } else if ["text", "ui", "media"].contains(&collector) && !content_allowed {
                        CollectorStatus::Paused
                    } else {
                        CollectorStatus::Running
                    };
                    let detail = if !granted {
                        Some("PermissionDenied: use explicit onboard command".into())
                    } else if !implemented {
                        Some("collector unavailable; no coverage claimed".into())
                    } else if status == CollectorStatus::Paused {
                        Some(
                            "content suppressed by policy, pause, device state or Secure Input"
                                .into(),
                        )
                    } else {
                        None
                    };
                    emit(
                        health(
                            &mut producer,
                            collector,
                            status,
                            detail,
                            if ["focus", "presence"].contains(&collector) {
                                main_loop.dropped()
                            } else if ["text", "ui"].contains(&collector) {
                                ax_dropped + ax.dropped.load(Ordering::Relaxed)
                            } else if collector == "input" {
                                input.as_ref().map_or(0, |t| t.dropped()) + buckets.dropped
                            } else {
                                0
                            },
                        ),
                        None,
                    )?;
                }
            }
        }
        if let Some(gap) = policy_gap.observe(false, producer.time(), &mut producer) {
            emit_gap(gap)?;
        }
        if let Some(span) = focus_span.take() {
            emit(close_span(&span, &mut producer), None)?;
        }
        if let Some(span) = presence_span.take() {
            emit(close_span(&span, &mut producer), None)?;
        }
        Ok(())
    })();
    stop.store(true, Ordering::Relaxed);
    drop(tx);
    drop(input);
    if let Some(t) = socket {
        let _ = t.join();
    }
    if let Some(t) = media {
        let _ = t.join();
    }
    let worker_result = if let Some(t) = worker {
        t.join()
            .map_err(|_| anyhow::anyhow!("I/O worker panicked"))
            .and_then(|r| r)
    } else {
        Ok(())
    };
    if quit_requested.load(Ordering::Relaxed) {
        // launchd's SuccessfulExit=false must see a successful deliberate Quit,
        // even if an encoder or upload failed during shutdown.
        Ok(())
    } else {
        worker_result?;
        result
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn a_slow_title_answer_keeps_the_open_windows_title() {
        let window = |pid, title: Option<&str>| Focus {
            bundle_id: "com.example.browser".into(),
            name: "Synthetic Browser".into(),
            pid,
            title: title.map(Into::into),
            electron: false,
            url: None,
        };
        let open = window(7, Some("Synthetic page"));
        assert_eq!(
            resolve_title(None, &window(7, None), Some(&open)).as_deref(),
            Some("Synthetic page")
        );
        // A real answer wins, including a window that truly has no title.
        assert_eq!(
            resolve_title(Some(None), &window(7, None), Some(&open)),
            None
        );
        assert_eq!(
            resolve_title(
                Some(Some("Next page".into())),
                &window(7, None),
                Some(&open)
            )
            .as_deref(),
            Some("Next page")
        );
        // Another process never inherits the previous title.
        assert_eq!(resolve_title(None, &window(8, None), Some(&open)), None);
    }
    #[test]
    fn open_span_revision_closes_in_native_clock_domain() {
        let mut p = Producer::new("test".into()).unwrap();
        let mut span = p.core(
            "focus:stable",
            "0",
            Operation::Upsert,
            CorePayload::PresenceSpan(PresenceSpan {
                state: DeviceState::Active,
                idle_threshold_s: Some(300),
            }),
        );
        span.time.mono_start.as_mut().unwrap().nanos = 100;
        let mut end = span.time.clone();
        end.mono_start.as_mut().unwrap().nanos = 250;
        end.source_start = end.source_start.map(|t| t + chrono::Duration::seconds(1));
        let closed = close_span_at(&span, &mut p, end);
        assert!(span.time.duration().is_none());
        assert_eq!(closed.source_key, span.source_key);
        assert_eq!(closed.revision.as_str(), "1");
        assert_eq!(closed.time.duration().unwrap().nanos, 150);
        closed.validate().unwrap();
    }
    #[test]
    fn late_notifications_are_marked_uncertain_instead_of_negative_spans() {
        let mut p = Producer::new("test".into()).unwrap();
        let span = p.core(
            "presence:stable",
            "0",
            Operation::Upsert,
            CorePayload::PresenceSpan(PresenceSpan {
                state: DeviceState::Idle,
                idle_threshold_s: Some(300),
            }),
        );
        let mut end = span.time.clone();
        end.source_start = end.source_start.map(|t| t - chrono::Duration::seconds(1));
        end.mono_start.as_mut().unwrap().nanos -= 1;
        let closed = close_span_at(&span, &mut p, end);
        closed.validate().unwrap();
        assert_eq!(closed.time.duration().unwrap().nanos, 0);
        assert_eq!(closed.coverage.unwrap().completeness, Completeness::Unknown);
    }
    #[test]
    fn health_namespaces_map_to_the_real_compilers_collector_coverage() {
        let mut p = Producer::new("test".into()).unwrap();
        let start = p.time().observed_at;
        let namespaces = ["focus", "presence", "input", "ui", "text", "media", "clock"];
        let observations: Vec<_> = namespaces
            .iter()
            .enumerate()
            .map(|(id, namespace)| {
                let mut envelope = health(
                    &mut p,
                    namespace,
                    CollectorStatus::PermissionDenied,
                    None,
                    0,
                );
                envelope.time.source_start = Some(start);
                hx_compile::Observation {
                    id: id as i64 + 1,
                    received_at: envelope.time.observed_at,
                    envelope,
                }
            })
            .collect();
        let timeline = hx_compile::compile(
            &observations,
            Interval::new(start, start + chrono::Duration::seconds(30)).unwrap(),
        );
        for namespace in namespaces {
            assert!(
                timeline.coverage.iter().any(|coverage| coverage
                    .reason
                    .as_deref()
                    .is_some_and(|reason| reason.contains(&format!("[{namespace}]:")))
                    && coverage.state == hx_compile::CoverageState::Unknown),
                "{namespace}"
            );
        }
    }
}

#[cfg(test)]
mod delivery_regressions {
    use super::*;
    #[test]
    fn captured_observation_event_budget_failure_records_loss_without_stopping() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("outbox.sqlite");
        let mut p = Producer::new("synthetic".into()).unwrap();
        let mut seed = Outbox::open(&path, 100_000, 8).unwrap();
        for _ in 0..2 {
            seed.enqueue(&p.calibration(), &[]).unwrap();
        }
        let budget = seed.stats().unwrap().1 as u64;
        drop(seed);
        let (tx, rx) = tokio::sync::mpsc::channel(4);
        let rejected = p.core(
            "synthetic-capture",
            "0",
            Operation::Observe,
            CorePayload::PresenceSpan(PresenceSpan {
                state: DeviceState::Active,
                idle_threshold_s: Some(300),
            }),
        );
        let (reply, ack) = mpsc::sync_channel(1);
        tx.blocking_send(Submission {
            envelope: rejected.clone(),
            reply: Some(reply),
            focus: None,
            secure: false,
            blobs: vec![],
        })
        .unwrap();
        drop(tx);
        let stop = Arc::new(AtomicBool::new(false));
        io_worker_at(
            Config {
                device_id: "synthetic".into(),
                event_budget_bytes: budget,
                ..Default::default()
            },
            rx,
            stop.clone(),
            dir.path().to_owned(),
        )
        .unwrap();
        assert!(!stop.load(Ordering::Relaxed));
        assert!(!ack.recv().unwrap());
        let mut reopened = Outbox::open(&path, budget, 8).unwrap();
        let batch = reopened.batch().unwrap().unwrap();
        assert_eq!(batch.envelopes.len(), 3);
        assert!(batch.envelopes.iter().any(|e| {
            e.payload["reason"] == "event_budget"
                && e.payload["detail"]
                    .as_str()
                    .unwrap()
                    .contains(&rejected.observation_id.to_string())
        }));
    }

    #[test]
    fn slow_screen_recognition_does_not_block_text_or_metadata_persistence() {
        use hx_visual::{OcrEngine, OcrResult};
        struct HeldEngine {
            started: mpsc::SyncSender<()>,
            release: std::sync::Mutex<mpsc::Receiver<()>>,
        }
        impl OcrEngine for HeldEngine {
            fn ocr(&self, _: &[u8], _: &str) -> Result<OcrResult> {
                self.started.send(())?;
                self.release.lock().unwrap().recv()?;
                Ok(serde_json::from_value(serde_json::json!({
                    "lines":[{"text":"recognized screen content","confidence":0.9,
                        "bbox":{"x":0.0,"y":0.0,"width":1.0,"height":1.0}}],
                    "engine_name":"apple-vision","engine_version":"synthetic","coverage":"partial"
                }))?)
            }
        }
        let dir = tempfile::tempdir().unwrap();
        let (tx, rx) = tokio::sync::mpsc::channel(16);
        let stop = Arc::new(AtomicBool::new(false));
        let worker_stop = stop.clone();
        let worker_dir = dir.path().to_owned();
        let worker = std::thread::spawn(move || {
            io_worker_at(Config::default(), rx, worker_stop, worker_dir)
        });
        let (started, waiting) = mpsc::sync_channel(1);
        let (release, held) = mpsc::sync_channel(1);
        let engine = HeldEngine {
            started,
            release: std::sync::Mutex::new(held),
        };
        let focus = Focus {
            bundle_id: "synthetic.app".into(),
            name: "Synthetic".into(),
            pid: 1,
            title: Some("Public".into()),
            electron: false,
            url: None,
        };
        let capture_tx = tx.clone();
        let capture_focus = focus.clone();
        let collector = std::thread::spawn(move || {
            // The production recognizer is held before it can return any text.
            // These bytes are synthetic, never screen pixels or a temp image.
            let payload = crate::screen_text::recognize(
                &capture_focus,
                b"synthetic pixels".to_vec(),
                &engine,
                || None,
            )
            .unwrap();
            let mut p = Producer::new("synthetic".into()).unwrap();
            let mut envelope = p.core(
                "screen-text:held",
                "0",
                Operation::Observe,
                CorePayload::TextSnapshot(serde_json::from_value(payload.clone()).unwrap()),
            );
            envelope.payload = payload;
            capture_tx
                .blocking_send(Submission {
                    envelope,
                    reply: None,
                    focus: Some(capture_focus),
                    secure: false,
                    blobs: vec![],
                })
                .unwrap();
        });
        waiting.recv_timeout(Duration::from_secs(5)).unwrap();
        let mut p = Producer::new("synthetic".into()).unwrap();
        let metadata = p.calibration();
        let ax = p.core(
            "ax:while-ocr-held",
            "0",
            Operation::Observe,
            CorePayload::TextSnapshot(TextSnapshot {
                surface: "synthetic.app".into(),
                source: TextSource::Accessibility,
                text: "independent accessibility content".into(),
                text_sha256: sha256_hex(b"independent accessibility content"),
                completeness: Completeness::Partial,
                visible: None,
            }),
        );
        let mut acknowledgments = Vec::new();
        for envelope in [metadata.clone(), ax.clone()] {
            let (reply, persisted) = mpsc::sync_channel(1);
            tx.blocking_send(Submission {
                envelope,
                reply: Some(reply),
                focus: Some(focus.clone()),
                secure: false,
                blobs: vec![],
            })
            .unwrap();
            acknowledgments.push(persisted.recv_timeout(Duration::from_secs(5)));
        }
        // Always release and join before asserting, including the failure path.
        release.send(()).unwrap();
        collector.join().unwrap();
        drop(tx);
        worker.join().unwrap().unwrap();
        assert!(
            acknowledgments.iter().all(|ack| matches!(ack, Ok(true))),
            "persistence waited on recognition: {acknowledgments:?}"
        );
        assert!(!stop.load(Ordering::Relaxed));
        let mut out = Outbox::open(&dir.path().join("outbox.sqlite"), 100_000, 100).unwrap();
        let batch = out.batch().unwrap().unwrap();
        for id in [metadata.observation_id, ax.observation_id] {
            assert!(batch.envelopes.iter().any(|e| e.observation_id == id));
        }
        assert!(
            batch
                .envelopes
                .iter()
                .any(|e| e.payload["ocr"]["lines"][0]["text"] == "recognized screen content")
        );
        assert!(batch.envelopes.iter().all(|e| e.blobs.is_empty()));
        assert_eq!(out.stats().unwrap().2, 0);
    }

    #[test]
    fn budget_rejection_keeps_io_worker_and_metadata_alive() {
        let dir = tempfile::tempdir().unwrap();
        let mut p = Producer::new("synthetic".into()).unwrap();
        let (tx, rx) = tokio::sync::mpsc::channel(4);
        let rejected = p.core(
            "screen-text:budget",
            "0",
            Operation::Observe,
            CorePayload::TextSnapshot(TextSnapshot {
                surface: "synthetic.app".into(),
                source: TextSource::Ocr,
                text: "synthetic on-screen text".repeat(1024),
                text_sha256: sha256_hex("synthetic on-screen text".repeat(1024).as_bytes()),
                completeness: Completeness::Partial,
                visible: Some(true),
            }),
        );
        let rejected_id = rejected.observation_id;
        let focus = Focus {
            bundle_id: "synthetic.app".into(),
            name: "Synthetic".into(),
            pid: 1,
            title: Some("Public".into()),
            electron: false,
            url: None,
        };
        let (reply, ack) = mpsc::sync_channel(1);
        tx.blocking_send(Submission {
            envelope: rejected,
            reply: Some(reply),
            focus: Some(focus),
            secure: false,
            blobs: vec![],
        })
        .unwrap();
        let metadata = p.calibration();
        tx.blocking_send(Submission {
            envelope: metadata.clone(),
            reply: None,
            focus: None,
            secure: false,
            blobs: vec![],
        })
        .unwrap();
        drop(tx);
        let stop = Arc::new(AtomicBool::new(false));
        io_worker_at(
            Config {
                device_id: "synthetic".into(),
                event_budget_bytes: 4_000,
                ..Default::default()
            },
            rx,
            stop.clone(),
            dir.path().to_owned(),
        )
        .unwrap();
        assert!(!ack.recv().unwrap());
        assert!(!stop.load(Ordering::Relaxed));
        let mut out = Outbox::open(&dir.path().join("outbox.sqlite"), 4_000, 1).unwrap();
        let batch = out.batch().unwrap().unwrap();
        assert!(
            batch
                .envelopes
                .iter()
                .any(|e| e.observation_id == metadata.observation_id)
        );
        assert!(batch.envelopes.iter().any(|e| {
            e.coverage
                .as_ref()
                .is_some_and(|c| c.scope == "capture_loss")
                && e.payload["reason"] == "event_budget"
                && e.payload["detail"]
                    .as_str()
                    .unwrap()
                    .contains(&rejected_id.to_string())
                && !e.payload.to_string().contains("synthetic on-screen text")
        }));
    }
}

#[cfg(test)]
mod pairing_reload_tests {
    use super::*;
    use axum::{Json, Router, body::Bytes, http::HeaderMap, routing::post};

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn io_worker_uploads_existing_outbox_after_pairing_without_restart() {
        let dir = tempfile::tempdir().unwrap();
        let (uploaded, received) = tokio::sync::oneshot::channel();
        let uploaded = Arc::new(std::sync::Mutex::new(Some(uploaded)));
        let app = Router::new().route(
            "/v1/events",
            post(move |headers: HeaderMap, body: Bytes| {
                let uploaded = uploaded.clone();
                async move {
                    assert_eq!(headers["authorization"], "Bearer synthetic-token");
                    let bytes = zstd::decode_all(body.as_ref()).unwrap();
                    let batch: UploadBatch = serde_json::from_slice(&bytes).unwrap();
                    if let Some(tx) = uploaded.lock().unwrap().take() {
                        let _ = tx.send(batch.clone());
                    }
                    Json(UploadAck {
                        batch_id: batch.batch_id,
                        accepted: batch.envelopes.len() as u32,
                        duplicates: 0,
                        rejected: vec![],
                    })
                }
            }),
        );
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let url = format!("http://{}", listener.local_addr().unwrap());
        let server = tokio::spawn(async move {
            axum::serve(listener, app).await.unwrap();
        });
        let cfg = Config {
            device_id: "synthetic".into(),
            ..Default::default()
        };
        let (tx, rx) = tokio::sync::mpsc::channel(4);
        let path = dir.path().to_owned();
        let worker = std::thread::spawn(move || {
            io_worker_at(cfg, rx, Arc::new(AtomicBool::new(false)), path)
        });
        let envelope = Producer::new("synthetic".into()).unwrap().calibration();
        let id = envelope.observation_id;
        let (reply, persisted) = mpsc::sync_channel(1);
        tx.send(Submission {
            envelope,
            reply: Some(reply),
            focus: None,
            secure: false,
            blobs: vec![],
        })
        .await
        .unwrap();
        assert!(
            tokio::task::spawn_blocking(move || persisted.recv().unwrap())
                .await
                .unwrap()
        );
        std::fs::write(
            dir.path().join("agent.json"),
            serde_json::to_vec(&serde_json::json!({"token":"synthetic-token", "server_url":url}))
                .unwrap(),
        )
        .unwrap();
        let result = tokio::time::timeout(Duration::from_secs(15), received).await;
        drop(tx);
        tokio::task::spawn_blocking(move || worker.join().unwrap().unwrap())
            .await
            .unwrap();
        server.abort();
        let batch = result
            .expect("pairing must reload the uploader without restarting")
            .unwrap();
        assert!(batch.envelopes.iter().any(|e| e.observation_id == id));
    }
}
