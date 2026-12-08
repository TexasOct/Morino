//! Desktop lifecycle: wait for the local connection, then keep one restorable window.
use std::{
    cell::{Cell, RefCell},
    rc::Rc,
    time::Duration,
};

use nsh_core::element::{blocking, run_on_main_thread, spawn};
use nsh_core::{
    desktop::{QuitMode, WindowAttributes},
    element::desktop::{self, WindowRef},
    prelude::*,
};
use octarium_i18n::message::MessageId;

use super::Locale;
use crate::nsh::framework::{self, Host};
use crate::nsh::window::{
    ViewState,
    closing::WindowCloseKind,
    model::{Model, Status},
};

mod choice;

/// How long a full quit waits for the supervisor and its worker to leave.
const SHUTDOWN_TIMEOUT: Duration = Duration::from_secs(5);

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum TrayAction {
    Open,
    Retry,
    /// Stops the local service and ends the client.
    QuitService,
    /// Ends the window only: the tray, the supervisor and its worker stay.
    CloseClient,
    /// The host itself asked to quit (Cmd+Q, the Dock menu).
    HostQuit,
    RetryShutdown,
    RetryQuit,
    KeepRunning,
    QuitWithoutStopping,
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Quit {
    Idle,
    Confirming,
    Stopping,
    Failed,
    Finishing,
    FinishFailed,
}

#[derive(Clone, Copy)]
enum Presentation {
    Closed,
    Hidden,
    Visible,
}

#[derive(Clone, Debug, PartialEq, Eq)]
enum TrayEntry {
    Item(String, Option<TrayAction>),
    Separator,
}

#[derive(Clone)]
pub(super) struct Desktop {
    pub(super) open: Signal<bool>,
    /// Whether a window was opened once: a close the user asked for is not
    /// reopened by the next model update.
    opened: Rc<Cell<bool>>,
    /// A full quit is under way: its menu accepts no second request.
    quit: Signal<Quit>,
    app_owner: Owner,
    host: Host,
    quit_origin: Rc<Cell<Presentation>>,
    window: Rc<RefCell<Option<WindowRef>>>,
    choice: Signal<bool>,
    tray: Rc<RefCell<Vec<TrayEntry>>>,
    state: ViewState,
    copy: Locale,
}

impl Desktop {
    pub(super) fn install(state: &ViewState, copy: Locale) -> Self {
        desktop::set_quit_mode(QuitMode::Explicit);
        let host = framework::host();
        let this = Self {
            open: signal(false),
            opened: Rc::default(),
            quit: signal(Quit::Idle),
            app_owner: Owner::current(),
            host,
            quit_origin: Rc::new(Cell::new(Presentation::Closed)),
            window: Rc::default(),
            choice: signal(false),
            tray: Rc::default(),
            state: state.clone(),
            copy,
        };
        let reopen = this.clone();
        desktop::on_reopen(move || reopen.show_window());
        let quit = this.clone();
        // The app's own quit (Cmd+Q, the Dock) ends everything the app started.
        desktop::on_quit_request(move || quit.request_quit_service());
        let (send, mut receive) = tokio::sync::mpsc::unbounded_channel();
        let host_quit = send.clone();
        framework::quit::bind(host, move || host_quit.send(TrayAction::HostQuit).is_ok());
        let desktop = this.clone();
        spawn(async move {
            while let Some(action) = receive.recv().await {
                desktop.activate_tray(action);
            }
        });
        let desktop = this.clone();
        effect(move || {
            if let Some(entries) = desktop.update_tray() {
                let (rows, actions) = tray_rows(entries);
                let send = send.clone();
                drop(run_on_main_thread(move || {
                    framework::tray::show(rows, move |index| {
                        actions
                            .get(index)
                            .is_some_and(|action| send.send(*action).is_ok())
                    })
                }));
            }
        });
        this
    }

    pub(super) fn close_choice(&self) -> impl IntoElement + 'static {
        choice::overlay(self.clone())
    }

    pub(super) fn bind_window(&self) {
        let window = desktop::current_window();
        let mut attrs = WindowAttributes::default();
        attrs.close_on_press = Some(false);
        window.set(attrs);
        *self.window.borrow_mut() = Some(window.clone());
        let this = self.clone();
        window.on_close_press(move |_| this.ask_close());
        #[cfg(feature = "ota-preview")]
        if crate::nsh::install_exit::take_preview_request() {
            let desktop = self.clone();
            spawn(async move {
                nsh_core::element::next_frame().await;
                desktop.request_install_exit();
            });
        }
    }

    fn update_tray(&self) -> Option<Vec<TrayEntry>> {
        let model = self.state.model;
        let status = model.with(|m| m.status.clone());
        let quit = self.quit.get();
        if quit == Quit::Idle && model.with(ready) && !self.opened.replace(true) {
            self.open.set(true);
        }
        let open = self.open.get();
        let copy = self.copy.get();
        let mut copy = copy.borrow_mut();
        let mut tr = |id| copy.tr(id, &[]);
        let entries = tray_entries(open, !self.opened.get(), quit, status, &mut tr);
        tray_update(&self.tray, entries)
    }

    fn activate_tray(&self, action: TrayAction) {
        match (self.quit.get_untracked(), action) {
            (_, TrayAction::HostQuit) => self.request_quit_service(),
            (Quit::Idle, TrayAction::QuitService) => self.request_quit_service(),
            (Quit::Idle, TrayAction::Open) => self.show_window(),
            (Quit::Idle, TrayAction::Retry) => self.state.reconnect(),
            (Quit::Idle, TrayAction::CloseClient) => self.request_close_client(),
            (Quit::Failed, TrayAction::RetryShutdown) => self.stop_service_and_quit(),
            (Quit::FinishFailed, TrayAction::RetryQuit) => self.finish_quit(),
            (Quit::FinishFailed, TrayAction::KeepRunning) => self.cancel_quit(),
            (Quit::Failed, TrayAction::KeepRunning) => self.cancel_quit(),
            (Quit::Failed, TrayAction::QuitWithoutStopping) => self.finish_quit(),
            _ => {}
        }
    }

    fn show_window(&self) {
        if self.quit.get_untracked() == Quit::Idle {
            self.reveal_window();
        }
    }

    fn reveal_window(&self) {
        self.opened.set(true);
        drop(run_on_main_thread(framework::tray::activate_app));
        self.open.set(true);
        if let Some(window) = self.window.borrow().clone()
            && window.state().is_some()
        {
            window.show();
            window.focus();
        }
    }

    fn presentation(&self) -> Presentation {
        match self.window.borrow().as_ref().and_then(WindowRef::state) {
            Some(state) if state.visible => Presentation::Visible,
            Some(_) => Presentation::Hidden,
            None if self.open.get_untracked() => Presentation::Visible,
            None => Presentation::Closed,
        }
    }

    fn ask_close(&self) {
        if self.quit.get_untracked() != Quit::Idle
            || self.choice.get_untracked()
            || self
                .state
                .window_close
                .pending()
                .with_untracked(Option::is_some)
        {
            return;
        }
        batch(|| self.choice.set(true));
    }

    pub(super) fn dismiss_choice(&self) {
        batch(|| self.choice.set(false));
    }

    pub(super) fn hide_window(&self) {
        batch(|| self.choice.set(false));
        if let Some(window) = self.window.borrow().clone() {
            window.hide();
        }
    }

    /// Closes the client's window and leaves the tray resident.
    ///
    /// The local service is untouched: the supervisor and the worker it started
    /// keep running, so reopening the window finds every session where it was.
    /// The app leaves the Dock, as a menu-bar app showing no window should.
    fn close_client(&self) {
        self.window.borrow_mut().take();
        batch(|| {
            self.choice.set(false);
            self.open.set(false);
        });
        drop(run_on_main_thread(framework::tray::enter_tray_mode));
    }

    pub(super) fn request_close_client(&self) {
        if !self.open.get_untracked()
            || self.quit.get_untracked() != Quit::Idle
            || self
                .state
                .window_close
                .pending()
                .with_untracked(Option::is_some)
        {
            return;
        }
        let origin = self.presentation();
        self.choice.set(false);
        let desktop = self.clone();
        let cancelled = self.clone();
        self.state.request_window_close(
            WindowCloseKind::QuitApp,
            Rc::new(move || desktop.close_client()),
            Rc::new(move || cancelled.restore_presentation(origin)),
        );
        if self
            .state
            .window_close
            .pending()
            .with_untracked(Option::is_some)
        {
            self.reveal_window();
        }
    }

    #[cfg(feature = "ota-preview")]
    fn request_install_exit(&self) {
        self.confirm_install_exit(None);
    }

    #[cfg(all(target_arch = "aarch64", not(feature = "ota-preview")))]
    pub(super) fn stage_install(
        &self,
        updates: crate::updates::Updates,
        id: crate::updates::ReleaseId,
    ) {
        if self.quit.get_untracked() != Quit::Idle {
            return;
        }
        let socket = crate::nsh::process::profile().socket().to_owned();
        let desktop = self.clone();
        spawn_quit_task(&self.app_owner, async move {
            match blocking(move || updates.prepare_install(id, socket)).await {
                Ok(Ok(install)) => desktop.confirm_install_exit(Some(install)),
                Ok(Err(error)) => eprintln!("OTA staging: {error}"),
                Err(error) => eprintln!("OTA staging worker: {error:?}"),
            }
        });
    }

    #[cfg(any(feature = "ota-preview", target_arch = "aarch64"))]
    fn confirm_install_exit(
        &self,
        #[cfg(all(target_arch = "aarch64", not(feature = "ota-preview")))] install: Option<
            crate::updates::install::Installation,
        >,
        #[cfg(feature = "ota-preview")] _install: Option<()>,
    ) {
        if self.quit.get_untracked() != Quit::Idle
            || self
                .state
                .window_close
                .pending()
                .with_untracked(Option::is_some)
        {
            return;
        }
        self.quit_origin.set(self.presentation());
        self.quit.set(Quit::Confirming);
        let desktop = self.clone();
        let cancelled = self.clone();
        #[cfg(all(target_arch = "aarch64", not(feature = "ota-preview")))]
        let install = std::cell::RefCell::new(install);
        self.state.request_window_close(
            WindowCloseKind::QuitApp,
            Rc::new(move || {
                desktop.finish_install_exit(
                    #[cfg(all(target_arch = "aarch64", not(feature = "ota-preview")))]
                    install.borrow_mut().take(),
                )
            }),
            Rc::new(move || cancelled.cancel_quit()),
        );
    }

    #[cfg(any(feature = "ota-preview", target_arch = "aarch64"))]
    fn finish_install_exit(
        &self,
        #[cfg(all(target_arch = "aarch64", not(feature = "ota-preview")))] install: Option<
            crate::updates::install::Installation,
        >,
    ) {
        #[cfg(all(target_arch = "aarch64", not(feature = "ota-preview")))]
        let Some(install) = install else { return };
        if let Err(error) = self.state.checkpoint_for_install() {
            eprintln!("OTA client exit: {error}");
            self.cancel_quit();
            return;
        }
        self.quit.set(Quit::Finishing);
        let desktop = self.clone();
        spawn_quit_task(&self.app_owner, async move {
            #[cfg(feature = "ota-preview")]
            let stop = crate::nsh::install_exit::stop_native_loop;
            #[cfg(all(target_arch = "aarch64", not(feature = "ota-preview")))]
            let stop = move || crate::nsh::install_exit::stop_for_install(install);
            if !matches!(run_on_main_thread(stop).await, Ok(true)) {
                eprintln!("OTA client exit: native application loop could not stop");
                desktop.cancel_quit();
            }
        });
    }

    fn request_quit_service(&self) {
        if self.quit.get_untracked() != Quit::Idle {
            return;
        }
        if self
            .state
            .window_close
            .pending()
            .with_untracked(Option::is_some)
        {
            framework::quit::cancel(self.host);
            return;
        }
        self.quit_origin.set(self.presentation());
        batch(|| {
            self.quit.set(Quit::Confirming);
            self.choice.set(false);
        });
        let desktop = self.clone();
        let cancelled = self.clone();
        self.state.request_window_close(
            WindowCloseKind::QuitService,
            Rc::new(move || desktop.stop_service_and_quit()),
            Rc::new(move || cancelled.cancel_quit()),
        );
        if self
            .state
            .window_close
            .pending()
            .with_untracked(Option::is_some)
        {
            self.reveal_window();
        }
    }

    fn restore_presentation(&self, origin: Presentation) {
        match origin {
            Presentation::Closed if self.open.get_untracked() => self.close_client(),
            Presentation::Hidden => self.hide_window(),
            _ => {}
        }
    }

    fn cancel_quit(&self) {
        framework::quit::cancel(self.host);
        batch(|| {
            self.restore_presentation(self.quit_origin.get());
            self.quit.set(Quit::Idle);
        });
    }

    fn stop_service_and_quit(&self) {
        if !matches!(self.quit.get_untracked(), Quit::Confirming | Quit::Failed) {
            return;
        }
        self.quit.set(Quit::Stopping);
        let desktop = self.clone();
        let profile = crate::nsh::process::profile();
        spawn_quit_task(&self.app_owner, async move {
            let result =
                blocking(move || crate::management::shutdown_local(&profile, SHUTDOWN_TIMEOUT))
                    .await;
            if matches!(result, Ok(Ok(()))) {
                desktop.finish_quit();
            } else {
                framework::quit::cancel(desktop.host);
                desktop.quit.set(Quit::Failed);
                let copy = desktop.copy.get_untracked();
                let labels = [
                    MessageId::WindowTrayStopFailed,
                    MessageId::WindowTrayRetryStop,
                    MessageId::WindowTrayKeepRunning,
                    MessageId::WindowTrayQuitWithoutStopping,
                ]
                .map(|id| copy.borrow_mut().tr(id, &[]));
                let [message, retry, keep, quit] = labels;
                if let Ok(action) = run_on_main_thread(move || {
                    framework::tray::shutdown_failure(
                        message,
                        (keep, TrayAction::KeepRunning),
                        (quit, TrayAction::QuitWithoutStopping),
                        (retry, TrayAction::RetryShutdown),
                    )
                })
                .await
                {
                    desktop.activate_tray(action);
                }
            }
        });
    }

    fn finish_quit(&self) {
        self.quit.set(Quit::Finishing);
        let desktop = self.clone();
        spawn_quit_task(&self.app_owner, async move {
            // Returns only when the host kept running instead of exiting.
            framework::quit::end(desktop.host).await;
            framework::quit::cancel(desktop.host);
            desktop.quit.set(Quit::FinishFailed);
        });
    }
}

