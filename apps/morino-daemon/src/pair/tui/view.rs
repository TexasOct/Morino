//! Modern Hermes/Paseo-inspired borderless renderer for the inline pairing TUI.
use std::time::Instant;

use morino_wire::pairing::{
    PAIRING_DISCOVERY_PORT, WirePairingSession, WirePendingPair, WireRelayProviderKind,
    WireRelayStatus, WireTransportMode, WireTransportSnapshot,
};
use ratatui::{
    Frame,
    layout::{Constraint, Direction, Layout, Rect},
    text::{Line, Span},
    widgets::{Block, BorderType, Borders, Paragraph, Wrap},
};

use super::{
    layout::{LayoutPlan, QrPlacement},
    theme::Theme,
};
use crate::pair::{
    client::RelaySummary,
    qr::QrGraphic,
    state::{
        ActiveTab, ApprovalChoice, PAIRING_TTL_SECS, PairState, Phase, RevokeChoice,
        TransportField, format_code, format_endpoints, format_pin, format_relative_age,
        format_remaining,
    },
};

pub(crate) fn render(
    frame: &mut Frame<'_>,
    state: &PairState,
    plan: LayoutPlan,
    theme: Theme,
    now: Instant,
) {
    let area = frame.area();
    if area.height < 4 || area.width < 24 {
        return;
    }

    let chunks = Layout::default()
        .direction(Direction::Vertical)
        .constraints([
            Constraint::Length(1),
            Constraint::Length(1),
            Constraint::Min(1),
            Constraint::Length(1),
        ])
        .split(area);

    render_header(frame, chunks[0], state, theme);
    render_hairline(frame, chunks[1], theme);

    match state.tab {
        ActiveTab::Pairing => render_pairing_tab(frame, chunks[2], state, plan, theme, now),
        ActiveTab::Transport => render_transport_tab(frame, chunks[2], state, theme),
        ActiveTab::Devices => render_devices_tab(frame, chunks[2], state, theme, now),
    }

    render_footer(frame, chunks[3], state, theme);
}

fn render_header(frame: &mut Frame<'_>, area: Rect, state: &PairState, theme: Theme) {
    let left_text = format!("  ◆ Morino · {}", state.host_name);
    let devices_label = if state.devices.is_empty() {
        "Devices".to_owned()
    } else {
        format!("Devices {}", state.devices.len())
    };
    let right_width =
        ("Pairing".len() + 5 + "Transport".len() + 5 + devices_label.len() + 2) as u16;

    if area.width > right_width + 12 {
        let cols = Layout::default()
            .direction(Direction::Horizontal)
            .constraints([Constraint::Min(1), Constraint::Length(right_width)])
            .split(area);
        let left = Line::from(vec![
            Span::styled("  ◆ ", theme.brand()),
            Span::styled("Morino", theme.title()),
            Span::styled(" · ", theme.muted()),
            Span::styled(state.host_name.clone(), theme.text()),
        ]);
        frame.render_widget(Paragraph::new(left), cols[0]);

        let pairing_style = if state.tab == ActiveTab::Pairing {
            theme.tab_active()
        } else {
            theme.muted()
        };
        let transport_style = if state.tab == ActiveTab::Transport {
            theme.tab_active()
        } else {
            theme.muted()
        };
        let devices_style = if state.tab == ActiveTab::Devices {
            theme.tab_active()
        } else {
            theme.muted()
        };
        let right = Line::from(vec![
            Span::styled("Pairing", pairing_style),
            Span::styled("  │  ", theme.muted()),
            Span::styled("Transport", transport_style),
            Span::styled("  │  ", theme.muted()),
            Span::styled(devices_label, devices_style),
            Span::raw("  "),
        ]);
        frame.render_widget(Paragraph::new(right), cols[1]);
    } else {
        let left = Line::from(Span::styled(
            truncate_chars(&left_text, area.width as usize),
            theme.title(),
        ));
        frame.render_widget(Paragraph::new(left), area);
    }
}

