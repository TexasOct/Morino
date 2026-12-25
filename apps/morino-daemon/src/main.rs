//! The local backend daemon.
//!
//! The daemon owns the backend: it opens the store, composes the built-in
//! agents, hosts the backend owner and serves typed queries, commands and
//! workspace acquisition over the protocol. Clients complete `Hello`/`Ready`,
//! keep the lane with `Ping`/`Pong`, and send business operations whose payload
//! schema travels with each request.
use std::{
    ffi::OsStr,
    fs,
    os::unix::fs::PermissionsExt,
    panic::AssertUnwindSafe,
    path::{Path, PathBuf},
    sync::Arc,
    time::{Duration, Instant, SystemTime, UNIX_EPOCH},
};

use ipc::{
    auth::{self, AdmissionPolicy},
    control::{
        self,
        tasks::{IPC_BLOCKING_THREADS, IpcTasks},
    },
    unix::UnixHalf,
};
use morino_agent_protocol::process_host::ProcessHost;
use morino_api::{BackendId, ServiceId};
use morino_host::{RuntimeDependencies, RuntimePollJob, StartupConfig};
use morino_protocol::{
    Epoch, FrameHeader, FrameKind, Limits, PROTOCOL_VERSION, ServerIdentity, WireSchemaRange,
};
use morino_wire::{MIN_WIRE_SCHEMA_VERSION, WIRE_SCHEMA_VERSION};
use tokio::{
    io::{Interest, unix::AsyncFd},
    runtime::{Builder, Runtime},
    signal::unix::{Signal, SignalKind, signal},
    sync::{OwnedSemaphorePermit, Semaphore, watch},
    task::{JoinError, JoinSet},
};

mod agents;
mod backend;
mod health;
mod ipc;
mod local_tls;
mod logging;
mod metadata;
mod remote_tls;

use anyhow::{Context, Result, anyhow, bail};
use backend::{
    host::{Host, lock::StoreLock},
    state::DaemonState,
};
use morino_bootstrap::LocalPaths;
use morino_logging::LoggingGuard;
use morino_transport::{
    DuplexTransport, FrameLane, HandshakeError, TcpAcceptor, Transport, TransportError,
    UnixAcceptor, prepare_accept,
};

fn main() -> Result<()> {
    // Native agent hooks run the daemon executable, never a UI entrypoint.
    if morino_terminal_agents::run_hook_helper() || morino_terminal_agents::run_shell_helper() {
        return Ok(());
    }
    let mut args = std::env::args_os().skip(1);
    if args.next().as_deref() == Some(OsStr::new("health")) {
        return health::run(args);
    }
    let listen = listen_config()?;
    if let Err(error) = morino_bootstrap::layout::ensure_current_layout() {
        eprintln!("morino-daemon layout upgrade failed: {error}");
        return Err(anyhow!("layout upgrade failed: {error}"));
    }

    // `--help` and native hooks exit above without creating log files. A
    // failed logging start degrades to stderr rather than blocking the daemon.
    let logging: Option<LoggingGuard> = match logging::start() {
        Ok(guard) => Some(guard),
        Err(error) => {
            eprintln!("morino-daemon logging unavailable: {error}");
            None
        }
    };
    if let Some(guard) = logging.as_ref() {
        logging::install(guard.logger());
    }
    let result = (|| {
        let runtime = Builder::new_multi_thread()
            .worker_threads(1)
            .max_blocking_threads(IPC_BLOCKING_THREADS)
            .thread_name("morino-ipc")
            .enable_io()
            .enable_time()
            .build()
            .context("starting daemon Tokio runtime")?;
        // Agent runtime polls are bounded one-shot jobs: share the daemon's
        // blocking pool instead of holding a thread per open workspace.
        morino_host::install_runtime_poll_spawner({
            let handle = runtime.handle().clone();
            move |job: RuntimePollJob| {
                // A panic must not escape the pool thread or skip the job's
                // producer accounting; the serial lane caught it the same way.
                drop(handle.spawn_blocking(move || {
                    let _ = std::panic::catch_unwind(AssertUnwindSafe(job));
                }));
            }
        });
        let result = serve(listen, &runtime);
        // Service shutdown already gave accepted work a bounded drain window.
        runtime.shutdown_background();
        result
    })();
    if let Some(guard) = logging {
        logging::shutdown(guard);
    }
    result
}

