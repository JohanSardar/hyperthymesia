use hx_macos_sys::{Focus, Hit, Input, Text};
use std::{sync::mpsc, time::Duration};
pub enum Request {
    Text(Focus),
    Click(Focus, Input),
}
pub enum Observation {
    Text(Text),
    Click(Hit, u32),
}
pub struct Sample {
    pub focus: Focus,
    pub observation: Observation,
    pub observed_at: chrono::DateTime<chrono::Utc>,
    pub nanos: u64,
}
type WindowInfo = (Option<String>, Option<String>);
pub struct Worker {
    pub request: mpsc::SyncSender<Request>,
    pub samples: mpsc::Receiver<Sample>,
    title_request: mpsc::SyncSender<(Focus, mpsc::Sender<WindowInfo>)>,
    pub dropped: std::sync::Arc<std::sync::atomic::AtomicU64>,
}
impl Worker {
    /// Pair the title and address with this request. A late answer, even from
    /// the same browser process, can belong to a different page.
    pub fn window(&self, focus: &Focus, wait: Duration) -> Option<WindowInfo> {
        if !hx_macos_sys::permissions().accessibility {
            return Some((None, None));
        }
        let (reply, answer) = mpsc::channel();
        self.title_request.try_send((focus.clone(), reply)).ok()?;
        answer.recv_timeout(wait).ok()
    }

    pub fn start() -> Self {
        let (request, rx) = mpsc::sync_channel(16);
        let (tx, samples) = mpsc::sync_channel(16);
        let dropped = std::sync::Arc::new(std::sync::atomic::AtomicU64::new(0));
        let worker_dropped = dropped.clone();
        let (title_request, title_rx) = mpsc::sync_channel::<(Focus, mpsc::Sender<WindowInfo>)>(1);
        std::thread::spawn(move || {
            while let Ok((focus, reply)) = title_rx.recv() {
                let title = hx_macos_sys::window_title(&focus);
                // Two sites can have the very same window title.
                let url = match hx_macos_sys::poll_browser_url(&focus) {
                    std::task::Poll::Ready(url) => url,
                    std::task::Poll::Pending if crate::policy::sites_active() => continue,
                    std::task::Poll::Pending => None,
                };
                let _ = reply.send((title, url));
            }
        });
        std::thread::spawn(move || {
            while let Ok(request) = rx.recv() {
                let focus = match &request {
                    Request::Text(f) | Request::Click(f, _) => f,
                };
                if hx_macos_sys::secure_input()
                    || hx_macos_sys::frontmost().is_none_or(|f| f.pid != focus.pid)
                    || !crate::policy::current_site_allowed(focus)
                {
                    continue;
                }
                let observation = match request {
                    Request::Text(ref f) => hx_macos_sys::window_text(f).map(Observation::Text),
                    Request::Click(_, input) => hx_macos_sys::hit_test(focus, input.x, input.y)
                        .map(|hit| {
                            Observation::Click(
                                hit,
                                ((hx_macos_sys::continuous_nanos() - input.nanos) / 1_000_000)
                                    .min(u32::MAX as u64) as u32,
                            )
                        }),
                };
                if let Some(observation) = observation
                    && tx
                        .try_send(Sample {
                            focus: focus.clone(),
                            observation,
                            observed_at: chrono::Utc::now(),
                            nanos: hx_macos_sys::continuous_nanos(),
                        })
                        .is_err()
                {
                    worker_dropped.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
                }
            }
        });
        Self {
            request,
            samples,
            title_request,
            dropped,
        }
    }
}
