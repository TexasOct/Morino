//! Integrated native Rust `MorinoRelayV1` relay, P2P ICE signaling, and STUN server runtime.
use std::{process::ExitCode, sync::Arc, time::Duration};

use anyhow::{Context, Result};
use morino_relay::{
    generate_relay_secret,
    server::{RelayServer, RelayServerConfig},
    stun::spawn_stun_server,
};
use tokio::{
    net::{TcpListener, UdpSocket},
    signal,
    sync::{Semaphore, watch},
};

use crate::{cli, tls};

const TLS_HANDSHAKE_TIMEOUT: Duration = Duration::from_secs(10);

pub(crate) fn run() -> ExitCode {
    let action = match cli::parse() {
        Ok(action) => action,
        Err(error) => {
            eprintln!("error: {error:#}");
            return ExitCode::FAILURE;
        }
    };
    match action {
        cli::Action::GenerateSecret => match generate_relay_secret() {
            Ok(secret) => {
                println!("{secret}");
                ExitCode::SUCCESS
            }
            Err(error) => {
                eprintln!("error: failed to generate relay secret: {error}");
                ExitCode::FAILURE
            }
        },
        cli::Action::Serve(config) => match run_server(config) {
            Ok(()) => ExitCode::SUCCESS,
            Err(error) => {
                eprintln!("error: {error:#}");
                ExitCode::FAILURE
            }
        },
    }
}

fn run_server(config: cli::ServerCliConfig) -> Result<()> {
    let tls_acceptor = match &config.tls {
        Some((cert, key)) => Some(tls::load_tls_acceptor(cert, key)?),
        None => None,
    };

    let runtime = tokio::runtime::Builder::new_multi_thread()
        .enable_all()
        .build()
        .context("starting Tokio runtime")?;

    runtime.block_on(async move {
        let listener = TcpListener::bind(config.listen)
            .await
            .with_context(|| format!("binding {}", config.listen))?;
        let local_addr = listener.local_addr().unwrap_or(config.listen);

        let (stun_socket, advertised_stun) = if config.mode.allows_p2p() {
            let udp = UdpSocket::bind(config.stun_listen)
                .await
                .with_context(|| format!("binding UDP STUN {}", config.stun_listen))?;
            let stun_local = udp.local_addr().unwrap_or(config.stun_listen);
            let advertised = config.stun_public_addr.clone().unwrap_or_else(|| {
                if stun_local.ip().is_unspecified() {
                    format!(":{}", stun_local.port())
                } else {
                    stun_local.to_string()
                }
            });
            (Some((udp, stun_local)), Some(advertised))
        } else {
            (None, None)
        };

        let mut relay_config = RelayServerConfig::new(config.secret);
        relay_config.mode = config.mode;
        relay_config.stun_public_addr = advertised_stun.clone();
        relay_config.standby_target = if config.mode.allows_relay() {
            config.standby_pool
        } else {
            0
        };
        let relay = RelayServer::new(relay_config).context("initializing relay server")?;

        let (stop_tx, mut stop_rx) = watch::channel(false);
        let cleanup = relay.spawn_cleanup_task(stop_rx.clone());
        let stun_task = stun_socket
            .as_ref()
            .map(|(_, addr)| *addr)
            .zip(stun_socket.map(|(udp, _)| spawn_stun_server(udp, stop_rx.clone())));

        let mode_tls = if tls_acceptor.is_some() {
            "tls"
        } else {
            "plain"
        };
        let stun_summary = match (&stun_task, &advertised_stun) {
            (Some((addr, _)), Some(adv)) => format!("{addr} (advertised={adv})"),
            _ => "disabled".to_owned(),
        };
        eprintln!(
            "morino-relay-server listening on {local_addr} (mode={}, tls={mode_tls}, stun={stun_summary}, standby_pool={}, max_connections={})",
            config.mode.as_str(),
            if config.mode.allows_relay() {
                config.standby_pool
            } else {
                0
            },
            config.max_connections
        );

        let conn_slots = Arc::new(Semaphore::new(config.max_connections));
        let signal_stop = stop_tx.clone();
        tokio::spawn(async move {
            wait_for_shutdown_signal().await;
            let _ = signal_stop.send_replace(true);
        });

        loop {
            tokio::select! {
                biased;
                () = async { let _ = stop_rx.wait_for(|stop| *stop).await; } => break,
                accepted = listener.accept() => {
                    let Ok((stream, _peer)) = accepted else {
                        continue;
                    };
                    let _ = stream.set_nodelay(true);
                    let Ok(permit) = conn_slots.clone().try_acquire_owned() else {
                        drop(stream);
                        continue;
                    };
                    let relay = relay.clone();
                    let acceptor = tls_acceptor.clone();
                    tokio::spawn(async move {
                        let _permit = permit;
                        if let Some(acceptor) = acceptor {
                            match tokio::time::timeout(TLS_HANDSHAKE_TIMEOUT, acceptor.accept(stream)).await {
                                Ok(Ok(tls_stream)) => relay.serve_stream(tls_stream).await,
                                Ok(Err(_)) | Err(_) => {}
                            }
                        } else {
                            relay.serve_stream(stream).await;
                        }
                    });
                }
            }
        }

        let _ = stop_tx.send_replace(true);
        let _ = cleanup.await;
        if let Some((_, handle)) = stun_task {
            let _ = handle.await;
        }
        let stats = relay.stats();
        eprintln!(
            "morino-relay-server stopped (standby_hits={}, open_stream_fallbacks={}, p2p_signals={}, active_streams={})",
            stats.standby_hits,
            stats.open_stream_fallbacks,
            stats.p2p_signals,
            stats.active_streams
        );
        Ok(())
    })
}

async fn wait_for_shutdown_signal() {
    #[cfg(unix)]
    {
        let mut sigterm = signal::unix::signal(signal::unix::SignalKind::terminate()).ok();
        if let Some(sigterm) = sigterm.as_mut() {
            tokio::select! {
                _ = signal::ctrl_c() => {}
                _ = sigterm.recv() => {}
            }
            return;
        }
    }
    let _ = signal::ctrl_c().await;
}