fn serve(listen: ListenConfig, runtime: &Runtime) -> Result<()> {
    // Open the backend before the socket exists: a client that can connect
    // must never reach a daemon that has not finished taking ownership.
    let config = StartupConfig::from_environment();
    let worktrees_dir = config
        .worktrees_dir
        .clone()
        .unwrap_or_else(|| config.data_dir.join("worktrees"));
    let store_lock = StoreLock::acquire(&config.data_dir)
        .inspect_err(|_| logging::start_failed("store_lock"))?;
    let container = std::env::var_os(process_supervisor::CONTAINER_SOCKET_ENV)
        .or_else(|| std::env::var_os("MORINO_SUPERVISOR_SOCKET"))
        .filter(|value| !value.is_empty())
        .map(process_supervisor::container::client::ContainerClient::connect);
    let process_host = container.as_ref().map(|client| {
        Arc::new(agents::process_host::SupervisorProcessHost::new(
            client.clone(),
            runtime.handle().clone(),
        ))
    });
    if let Some(host) = &process_host {
        let adoptable = runtime.block_on(host.load_handoff_inventory());
        if adoptable > 0 {
            eprintln!("morino-daemon inventoried {adoptable} live agent(s) from supervisor");
        }
    }
    let host_trait: Option<Arc<dyn ProcessHost>> = process_host
        .as_ref()
        .map(|h| Arc::clone(h) as Arc<dyn ProcessHost>);
    let mut dependencies: RuntimeDependencies =
        agents::dependencies_on_with_host(runtime.handle().clone(), host_trait.clone());
    if let Some(logger) = logging::logger() {
        dependencies = dependencies.with_logger(logger.clone());
    }
    let host = Host::open(config, epoch(), dependencies)
        .inspect_err(|_| logging::start_failed("backend_open"))?;
    let (owner, info, capabilities) = host.into_parts();
    let service = ServiceId {
        backend: BackendId::parse(info.backend_id.clone()).map_err(|error| {
            logging::start_failed("backend_identity");
            anyhow!("owner backend id: {error}")
        })?,
        epoch: info.epoch.0,
    };
    let mut state =
        DaemonState::new_with_container(owner, info, capabilities, service.clone(), container)
            .with_store_lock(store_lock)
            .with_process_host(host_trait)
            .with_worktrees_root(worktrees_dir);
    if state.pty.is_supervised() {
        let adopted = runtime.block_on(state.pty.adopt_from_supervisor(service));
        if adopted > 0 {
            eprintln!("morino-daemon adopted {adopted} live PTY(s) from supervisor");
        }
    }
    // Never advertise opt-in TLS when this process also exposes development TCP.
    let mut local_tls = if !listen.unix_only && listen.unix.is_some() && listen.remote.is_none() {
        let (control, listener) =
            local_tls::Service::new(state.data_root().join("secure-listener.enabled"));
        state.local_tls = Some(control);
        Some(listener)
    } else {
        None
    };
    let mut remote_tls = if !listen.unix_only {
        let backend_id = state.info().backend_id.clone();
        let registry = state.member_registry();
        let (control, listener) = remote_tls::Service::new(
            morino_paths::UserPaths::discover().remote_tls(),
            backend_id,
            Arc::new(move || {
                registry
                    .host_name()
                    .filter(|name| !name.trim().is_empty())
                    .or_else(metadata::hostname)
                    .unwrap_or_else(|| "Morino Host".into())
            }),
        );
        state.remote_tls = Some(control);
        Some(listener)
    } else {
        None
    };
    let state = Arc::new(state);
    state.files.start_cleanup();
    // Install signal receivers before publishing the endpoint. The main
    // thread stays outside the runtime for synchronous backend shutdown.
    let (term, interrupt) = {
        let _entered = runtime.enter();
        (
            signal(SignalKind::terminate())?,
            signal(SignalKind::interrupt())?,
        )
    };
    logging::started(
        PROTOCOL_VERSION,
        MIN_WIRE_SCHEMA_VERSION,
        WIRE_SCHEMA_VERSION,
        MAX_CONNECTIONS,
    );

    let (unix_acceptor, local_policy) = if let Some(path) = listen.unix {
        if let Some(parent) = path.parent() {
            ensure_private_dir(parent)
                .inspect_err(|_| logging::start_failed("socket_directory"))?;
        }
        let expected_token = auth::load_or_create(&path)
            .with_context(|| format!("publishing the user token beside {}", path.display()))
            .inspect_err(|_| logging::start_failed("token"))?;
        let acceptor = UnixAcceptor::bind(&path)
            .with_context(|| format!("binding {}", path.display()))
            .inspect_err(|_| logging::start_failed("socket_bind"))?;
        // The parent directory is private, and the socket itself is owner-only:
        // local clients never need group or world access.
        fs::set_permissions(acceptor.path(), fs::Permissions::from_mode(0o600))
            .with_context(|| format!("making {} owner-only", acceptor.path().display()))
            .inspect_err(|_| logging::start_failed("socket_permissions"))?;
        acceptor
            .set_nonblocking(true)
            .context("making the listening socket pollable")
            .inspect_err(|_| logging::start_failed("socket_nonblocking"))?;
        (
            Some(acceptor),
            Some(AdmissionPolicy::LocalToken(expected_token.into())),
        )
    } else {
        (None, None)
    };
    let remote_acceptor = if let Some(addr) = listen.remote {
        let acceptor = TcpAcceptor::bind(&addr)
            .with_context(|| format!("binding remote listener {addr}"))
            .inspect_err(|_| logging::start_failed("socket_bind"))?;
        acceptor
            .set_nonblocking(true)
            .context("making the remote listener pollable")
            .inspect_err(|_| logging::start_failed("socket_nonblocking"))?;
        Some(acceptor)
    } else {
        None
    };
    let identity = ServerIdentity {
        backend_id: state.info().backend_id.clone(),
        epoch: state.info().epoch,
        hostname: metadata::hostname(),
    };
    let (stop, _) = watch::channel(false);
    let context = Connections {
        state: state.clone(),
        identity,
        tasks: IpcTasks::new(runtime.handle().clone()),
    };
    let mut peers = JoinSet::new();
    let accept_result = runtime.block_on(context.accept(
        unix_acceptor,
        local_policy,
        remote_acceptor,
        local_tls.take(),
        remote_tls.take(),
        term,
        interrupt,
        &stop,
        &mut peers,
    ));
    logging::shutdown_started();
    let shutdown_started = Instant::now();
    stop.send_replace(true);
    let shutdown_result = state.shutdown();
    // Running frame routing and origin cleanup retain the state/store lock.
    // Don't wait forever for native I/O or a failed backend to unwind.
    if runtime
        .block_on(async {
            tokio::time::timeout(Duration::from_secs(5), async {
                while let Some(result) = peers.join_next().await {
                    log_connection_task(result);
                }
            })
            .await
        })
        .is_err()
    {
        eprintln!("timed out draining daemon connections");
    }
    if let Err(error) = shutdown_result {
        logging::shutdown_failed();
        return Err(anyhow!("shutting the backend down: {error}"));
    }
    logging::stopped(shutdown_started.elapsed());
    accept_result
}