fn render_hairline(frame: &mut Frame<'_>, area: Rect, theme: Theme) {
    let rule_len = area.width.saturating_sub(4) as usize;
    let line = Line::from(Span::styled(
        format!("  {}", "─".repeat(rule_len)),
        theme.muted(),
    ));
    frame.render_widget(Paragraph::new(line), area);
}

fn render_pairing_tab(
    frame: &mut Frame<'_>,
    area: Rect,
    state: &PairState,
    plan: LayoutPlan,
    theme: Theme,
    now: Instant,
) {
    if state.show_raw_link
        && let Some(link) = state.active_link()
    {
        let mut lines = vec![
            Line::from(""),
            Line::from(Span::styled(
                "  Raw pairing link (no borders, safe to select):",
                theme.muted(),
            )),
            Line::from(""),
        ];
        lines.push(Line::from(Span::styled(link.to_owned(), theme.text())));
        if let Some((toast, is_error)) = state.active_toast(now) {
            lines.push(Line::from(""));
            lines.push(render_toast_line(toast, is_error, theme));
        }
        frame.render_widget(Paragraph::new(lines).wrap(Wrap { trim: false }), area);
        return;
    }

    match &state.phase {
        Phase::Starting => {
            let lines = vec![
                Line::from(""),
                Line::from(vec![
                    Span::styled(format!("  {}  ", state.spinner_glyph()), theme.accent()),
                    Span::styled("Starting pairing session…", theme.text()),
                ]),
                Line::from(Span::styled(
                    format!("     {}", state.socket_display),
                    theme.muted(),
                )),
            ];
            frame.render_widget(Paragraph::new(lines), area);
        }
        Phase::Active {
            session,
            relay,
            qr,
            qr_error,
            pending,
            approval_choice,
        } => {
            let status_height = if pending.is_some() { 5 } else { 2 };
            let (body, link_area, status_area) = if area.height >= 16 {
                let sections = Layout::default()
                    .direction(Direction::Vertical)
                    .constraints([
                        Constraint::Length(1),
                        Constraint::Min(1),
                        Constraint::Length(1),
                        Constraint::Length(1),
                        Constraint::Length(1),
                        Constraint::Length(status_height),
                        Constraint::Length(1),
                    ])
                    .split(area);
                (sections[1], sections[3], sections[5])
            } else {
                let sections = Layout::default()
                    .direction(Direction::Vertical)
                    .constraints([
                        Constraint::Min(1),
                        Constraint::Length(1),
                        Constraint::Length(status_height),
                    ])
                    .split(area);
                (sections[0], sections[1], sections[2])
            };
            match plan.qr {
                QrPlacement::SideBySide if qr.is_some() => {
                    let graphic = qr.as_ref().expect("checked");
                    let cols = Layout::default()
                        .direction(Direction::Horizontal)
                        .constraints([
                            Constraint::Length(2),
                            Constraint::Length(graphic.width_cols),
                            Constraint::Length(3),
                            Constraint::Min(20),
                        ])
                        .split(body);
                    render_qr_block(frame, cols[1], graphic, theme);
                    let rail_lines = build_code_rail(
                        session,
                        relay.as_ref(),
                        state.transport.as_ref(),
                        theme,
                        false,
                    );
                    frame.render_widget(Paragraph::new(rail_lines), cols[3]);
                }
                QrPlacement::Stacked if qr.is_some() => {
                    let graphic = qr.as_ref().expect("checked");
                    let rows = Layout::default()
                        .direction(Direction::Vertical)
                        .constraints([
                            Constraint::Length(graphic.height_rows),
                            Constraint::Length(1),
                            Constraint::Min(1),
                        ])
                        .split(body);
                    let qr_rect = Rect {
                        x: rows[0].x.saturating_add(2),
                        y: rows[0].y,
                        width: graphic.width_cols.min(rows[0].width.saturating_sub(2)),
                        height: rows[0].height,
                    };
                    render_qr_block(frame, qr_rect, graphic, theme);
                    let rail_lines = build_code_rail(
                        session,
                        relay.as_ref(),
                        state.transport.as_ref(),
                        theme,
                        true,
                    );
                    frame.render_widget(Paragraph::new(rail_lines), rows[2]);
                }
                _ => {
                    let rail_lines = build_code_rail(
                        session,
                        relay.as_ref(),
                        state.transport.as_ref(),
                        theme,
                        true,
                    );
                    frame.render_widget(Paragraph::new(rail_lines), body);
                }
            }

            // Link line (always unobstructed, outside any box frame).
            let link_max = link_area.width.saturating_sub(11) as usize;
            let link_preview = truncate_chars(&session.pair_uri, link_max);
            let link_line = Line::from(vec![
                Span::styled("  Link   ", theme.muted()),
                Span::styled(link_preview, theme.text()),
            ]);
            frame.render_widget(Paragraph::new(link_line), link_area);

            if let Some(pending_req) = pending {
                render_approval_card(frame, status_area, pending_req, *approval_choice, theme);
            } else {
                let mut status_lines = Vec::new();
                if let Some((toast, is_error)) = state.active_toast(now) {
                    status_lines.push(render_toast_line(toast, is_error, theme));
                } else {
                    status_lines.push(Line::from(vec![
                        Span::styled(format!("  {}  ", state.spinner_glyph()), theme.accent()),
                        Span::styled("Waiting for device to connect…", theme.text()),
                    ]));
                }
                if let QrPlacement::TooSmall {
                    needed_cols,
                    needed_rows,
                } = plan.qr
                {
                    status_lines.push(Line::from(Span::styled(
                        format!(
                            "     Terminal needs ≥ {needed_cols}×{needed_rows} for QR — press c to copy link"
                        ),
                        theme.muted(),
                    )));
                } else if let Some(err) = qr_error.as_deref().filter(|_| state.show_qr) {
                    status_lines.push(Line::from(Span::styled(
                        format!("     QR unavailable: {err}"),
                        theme.warning(),
                    )));
                }
                frame.render_widget(Paragraph::new(status_lines), status_area);
            }
        }
        Phase::Completed {
            device_name,
            device_id,
            endpoint,
        } => {
            let id_text = device_id
                .as_deref()
                .map(|id| format!(" ({id})"))
                .unwrap_or_default();
            let ep_text = endpoint
                .as_deref()
                .map(|ep| format!(" · {ep}"))
                .unwrap_or_default();
            let lines = vec![
                Line::from(""),
                Line::from(vec![
                    Span::styled("  ✓ ", theme.success()),
                    Span::styled(
                        format!("Paired {device_name}{id_text}{ep_text}"),
                        theme.title(),
                    ),
                ]),
                Line::from(""),
                Line::from(Span::styled(
                    "    Press r to pair another device, or Enter/q to finish.",
                    theme.muted(),
                )),
            ];
            frame.render_widget(Paragraph::new(lines), area);
        }
        Phase::Expired { reason } => {
            let lines = vec![
                Line::from(""),
                Line::from(vec![
                    Span::styled("  ┃  ", theme.warning()),
                    Span::styled(reason.clone(), theme.warning()),
                ]),
                Line::from(vec![
                    Span::styled("  ┃  ", theme.warning()),
                    Span::styled(
                        "Press r to start a new pairing code, or q to quit.",
                        theme.muted(),
                    ),
                ]),
            ];
            frame.render_widget(Paragraph::new(lines), area);
        }
        Phase::Busy { message } => {
            let lines = vec![
                Line::from(""),
                Line::from(vec![
                    Span::styled("  ┃  ", theme.warning()),
                    Span::styled(message.clone(), theme.warning()),
                ]),
                Line::from(vec![
                    Span::styled("  ┃  ", theme.warning()),
                    Span::styled(
                        "Switch to Devices with Tab, press r to retry, or q to quit.",
                        theme.muted(),
                    ),
                ]),
            ];
            frame.render_widget(Paragraph::new(lines), area);
        }
        Phase::Error { message } => {
            let lines = vec![
                Line::from(""),
                Line::from(vec![
                    Span::styled("  ┃  ", theme.danger()),
                    Span::styled(message.clone(), theme.danger()),
                ]),
                Line::from(vec![
                    Span::styled("  ┃  ", theme.danger()),
                    Span::styled("Press r to retry, or q to exit.", theme.muted()),
                ]),
            ];
            frame.render_widget(Paragraph::new(lines), area);
        }
    }
}

