//! Pause and never-record. This Mac keeps its own copy in `recording.json`, so a
//! pause holds across restarts and while the server is unreachable. The server's
//! `/v1/recording` record is what the web app and this Mac agree on: changes
//! made here are sent there, and changes made there are picked up here.
use chrono::{DateTime, Utc};
use serde::{Deserialize, Serialize};
use std::{
    path::{Path, PathBuf},
    sync::{Arc, Mutex},
};

#[derive(Clone, Default, Serialize, Deserialize, PartialEq, Debug)]
#[serde(default)]
pub struct App {
    pub bundle_id: String,
    pub name: String,
}
#[derive(Clone, Default, Serialize, Deserialize, PartialEq, Debug)]
#[serde(default)]
pub struct NeverRecord {
    pub apps: Vec<App>,
    pub sites: Vec<String>,
}
#[derive(Clone, Default, Serialize, Deserialize, Debug)]
#[serde(default)]
struct Seen {
    baseline: bool,
    account_ready: Option<DateTime<Utc>>,
    failed_pass: Option<i64>,
    failed_pull: Option<i64>,
}
#[derive(Clone, Copy, Default, Serialize, Deserialize, Debug, PartialEq)]
#[serde(default)]
pub struct Granted {
    pub accessibility: bool,
    pub screen: bool,
    pub input: bool,
}
#[derive(Clone, Default, Serialize, Deserialize, Debug)]
#[serde(default)]
struct State {
    paused_until: Option<DateTime<Utc>>,
    never_record: NeverRecord,
    /// Changes made on this Mac that the server has not confirmed yet.
    pause_unsent: bool,
    never_unsent: bool,
    /// Content-free markers already shown as notifications.
    seen: Seen,
    /// Permissions as last seen, so a revocation is noticed across restarts.
    granted: Option<Granted>,
    /// The server's Recording switch as last heard, so a restart while the
    /// server cannot be reached keeps the person's choice. `None`: never heard.
    enabled: Option<bool>,
}