// Output leases have their own 128-stream bound. Leave another 128 lane
// slots for business/control connections and bounded in-flight handshakes.
const MAX_CONNECTIONS: usize = 256;
// Handshakes on the optional listener cannot consume Unix management slots.
const MAX_TLS_CONNECTIONS: usize = 32;

#[derive(Clone)]
struct Connections {
    state: Arc<DaemonState>,
    identity: ServerIdentity,
    tasks: IpcTasks,
}

impl Connections {
    #[allow(clippy::too_many_arguments)]
    async fn accept(
        self,
        unix_acceptor: Option<UnixAcceptor>,
        local_policy: Option<AdmissionPolicy>,
        remote_acceptor: Option<TcpAcceptor>,
        mut local_tls: Option<local_tls::Service>,
        mut remote_tls: Option<remote_tls::Service>,
        mut term: Signal,
        mut interrupt: Signal,
        stop: &watch::Sender<bool>,
        peers: &mut JoinSet<()>,
    ) -> Result<()> {
        let unix_listener = unix_acceptor
            .map(|acceptor| {
                // SAFETY: the acceptor owns the listening fd for the AsyncFd lifetime.
                unsafe { AsyncFd::register_with_interest(acceptor, Interest::READABLE) }
                    .context("registering the listening socket")
                    .inspect_err(|_| logging::start_failed("socket_registration"))
            })
            .transpose()?;
        let remote_listener = remote_acceptor
            .map(|acceptor| {
                // SAFETY: the acceptor owns the listening fd for the AsyncFd lifetime.
                unsafe { AsyncFd::register_with_interest(acceptor, Interest::READABLE) }
                    .context("registering the remote listener")
                    .inspect_err(|_| logging::start_failed("socket_registration"))
            })
            .transpose()?;
        if let Some(listener) = &mut local_tls {
            listener.restore();
        }
        if let Some(listener) = &mut remote_tls {
            listener.restore();
        }
        logging::listening(PROTOCOL_VERSION);
        let slots = Arc::new(Semaphore::new(MAX_CONNECTIONS));
        let tls_slots = Arc::new(Semaphore::new(MAX_TLS_CONNECTIONS));
        loop {
            // Poll Unix and TLS fairly: a busy listener must not starve
            // either local management or the queue that owns the off switch.
            tokio::select! {
                _ = term.recv() => return Ok(()),
                _ = interrupt.recv() => return Ok(()),
                Some(result) = peers.join_next(), if !peers.is_empty() => log_connection_task(result),
                socket = async {
                    let listener = unix_listener.as_ref().expect("guarded by branch condition");
                    listener.async_io(Interest::READABLE, |listener| {
                        listener.try_accept()?.ok_or_else(|| std::io::ErrorKind::WouldBlock.into())
                    }).await
                }, if unix_listener.is_some() => {
                    let socket = socket.context("accepting a client").inspect_err(|_| logging::accept_failed())?;
                    let Ok(slot) = slots.clone().try_acquire_owned() else {
                        logging::connection_refused(MAX_CONNECTIONS, MAX_CONNECTIONS);
                        continue;
                    };
                    let policy = local_policy.clone().expect("unix listener carries local policy");
                    peers.spawn(self.clone().serve_native(socket, policy, stop.subscribe(), slot));
                }
                socket = async {
                    let listener = remote_listener.as_ref().expect("guarded by branch condition");
                    listener.async_io(Interest::READABLE, |listener| {
                        listener.try_accept()?.ok_or_else(|| std::io::ErrorKind::WouldBlock.into())
                    }).await
                }, if remote_listener.is_some() => {
                    let socket = socket.context("accepting a remote client").inspect_err(|_| logging::accept_failed())?;
                    let Ok(slot) = slots.clone().try_acquire_owned() else {
                        logging::connection_refused(MAX_CONNECTIONS, MAX_CONNECTIONS);
                        continue;
                    };
                    peers.spawn(self.clone().serve_native(socket, AdmissionPolicy::RemoteNoAuth, stop.subscribe(), slot));
                }
                peer = async {
                    local_tls.as_mut().expect("guarded by branch condition").next().await
                }, if local_tls.is_some() => {
                    let Some(peer) = peer else { continue };
                    let Ok(slot) = tls_slots.clone().try_acquire_owned() else {
                        logging::connection_refused(MAX_TLS_CONNECTIONS, MAX_TLS_CONNECTIONS);
                        continue;
                    };
                    peers.spawn(self.clone().serve_tls(peer, slot));
                }
                peer = async {
                    remote_tls.as_mut().expect("guarded by branch condition").next().await
                }, if remote_tls.is_some() => {
                    let Some(peer) = peer else { continue };
                    let Ok(slot) = tls_slots.clone().try_acquire_owned() else {
                        logging::connection_refused(MAX_TLS_CONNECTIONS, MAX_TLS_CONNECTIONS);
                        continue;
                    };
                    peers.spawn(self.clone().serve_paired_tls(peer, slot));
                }
            }
        }
    }

