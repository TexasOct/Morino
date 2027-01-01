//! Non-blocking HTTP outbox that sends privacy-minimized push payloads from
//! `morino-daemon` to the paired device's configured relay push gateway.

use std::{
    collections::VecDeque,
    sync::{Arc, Condvar, Mutex},
    thread::{self, JoinHandle},
    time::{Duration, Instant},
};

use morino_api::notifications::{PushDeliveryJob, PushDispatcher};
use morino_host::NotificationService;
use morino_sync::PoisonExt;
use morino_wire::notifications::WirePushSendRequest;

const SHUTDOWN_TIMEOUT: Duration = Duration::from_secs(3);

/// Runtime configuration for [`DaemonPushOutbox`].
#[derive(Clone, Debug)]
pub(crate) struct PushOutboxConfig {
    pub allow_loopback_http: bool,
    pub timeout: Duration,
    pub max_attempts: u32,
    pub retry_backoffs: Vec<Duration>,
    pub max_queue: usize,
}

impl PushOutboxConfig {
    pub(crate) fn default_for_daemon(allow_loopback_http: bool) -> Self {
        Self {
            allow_loopback_http,
            timeout: Duration::from_secs(5),
            max_attempts: 3,
            retry_backoffs: vec![
                Duration::from_secs(1),
                Duration::from_secs(3),
                Duration::from_secs(8),
            ],
            max_queue: 256,
        }
    }

    fn backoff_for_attempt(&self, attempt: u32) -> Duration {
        let idx = attempt.saturating_sub(1) as usize;
        self.retry_backoffs
            .get(idx)
            .or_else(|| self.retry_backoffs.last())
            .copied()
            .unwrap_or_else(|| Duration::from_secs(1))
    }
}

struct QueuedPushJob {
    job: PushDeliveryJob,
    attempts: u32,
    next_attempt_at: Instant,
}

struct OutboxState {
    queue: VecDeque<QueuedPushJob>,
    stop: bool,
}

/// Dedicated background worker sending `WirePushSendRequest` payloads via `ureq`.
pub(crate) struct DaemonPushOutbox {
    signal: Arc<(Mutex<OutboxState>, Condvar)>,
    max_queue: usize,
    thread: Mutex<Option<JoinHandle<()>>>,
}

enum SendOutcome {
    Delivered,
    PermanentInvalid,
    Retryable,
    Fatal,
}

impl DaemonPushOutbox {
    pub(crate) fn start(
        notifications: Arc<NotificationService>,
        config: PushOutboxConfig,
    ) -> Arc<dyn PushDispatcher> {
        let signal = Arc::new((
            Mutex::new(OutboxState {
                queue: VecDeque::new(),
                stop: false,
            }),
            Condvar::new(),
        ));
        let worker_signal = Arc::clone(&signal);
        let worker_config = config.clone();
        let handle = thread::Builder::new()
            .name("morino-notifications-push".to_owned())
            .spawn(move || {
                let agent = build_agent(&worker_config);
                let (lock, condvar) = &*worker_signal;
                loop {
                    let next_item = {
                        let mut guard = lock.lock_or_recover();
                        loop {
                            if guard.stop {
                                return;
                            }
                            let now = Instant::now();
                            if let Some((ready_idx, _)) = guard
                                .queue
                                .iter()
                                .enumerate()
                                .filter(|(_, item)| item.next_attempt_at <= now)
                                .min_by_key(|(_, item)| item.next_attempt_at)
                            {
                                break guard.queue.remove(ready_idx);
                            }
                            let earliest = guard.queue.iter().map(|item| item.next_attempt_at).min();
                            match earliest {
                                Some(deadline) => {
                                    let wait = deadline.saturating_duration_since(now);
                                    let (next, _) = condvar
                                        .wait_timeout(guard, wait)
                                        .unwrap_or_else(|e| e.into_inner());
                                    guard = next;
                                }
                                None => {
                                    guard = condvar.wait(guard).unwrap_or_else(|e| e.into_inner());
                                }
                            }
                        }
                    };
                    let Some(mut item) = next_item else {
                        continue;
                    };

                    // Re-verify right before HTTP I/O that registration & record are still current.
                    if !notifications.is_push_still_pending(
                        &item.job.registration.device_id,
                        &item.job.registration.send_token,
                        &item.job.notification_id,
                        item.job.revision,
                    ) {
                        continue;
                    }

                    item.attempts = item.attempts.saturating_add(1);
                    match send_once(&agent, &item.job) {
                        SendOutcome::Delivered => {}
                        SendOutcome::PermanentInvalid => {
                            let _ = notifications.prune_push_registration(
                                &item.job.registration.device_id,
                                &item.job.registration.send_token,
                            );
                        }
                        SendOutcome::Retryable if item.attempts < worker_config.max_attempts => {
                            item.next_attempt_at =
                                Instant::now() + worker_config.backoff_for_attempt(item.attempts);
                            let mut guard = lock.lock_or_recover();
                            if !guard.stop {
                                if guard.queue.len() >= worker_config.max_queue {
                                    let _ = guard.queue.pop_front();
                                    eprintln!(
                                        "morino-daemon push outbox full; dropped oldest delivery"
                                    );
                                }
                                guard.queue.push_back(item);
                                condvar.notify_one();
                            }
                        }
                        SendOutcome::Retryable | SendOutcome::Fatal => {}
                    }
                }
            })
            .ok();

        Arc::new(Self {
            signal,
            max_queue: config.max_queue.max(1),
            thread: Mutex::new(handle),
        })
    }
}