fn spawn_quit_task(owner: &Owner, task: impl Future<Output = ()> + 'static) {
    // Confirming removes the dialog before invoking its callback. A task
    // owned by that dialog would be cancelled before its first poll.
    owner.run(|| spawn(task));
}

/// The menu for the app's state: startup until a window opened, then the
/// window's own entries.
fn tray_entries(
    open: bool,
    never_opened: bool,
    quit: Quit,
    status: Status,
    tr: &mut impl FnMut(MessageId) -> String,
) -> Vec<TrayEntry> {
    use TrayAction::*;
    use TrayEntry::{Item, Separator};
    match quit {
        Quit::Idle => {}
        Quit::Confirming => return vec![Item(tr(MessageId::WindowTrayConfirmQuit), None)],
        Quit::Stopping | Quit::Finishing => {
            return vec![Item(tr(MessageId::WindowTrayStopping), None)];
        }
        Quit::FinishFailed => {
            return vec![
                Item(tr(MessageId::WindowTrayFinishFailed), None),
                Separator,
                Item(tr(MessageId::WindowTrayRetryQuit), Some(RetryQuit)),
                Item(tr(MessageId::WindowTrayKeepRunning), Some(KeepRunning)),
            ];
        }
        Quit::Failed => {
            return vec![
                Item(tr(MessageId::WindowTrayStopFailed), None),
                Separator,
                Item(tr(MessageId::WindowTrayRetryStop), Some(RetryShutdown)),
                Item(tr(MessageId::WindowTrayKeepRunning), Some(KeepRunning)),
                Item(
                    tr(MessageId::WindowTrayQuitWithoutStopping),
                    Some(QuitWithoutStopping),
                ),
            ];
        }
    }
    let mut items = Vec::new();
    if never_opened && !open {
        let id = match status {
            Status::WorkerUnavailable => MessageId::WindowTrayWorkerUnavailable,
            Status::ObservationUnavailable => MessageId::WindowTrayStartupFailed,
            _ => MessageId::WindowTrayStarting,
        };
        items.push(Item(tr(id), None));
        if status == Status::ObservationUnavailable {
            items.push(Item(tr(MessageId::WindowTrayRetry), Some(Retry)));
        }
    } else {
        // A window is open, or was: the menu opens it again instead of
        // reporting a startup that already finished.
        items.push(Item(tr(MessageId::WindowTrayOpen), Some(Open)));
    }
    items.push(Separator);
    if open {
        items.push(Item(tr(MessageId::WindowQuitClient), Some(CloseClient)));
    }
    items.push(Item(tr(MessageId::WindowQuitService), Some(QuitService)));
    items
}