fn build_code_rail(
    session: &WirePairingSession,
    relay: Option<&RelaySummary>,
    transport: Option<&WireTransportSnapshot>,
    theme: Theme,
    indent: bool,
) -> Vec<Line<'static>> {
    let pad = if indent { "  " } else { "" };
    let rail = || Span::styled(format!("{pad}┃  "), theme.rail());

    let bar_width = 18usize;
    let ratio = (session.expires_in_secs.min(PAIRING_TTL_SECS) as f64) / (PAIRING_TTL_SECS as f64);
    let filled = (ratio * bar_width as f64).round() as usize;
    let empty = bar_width.saturating_sub(filled);
    let urgent = session.expires_in_secs <= 30;
    let bar_style = if urgent {
        theme.warning()
    } else {
        theme.accent()
    };
    let remain_style = if urgent {
        theme.warning()
    } else {
        theme.muted()
    };

    let is_relay = relay.is_some()
        || transport.is_some_and(|snapshot| snapshot.mode == WireTransportMode::Relay);

    let mut lines = vec![
        Line::from(vec![rail(), Span::styled("PAIRING CODE", theme.muted())]),
        Line::from(vec![rail()]),
        Line::from(vec![
            rail(),
            Span::styled(
                format!("  {}", format_code(&session.code)),
                theme.hero_code(),
            ),
        ]),
        Line::from(vec![rail()]),
        Line::from(vec![
            rail(),
            Span::styled("━".repeat(filled), bar_style),
            Span::styled("─".repeat(empty), theme.muted()),
            Span::styled(
                format!("  {} left", format_remaining(session.expires_in_secs)),
                remain_style,
            ),
        ]),
        Line::from(vec![rail()]),
    ];

    if is_relay {
        let mode_label = match relay {
            Some(RelaySummary::CloudflareWorker { .. }) => "Relay · Cloudflare Worker",
            Some(RelaySummary::Tailscale { .. }) => "Relay · Tailscale",
            None => "Relay",
        };
        let (status_text, status_style) = match transport.map(|snap| &snap.relay.status) {
            Some(WireRelayStatus::Connected { endpoint_summary }) => {
                (format!("● Connected · {endpoint_summary}"), theme.success())
            }
            Some(WireRelayStatus::Connecting) => ("⠋ Connecting…".to_owned(), theme.accent()),
            Some(WireRelayStatus::Reconnecting {
                attempt,
                last_error,
            }) => match last_error {
                Some(err) => (
                    format!("× Reconnecting #{attempt} · {err}"),
                    theme.warning(),
                ),
                None => (format!("⠋ Reconnecting #{attempt}…"), theme.warning()),
            },
            Some(WireRelayStatus::Error { message }) => (format!("× {message}"), theme.danger()),
            Some(WireRelayStatus::NeedsAuth { .. }) => ("× Needs auth".to_owned(), theme.warning()),
            Some(WireRelayStatus::Disabled) | None => (
                relay
                    .map(RelaySummary::compact_label)
                    .unwrap_or_else(|| "Cloudflare Worker".to_owned()),
                theme.success(),
            ),
        };
        lines.push(Line::from(vec![
            rail(),
            Span::styled("Mode        ", theme.muted()),
            Span::styled(mode_label, theme.text()),
        ]));
        lines.push(Line::from(vec![
            rail(),
            Span::styled("Status      ", theme.muted()),
            Span::styled(status_text, status_style),
        ]));
        lines.push(Line::from(vec![
            rail(),
            Span::styled("Inbound     ", theme.muted()),
            Span::styled("none (0 open ports)", theme.muted()),
        ]));
    } else {
        lines.push(Line::from(vec![
            rail(),
            Span::styled("Mode        ", theme.muted()),
            Span::styled("Direct", theme.text()),
        ]));
        lines.push(Line::from(vec![
            rail(),
            Span::styled("Listen      ", theme.muted()),
            Span::styled(
                format_endpoints(&session.endpoints, session.port),
                theme.text(),
            ),
        ]));
        lines.push(Line::from(vec![
            rail(),
            Span::styled("Discovery   ", theme.muted()),
            Span::styled(format!("UDP :{PAIRING_DISCOVERY_PORT}"), theme.text()),
        ]));
    }
    lines.push(Line::from(vec![
        rail(),
        Span::styled("SPKI Pin    ", theme.muted()),
        Span::styled(format_pin(&session.pin), theme.text()),
    ]));
    lines
}