impl PushDispatcher for DaemonPushOutbox {
    fn enqueue(&self, job: PushDeliveryJob) {
        let (lock, condvar) = &*self.signal;
        let mut guard = lock.lock_or_recover();
        if guard.stop {
            return;
        }
        if guard.queue.len() >= self.max_queue {
            let _ = guard.queue.pop_front();
            eprintln!("morino-daemon push outbox full; dropped oldest delivery");
        }
        guard.queue.push_back(QueuedPushJob {
            job,
            attempts: 0,
            next_attempt_at: Instant::now(),
        });
        condvar.notify_one();
    }

    fn shutdown(&self) {
        let (lock, condvar) = &*self.signal;
        {
            let mut guard = lock.lock_or_recover();
            guard.stop = true;
            condvar.notify_all();
        }
        let handle = self.thread.lock_or_recover().take();
        if let Some(handle) = handle {
            let (done_tx, done_rx) = std::sync::mpsc::sync_channel(1);
            let _ = thread::Builder::new()
                .name("morino-notifications-push-join".to_owned())
                .spawn(move || {
                    let _ = handle.join();
                    let _ = done_tx.send(());
                });
            let _ = done_rx.recv_timeout(SHUTDOWN_TIMEOUT);
        }
    }
}

fn build_agent(config: &PushOutboxConfig) -> ureq::Agent {
    ureq::Agent::config_builder()
        .timeout_connect(Some(config.timeout))
        .timeout_recv_response(Some(config.timeout))
        .max_redirects(0)
        .https_only(!config.allow_loopback_http)
        .http_status_as_error(false)
        .proxy(ureq::Proxy::try_from_env())
        .user_agent(concat!("morino-daemon/", env!("CARGO_PKG_VERSION")))
        .build()
        .into()
}

fn send_once(agent: &ureq::Agent, job: &PushDeliveryJob) -> SendOutcome {
    let url = format!(
        "{}/v1/push/send",
        job.registration.gateway_url.trim_end_matches('/')
    );
    let payload = WirePushSendRequest::from(job);
    let Ok(body) = serde_json::to_vec(&payload) else {
        return SendOutcome::Fatal;
    };
    let auth = format!("Bearer {}", job.registration.send_token);
    let response = agent
        .post(&url)
        .header("Authorization", &auth)
        .header("Content-Type", "application/json")
        .send(&body[..]);
    match response {
        Ok(resp) => {
            let status = resp.status().as_u16();
            match status {
                200..=299 => SendOutcome::Delivered,
                401 | 404 | 410 => SendOutcome::PermanentInvalid,
                429 | 500..=599 => SendOutcome::Retryable,
                _ => SendOutcome::Fatal,
            }
        }
        Err(_) => SendOutcome::Retryable,
    }
}

#[cfg(test)]
mod tests {
    use std::{
        io::{Read, Write},
        net::TcpListener,
        sync::{
            Arc, Mutex,
            atomic::{AtomicBool, AtomicUsize, Ordering},
        },
        thread,
        time::{Duration, Instant},
    };