/// Model changes that don't affect the visible menu don't rebuild it.
fn tray_update(cache: &RefCell<Vec<TrayEntry>>, entries: Vec<TrayEntry>) -> Option<Vec<TrayEntry>> {
    let mut cache = cache.borrow_mut();
    if *cache == entries {
        return None;
    }
    cache.clone_from(&entries);
    Some(entries)
}

/// Splits the app's tray policy into native rows and the actions their
/// command ordinals select. Built in one pass so both lists keep their order.
fn tray_rows(entries: Vec<TrayEntry>) -> (Vec<framework::tray::Row>, Vec<TrayAction>) {
    let mut actions = Vec::new();
    let rows = entries
        .into_iter()
        .map(|entry| match entry {
            TrayEntry::Item(label, Some(action)) => {
                actions.push(action);
                framework::tray::Row::Command(label)
            }
            TrayEntry::Item(label, None) => framework::tray::Row::Status(label),
            TrayEntry::Separator => framework::tray::Row::Separator,
        })
        .collect();
    (rows, actions)
}

fn ready(model: &Model) -> bool {
    model.connected
        && model.registry_service.is_some()
        && model.registry_request == Some(model.request)
}

#[cfg(test)]
mod tests {
    use nsh_core::{
        ApproxTextEngine, Core, EventKind, EventPayload, MountItem, Points, Size, element::Root,
    };

