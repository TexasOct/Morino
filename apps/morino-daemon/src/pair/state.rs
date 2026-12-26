//! Pure state machine and formatting helpers for interactive headless pairing.
//!
//! Zero terminal or network I/O happens here so every transition, approval flow,
//! revoke confirmation, and scrollback receipt is directly unit-testable.
use std::{
    collections::BTreeSet,
    time::{Duration, Instant, SystemTime, UNIX_EPOCH},
};

use morino_wire::{
    WIRE_SCHEMA_VERSION,
    ids::{WireBackendId, WireServiceId},
    pairing::{
        WirePairedDevice, WirePairingAck, WirePairingRevokeResult, WirePairingSession,
        WirePairingStatus, WirePairingTransportSet, WirePairingTransportSetResult, WirePendingPair,
        WireRelayProviderConfig, WireRelayProviderKind, WireTransportMode, WireTransportSnapshot,
    },
};

use super::{
    client::{ClientError, RelaySummary},
    qr::{QrGraphic, render_qr},
};

pub(crate) const PAIRING_TTL_SECS: u64 = 180;
pub(crate) const TOAST_DURATION: Duration = Duration::from_millis(2500);
const SPINNER_FRAMES: [&str; 10] = ["⠋", "⠙", "⠹", "⠸", "⠼", "⠴", "⠦", "⠧", "⠇", "⠏"];

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum ActiveTab {
    Pairing,
    Transport,
    Devices,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum TransportField {
    Mode,
    AdvertiseHosts,
    Provider,
    RelayUrl,
    RelaySecret,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct TransportFormState {
    pub(crate) mode: WireTransportMode,
    pub(crate) provider: WireRelayProviderKind,
    pub(crate) advertise_input: String,
    pub(crate) relay_url_input: String,
    pub(crate) relay_secret_input: String,
    pub(crate) focused: TransportField,
    pub(crate) verifying: bool,
    pub(crate) error: Option<String>,
}

impl Default for TransportFormState {
    fn default() -> Self {
        Self {
            mode: WireTransportMode::Direct,
            provider: WireRelayProviderKind::CloudflareWorker,
            advertise_input: String::new(),
            relay_url_input: String::new(),
            relay_secret_input: String::new(),
            focused: TransportField::Mode,
            verifying: false,
            error: None,
        }
    }
}

impl TransportFormState {
    pub(crate) fn seed_from(&mut self, snapshot: &WireTransportSnapshot) {
        self.mode = snapshot.mode;
        self.provider = snapshot
            .relay
            .provider
            .unwrap_or(WireRelayProviderKind::CloudflareWorker);
        self.advertise_input = snapshot.direct.advertise_hosts.join(", ");
        self.relay_url_input = snapshot.relay.url.clone().unwrap_or_default();
        self.relay_secret_input.clear();
        self.focused = TransportField::Mode;
        self.verifying = false;
        self.error = None;
    }

    pub(crate) fn is_text_field(&self) -> bool {
        matches!(
            self.focused,
            TransportField::AdvertiseHosts | TransportField::RelayUrl | TransportField::RelaySecret
        )
    }

    fn fields_for_mode(&self) -> &'static [TransportField] {
        match self.mode {
            WireTransportMode::Direct => &[TransportField::Mode, TransportField::AdvertiseHosts],
            WireTransportMode::Relay => &[
                TransportField::Mode,
                TransportField::Provider,
                TransportField::RelayUrl,
                TransportField::RelaySecret,
            ],
        }
    }

    fn step_field(&mut self, forward: bool) {
        let fields = self.fields_for_mode();
        let pos = fields
            .iter()
            .position(|item| *item == self.focused)
            .unwrap_or(0);
        let next = if forward {
            (pos + 1) % fields.len()
        } else if pos == 0 {
            fields.len() - 1
        } else {
            pos - 1
        };
        self.focused = fields[next];
    }

    fn active_buffer_mut(&mut self) -> Option<&mut String> {
        match self.focused {
            TransportField::AdvertiseHosts => Some(&mut self.advertise_input),
            TransportField::RelayUrl => Some(&mut self.relay_url_input),
            TransportField::RelaySecret => Some(&mut self.relay_secret_input),
            TransportField::Mode | TransportField::Provider => None,
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum ApprovalChoice {
    Allow,
    Decline,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum RevokeChoice {
    Revoke,
    Cancel,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) enum ExitReason {
    Paired,
    Canceled,
    UserQuit,
    Busy,
    Unsupported,
    Failed(String),
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) enum Phase {
    Starting,
    Active {
        session: WirePairingSession,
        relay: Option<RelaySummary>,
        qr: Option<QrGraphic>,
        qr_error: Option<String>,
        pending: Option<WirePendingPair>,
        approval_choice: ApprovalChoice,
    },
    Completed {
        device_name: String,
        device_id: Option<String>,
        endpoint: Option<String>,
    },
    Expired {
        reason: String,
    },
    Busy {
        message: String,
    },
    Error {
        message: String,
    },
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum InputAction {
    Quit,
    Cancel,
    CopyLink,
    ToggleRawLink,
    ToggleQr,
    Regenerate,
    SwitchTab,
    MoveUp,
    MoveDown,
    MoveLeft,
    MoveRight,
    Confirm,
    ApproveShortcut,
    DeclineShortcut,
    RevokeShortcut,
    OpenTransport,
    TypeChar(char),
    Backspace,
    Escape,
}

#[derive(Clone, Debug)]
pub(crate) enum RpcEvent {
    SessionStarted(Result<WirePairingSession, ClientError>),
    StatusUpdated(Result<WirePairingStatus, ClientError>),
    Decided {
        approved: bool,
        device_name: String,
        result: Result<WirePairingAck, ClientError>,
    },
    Revoked {
        device_id: String,
        device_name: String,
        result: Result<WirePairingRevokeResult, ClientError>,
    },
    TransportUpdated(Result<WirePairingTransportSetResult, ClientError>),
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) enum Effect {
    BeginSession,
    PollStatusNow,
    Decide {
        request_id: String,
        device_name: String,
        approve: bool,
    },
    Revoke {
        device_id: String,
        device_name: String,
    },
    SetTransport(WirePairingTransportSet),
    CopyClipboard(String),
    RingBell,
    Exit,
}

#[derive(Clone, Debug)]
pub(crate) struct PairState {
    pub(crate) host_name: String,
    pub(crate) socket_display: String,
    pub(crate) tab: ActiveTab,
    pub(crate) phase: Phase,
    pub(crate) devices: Vec<WirePairedDevice>,
    pub(crate) transport: Option<WireTransportSnapshot>,
    pub(crate) transport_form: TransportFormState,
    pub(crate) selected_device: usize,
    pub(crate) revoke_prompt: Option<(WirePairedDevice, RevokeChoice)>,
    pub(crate) show_qr: bool,
    pub(crate) show_raw_link: bool,
    pub(crate) spinner_tick: usize,
    pub(crate) toast: Option<(String, bool, Instant)>,
    pub(crate) last_notified_request_id: Option<String>,
    pub(crate) pending_approval_in_flight: bool,
    pub(crate) pre_approval_device_ids: BTreeSet<String>,
    pub(crate) last_endpoint: Option<String>,
    pub(crate) paired_summary: Option<(String, Option<String>, Option<String>)>,
    pub(crate) exit_reason: ExitReason,
    pub(crate) should_cancel_session: bool,
}

impl PairState {
    pub(crate) fn new(host_name: String, socket_display: String, show_qr: bool) -> Self {
        Self {
            host_name,
            socket_display,
            tab: ActiveTab::Pairing,
            phase: Phase::Starting,
            devices: Vec::new(),
            transport: None,
            transport_form: TransportFormState::default(),
            selected_device: 0,
            revoke_prompt: None,
            show_qr,
            show_raw_link: false,
            spinner_tick: 0,
            toast: None,
            last_notified_request_id: None,
            pending_approval_in_flight: false,
            pre_approval_device_ids: BTreeSet::new(),
            last_endpoint: None,
            paired_summary: None,
            exit_reason: ExitReason::UserQuit,
            should_cancel_session: false,
        }
    }

    pub(crate) fn spinner_glyph(&self) -> &'static str {
        SPINNER_FRAMES[self.spinner_tick % SPINNER_FRAMES.len()]
    }

    pub(crate) fn tick_spinner(&mut self, now: Instant) {
        self.spinner_tick = self.spinner_tick.wrapping_add(1);
        if self
            .toast
            .as_ref()
            .is_some_and(|(_, _, expires_at)| *expires_at <= now)
        {
            self.toast = None;
        }
    }

    pub(crate) fn active_toast(&self, now: Instant) -> Option<(&str, bool)> {
        self.toast
            .as_ref()
            .filter(|(_, _, expires_at)| *expires_at > now)
            .map(|(text, is_error, _)| (text.as_str(), *is_error))
    }

    pub(crate) fn set_toast(&mut self, message: impl Into<String>, is_error: bool, now: Instant) {
        self.toast = Some((message.into(), is_error, now + TOAST_DURATION));
    }

    pub(crate) fn active_link(&self) -> Option<&str> {
        match &self.phase {
            Phase::Active { session, .. } => Some(session.pair_uri.as_str()),
            _ => None,
        }
    }

    pub(crate) fn is_text_input_active(&self) -> bool {
        self.tab == ActiveTab::Transport && self.transport_form.is_text_field()
    }

    pub(crate) fn apply_input(&mut self, action: InputAction, now: Instant) -> Vec<Effect> {
        if action == InputAction::Cancel {
            return self.request_exit(true);
        }

        // Strict input isolation while editing transport mode/fields.
        if self.tab == ActiveTab::Transport {
            return self.apply_transport_input(action);
        }

        // Handle inline revoke confirmation on the Devices tab.
        if self.tab == ActiveTab::Devices
            && let Some((device, choice)) = self.revoke_prompt.clone()
        {
            match action {
                InputAction::MoveLeft | InputAction::MoveRight | InputAction::SwitchTab => {
                    let next = match choice {
                        RevokeChoice::Revoke => RevokeChoice::Cancel,
                        RevokeChoice::Cancel => RevokeChoice::Revoke,
                    };
                    self.revoke_prompt = Some((device, next));
                    return Vec::new();
                }
                InputAction::ApproveShortcut => {
                    self.revoke_prompt = None;
                    return vec![Effect::Revoke {
                        device_id: device.device_id,
                        device_name: device.device_name,
                    }];
                }
                InputAction::DeclineShortcut | InputAction::Escape => {
                    self.revoke_prompt = None;
                    return Vec::new();
                }
                InputAction::Confirm => {
                    self.revoke_prompt = None;
                    if choice == RevokeChoice::Revoke {
                        return vec![Effect::Revoke {
                            device_id: device.device_id,
                            device_name: device.device_name,
                        }];
                    }
                    return Vec::new();
                }
                InputAction::Quit => return self.request_exit(false),
                _ => return Vec::new(),
            }
        }

        // Raw link overlay dismisses cleanly on `l` or `Esc`.
        if self.show_raw_link && self.tab == ActiveTab::Pairing {
            match action {
                InputAction::ToggleRawLink | InputAction::Escape => {
                    self.show_raw_link = false;
                    return Vec::new();
                }
                InputAction::CopyLink => {
                    return self.copy_active_link(now);
                }
                InputAction::Quit => return self.request_exit(false),
                _ => return Vec::new(),
            }
        }

        // Inline pairing approval card steals focus while a request is pending.
        if self.tab == ActiveTab::Pairing
            && let Phase::Active {
                pending: Some(pending),
                approval_choice,
                ..
            } = &mut self.phase
        {
            match action {
                InputAction::MoveLeft | InputAction::MoveRight => {
                    *approval_choice = match *approval_choice {
                        ApprovalChoice::Allow => ApprovalChoice::Decline,
                        ApprovalChoice::Decline => ApprovalChoice::Allow,
                    };
                    return Vec::new();
                }
                InputAction::ApproveShortcut => {
                    if self.pending_approval_in_flight {
                        return Vec::new();
                    }
                    let request_id = pending.request_id.clone();
                    let device_name = pending.device_name.clone();
                    self.pending_approval_in_flight = true;
                    self.pre_approval_device_ids = self
                        .devices
                        .iter()
                        .map(|device| device.device_id.clone())
                        .collect();
                    return vec![Effect::Decide {
                        request_id,
                        device_name,
                        approve: true,
                    }];
                }
                InputAction::DeclineShortcut | InputAction::Escape => {
                    if self.pending_approval_in_flight {
                        return Vec::new();
                    }
                    let request_id = pending.request_id.clone();
                    let device_name = pending.device_name.clone();
                    self.pending_approval_in_flight = true;
                    return vec![Effect::Decide {
                        request_id,
                        device_name,
                        approve: false,
                    }];
                }
                InputAction::Confirm => {
                    if self.pending_approval_in_flight {
                        return Vec::new();
                    }
                    let approve = *approval_choice == ApprovalChoice::Allow;
                    let request_id = pending.request_id.clone();
                    let device_name = pending.device_name.clone();
                    self.pending_approval_in_flight = true;
                    if approve {
                        self.pre_approval_device_ids = self
                            .devices
                            .iter()
                            .map(|device| device.device_id.clone())
                            .collect();
                    }
                    return vec![Effect::Decide {
                        request_id,
                        device_name,
                        approve,
                    }];
                }
                InputAction::Quit => return self.request_exit(false),
                InputAction::SwitchTab => {
                    self.tab = ActiveTab::Devices;
                    return Vec::new();
                }
                _ => return Vec::new(),
            }
        }

        match action {
            InputAction::Quit => self.request_exit(false),
            InputAction::SwitchTab => {
                self.tab = match self.tab {
                    ActiveTab::Pairing => ActiveTab::Devices,
                    ActiveTab::Transport | ActiveTab::Devices => ActiveTab::Pairing,
                };
                self.revoke_prompt = None;
                Vec::new()
            }
            InputAction::OpenTransport => {
                if let Some(snapshot) = self.transport.clone() {
                    self.transport_form.seed_from(&snapshot);
                }
                self.revoke_prompt = None;
                self.show_raw_link = false;
                self.tab = ActiveTab::Transport;
                Vec::new()
            }
            InputAction::CopyLink => {
                if self.tab == ActiveTab::Pairing {
                    self.copy_active_link(now)
                } else {
                    Vec::new()
                }
            }
            InputAction::ToggleRawLink => {
                if self.tab == ActiveTab::Pairing && self.active_link().is_some() {
                    self.show_raw_link = !self.show_raw_link;
                }
                Vec::new()
            }
            InputAction::ToggleQr => {
                if self.tab == ActiveTab::Pairing {
                    self.show_qr = !self.show_qr;
                }
                Vec::new()
            }
            InputAction::Regenerate => {
                if matches!(
                    self.phase,
                    Phase::Active { .. }
                        | Phase::Completed { .. }
                        | Phase::Expired { .. }
                        | Phase::Busy { .. }
                        | Phase::Error { .. }
                ) {
                    self.tab = ActiveTab::Pairing;
                    self.show_raw_link = false;
                    self.pending_approval_in_flight = false;
                    self.phase = Phase::Starting;
                    return vec![Effect::BeginSession];
                }
                Vec::new()
            }
            InputAction::Confirm => {
                if self.tab == ActiveTab::Pairing && matches!(self.phase, Phase::Completed { .. }) {
                    self.exit_reason = ExitReason::Paired;
                    self.should_cancel_session = false;
                    vec![Effect::Exit]
                } else {
                    Vec::new()
                }
            }
            InputAction::MoveUp => {
                if self.tab == ActiveTab::Devices && !self.devices.is_empty() {
                    self.selected_device = self.selected_device.saturating_sub(1);
                }
                Vec::new()
            }
            InputAction::MoveDown => {
                if self.tab == ActiveTab::Devices && !self.devices.is_empty() {
                    self.selected_device = (self.selected_device + 1).min(self.devices.len() - 1);
                }
                Vec::new()
            }
            InputAction::RevokeShortcut => {
                if self.tab == ActiveTab::Devices
                    && let Some(device) = self.devices.get(self.selected_device).cloned()
                {
                    self.revoke_prompt = Some((device, RevokeChoice::Cancel));
                }
                Vec::new()
            }
            InputAction::Escape => {
                if self.tab == ActiveTab::Devices {
                    self.tab = ActiveTab::Pairing;
                }
                Vec::new()
            }
            InputAction::MoveLeft
            | InputAction::MoveRight
            | InputAction::ApproveShortcut
            | InputAction::DeclineShortcut
            | InputAction::TypeChar(_)
            | InputAction::Backspace
            | InputAction::Cancel => Vec::new(),
        }
    }

    fn apply_transport_input(&mut self, action: InputAction) -> Vec<Effect> {
        if self.transport_form.verifying {
            if matches!(action, InputAction::Escape) {
                self.tab = ActiveTab::Pairing;
            }
            return Vec::new();
        }
        match action {
            InputAction::Escape => {
                self.transport_form.error = None;
                self.tab = ActiveTab::Pairing;
                Vec::new()
            }
            InputAction::SwitchTab | InputAction::MoveDown => {
                self.transport_form.step_field(true);
                Vec::new()
            }
            InputAction::MoveUp => {
                self.transport_form.step_field(false);
                Vec::new()
            }
            InputAction::MoveLeft | InputAction::MoveRight => {
                match self.transport_form.focused {
                    TransportField::Mode => {
                        self.transport_form.mode = match self.transport_form.mode {
                            WireTransportMode::Direct => WireTransportMode::Relay,
                            WireTransportMode::Relay => WireTransportMode::Direct,
                        };
                        self.transport_form.error = None;
                    }
                    TransportField::Provider => {
                        self.transport_form.provider = match self.transport_form.provider {
                            WireRelayProviderKind::CloudflareWorker => {
                                WireRelayProviderKind::Tailscale
                            }
                            WireRelayProviderKind::Tailscale => {
                                WireRelayProviderKind::CloudflareWorker
                            }
                        };
                        self.transport_form.error = None;
                    }
                    _ => {}
                }
                Vec::new()
            }
            InputAction::TypeChar(ch) => {
                if let Some(buf) = self.transport_form.active_buffer_mut() {
                    buf.push(ch);
                    self.transport_form.error = None;
                }
                Vec::new()
            }
            InputAction::Backspace => {
                if let Some(buf) = self.transport_form.active_buffer_mut() {
                    buf.pop();
                    self.transport_form.error = None;
                }
                Vec::new()
            }
            InputAction::Confirm => {
                let req = self.build_transport_request();
                self.transport_form.verifying = true;
                self.transport_form.error = None;
                vec![Effect::SetTransport(req)]
            }
            InputAction::Quit => self.request_exit(false),
            _ => Vec::new(),
        }
    }

    fn build_transport_request(&self) -> WirePairingTransportSet {
        let placeholder_service = WireServiceId {
            backend: WireBackendId {
                value: String::new(),
            },
            epoch: 0,
        };
        match self.transport_form.mode {
            WireTransportMode::Direct => {
                let advertise_hosts: Vec<String> = self
                    .transport_form
                    .advertise_input
                    .split(',')
                    .map(str::trim)
                    .filter(|item| !item.is_empty())
                    .map(str::to_owned)
                    .collect();
                let managed = self
                    .transport
                    .as_ref()
                    .is_some_and(|snap| snap.direct.managed_by_env);
                WirePairingTransportSet {
                    schema: WIRE_SCHEMA_VERSION,
                    service: placeholder_service,
                    mode: WireTransportMode::Direct,
                    advertise_hosts: (!managed).then_some(advertise_hosts),
                    relay: None,
                }
            }
            WireTransportMode::Relay => {
                let relay = match self.transport_form.provider {
                    WireRelayProviderKind::CloudflareWorker => {
                        let secret = self.transport_form.relay_secret_input.trim().to_owned();
                        WireRelayProviderConfig::CloudflareWorker {
                            url: self.transport_form.relay_url_input.trim().to_owned(),
                            secret: (!secret.is_empty()).then_some(secret),
                        }
                    }
                    WireRelayProviderKind::Tailscale => WireRelayProviderConfig::Tailscale {
                        hostname: String::new(),
                        auth_key: None,
                    },
                };
                WirePairingTransportSet {
                    schema: WIRE_SCHEMA_VERSION,
                    service: placeholder_service,
                    mode: WireTransportMode::Relay,
                    advertise_hosts: None,
                    relay: Some(relay),
                }
            }
        }
    }

    pub(crate) fn apply_rpc(&mut self, event: RpcEvent, now: Instant) -> Vec<Effect> {
        match event {
            RpcEvent::SessionStarted(Ok(session)) => {
                if !session.host_name.trim().is_empty() {
                    self.host_name = session.host_name.clone();
                }
                self.last_endpoint = session
                    .endpoints
                    .first()
                    .map(|ep| format!("{ep}:{}", session.port));
                let relay = RelaySummary::from_pair_uri(&session.pair_uri);
                let (qr, qr_error) = match render_qr(&session.pair_uri) {
                    Ok(graphic) => (Some(graphic), None),
                    Err(error) => (None, Some(error)),
                };
                self.show_raw_link = false;
                self.last_notified_request_id = None;
                self.pending_approval_in_flight = false;
                self.phase = Phase::Active {
                    session,
                    relay,
                    qr,
                    qr_error,
                    pending: None,
                    approval_choice: ApprovalChoice::Allow,
                };
                vec![Effect::PollStatusNow]
            }
            RpcEvent::SessionStarted(Err(error)) => match error {
                ClientError::Busy(message) => {
                    self.exit_reason = ExitReason::Busy;
                    self.phase = Phase::Busy { message };
                    vec![Effect::PollStatusNow]
                }
                ClientError::Unsupported(message) => {
                    self.exit_reason = ExitReason::Unsupported;
                    self.phase = Phase::Error { message };
                    Vec::new()
                }
                other => {
                    let message = other.to_string();
                    self.exit_reason = ExitReason::Failed(message.clone());
                    self.phase = Phase::Error { message };
                    Vec::new()
                }
            },
            RpcEvent::StatusUpdated(Ok(status)) => self.apply_status(status, now),
            RpcEvent::StatusUpdated(Err(error)) => {
                self.set_toast(format!("Status poll failed: {error}"), true, now);
                Vec::new()
            }
            RpcEvent::Decided {
                approved,
                device_name,
                result,
            } => {
                self.pending_approval_in_flight = false;
                match result {
                    Ok(_) if approved => {
                        let endpoint = self.last_endpoint.clone();
                        self.paired_summary = Some((device_name.clone(), None, endpoint.clone()));
                        self.exit_reason = ExitReason::Paired;
                        self.show_raw_link = false;
                        self.phase = Phase::Completed {
                            device_name,
                            device_id: None,
                            endpoint,
                        };
                        vec![Effect::PollStatusNow]
                    }
                    Ok(_) => {
                        if let Phase::Active {
                            pending,
                            approval_choice,
                            ..
                        } = &mut self.phase
                        {
                            *pending = None;
                            *approval_choice = ApprovalChoice::Allow;
                        }
                        self.set_toast(format!("Declined {device_name}"), false, now);
                        Vec::new()
                    }
                    Err(error) => {
                        self.set_toast(format!("Decision failed: {error}"), true, now);
                        vec![Effect::PollStatusNow]
                    }
                }
            }
            RpcEvent::Revoked {
                device_id,
                device_name,
                result,
            } => match result {
                Ok(ack) if ack.revoked => {
                    self.devices.retain(|device| device.device_id != device_id);
                    self.clamp_selection();
                    self.set_toast(format!("Revoked {device_name}"), false, now);
                    vec![Effect::PollStatusNow]
                }
                Ok(_) => {
                    self.set_toast(format!("{device_name} was already revoked"), false, now);
                    vec![Effect::PollStatusNow]
                }
                Err(error) => {
                    self.set_toast(format!("Revoke failed: {error}"), true, now);
                    Vec::new()
                }
            },
            RpcEvent::TransportUpdated(Ok(result)) => {
                let label = match result.transport.mode {
                    WireTransportMode::Direct => "Switched to Direct mode",
                    WireTransportMode::Relay => "Switched to Relay mode",
                };
                self.transport = Some(result.transport.clone());
                self.transport_form.seed_from(&result.transport);
                self.tab = ActiveTab::Pairing;
                self.show_raw_link = false;
                self.pending_approval_in_flight = false;
                self.phase = Phase::Starting;
                self.set_toast(label, false, now);
                vec![Effect::BeginSession]
            }
            RpcEvent::TransportUpdated(Err(error)) => {
                self.transport_form.verifying = false;
                self.transport_form.error = Some(error.to_string());
                Vec::new()
            }
        }
    }

    fn apply_status(&mut self, status: WirePairingStatus, now: Instant) -> Vec<Effect> {
        let mut effects = Vec::new();
        self.devices = status.devices;
        if let Some(transport) = status.transport {
            self.transport = Some(transport);
        }
        self.clamp_selection();

        match &mut self.phase {
            Phase::Active {
                session,
                pending,
                approval_choice,
                ..
            } => {
                if let Some(updated_session) = status.active {
                    if !updated_session.host_name.trim().is_empty() {
                        self.host_name = updated_session.host_name.clone();
                    }
                    *session = updated_session;
                    let incoming = status.pending;
                    let new_req_id = incoming.as_ref().map(|item| item.request_id.clone());
                    let is_new_pending =
                        new_req_id.is_some() && new_req_id != self.last_notified_request_id;
                    if is_new_pending {
                        self.last_notified_request_id = new_req_id;
                        self.tab = ActiveTab::Pairing;
                        self.show_raw_link = false;
                        *approval_choice = ApprovalChoice::Allow;
                        effects.push(Effect::RingBell);
                    } else if incoming.is_none() {
                        self.last_notified_request_id = None;
                        self.pending_approval_in_flight = false;
                    }
                    *pending = incoming;
                } else if !self.pending_approval_in_flight {
                    self.phase = Phase::Expired {
                        reason: "Pairing session expired or was locked out.".into(),
                    };
                    self.show_raw_link = false;
                    self.set_toast("Session ended — press r for a new code", true, now);
                }
            }
            Phase::Completed {
                device_name,
                device_id,
                endpoint,
            } => {
                if device_id.is_none()
                    && let Some(new_device) = self
                        .devices
                        .iter()
                        .rev()
                        .find(|device| !self.pre_approval_device_ids.contains(&device.device_id))
                        .or_else(|| {
                            self.devices
                                .iter()
                                .rev()
                                .find(|device| device.device_name == *device_name)
                        })
                {
                    *device_id = Some(new_device.device_id.clone());
                    self.paired_summary = Some((
                        device_name.clone(),
                        Some(new_device.device_id.clone()),
                        endpoint.clone(),
                    ));
                }
            }
            Phase::Busy { .. } => {
                if status.active.is_none() {
                    self.set_toast("Previous session cleared — press r to pair", false, now);
                }
            }
            Phase::Starting | Phase::Expired { .. } | Phase::Error { .. } => {}
        }
        effects
    }

    fn copy_active_link(&mut self, now: Instant) -> Vec<Effect> {
        let Some(link) = self.active_link().map(str::to_owned) else {
            return Vec::new();
        };
        self.set_toast("Copied pairing link", false, now);
        vec![Effect::CopyClipboard(link)]
    }

    fn request_exit(&mut self, force_cancel: bool) -> Vec<Effect> {
        match &self.phase {
            Phase::Completed { .. } => {
                self.exit_reason = ExitReason::Paired;
                self.should_cancel_session = false;
            }
            Phase::Active { .. } => {
                self.exit_reason = ExitReason::Canceled;
                self.should_cancel_session = true;
            }
            Phase::Busy { .. } => {
                self.exit_reason = ExitReason::Busy;
                self.should_cancel_session = false;
            }
            Phase::Error { message } => {
                self.exit_reason = ExitReason::Failed(message.clone());
                self.should_cancel_session = false;
            }
            _ => {
                self.exit_reason = if force_cancel {
                    ExitReason::Canceled
                } else {
                    ExitReason::UserQuit
                };
                self.should_cancel_session = force_cancel;
            }
        }
        vec![Effect::Exit]
    }

    fn clamp_selection(&mut self) {
        if self.devices.is_empty() {
            self.selected_device = 0;
        } else if self.selected_device >= self.devices.len() {
            self.selected_device = self.devices.len() - 1;
        }
    }

    pub(crate) fn final_exit_code(&self) -> u8 {
        match &self.exit_reason {
            ExitReason::Paired | ExitReason::UserQuit | ExitReason::Canceled => 0,
            ExitReason::Busy | ExitReason::Unsupported => 4,
            ExitReason::Failed(_) => 1,
        }
    }

    pub(crate) fn scrollback_receipt(&self) -> Vec<String> {
        let header = format!("  ◆ Morino · {}", self.host_name);
        let detail = match &self.exit_reason {
            ExitReason::Paired => {
                if let Some((name, device_id, endpoint)) = &self.paired_summary {
                    let id_part = device_id
                        .as_deref()
                        .map(|id| format!(" ({id})"))
                        .unwrap_or_default();
                    let ep_part = endpoint
                        .as_deref()
                        .map(|ep| format!(" · {ep}"))
                        .unwrap_or_default();
                    format!("  ✓ Paired {name}{id_part}{ep_part}")
                } else {
                    "  ✓ Pairing completed".to_owned()
                }
            }
            ExitReason::Canceled => "  · Pairing session canceled".to_owned(),
            ExitReason::UserQuit => "  · Pairing session closed".to_owned(),
            ExitReason::Busy => "  × Another client owns the active pairing session".to_owned(),
            ExitReason::Unsupported => "  × Remote pairing is disabled on this daemon".to_owned(),
            ExitReason::Failed(msg) => format!("  × {msg}"),
        };
        vec![header, detail]
    }
}

pub(crate) fn format_code(code: &str) -> String {
    let digits: String = code.chars().filter(char::is_ascii_digit).collect();
    if digits.len() == 6 {
        format!("{} {}", &digits[..3], &digits[3..])
    } else {
        code.to_owned()
    }
}

pub(crate) fn format_pin(pin: &str) -> String {
    let clean = pin.trim();
    if clean.len() <= 16 {
        return clean.to_owned();
    }
    format!(
        "{}:{}:…:{}",
        &clean[..4],
        &clean[4..8],
        &clean[clean.len() - 4..]
    )
}

pub(crate) fn format_remaining(secs: u64) -> String {
    if secs >= 60 {
        format!("{}m {:02}s", secs / 60, secs % 60)
    } else {
        format!("{secs}s")
    }
}

pub(crate) fn format_relative_age(paired_at_unix: u64) -> String {
    let now = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |elapsed| elapsed.as_secs());
    format_relative_age_at(paired_at_unix, now)
}

pub(crate) fn format_relative_age_at(paired_at_unix: u64, now_unix: u64) -> String {
    if paired_at_unix == 0 || now_unix < paired_at_unix {
        return "just now".to_owned();
    }
    let delta = now_unix - paired_at_unix;
    if delta < 60 {
        "just now".to_owned()
    } else if delta < 3600 {
        format!("{}m ago", delta / 60)
    } else if delta < 86_400 {
        format!("{}h ago", delta / 3600)
    } else {
        format!("{}d ago", delta / 86_400)
    }
}

pub(crate) fn format_short_fingerprint(fingerprint: &str) -> String {
    let clean = fingerprint.trim();
    if clean.len() <= 12 {
        return clean.to_owned();
    }
    format!("{}:…:{}", &clean[..4], &clean[clean.len() - 4..])
}

pub(crate) fn format_endpoints(endpoints: &[String], port: u16) -> String {
    if endpoints.is_empty() {
        return format!("(none):{port}");
    }
    endpoints
        .iter()
        .map(|ep| {
            if ep.contains(':') && !ep.starts_with('[') {
                format!("[{ep}]:{port}")
            } else {
                format!("{ep}:{port}")
            }
        })
        .collect::<Vec<_>>()
        .join(" · ")
}

#[cfg(test)]
mod tests {
    use std::time::Instant;

    use morino_wire::{
        WIRE_SCHEMA_VERSION,
        pairing::{
            PairingPayload, WirePairedDevice, WirePairingAck, WirePairingRevokeResult,
            WirePairingSession, WirePairingStatus, WirePendingPair,
        },
    };

    use super::{
        ActiveTab, ApprovalChoice, Effect, ExitReason, InputAction, PairState, Phase, RevokeChoice,
        RpcEvent, format_code, format_endpoints, format_pin, format_relative_age_at,
        format_remaining,
    };

    fn sample_session(expires_in_secs: u64) -> WirePairingSession {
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
        WirePairingSession {
            schema: WIRE_SCHEMA_VERSION,
            session_id: "sess-1".into(),
            code: "482913".into(),
            pair_uri: uri,
            port: 47879,
            endpoints: vec!["192.168.1.42".into(), "100.64.0.8".into()],
            pin: "a4f918c27d55e1209876543210abcdef0123456789abcdef0123456789ab90e3".into(),
            host_name: "fedora-texas".into(),
            expires_in_secs,
        }
    }

    #[test]
    fn formats_pairing_fields_cleanly() {
        assert_eq!(format_code("482913"), "482 913");
        assert_eq!(
            format_pin("a4f918c27d55e1209876543210abcdef90e3"),
            "a4f9:18c2:…:90e3"
        );
        assert_eq!(format_remaining(168), "2m 48s");
        assert_eq!(format_remaining(42), "42s");
        assert_eq!(format_relative_age_at(1000, 1020), "just now");
        assert_eq!(format_relative_age_at(1000, 1300), "5m ago");
        assert_eq!(format_relative_age_at(1000, 8200), "2h ago");
        assert_eq!(format_relative_age_at(1000, 1000 + 6 * 86_400), "6d ago");
        assert_eq!(
            format_endpoints(&["192.168.1.42".into(), "::1".into()], 47879),
            "192.168.1.42:47879 · [::1]:47879"
        );
    }

    #[test]
    fn pending_request_rings_bell_once_and_approval_captures_new_device_id() {
        let now = Instant::now();
        let mut state = PairState::new("fedora-texas".into(), "/tmp/d.sock".into(), true);
        let effects = state.apply_rpc(RpcEvent::SessionStarted(Ok(sample_session(180))), now);
        assert_eq!(effects, vec![Effect::PollStatusNow]);
        assert!(matches!(state.phase, Phase::Active { .. }));

        // Switch to Devices and open raw link; incoming request must snap back to Pairing.
        state.apply_input(InputAction::ToggleRawLink, now);
        state.apply_input(InputAction::SwitchTab, now);
        let pending = WirePendingPair {
            request_id: "req-1".into(),
            device_name: "MacBook Air".into(),
            verification_code: "482913".into(),
        };
        let status = WirePairingStatus {
            schema: WIRE_SCHEMA_VERSION,
            active: Some(sample_session(170)),
            pending: Some(pending.clone()),
            devices: vec![WirePairedDevice {
                device_id: "dev-old".into(),
                device_name: "Old Mac".into(),
                fingerprint: "abcd1234ef56".into(),
                paired_at_unix: 100,
                connected: true,
            }],
            transport: None,
        };
        assert_eq!(
            state.apply_rpc(RpcEvent::StatusUpdated(Ok(status.clone())), now),
            vec![Effect::RingBell]
        );
        assert_eq!(state.tab, ActiveTab::Pairing);
        assert!(!state.show_raw_link);
        // Same request_id does not ring again.
        assert!(
            state
                .apply_rpc(RpcEvent::StatusUpdated(Ok(status)), now)
                .is_empty()
        );

        // Toggle left/right then confirm Allow.
        state.apply_input(InputAction::MoveRight, now);
        assert!(matches!(
            state.phase,
            Phase::Active {
                approval_choice: ApprovalChoice::Decline,
                ..
            }
        ));
        state.apply_input(InputAction::MoveLeft, now);
        assert_eq!(
            state.apply_input(InputAction::Confirm, now),
            vec![Effect::Decide {
                request_id: "req-1".into(),
                device_name: "MacBook Air".into(),
                approve: true,
            }]
        );
        assert_eq!(
            state.apply_rpc(
                RpcEvent::Decided {
                    approved: true,
                    device_name: "MacBook Air".into(),
                    result: Ok(WirePairingAck {
                        schema: WIRE_SCHEMA_VERSION,
                        ok: true,
                    }),
                },
                now,
            ),
            vec![Effect::PollStatusNow]
        );
        let post_status = WirePairingStatus {
            schema: WIRE_SCHEMA_VERSION,
            active: None,
            pending: None,
            devices: vec![
                WirePairedDevice {
                    device_id: "dev-old".into(),
                    device_name: "Old Mac".into(),
                    fingerprint: "abcd1234ef56".into(),
                    paired_at_unix: 100,
                    connected: true,
                },
                WirePairedDevice {
                    device_id: "dev-new".into(),
                    device_name: "MacBook Air".into(),
                    fingerprint: "999988887777".into(),
                    paired_at_unix: 200,
                    connected: false,
                },
            ],
            transport: None,
        };
        state.apply_rpc(RpcEvent::StatusUpdated(Ok(post_status)), now);
        let receipt = state.scrollback_receipt().join("\n");
        assert!(
            receipt.contains("Paired MacBook Air (dev-new)"),
            "{receipt}"
        );
        assert_eq!(state.exit_reason, ExitReason::Paired);
        assert_eq!(state.final_exit_code(), 0);
    }

    #[test]
    fn revoke_prompt_defaults_to_cancel_and_removes_device_on_confirm() {
        let now = Instant::now();
        let mut state = PairState::new("fedora-texas".into(), "/tmp/d.sock".into(), false);
        state.devices = vec![WirePairedDevice {
            device_id: "dev-1".into(),
            device_name: "Studio Mini".into(),
            fingerprint: "112233445566".into(),
            paired_at_unix: 500,
            connected: false,
        }];
        state.apply_input(InputAction::SwitchTab, now);
        state.apply_input(InputAction::RevokeShortcut, now);
        assert!(matches!(
            state.revoke_prompt,
            Some((_, RevokeChoice::Cancel))
        ));
        assert!(state.apply_input(InputAction::Confirm, now).is_empty());

        state.apply_input(InputAction::RevokeShortcut, now);
        state.apply_input(InputAction::MoveLeft, now);
        assert_eq!(
            state.apply_input(InputAction::Confirm, now),
            vec![Effect::Revoke {
                device_id: "dev-1".into(),
                device_name: "Studio Mini".into(),
            }]
        );
        state.apply_rpc(
            RpcEvent::Revoked {
                device_id: "dev-1".into(),
                device_name: "Studio Mini".into(),
                result: Ok(WirePairingRevokeResult {
                    schema: WIRE_SCHEMA_VERSION,
                    revoked: true,
                }),
            },
            now,
        );
        assert!(state.devices.is_empty());
    }

    #[test]
    fn transport_form_isolates_typing_and_recovers_from_errors() {
        use morino_wire::pairing::{
            WireDirectTransportSnapshot, WirePairingTransportSetResult, WireRelayProviderKind,
            WireRelayStatus, WireRelayTransportSnapshot, WireTransportMode, WireTransportSnapshot,
        };

        use crate::pair::client::ClientError;

        let now = Instant::now();
        let mut state = PairState::new("fedora-texas".into(), "/tmp/d.sock".into(), false);
        state.apply_input(InputAction::OpenTransport, now);
        assert_eq!(state.tab, ActiveTab::Transport);
        assert!(!state.is_text_input_active());

        // Toggle Mode to Relay, step to Relay URL, type characters including hotkey letters.
        state.apply_input(InputAction::MoveRight, now);
        assert_eq!(state.transport_form.mode, WireTransportMode::Relay);
        state.apply_input(InputAction::SwitchTab, now); // Provider
        state.apply_input(InputAction::SwitchTab, now); // RelayUrl
        assert!(state.is_text_input_active());
        for ch in "https://qr.example.com".chars() {
            state.apply_input(InputAction::TypeChar(ch), now);
        }
        assert_eq!(
            state.transport_form.relay_url_input,
            "https://qr.example.com"
        );

        let effects = state.apply_input(InputAction::Confirm, now);
        assert!(matches!(effects.as_slice(), [Effect::SetTransport(_)]));
        assert!(state.transport_form.verifying);

        // Pre-flight failure keeps Transport tab open with input intact.
        state.apply_rpc(
            RpcEvent::TransportUpdated(Err(ClientError::Backend {
                code: "write_failed".into(),
                message: "401 unauthorized".into(),
            })),
            now,
        );
        assert_eq!(state.tab, ActiveTab::Transport);
        assert!(!state.transport_form.verifying);
        assert!(state.transport_form.error.is_some());
        assert_eq!(
            state.transport_form.relay_url_input,
            "https://qr.example.com"
        );

        // Success returns to Pairing and regenerates session.
        let snap = WireTransportSnapshot {
            schema: WIRE_SCHEMA_VERSION,
            mode: WireTransportMode::Relay,
            direct: WireDirectTransportSnapshot::default(),
            relay: WireRelayTransportSnapshot {
                provider: Some(WireRelayProviderKind::CloudflareWorker),
                url: Some("https://qr.example.com".into()),
                secret_configured: true,
                managed_by_env: false,
                status: WireRelayStatus::Connected {
                    endpoint_summary: "qr.example.com".into(),
                },
            },
            available_providers: vec![],
        };
        let effects = state.apply_rpc(
            RpcEvent::TransportUpdated(Ok(WirePairingTransportSetResult {
                schema: WIRE_SCHEMA_VERSION,
                transport: snap,
                client_sync: None,
            })),
            now,
        );
        assert_eq!(state.tab, ActiveTab::Pairing);
        assert_eq!(effects, vec![Effect::BeginSession]);
    }
}