    use morino_api::{
        BackendId, ServiceId,
        notifications::{NotificationIntent, NotificationSink},
    };
    use morino_domain::{
        SessionId,
        notification::{
            NotificationArgs, NotificationDisposition, NotificationKey, NotificationProducer,
            NotificationResolution, NotificationResource, NotificationSeverity, NotificationTarget,
            NotificationTemplate, PushPlatform,
        },
        workspace::WorkspaceId,
    };

    use super::*;

    struct CapturedRequest {
        request_line: String,
        authorization: Option<String>,
        body: serde_json::Value,
    }

    fn spawn_mock_gateway(
        statuses: Vec<u16>,
        on_request: Option<Arc<dyn Fn(usize) + Send + Sync>>,
    ) -> (String, Arc<Mutex<Vec<CapturedRequest>>>, Arc<AtomicBool>) {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        listener.set_nonblocking(true).unwrap();
        let addr = listener.local_addr().unwrap();
        let captured = Arc::new(Mutex::new(Vec::new()));
        let stop = Arc::new(AtomicBool::new(false));
        let count = Arc::new(AtomicUsize::new(0));

        let cap_clone = Arc::clone(&captured);
        let stop_clone = Arc::clone(&stop);
        thread::spawn(move || {
            while !stop_clone.load(Ordering::Acquire) {
                let Ok((mut stream, _)) = listener.accept() else {
                    thread::sleep(Duration::from_millis(10));
                    continue;
                };
                let _ = stream.set_nonblocking(false);
                let _ = stream.set_read_timeout(Some(Duration::from_secs(2)));
                let mut buf = vec![0u8; 8192];
                let mut total = 0usize;
                let mut header_end = None;
                let mut content_length = 0usize;
                loop {
                    let Ok(n) = stream.read(&mut buf[total..]) else {
                        break;
                    };
                    if n == 0 {
                        break;
                    }
                    total += n;
                    if header_end.is_none()
                        && let Some(pos) = buf[..total].windows(4).position(|w| w == b"\r\n\r\n")
                    {
                        header_end = Some(pos + 4);
                        let headers = String::from_utf8_lossy(&buf[..pos]);
                        for line in headers.lines().skip(1) {
                            if let Some((k, v)) = line.split_once(':')
                                && k.trim().eq_ignore_ascii_case("content-length")
                            {
                                content_length = v.trim().parse().unwrap_or(0);
                            }
                        }
                    }
                    if let Some(end) = header_end
                        && total >= end + content_length
                    {
                        break;
                    }
                }
                if let Some(end) = header_end {
                    let header_str = String::from_utf8_lossy(&buf[..end - 4]);
                    let mut lines = header_str.lines();
                    let request_line = lines.next().unwrap_or_default().to_owned();
                    let authorization = lines.find_map(|line| {
                        let (k, v) = line.split_once(':')?;
                        k.trim()
                            .eq_ignore_ascii_case("authorization")
                            .then(|| v.trim().to_owned())
                    });
                    let body = serde_json::from_slice(&buf[end..end + content_length])
                        .unwrap_or(serde_json::Value::Null);
                    cap_clone.lock().unwrap().push(CapturedRequest {
                        request_line,
                        authorization,
                        body,
                    });
                    let idx = count.fetch_add(1, Ordering::SeqCst);
                    if let Some(cb) = &on_request {
                        cb(idx);
                    }
                    let status = statuses.get(idx).copied().unwrap_or(200);
                    let resp = format!(
                        "HTTP/1.1 {status} Test\r\nContent-Length: 2\r\nConnection: close\r\n\r\nok"
                    );
                    let _ = stream.write_all(resp.as_bytes());
                    let _ = stream.flush();
                }
            }
        });
        (format!("http://{addr}"), captured, stop)
    }

    fn test_service() -> Arc<NotificationService> {
        let svc = NotificationService::open(
            ServiceId {
                backend: BackendId::parse("b-push").unwrap(),
                epoch: 7,
            },
            None,
        );
        svc.set_allow_loopback_push_http(true);
        svc
    }