/// One desktop notification: id, title, body and what a click opens.
pub type Notice = (String, String, String, &'static str);

#[derive(Clone)]
pub struct Controls {
    path: Arc<PathBuf>,
    state: Arc<Mutex<State>>,
    /// The server's Recording switch: 0 not heard yet, 1 on, 2 off.
    server_switch: Arc<std::sync::atomic::AtomicU8>,
    /// Whether to notify when a permission is turned off (Settings ›
    /// Notifications). On until the server says otherwise.
    permission_notices: Arc<std::sync::atomic::AtomicBool>,
}
impl Controls {
    pub fn load(dir: &Path) -> Self {
        let path = dir.join("recording.json");
        let state: State = std::fs::read(&path)
            .ok()
            .and_then(|bytes| serde_json::from_slice(&bytes).ok())
            .unwrap_or_default();
        let this = Self {
            path: Arc::new(path),
            server_switch: Arc::new(std::sync::atomic::AtomicU8::new(match state.enabled {
                None => 0,
                Some(true) => 1,
                Some(false) => 2,
            })),
            state: Arc::new(Mutex::new(state)),
            permission_notices: Arc::new(std::sync::atomic::AtomicBool::new(true)),
        };
        this.apply();
        this
    }
    fn with<T>(&self, change: impl FnOnce(&mut State) -> T) -> T {
        let mut state = self.state.lock().expect("recording controls");
        let before = serde_json::to_value(&*state).ok();
        let out = change(&mut state);
        if before != serde_json::to_value(&*state).ok() {
            if let Err(error) = save(&self.path, &state) {
                eprintln!("cannot save recording controls: {error}");
            }
            crate::policy::set_never_record(&state.never_record);
        }
        out
    }
    fn apply(&self) {
        crate::policy::set_never_record(
            &self.state.lock().expect("recording controls").never_record,
        );
    }
    /// Whether the server's Recording switch was on when last heard. Before
    /// the server has ever answered, nothing but health is recorded.
    pub fn last_enabled(&self) -> bool {
        self.server_switch
            .load(std::sync::atomic::Ordering::Relaxed)
            == 1
    }
    /// True only once the server has said its Recording switch is off.
    pub fn switched_off(&self) -> bool {
        self.server_switch
            .load(std::sync::atomic::Ordering::Relaxed)
            == 2
    }
    /// When the current pause ends, if recording is paused now.
    pub fn paused_until(&self) -> Option<DateTime<Utc>> {
        self.state
            .lock()
            .expect("recording controls")
            .paused_until
            .filter(|until| *until > Utc::now())
    }
    /// `None` resumes recording.
    pub fn pause(&self, until: Option<DateTime<Utc>>) {
        self.with(|s| {
            s.paused_until = until;
            s.pause_unsent = true;
        });
    }
    pub fn never_records(&self, bundle_id: &str) -> bool {
        self.state
            .lock()
            .expect("recording controls")
            .never_record
            .apps
            .iter()
            .any(|a| a.bundle_id == bundle_id)
    }
    pub fn toggle_never_record(&self, bundle_id: &str, name: &str) {
        self.with(|s| {
            let apps = &mut s.never_record.apps;
            if let Some(i) = apps.iter().position(|a| a.bundle_id == bundle_id) {
                apps.remove(i);
            } else {
                apps.push(App {
                    bundle_id: bundle_id.into(),
                    name: name.into(),
                });
            }
            s.never_unsent = true;
        });
    }
    pub fn never_records_site(&self, site: &str) -> bool {
        crate::policy::site_excluded(
            site,
            &self
                .state
                .lock()
                .expect("recording controls")
                .never_record
                .sites,
        )
    }
    /// Removes every rule covering `site`, or adds `site` when none does.
    pub fn toggle_never_record_site(&self, site: &str) {
        self.with(|s| {
            let sites = &mut s.never_record.sites;
            if crate::policy::site_excluded(site, sites) {
                sites
                    .retain(|rule| !crate::policy::site_excluded(site, std::slice::from_ref(rule)));
            } else {
                sites.push(site.to_owned());
            }
            s.never_unsent = true;
        });
    }
    pub fn permission_notices(&self) -> bool {
        self.permission_notices
            .load(std::sync::atomic::Ordering::Relaxed)
    }
    /// Returns the permissions that were on last time and are off now.
    pub fn permissions_seen(&self, now: Granted) -> Vec<&'static str> {
        let before = self.state.lock().expect("recording controls").granted;
        if before == Some(now) {
            return vec![];
        }
        self.with(|s| s.granted = Some(now));
        let Some(before) = before else { return vec![] };
        [
            ("Accessibility", before.accessibility && !now.accessibility),
            ("Screen Recording", before.screen && !now.screen),
            ("Input Monitoring", before.input && !now.input),
        ]
        .into_iter()
        .filter_map(|(name, lost)| lost.then_some(name))
        .collect()
    }

    /// Takes the server's view, unless this Mac has a change it has not sent.
    /// Returns the notifications the person has not seen yet.
    pub fn adopt(&self, value: &serde_json::Value) -> Vec<Notice> {
        // An older server answers only `enabled`; it must not clear a pause.
        if value.get("changed_at").is_none() {
            return vec![];
        }
        self.with(|s| {
            if !s.pause_unsent {
                s.paused_until =
                    serde_json::from_value(value["paused_until"].clone()).unwrap_or(None);
            }
            if !s.never_unsent
                && let Ok(rules) = serde_json::from_value(value["never_record"].clone())
            {
                s.never_record = rules;
            }
            notices(&mut s.seen, &value["notices"])
        })
    }
    /// What this Mac still has to send: the pause body and the rules body.
    pub fn unsent(&self) -> (Option<serde_json::Value>, Option<serde_json::Value>) {
        let s = self.state.lock().expect("recording controls");
        (
            s.pause_unsent
                .then(|| serde_json::json!({"until": s.paused_until})),
            s.never_unsent.then(|| serde_json::json!(s.never_record)),
        )
    }
    /// The server stored what was sent; adopt its answer unless something
    /// changed here again in the meantime.
    pub fn sent(&self, pause: bool, sent: &serde_json::Value) {
        self.with(|s| {
            let current = if pause {
                serde_json::json!({"until": s.paused_until})
            } else {
                serde_json::json!(s.never_record)
            };
            if &current == sent {
                if pause {
                    s.pause_unsent = false
                } else {
                    s.never_unsent = false
                }
            }
        });
    }
}