    async fn serve_tls(self, peer: local_tls::Peer, slot: OwnedSemaphorePermit) {
        let local_tls::Peer {
            socket,
            acceptor,
            mut stop,
        } = peer;
        let stream = tokio::select! {
            biased;
            _ = stop.wait_for(|stop| *stop) => return,
            result = acceptor.accept(socket) => match result {
                Ok(stream) => stream,
                // Authentication failures must not reach application framing.
                Err(_) => return,
            }
        };
        let (socket, relay) = match morino_transport::loopback_tls::bridge(stream) {
            Ok(lane) => lane,
            Err(error) => {
                logging::transport_failed(&error.into());
                return;
            }
        };
        let _slot = slot;
        let serving = self.serve(socket, AdmissionPolicy::LoopbackTls, stop.clone());
        tokio::pin!(serving);
        {
            tokio::pin!(relay);
            let driver_finished = tokio::select! {
                biased;
                _ = stop.wait_for(|stop| *stop) => false,
                _ = &mut relay => false,
                _ = &mut serving => true,
            };
            if driver_finished {
                // A terminal frame may still be buffered in the socket pair.
                // Give it a bounded drain, but never delay deactivation for it.
                tokio::select! {
                    biased;
                    _ = stop.wait_for(|stop| *stop) => (),
                    _ = tokio::time::timeout(Duration::from_millis(250), &mut relay) => (),
                }
                return;
            }
        }
        // The relay (including its socket) was dropped before waiting for
        // leased origin cleanup in the existing frame driver.
        serving.await;
    }