fn render_transport_tab(frame: &mut Frame<'_>, area: Rect, state: &PairState, theme: Theme) {
    let form = &state.transport_form;
    let mode_focused = form.focused == TransportField::Mode;
    let direct_radio = if form.mode == WireTransportMode::Direct {
        "(●) Direct"
    } else {
        "( ) Direct"
    };
    let relay_radio = if form.mode == WireTransportMode::Relay {
        "(●) Relay"
    } else {
        "( ) Relay"
    };
    let mut lines = vec![
        Line::from(""),
        Line::from(vec![
            Span::styled(if mode_focused { "  ❯ " } else { "    " }, theme.accent()),
            Span::styled("Mode    ", theme.muted()),
            Span::styled(
                direct_radio,
                if form.mode == WireTransportMode::Direct {
                    theme.tab_active()
                } else {
                    theme.muted()
                },
            ),
            Span::raw("    "),
            Span::styled(
                relay_radio,
                if form.mode == WireTransportMode::Relay {
                    theme.tab_active()
                } else {
                    theme.muted()
                },
            ),
            Span::styled("   ←/→ switch", theme.muted()),
        ]),
        Line::from(""),
    ];

    match form.mode {
        WireTransportMode::Direct => {
            let snap = state.transport.as_ref().map(|item| &item.direct);
            let listen_label = snap
                .and_then(|direct| direct.listening_port)
                .map(|port| format!("● listening :{port}"))
                .unwrap_or_else(|| "idle until applied".to_owned());
            let env_managed = snap.is_some_and(|direct| direct.managed_by_env);
            let adv_focused = form.focused == TransportField::AdvertiseHosts;
            lines.push(Line::from(vec![
                Span::styled("  ┃  ", theme.rail()),
                Span::styled("Direct (LAN / TCP / QUIC)", theme.title()),
            ]));
            lines.push(Line::from(vec![
                Span::styled("  ┃  ", theme.rail()),
                Span::styled("Listener     ", theme.muted()),
                Span::styled(listen_label, theme.text()),
            ]));
            lines.push(Line::from(vec![
                Span::styled("  ┃  ", theme.rail()),
                Span::styled("Discovery    ", theme.muted()),
                Span::styled(format!("UDP :{PAIRING_DISCOVERY_PORT}"), theme.text()),
            ]));
            lines.push(Line::from(vec![Span::styled("  ┃", theme.rail())]));
            let adv_cursor = if adv_focused { "█" } else { "" };
            let adv_value = if form.advertise_input.is_empty() && !adv_focused {
                "(auto-detect)".to_owned()
            } else {
                format!("{}{adv_cursor}", form.advertise_input)
            };
            lines.push(Line::from(vec![
                Span::styled("  ┃  ", theme.rail()),
                Span::styled(if adv_focused { "❯ " } else { "  " }, theme.accent()),
                Span::styled("Advertise    ", theme.muted()),
                Span::styled(
                    adv_value,
                    if adv_focused {
                        theme.title()
                    } else {
                        theme.text()
                    },
                ),
            ]));
            lines.push(Line::from(vec![
                Span::styled("  ┃  ", theme.rail()),
                Span::styled(
                    if env_managed {
                        "  Managed by MORINO_PAIR_ADVERTISE_HOSTS (read-only)."
                    } else {
                        "  Optional comma-separated hostnames or Tailscale/VPN IPs."
                    },
                    theme.muted(),
                ),
            ]));
        }
        WireTransportMode::Relay => {
            let snap = state.transport.as_ref().map(|item| &item.relay);
            let env_managed = snap.is_some_and(|relay| relay.managed_by_env);
            let secret_saved = snap.is_some_and(|relay| relay.secret_configured);
            let prov_focused = form.focused == TransportField::Provider;
            let url_focused = form.focused == TransportField::RelayUrl;
            let sec_focused = form.focused == TransportField::RelaySecret;

            lines.push(Line::from(vec![
                Span::styled("  ┃  ", theme.rail()),
                Span::styled("Relay Provider (zero inbound ports)", theme.title()),
            ]));
            lines.push(Line::from(vec![
                Span::styled("  ┃  ", theme.rail()),
                Span::styled(if prov_focused { "❯ " } else { "  " }, theme.accent()),
                Span::styled(
                    if form.provider == WireRelayProviderKind::CloudflareWorker {
                        "◉ Cloudflare Worker"
                    } else {
                        "○ Cloudflare Worker"
                    },
                    if form.provider == WireRelayProviderKind::CloudflareWorker {
                        theme.tab_active()
                    } else {
                        theme.muted()
                    },
                ),
                Span::styled("   Self-hosted E2EE worker", theme.muted()),
            ]));
            lines.push(Line::from(vec![
                Span::styled("  ┃  ", theme.rail()),
                Span::styled("  ", theme.accent()),
                Span::styled(
                    if form.provider == WireRelayProviderKind::Tailscale {
                        "◉ Tailscale"
                    } else {
                        "○ Tailscale"
                    },
                    theme.muted(),
                ),
                Span::styled(
                    "           Coming soon (use Direct + Tailscale IP)",
                    theme.muted(),
                ),
            ]));
            lines.push(Line::from(vec![Span::styled("  ┃", theme.rail())]));
            let url_cursor = if url_focused { "█" } else { "" };
            let url_text = if form.relay_url_input.is_empty() && !url_focused {
                "https://relay.example.com".to_owned()
            } else {
                format!("{}{url_cursor}", form.relay_url_input)
            };
            lines.push(Line::from(vec![
                Span::styled("  ┃  ", theme.rail()),
                Span::styled(if url_focused { "❯ " } else { "  " }, theme.accent()),
                Span::styled("Worker URL   ", theme.muted()),
                Span::styled(
                    url_text,
                    if url_focused {
                        theme.title()
                    } else {
                        theme.text()
                    },
                ),
            ]));
            let sec_cursor = if sec_focused { "█" } else { "" };
            let sec_display = if !form.relay_secret_input.is_empty() {
                format!(
                    "{}{sec_cursor}",
                    "•".repeat(form.relay_secret_input.chars().count().min(24))
                )
            } else if secret_saved {
                format!("(saved · leave blank to keep){sec_cursor}")
            } else {
                format!("(required){sec_cursor}")
            };
            lines.push(Line::from(vec![
                Span::styled("  ┃  ", theme.rail()),
                Span::styled(if sec_focused { "❯ " } else { "  " }, theme.accent()),
                Span::styled("Secret       ", theme.muted()),
                Span::styled(
                    sec_display,
                    if sec_focused {
                        theme.title()
                    } else {
                        theme.muted()
                    },
                ),
            ]));
            if env_managed {
                lines.push(Line::from(vec![
                    Span::styled("  ┃  ", theme.rail()),
                    Span::styled(
                        "  Managed by MORINO_RELAY_URL / MORINO_RELAY_SECRET (read-only).",
                        theme.muted(),
                    ),
                ]));
            } else {
                lines.push(Line::from(vec![
                    Span::styled("  ┃  ", theme.rail()),
                    Span::styled(
                        "  Stored owner-only (0600) in transport.json.",
                        theme.muted(),
                    ),
                ]));
            }
        }
    }

    if form.verifying {
        lines.push(Line::from(""));
        lines.push(Line::from(vec![
            Span::styled(format!("  {}  ", state.spinner_glyph()), theme.accent()),
            Span::styled("Verifying connection before switching…", theme.text()),
        ]));
    } else if let Some(err) = &form.error {
        lines.push(Line::from(""));
        lines.push(Line::from(vec![
            Span::styled("  ×  ", theme.danger()),
            Span::styled(err.clone(), theme.danger()),
        ]));
    }

    frame.render_widget(Paragraph::new(lines), area);
}