    use super::*;

    #[test]
    fn quit_task_survives_confirmation_unmount() {
        thread_local! {
            static WAS_DISPOSED: Cell<bool> = const { Cell::new(false) };
            static TASK_RAN: Cell<bool> = const { Cell::new(false) };
        }
        #[component]
        fn Confirmation() -> impl IntoElement {
            use octarium_i18n::message::UiText;
            use octarium_ui_window::closing::{CloseKind, ClosePrompt};

            let state = ViewState::fixture_unavailable();
            let request = state.window_close.pending();
            let app_owner = Owner::current();
            state.request_window_close_with(
                CloseKind::Confirm(ClosePrompt::new(
                    UiText::verbatim("Quit"),
                    UiText::verbatim("Stop the service"),
                )),
                Rc::new(move || {
                    WAS_DISPOSED.set(!Owner::current().is_live());
                    spawn_quit_task(&app_owner, async { TASK_RAN.set(true) });
                }),
                Rc::new(|| {}),
            );
            when(
                move || request.with(Option::is_some),
                move || {
                    let state = state.clone();
                    view().on_press(move || state.confirm_window_close())
                },
            )
        }
        let mut core = Core::new(ApproxTextEngine, Size::new(Points(200.), Points(200.)));
        core.set_components(nsh_base::registry());
        core.mount_root(&Root::new::<Confirmation>(|| ()));
        let confirm = core
            .commit()
            .unwrap()
            .items
            .into_iter()
            .find_map(|item| match item {
                MountItem::Events { id, events } if events.contains(EventKind::Press) => Some(id),
                _ => None,
            })
            .expect("confirmation button");
        assert!(core.component_event(confirm, EventKind::Press, &EventPayload::None));
        assert!(
            WAS_DISPOSED.get(),
            "the callback's owner must already be gone"
        );
        core.run_component_tasks();
        assert!(
            TASK_RAN.get(),
            "confirmed quit must still run after the dialog closes"
        );
    }