    fn test_intent(dedupe: &str) -> NotificationIntent {
        NotificationIntent {
            key: NotificationKey::new(NotificationProducer::sessions(), dedupe).unwrap(),
            template: NotificationTemplate::SessionPermissionNeeded,
            args: NotificationArgs {
                workspace_label: Some("Secret Workspace".into()),
                session_label: Some("Secret Session".into()),
                summary: Some("Should never leave daemon".into()),
                detail_code: Some("secret-code".into()),
            },
            severity: NotificationSeverity::Warning,
            disposition: NotificationDisposition::Task,
            target: NotificationTarget {
                workspace_id: WorkspaceId::parse("ws-1").unwrap(),
                resource: NotificationResource::Session {
                    session_id: SessionId::new("s-1"),
                },
                focus: None,
            },
        }
    }

    fn fast_config() -> PushOutboxConfig {
        PushOutboxConfig {
            allow_loopback_http: true,
            timeout: Duration::from_secs(2),
            max_attempts: 3,
            retry_backoffs: vec![Duration::from_millis(80), Duration::from_millis(80)],
            max_queue: 16,
        }
    }

    #[test]
    fn delivers_minimal_payload_and_retries_503() {
        let (url, captured, stop) = spawn_mock_gateway(vec![503, 200], None);
        let svc = test_service();
        svc.set_push_dispatcher(Some(DaemonPushOutbox::start(
            Arc::clone(&svc),
            fast_config(),
        )));
        svc.register_push("dev-1".into(), PushPlatform::Apns, url, "tok-xyz".into())
            .unwrap();
        svc.raise(test_intent("perm-retry")).unwrap();

        let deadline = Instant::now() + Duration::from_secs(3);
        while captured.lock().unwrap().len() < 2 && Instant::now() < deadline {
            thread::sleep(Duration::from_millis(15));
        }
        stop.store(true, Ordering::Release);
        svc.shutdown();

        let reqs = captured.lock().unwrap();
        assert_eq!(reqs.len(), 2);
        assert_eq!(reqs[0].request_line, "POST /v1/push/send HTTP/1.1");
        assert_eq!(reqs[0].authorization.as_deref(), Some("Bearer tok-xyz"));
        let obj = reqs[0].body.as_object().unwrap();
        assert_eq!(obj.get("backend_id").and_then(|v| v.as_str()), Some("b-push"));
        assert_eq!(obj.get("collapse_id").and_then(|v| v.as_str()), Some("morino:b-push:n-1"));
        for forbidden in ["workspace_label", "session_label", "summary", "detail_code"] {
            assert!(!obj.contains_key(forbidden), "leaked field {forbidden}");
        }
    }

    #[test]
    fn prunes_registration_on_410_gone() {
        let (url, captured, stop) = spawn_mock_gateway(vec![410], None);
        let svc = test_service();
        svc.set_push_dispatcher(Some(DaemonPushOutbox::start(
            Arc::clone(&svc),
            fast_config(),
        )));
        svc.register_push("dev-gone".into(), PushPlatform::Fcm, url, "tok-gone".into())
            .unwrap();
        svc.raise(test_intent("perm-410")).unwrap();

        let deadline = Instant::now() + Duration::from_secs(3);
        while svc.push_registrations().iter().any(|r| r.device_id == "dev-gone")
            && Instant::now() < deadline
        {
            thread::sleep(Duration::from_millis(15));
        }
        stop.store(true, Ordering::Release);
        svc.shutdown();

        assert_eq!(captured.lock().unwrap().len(), 1);
        assert!(svc.push_registrations().is_empty());
    }

    #[test]
    fn cancels_retry_when_notification_resolved_before_next_attempt() {
        let svc = test_service();
        let intent = test_intent("perm-cancel");
        let resolve_key = intent.key.clone();
        let svc_for_cb = Arc::clone(&svc);
        let (url, captured, stop) = spawn_mock_gateway(
            vec![503, 200],
            Some(Arc::new(move |idx| {
                if idx == 0 {
                    svc_for_cb.resolve(resolve_key.clone(), NotificationResolution::SourceResolved);
                }
            })),
        );
        svc.set_push_dispatcher(Some(DaemonPushOutbox::start(
            Arc::clone(&svc),
            fast_config(),
        )));
        svc.register_push("dev-c".into(), PushPlatform::Apns, url, "tok-c".into())
            .unwrap();
        svc.raise(intent).unwrap();

        thread::sleep(Duration::from_millis(350));
        stop.store(true, Ordering::Release);
        svc.shutdown();

        assert_eq!(captured.lock().unwrap().len(), 1);
    }
}