    async fn serve_paired_tls(self, peer: remote_tls::IncomingPeer, slot: OwnedSemaphorePermit) {
        let Some((stream, mut stop, _guard)) = peer.handshake().await else {
            return;
        };
        let (socket, relay) = match morino_transport::loopback_tls::bridge(stream) {
            Ok(lane) => lane,
            Err(error) => {
                logging::transport_failed(&error.into());
                return;
            }
        };
        let _slot = slot;
        let serving = self.serve(socket, AdmissionPolicy::PairedDevice, stop.clone());
        tokio::pin!(serving);
        {
            tokio::pin!(relay);
            let driver_finished = tokio::select! {
                biased;
                _ = stop.wait_for(|stop| *stop) => false,
                _ = &mut relay => false,
                _ = &mut serving => true,
            };
            if driver_finished {
                tokio::select! {
                    biased;
                    _ = stop.wait_for(|stop| *stop) => (),
                    _ = tokio::time::timeout(Duration::from_millis(250), &mut relay) => (),
                }
                return;
            }
        }
        serving.await;
    }

    async fn serve_native<T: DuplexTransport>(
        self,
        socket: T,
        policy: AdmissionPolicy,
        stop: watch::Receiver<bool>,
        _slot: OwnedSemaphorePermit,
    ) {
        self.serve(socket, policy, stop).await;
    }

    async fn serve<T: DuplexTransport>(
        self,
        socket: T,
        policy: AdmissionPolicy,
        mut stop: watch::Receiver<bool>,
    ) {
        let (mut reader, mut writer, cancel) = match split(socket) {
            Ok(halves) => halves,
            Err(error) => {
                logging::transport_failed(&error);
                return;
            }
        };
        let first = tokio::select! {
            biased;
            _ = stop.wait_for(|stop| *stop) => return,
            result = tokio::time::timeout(Duration::from_secs(5), reader.receive()) => match result {
                Ok(Ok(frame)) => frame,
                Ok(Err(error)) => { logging::transport_failed(&error); return; }
                Err(_) => { logging::first_frame_timed_out(); return; }
            }
        };
        if FrameHeader::decode(&first).is_ok_and(|header| header.kind == FrameKind::OutputBind) {
            // Keep the async halves and native decoder, including read-ahead.
            if let Err(error) =
                ipc::pty_lane::serve(reader, writer, cancel, &first, &policy, self.state, stop)
                    .await
            {
                logging::connection_failed(
                    logging::Lane::PtyOutput,
                    "output",
                    error.downcast_ref::<TransportError>(),
                );
                eprintln!("PTY output connection ended: {error:#}");
            }
            return;
        }
        let handshake = async {
            let mut identity = self.identity;
            if let Some(name) = self.state.host_name() {
                identity.hostname = Some(name);
            }
            let (reply, session) = prepare_accept(
                &first,
                identity,
                Limits::default(),
                WireSchemaRange::new(MIN_WIRE_SCHEMA_VERSION, WIRE_SCHEMA_VERSION),
                |hello| policy.authorize_handshake(hello.credential.as_deref()),
            )?;
            writer.send(&reply, Duration::from_secs(2)).await?;
            session.map_err(HandshakeError::Refused)
        };
        let session = tokio::select! {
            biased;
            _ = stop.wait_for(|stop| *stop) => return,
            result = handshake => match result {
                Ok(session) => session,
                Err(error) => { logging::handshake_failed(&error); return; }
            },
        };
        logging::client_connected(logging::Lane::Business);
        if let Err(error) = control::serve::serve(
            reader,
            writer,
            cancel,
            (session, policy),
            self.state,
            self.tasks,
            stop,
        )
        .await
        {
            eprintln!("connection ended: {error:#}");
        }
    }
}