fn render_qr_block(frame: &mut Frame<'_>, area: Rect, graphic: &QrGraphic, theme: Theme) {
    let lines: Vec<Line<'static>> = graphic
        .lines
        .iter()
        .take(area.height as usize)
        .map(|row| Line::from(Span::styled(row.clone(), theme.qr())))
        .collect();
    frame.render_widget(Paragraph::new(lines), area);
}

fn render_approval_card(
    frame: &mut Frame<'_>,
    area: Rect,
    pending: &WirePendingPair,
    choice: ApprovalChoice,
    theme: Theme,
) {
    let inner_area = Rect {
        x: area.x.saturating_add(2),
        y: area.y,
        width: area.width.saturating_sub(4),
        height: area.height,
    };
    let block = Block::default()
        .borders(Borders::ALL)
        .border_type(BorderType::Rounded)
        .border_style(theme.accent())
        .title(Span::styled(" Incoming pairing request ", theme.brand()));
    let inner = block.inner(inner_area);
    frame.render_widget(block, inner_area);

    let allow_style = if choice == ApprovalChoice::Allow {
        theme.pill_selected()
    } else {
        theme.pill_idle()
    };
    let decline_style = if choice == ApprovalChoice::Decline {
        theme.pill_danger_selected()
    } else {
        theme.pill_idle()
    };
    let content = vec![
        Line::from(vec![
            Span::styled(format!("  {} ", pending.device_name), theme.title()),
            Span::styled("·  code ", theme.muted()),
            Span::styled(format_code(&pending.verification_code), theme.text()),
            Span::styled(format!("  ·  {}", pending.request_id), theme.muted()),
        ]),
        Line::from(""),
        Line::from(vec![
            Span::raw("  "),
            Span::styled(" Allow ", allow_style),
            Span::raw("   "),
            Span::styled(" Decline ", decline_style),
            Span::styled("    ←/→ choose · Enter confirm · y/n", theme.muted()),
        ]),
    ];
    frame.render_widget(Paragraph::new(content), inner);
}

