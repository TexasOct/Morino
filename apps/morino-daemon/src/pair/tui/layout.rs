//! Responsive layout sizing and QR placement decisions for the inline TUI.
use crate::pair::state::{ActiveTab, PairState, Phase};

/// Minimum metadata column width beside a side-by-side QR code.
const SIDE_BY_SIDE_META_MIN_COLS: u16 = 44;
/// Horizontal outer gutter + gap between QR and metadata column.
const SIDE_BY_SIDE_PADDING_COLS: u16 = 6;
/// Fixed outer chrome: header (1) + hairline (1) + footer (1).
const CHROME_ROWS: u16 = 3;
/// Height of the left-rail pairing metadata block (`build_code_rail` emits 10 lines).
const RAIL_BLOCK_ROWS: u16 = 10;
/// Height of the soft rounded inline approval card.
const APPROVAL_CARD_ROWS: u16 = 5;

/// Where the QR code should render for the current terminal dimensions.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum QrPlacement {
    Hidden,
    SideBySide,
    Stacked,
    TooSmall { needed_cols: u16, needed_rows: u16 },
}

/// Resolved inline viewport plan for a single render frame.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct LayoutPlan {
    pub(crate) qr: QrPlacement,
    pub(crate) inline_height: u16,
}

pub(crate) fn compute(state: &PairState, term_cols: u16, term_rows: u16) -> LayoutPlan {
    let max_inline = term_rows.saturating_sub(1).max(8);

    if state.tab == ActiveTab::Devices {
        let list_rows = (state.devices.len() as u16).clamp(2, 10);
        let prompt_rows = if state.revoke_prompt.is_some() { 3 } else { 0 };
        let wanted = CHROME_ROWS + 1 + list_rows + prompt_rows + 2;
        return LayoutPlan {
            qr: QrPlacement::Hidden,
            inline_height: wanted.min(max_inline).max(10),
        };
    }

    if state.tab == ActiveTab::Transport {
        let wanted = match state.transport_form.mode {
            morino_wire::pairing::WireTransportMode::Direct => 14,
            morino_wire::pairing::WireTransportMode::Relay => 18,
        };
        return LayoutPlan {
            qr: QrPlacement::Hidden,
            inline_height: wanted.min(max_inline).max(12),
        };
    }

    if state.show_raw_link
        && let Some(link) = state.active_link()
    {
        let usable = term_cols.saturating_sub(4).max(20) as usize;
        let wrapped_rows = (link.len().div_ceil(usable) as u16).clamp(2, 12);
        let wanted = CHROME_ROWS + 3 + wrapped_rows + 3;
        return LayoutPlan {
            qr: QrPlacement::Hidden,
            inline_height: wanted.min(max_inline).max(10),
        };
    }

    match &state.phase {
        Phase::Active { qr, pending, .. } => {
            let status_rows = if pending.is_some() {
                APPROVAL_CARD_ROWS
            } else {
                2
            };
            // Inside pairing tab: top spacer (1) + gap (1) + link (1) + gap (1) + status + bottom gap (1).
            let extra_rows = 5 + status_rows;
            let placement = if !state.show_qr {
                QrPlacement::Hidden
            } else if let Some(graphic) = qr {
                let side_cols = graphic
                    .width_cols
                    .saturating_add(SIDE_BY_SIDE_PADDING_COLS + SIDE_BY_SIDE_META_MIN_COLS);
                let side_body_rows = graphic.height_rows.max(RAIL_BLOCK_ROWS);
                let side_total_rows = CHROME_ROWS + side_body_rows + extra_rows;

                let stack_cols = graphic.width_cols.saturating_add(4);
                let stack_total_rows =
                    CHROME_ROWS + graphic.height_rows + 1 + RAIL_BLOCK_ROWS + extra_rows;

                if term_cols >= side_cols && side_total_rows <= term_rows.saturating_sub(1) {
                    QrPlacement::SideBySide
                } else if term_cols >= stack_cols && stack_total_rows <= term_rows.saturating_sub(1)
                {
                    QrPlacement::Stacked
                } else {
                    QrPlacement::TooSmall {
                        needed_cols: side_cols.min(stack_cols.max(60)),
                        needed_rows: side_total_rows,
                    }
                }
            } else {
                QrPlacement::Hidden
            };

            let body_rows = match placement {
                QrPlacement::SideBySide => qr.as_ref().map_or(RAIL_BLOCK_ROWS, |graphic| {
                    graphic.height_rows.max(RAIL_BLOCK_ROWS)
                }),
                QrPlacement::Stacked => qr.as_ref().map_or(RAIL_BLOCK_ROWS, |graphic| {
                    graphic.height_rows + 1 + RAIL_BLOCK_ROWS
                }),
                QrPlacement::Hidden | QrPlacement::TooSmall { .. } => RAIL_BLOCK_ROWS,
            };
            let wanted = CHROME_ROWS + body_rows + extra_rows;
            LayoutPlan {
                qr: placement,
                inline_height: wanted.min(max_inline).max(12),
            }
        }
        Phase::Starting => LayoutPlan {
            qr: QrPlacement::Hidden,
            inline_height: 8_u16.min(max_inline),
        },
        Phase::Completed { .. }
        | Phase::Expired { .. }
        | Phase::Busy { .. }
        | Phase::Error { .. } => LayoutPlan {
            qr: QrPlacement::Hidden,
            inline_height: 10_u16.min(max_inline),
        },
    }
}

#[cfg(test)]
mod tests {
    use std::time::Instant;

    use morino_wire::{
        WIRE_SCHEMA_VERSION,
        pairing::{PairingPayload, WirePairingSession},
    };

    use super::{QrPlacement, compute};
    use crate::pair::state::{PairState, RpcEvent};

    fn active_state(show_qr: bool) -> PairState {
        let uri = PairingPayload {
            v: 1,
            name: "fedora-texas".into(),
            endpoints: vec!["192.168.1.42".into()],
            port: 47879,
            pin: "a4f918c27d55e1209876543210abcdef0123456789abcdef0123456789ab90e3".into(),
            token: "0123456789abcdef".into(),
            code: "482913".into(),
            relay: None,
        }
        .encode_uri();
        let mut state = PairState::new("fedora-texas".into(), "/tmp/d.sock".into(), show_qr);
        state.apply_rpc(
            RpcEvent::SessionStarted(Ok(WirePairingSession {
                schema: WIRE_SCHEMA_VERSION,
                session_id: "sess-1".into(),
                code: "482913".into(),
                pair_uri: uri,
                port: 47879,
                endpoints: vec!["192.168.1.42".into()],
                pin: "a4f918c27d55e1209876543210abcdef0123456789abcdef0123456789ab90e3".into(),
                host_name: "fedora-texas".into(),
                expires_in_secs: 180,
            })),
            Instant::now(),
        );
        state
    }

    #[test]
    fn picks_side_by_side_stacked_or_too_small_based_on_viewport() {
        let state = active_state(true);
        let wide = compute(&state, 130, 48);
        assert_eq!(wide.qr, QrPlacement::SideBySide);

        let cramped = compute(&state, 80, 24);
        assert!(matches!(cramped.qr, QrPlacement::TooSmall { .. }));

        let hidden = compute(&active_state(false), 130, 48);
        assert_eq!(hidden.qr, QrPlacement::Hidden);
        assert_eq!(hidden.inline_height, 20);
    }
}