    #[test]
    fn identical_tray_content_is_not_published_twice() {
        let cache = RefCell::default();
        let open = |label: &str| vec![TrayEntry::Item(label.into(), Some(TrayAction::Open))];
        assert_eq!(tray_update(&cache, open("Open")), Some(open("Open")));
        assert_eq!(tray_update(&cache, open("Open")), None);
        assert_eq!(tray_update(&cache, open("打开")), Some(open("打开")));
    }

    #[test]
    fn tray_offers_retry_only_after_observation_failure_before_first_open() {
        let actions = |open, never_opened, status| {
            tray_entries(open, never_opened, Quit::Idle, status, &mut |_| {
                String::new()
            })
            .into_iter()
            .filter_map(|entry| match entry {
                TrayEntry::Item(_, action) => action,
                TrayEntry::Separator => None,
            })
            .collect::<Vec<_>>()
        };
        use TrayAction::*;
        assert_eq!(
            actions(false, true, Status::WorkerUnavailable),
            [QuitService]
        );
        assert_eq!(
            actions(false, true, Status::ObservationUnavailable),
            [Retry, QuitService]
        );
        assert_eq!(
            actions(true, false, Status::ObservationUnavailable),
            [Open, CloseClient, QuitService]
        );
        assert_eq!(
            actions(false, false, Status::Observing),
            [Open, QuitService]
        );
    }