fn render_devices_tab(
    frame: &mut Frame<'_>,
    area: Rect,
    state: &PairState,
    theme: Theme,
    now: Instant,
) {
    let mut lines = vec![Line::from("")];
    if state.devices.is_empty() {
        lines.push(Line::from(Span::styled(
            "  No paired devices yet. Switch to Pairing to add one.",
            theme.muted(),
        )));
    } else {
        for (idx, device) in state.devices.iter().enumerate() {
            let selected = idx == state.selected_device;
            let cursor = if selected { "❯ " } else { "  " };
            let (dot, dot_style, status_text) = if device.connected {
                ("● ", theme.success(), "online ")
            } else {
                ("○ ", theme.muted(), "offline")
            };
            let name_style = if selected {
                theme.title()
            } else {
                theme.text()
            };
            let short_id = truncate_chars(&device.device_id, 14);
            lines.push(Line::from(vec![
                Span::styled(format!("  {cursor}"), theme.accent()),
                Span::styled(dot, dot_style),
                Span::styled(
                    format!("{:<22} ", truncate_chars(&device.device_name, 22)),
                    name_style,
                ),
                Span::styled(format!("{status_text}  "), dot_style),
                Span::styled(format!("{short_id:<14}  "), theme.muted()),
                Span::styled(
                    format!("paired {}", format_relative_age(device.paired_at_unix)),
                    theme.muted(),
                ),
            ]));
        }
    }

    if let Some((target, choice)) = &state.revoke_prompt {
        let revoke_style = if *choice == RevokeChoice::Revoke {
            theme.pill_danger_selected()
        } else {
            theme.pill_idle()
        };
        let cancel_style = if *choice == RevokeChoice::Cancel {
            theme.pill_selected()
        } else {
            theme.pill_idle()
        };
        lines.push(Line::from(""));
        lines.push(Line::from(vec![
            Span::styled("  ┃  ", theme.danger()),
            Span::styled(
                format!(
                    "Revoke \"{}\" ({})? Active mTLS sessions will close.",
                    target.device_name, target.device_id
                ),
                theme.text(),
            ),
        ]));
        lines.push(Line::from(vec![
            Span::styled("  ┃   ", theme.danger()),
            Span::styled(" Revoke ", revoke_style),
            Span::raw("   "),
            Span::styled(" Cancel ", cancel_style),
        ]));
    } else if let Some((toast, is_error)) = state.active_toast(now) {
        lines.push(Line::from(""));
        lines.push(render_toast_line(toast, is_error, theme));
    }

    frame.render_widget(Paragraph::new(lines), area);
}