fn notices(seen: &mut Seen, v: &serde_json::Value) -> Vec<Notice> {
    let ready: Option<(DateTime<Utc>, DateTime<Utc>)> =
        serde_json::from_value(v["account_ready"]["start"].clone())
            .ok()
            .zip(serde_json::from_value(v["account_ready"]["end"].clone()).ok());
    let pass = v["failed_pass"].as_i64();
    let pull = v["failed_pull"]["id"].as_i64();
    // The first answer only sets the baseline: never announce old news.
    let first = !seen.baseline;
    seen.baseline = true;
    let mut out = vec![];
    if let Some((start, end)) = ready
        && seen.account_ready.is_none_or(|last| start > last)
    {
        seen.account_ready = Some(start);
        if !first {
            let local =
                |t: DateTime<Utc>| t.with_timezone(&chrono::Local).format("%H:%M").to_string();
            out.push((
                format!("ready-{}", start.timestamp()),
                "Your day so far is written up".into(),
                format!("{}–{} is ready to read on Today.", local(start), local(end)),
                "today",
            ));
        }
    }
    if let Some(id) = pass
        && seen.failed_pass.is_none_or(|last| id > last)
    {
        seen.failed_pass = Some(id);
        if !first {
            out.push((
                format!("pass-{id}"),
                "A write-up run failed".into(),
                "Part of your day couldn’t be written up. Open Runs to see why.".into(),
                "runs",
            ));
        }
    }
    if let Some(id) = pull
        && seen.failed_pull.is_none_or(|last| id > last)
    {
        seen.failed_pull = Some(id);
        if !first {
            let name = v["failed_pull"]["recipe_id"]
                .as_str()
                .unwrap_or("A connection");
            out.push((
                format!("pull-{id}"),
                "A connection run failed".into(),
                format!("{name} couldn’t fetch new data. Open Runs to see why."),
                "runs",
            ));
        }
    }
    out
}

fn save(path: &Path, state: &State) -> anyhow::Result<()> {
    use std::{io::Write, os::unix::fs::PermissionsExt};
    let dir = path.parent().expect("support dir");
    std::fs::create_dir_all(dir)?;
    let mut tmp = tempfile::NamedTempFile::new_in(dir)?;
    tmp.as_file()
        .set_permissions(std::fs::Permissions::from_mode(0o600))?;
    tmp.write_all(&serde_json::to_vec_pretty(state)?)?;
    tmp.persist(path)?;
    Ok(())
}