    #[test]
    fn quit_menu_only_accepts_recovery_actions_after_failure() {
        let entries =
            |quit| tray_entries(true, false, quit, Status::Observing, &mut |_| String::new());
        for quit in [Quit::Confirming, Quit::Stopping, Quit::Finishing] {
            assert!(matches!(
                entries(quit).as_slice(),
                [TrayEntry::Item(_, None)]
            ));
        }
        assert!(matches!(
            entries(Quit::Failed).as_slice(),
            [
                TrayEntry::Item(_, None),
                TrayEntry::Separator,
                TrayEntry::Item(_, Some(TrayAction::RetryShutdown)),
                TrayEntry::Item(_, Some(TrayAction::KeepRunning)),
                TrayEntry::Item(_, Some(TrayAction::QuitWithoutStopping)),
            ]
        ));
    }

    #[test]
    fn native_quit_failure_offers_handoff_retry_not_another_service_stop() {
        let entries = tray_entries(
            true,
            false,
            Quit::FinishFailed,
            Status::Observing,
            &mut |_| String::new(),
        );
        assert!(matches!(
            entries.as_slice(),
            [
                TrayEntry::Item(_, None),
                TrayEntry::Separator,
                TrayEntry::Item(_, Some(TrayAction::RetryQuit)),
                TrayEntry::Item(_, Some(TrayAction::KeepRunning)),
            ]
        ));
    }

    #[test]
    fn tray_rows_keep_actions_in_command_order() {
        let entries = vec![
            TrayEntry::Item("Starting".into(), None),
            TrayEntry::Separator,
            TrayEntry::Item("Open".into(), Some(TrayAction::Open)),
            TrayEntry::Item("Quit".into(), Some(TrayAction::QuitService)),
        ];
        let (rows, actions) = tray_rows(entries);
        use framework::tray::Row;
        assert_eq!(
            rows,
            [
                Row::Status("Starting".into()),
                Row::Separator,
                Row::Command("Open".into()),
                Row::Command("Quit".into()),
            ]
        );
        assert_eq!(actions, [TrayAction::Open, TrayAction::QuitService]);
        assert_eq!(
            rows.iter()
                .filter(|row| matches!(row, Row::Command(_)))
                .count(),
            actions.len(),
            "the native menu assigns one ordinal per command row"
        );
    }

    #[test]
    fn startup_requires_an_accepted_registry_for_the_current_request() {
        let mut model = Model::connecting(2);
        assert!(!ready(&model));
        model.connected = true;
        model.registry_request = Some(2);
        assert!(!ready(&model));
        model.registry_service = Some(octarium_api::ServiceId {
            backend: octarium_api::BackendId::parse("local").unwrap(),
            epoch: 1,
        });
        model.registry_request = Some(1);
        assert!(!ready(&model));
        model.registry_request = Some(2);
        model.status = Status::NoWorkspaces;
        assert!(ready(&model));
    }
}