fn render_toast_line(text: &str, is_error: bool, theme: Theme) -> Line<'static> {
    if is_error {
        Line::from(vec![
            Span::styled("  ×  ", theme.danger()),
            Span::styled(text.to_owned(), theme.danger()),
        ])
    } else {
        Line::from(vec![
            Span::styled("  ✓  ", theme.success()),
            Span::styled(text.to_owned(), theme.success()),
        ])
    }
}

fn render_footer(frame: &mut Frame<'_>, area: Rect, state: &PairState, theme: Theme) {
    let hints: Vec<(&str, &str)> = match state.tab {
        ActiveTab::Transport => {
            vec![
                ("←/→", "switch"),
                ("tab", "field"),
                ("enter", "verify & apply"),
                ("esc", "back"),
            ]
        }
        ActiveTab::Devices if state.revoke_prompt.is_some() => {
            vec![("←/→", "choose"), ("enter", "confirm"), ("esc", "cancel")]
        }
        ActiveTab::Devices => {
            let mut items = vec![("↑/↓", "move")];
            if !state.devices.is_empty() {
                items.push(("x", "revoke"));
            }
            items.push(("tab", "pairing"));
            items.push(("q", "quit"));
            items
        }
        ActiveTab::Pairing if state.show_raw_link => {
            vec![("c", "copy link"), ("l/esc", "back"), ("q", "quit")]
        }
        ActiveTab::Pairing => match &state.phase {
            Phase::Active {
                pending: Some(_), ..
            } => {
                vec![
                    ("←/→", "choose"),
                    ("enter", "confirm"),
                    ("y", "allow"),
                    ("n", "decline"),
                    ("tab", "devices"),
                    ("q", "cancel"),
                ]
            }
            Phase::Active { .. } => {
                let qr_hint = if state.show_qr { "hide qr" } else { "show qr" };
                vec![
                    ("c", "copy link"),
                    ("l", "raw link"),
                    ("t", "transport"),
                    ("v", qr_hint),
                    ("r", "new code"),
                    ("tab", "devices"),
                    ("q", "cancel"),
                ]
            }
            Phase::Completed { .. } => {
                vec![
                    ("r", "pair another"),
                    ("enter/q", "finish"),
                    ("tab", "devices"),
                ]
            }
            Phase::Expired { .. } => {
                vec![("r", "new code"), ("tab", "devices"), ("q", "quit")]
            }
            Phase::Busy { .. } | Phase::Error { .. } => {
                vec![("r", "retry"), ("tab", "devices"), ("q", "quit")]
            }
            Phase::Starting => vec![("q", "cancel")],
        },
    };

    let mut spans = vec![Span::raw("  ")];
    for (idx, (key, label)) in hints.into_iter().enumerate() {
        if idx > 0 {
            spans.push(Span::styled("  ·  ", theme.muted()));
        }
        spans.push(Span::styled(key.to_owned(), theme.text()));
        spans.push(Span::styled(format!(" {label}"), theme.muted()));
    }
    frame.render_widget(Paragraph::new(Line::from(spans)), area);
}

fn truncate_chars(text: &str, max_chars: usize) -> String {
    if max_chars == 0 {
        return String::new();
    }
    let count = text.chars().count();
    if count <= max_chars {
        return text.to_owned();
    }
    if max_chars == 1 {
        return "…".to_owned();
    }
    let prefix: String = text.chars().take(max_chars - 1).collect();
    format!("{prefix}…")
}