/// Keeps this Mac and the server in step. Runs on the I/O worker's runtime.
pub async fn sync(
    controls: Controls,
    dir: PathBuf,
    fallback: crate::config::Config,
    recording: Arc<std::sync::atomic::AtomicBool>,
) {
    use std::{sync::atomic::Ordering, time::Duration};
    let Ok(client) = reqwest::Client::builder()
        .timeout(Duration::from_secs(5))
        .build()
    else {
        return;
    };
    let mut tick = tokio::time::interval(Duration::from_secs(1));
    tick.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Skip);
    let mut turn = 0u64;
    let mut unreachable = false;
    // Whether the server has answered with its Recording switch in this run.
    let mut heard = false;
    loop {
        tick.tick().await;
        turn += 1;
        let (pause, never) = controls.unsent();
        // Changes made here go out within a second; otherwise check every 5 s.
        if turn > 1
            && (unreachable || (pause.is_none() && never.is_none()))
            && !turn.is_multiple_of(5)
        {
            continue;
        }
        let config = crate::config::Config::load_at(&dir).unwrap_or_else(|_| fallback.clone());
        if config.token.is_empty() {
            continue;
        }
        let base = format!("{}/v1/recording", config.server_url.trim_end_matches('/'));
        for (is_pause, body) in [(true, pause), (false, never)] {
            let Some(body) = body else { continue };
            let url = format!("{base}/{}", if is_pause { "pause" } else { "never-record" });
            match client
                .put(url)
                .bearer_auth(&config.token)
                .json(&body)
                .send()
                .await
            {
                Ok(response) if response.status().is_success() => controls.sent(is_pause, &body),
                // An older server: keep the change here and retry slowly.
                _ => unreachable = true,
            }
        }
        // Receiving headers alone doesn't mean the settings made it through.
        // Keep transport errors separate from a complete but invalid answer.
        let answer = match client.get(&base).bearer_auth(&config.token).send().await {
            Ok(response) if response.status().is_success() => response.bytes().await.map(Some),
            Ok(_) => Ok(None),
            Err(error) => Err(error),
        };
        unreachable = answer.is_err() || unreachable && controls.unsent() != (None, None);
        let Ok(body) = answer else {
            // The server cannot be reached: go by what its switch last said.
            if !heard {
                recording.store(controls.last_enabled(), Ordering::Relaxed);
            }
            continue;
        };
        if let Some(body) = body
            && let Ok(value) = serde_json::from_slice::<serde_json::Value>(&body)
        {
            // An older server sends no profile: keep the Mac's own choice.
            crate::config::set_saver(value["profile"].as_str() == Some("saver"));
            if let Some(off) = value["notify"]["permission_lost"].as_bool() {
                controls.permission_notices.store(off, Ordering::Relaxed);
            }
            // The pause and never-record rules in this answer hold before its
            // switch can turn recording on.
            let notices = controls.adopt(&value);
            if let Some(enabled) = value["enabled"].as_bool() {
                heard = true;
                recording.store(enabled, Ordering::Release);
                controls.with(|s| s.enabled = Some(enabled));
                controls
                    .server_switch
                    .store(if enabled { 1 } else { 2 }, Ordering::Relaxed);
            }
            for (id, title, body, target) in notices {
                hx_macos_sys::notify(&id, &title, &body, target);
            }
        }
    }
}

#[cfg(test)]
mod review_tests {
    use super::*;

    #[tokio::test]
    async fn interrupted_settings_response_uses_remembered_switch() {
        use std::sync::atomic::{AtomicBool, Ordering};
        use tokio::io::{AsyncReadExt, AsyncWriteExt};

        let dir = tempfile::tempdir().unwrap();
        let saved = Controls::load(dir.path());
        saved.with(|state| state.enabled = Some(true));
        let controls = Controls::load(dir.path());
        assert!(controls.last_enabled());

        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let config = crate::config::Config {
            server_url: format!("http://{}", listener.local_addr().unwrap()),
            token: "synthetic".into(),
            ..Default::default()
        };
        config.save_at(dir.path()).unwrap();
        let recording = Arc::new(AtomicBool::new(false));
        let task = tokio::spawn(sync(
            controls,
            dir.path().to_owned(),
            config,
            recording.clone(),
        ));

        let (mut socket, _) = listener.accept().await.unwrap();
        let mut request = [0; 4096];
        let read = socket.read(&mut request).await.unwrap();
        assert!(request[..read].starts_with(b"GET /v1/recording "));
        socket
            .write_all(b"HTTP/1.1 200 OK\r\nContent-Length: 32\r\n\r\n{")
            .await
            .unwrap();
        socket.shutdown().await.unwrap();

        let resumed = tokio::time::timeout(std::time::Duration::from_secs(1), async {
            while !recording.load(Ordering::Acquire) {
                tokio::task::yield_now().await;
            }
        })
        .await;
        task.abort();
        assert!(
            resumed.is_ok(),
            "interrupted settings response left recording off"
        );
    }
}