fn split<T: DuplexTransport>(
    socket: T,
) -> Result<(UnixHalf, UnixHalf, Box<dyn Transport>), TransportError> {
    let FrameLane {
        reader,
        writer,
        cancel,
    } = socket.into_lane(Duration::from_secs(2))?;
    Ok((UnixHalf::new(reader)?, UnixHalf::new(writer)?, cancel))
}

fn log_connection_task(result: Result<(), JoinError>) {
    if let Err(error) = result {
        eprintln!("connection task failed: {error}");
    }
}

fn epoch() -> Epoch {
    Epoch(
        SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map(|elapsed| elapsed.as_nanos())
            .unwrap_or_default(),
    )
}

fn ensure_private_dir(path: &Path) -> Result<()> {
    fs::create_dir_all(path).with_context(|| format!("creating {}", path.display()))?;
    fs::set_permissions(path, fs::Permissions::from_mode(0o700))
        .with_context(|| format!("securing {}", path.display()))?;
    Ok(())
}

struct ListenConfig {
    unix: Option<PathBuf>,
    remote: Option<String>,
    unix_only: bool,
}

fn parse_remote_listen_target(raw: &str) -> Result<String> {
    let trimmed = raw.trim();
    let addr = if let Some((scheme, rest)) = trimmed.split_once("://") {
        if !matches!(scheme, "tcp" | "morino") {
            bail!(
                "unsupported remote listen scheme `{scheme}`; expected tcp://host:port or morino://host:port"
            );
        }
        rest.trim_end_matches('/')
    } else {
        trimmed
    };
    if addr.is_empty() || !addr.contains(':') {
        bail!("remote listen address must be host:port or scheme://host:port");
    }
    Ok(addr.to_owned())
}

fn listen_config() -> Result<ListenConfig> {
    let arguments: Vec<String> = std::env::args().skip(1).collect();
    let default_unix = || LocalPaths::discover().socket().to_path_buf();
    let mut unix = None;
    let mut remote = None;
    let mut explicit_listen = false;
    let mut unix_only = false;
    let mut index = 0;
    while index < arguments.len() {
        match arguments[index].as_str() {
            "--help" | "-h" => {
                println!(
                    "usage: morino-daemon [--listen <socket path | tcp://host:port>] [--listen-remote <tcp://host:port | host:port>] [--unix-only]\n\
                     \x20      morino-daemon health --socket <absolute path>\n\
                     \n\
                     --unix-only ignores MORINO_LISTEN_REMOTE and disables all TCP listeners.\n\
                     The default socket lives in the private per-user runtime directory."
                );
                std::process::exit(0);
            }
            "--listen" => {
                let value = arguments
                    .get(index + 1)
                    .ok_or_else(|| anyhow!("--listen needs a socket path or URL"))?;
                explicit_listen = true;
                if value.starts_with("tcp://") || value.starts_with("morino://") {
                    remote = Some(parse_remote_listen_target(value)?);
                } else if let Some(path) = value.strip_prefix("unix://") {
                    unix = Some(PathBuf::from(path));
                } else {
                    unix = Some(PathBuf::from(value));
                }
                index += 2;
            }
            "--unix-only" => {
                unix_only = true;
                index += 1;
            }
            "--listen-remote" => {
                let value = arguments.get(index + 1).ok_or_else(|| {
                    anyhow!("--listen-remote needs host:port or scheme://host:port")
                })?;
                remote = Some(parse_remote_listen_target(value)?);
                index += 2;
            }
            other => bail!("unknown argument {other:?}; try --help"),
        }
    }
    if !explicit_listen {
        unix = Some(default_unix());
    }
    if unix_only && remote.is_some() {
        bail!("--unix-only cannot be used with a TCP listener");
    }
    if !unix_only
        && remote.is_none()
        && let Ok(env_remote) = std::env::var("MORINO_LISTEN_REMOTE")
        && !env_remote.trim().is_empty()
    {
        remote = Some(parse_remote_listen_target(&env_remote)?);
    }
    Ok(ListenConfig {
        unix,
        remote,
        unix_only,
    })
}
