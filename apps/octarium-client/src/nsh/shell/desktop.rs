//! macOS desktop lifecycle: menu-bar tray, close-choice dialog, quit & OTA install exit.
use std::{
    cell::{Cell, RefCell},
    future::Future,
    rc::Rc,
    time::Duration,
};

use nsh_core::{
    desktop::{QuitMode, WindowAttributes},
    element::{
        blocking,
        desktop::{self, WindowRef},
        run_on_main_thread, spawn,
    },
    keymap::When,
    prelude::*,
};
use octarium_i18n::message::{MessageId, UiText, UiValue};
use octarium_ui_kit::{
    design::FeedbackLevel,
    occlusion::{modal as occlusion_modal, region},
    style::{self, ColorRole, ModernStyled, dimension, space, typography},
};
use octarium_ui_surface::{
    frame::dialog::{self, Action},
    plugin::{GuardKind, GuardLease},
};
use octarium_ui_workspace::snapshot::{Snapshot, Status};

use super::{ShellState, closing::WindowClosePrompt};
use crate::nsh::{
    app::Locale,
    framework::{self, Host},
};

const SHUTDOWN_TIMEOUT: Duration = Duration::from_secs(5);

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum TrayAction {
    Open,
    Retry,
    QuitService,
    CloseClient,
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
pub(in crate::nsh) struct Desktop {
    pub open: Signal<bool>,
    opened: Rc<Cell<bool>>,
    quit: Signal<Quit>,
    staging: Rc<Cell<bool>>,
    app_owner: Owner,
    host: Host,
    quit_origin: Rc<Cell<Presentation>>,
    window: Rc<RefCell<Option<WindowRef>>>,
    choice: Signal<bool>,
    choice_guard: Rc<RefCell<Option<GuardLease>>>,
    tray: Rc<RefCell<Vec<TrayEntry>>>,
    state: ShellState,
    copy: Locale,
}

impl Desktop {
    pub(in crate::nsh) fn install(state: &ShellState, copy: Locale) -> Self {
        desktop::set_quit_mode(QuitMode::Explicit);
        let host = framework::host();
        let this = Self {
            open: signal(false),
            opened: Rc::default(),
            quit: signal(Quit::Idle),
            staging: Rc::default(),
            app_owner: Owner::current(),
            host,
            quit_origin: Rc::new(Cell::new(Presentation::Closed)),
            window: Rc::default(),
            choice: signal(false),
            choice_guard: Rc::default(),
            tray: Rc::default(),
            state: state.clone(),
            copy,
        };
        let reopen = this.clone();
        desktop::on_reopen(move || reopen.show_window());
        let quit = this.clone();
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

    pub(in crate::nsh) fn close_choice(&self) -> impl IntoElement + 'static {
        let choice = self.choice;
        let desktop = self.clone();
        each(
            move || choice.get().then_some(()).into_iter().collect::<Vec<()>>(),
            |_| 0u8,
            move |_, _| choice_dialog(desktop.clone()),
        )
    }

    pub(in crate::nsh) fn bind_window(&self) {
        let window = desktop::current_window();
        let mut attrs = WindowAttributes::default();
        attrs.close_on_press = Some(false);
        window.set(attrs);
        *self.window.borrow_mut() = Some(window.clone());
        let this = self.clone();
        window.on_close_press(move |_| this.ask_close());
    }

    fn update_tray(&self) -> Option<Vec<TrayEntry>> {
        let model = self.state.link.model;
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

    fn set_choice(&self, open: bool) {
        if open {
            if self.choice_guard.borrow().is_none() {
                let lease = self.state.guards().acquire(GuardKind::ModalConfirm);
                *self.choice_guard.borrow_mut() = Some(lease);
            }
            self.choice.set(true);
        } else {
            self.choice_guard.borrow_mut().take();
            if self.choice.get_untracked() {
                self.choice.set(false);
            }
        }
    }

    fn ask_close(&self) {
        if self.quit.get_untracked() != Quit::Idle
            || self.choice.get_untracked()
            || self.state.blocked()
            || self.state.has_pending_window_close()
        {
            return;
        }
        batch(|| self.set_choice(true));
    }

    pub(super) fn dismiss_choice(&self) {
        batch(|| self.set_choice(false));
    }

    pub(super) fn hide_window(&self) {
        batch(|| self.set_choice(false));
        if let Some(window) = self.window.borrow().clone() {
            window.hide();
        }
    }

    fn close_client(&self) {
        self.window.borrow_mut().take();
        batch(|| {
            self.set_choice(false);
            self.open.set(false);
        });
        drop(run_on_main_thread(framework::tray::enter_tray_mode));
    }

    pub(super) fn request_close_client(&self) {
        if !self.open.get_untracked()
            || self.quit.get_untracked() != Quit::Idle
            || self.state.has_pending_window_close()
        {
            return;
        }
        let origin = self.presentation();
        self.set_choice(false);
        let desktop = self.clone();
        let cancelled = self.clone();
        self.state.request_window_close(
            WindowClosePrompt::CloseWindow,
            Rc::new(move || desktop.close_client()),
            Rc::new(move || cancelled.restore_presentation(origin)),
        );
        if self.state.close_pending() {
            self.reveal_window();
        }
    }

    fn report_install_failure(&self, stage: &'static str, reason: impl Into<String>) {
        let reason = reason.into();
        eprintln!("OTA install failed ({stage}): {reason}");
        crate::logging::update_install_failed(stage);
        self.state.notifications.try_publish_at(
            UiText::message(MessageId::SettingsUpdatesInstallFailed)
                .with_arg("reason", UiValue::Text(reason)),
            FeedbackLevel::Error,
        );
    }

    pub(in crate::nsh) fn stage_install(
        &self,
        updates: crate::updates::Updates,
        id: crate::updates::ReleaseId,
    ) {
        if self.quit.get_untracked() != Quit::Idle || self.staging.replace(true) {
            return;
        }
        let desktop = self.clone();
        spawn_quit_task(&self.app_owner, async move {
            let result = blocking(move || updates.stage_for_install(id)).await;
            desktop.staging.set(false);
            match result {
                Ok(Ok(staged)) => desktop.confirm_install_exit(staged),
                Ok(Err(error)) => desktop.report_install_failure("stage", error),
                Err(error) => desktop.report_install_failure("stage_worker", error.to_string()),
            }
        });
    }

    fn confirm_install_exit(&self, staged: nsh_updater::install::Staged) {
        if self.quit.get_untracked() != Quit::Idle || self.state.has_pending_window_close() {
            return;
        }
        self.quit_origin.set(self.presentation());
        self.quit.set(Quit::Confirming);
        let desktop = self.clone();
        let cancelled = self.clone();
        let staged = std::cell::RefCell::new(Some(staged));
        self.state.request_window_close(
            WindowClosePrompt::QuitClient,
            Rc::new(move || {
                if let Some(staged) = staged.borrow_mut().take() {
                    desktop.finish_install_exit(staged);
                }
            }),
            Rc::new(move || cancelled.cancel_quit()),
        );
    }

    fn finish_install_exit(&self, staged: nsh_updater::install::Staged) {
        crate::nsh::install_exit::begin_install();
        if let Err(error) = self.state.checkpoint_for_install() {
            self.report_install_failure("checkpoint", error);
            self.cancel_quit();
            return;
        }
        self.quit.set(Quit::Finishing);
        let desktop = self.clone();
        spawn_quit_task(&self.app_owner, async move {
            #[cfg(all(target_arch = "aarch64", feature = "cef-browser"))]
            if !crate::nsh::chromium::shutdown().await {
                desktop.report_install_failure(
                    "browser_shutdown",
                    "embedded browser did not shut down cleanly",
                );
                desktop.cancel_quit();
                return;
            }
            match blocking(move || crate::nsh::install_exit::commit_staged_update(staged)).await {
                Ok(Ok(())) => {
                    if let Err(error) = run_on_main_thread(|| {
                        framework::tray::clear();
                        framework::startup::release_desktop_resources();
                    })
                    .await
                    {
                        eprintln!("OTA client exit main-thread cleanup: {error:?}");
                    }
                    // `desktop::restart()` uses NSH's reactive command queue and
                    // must run on the engine thread after main-thread cleanup.
                    #[cfg(not(feature = "gpui"))]
                    framework::quit::restart_appkit();
                    #[cfg(feature = "gpui")]
                    framework::quit::end(desktop.host).await;
                }
                Ok(Err(failure)) => {
                    desktop.report_install_failure(failure.stage, failure.message);
                    desktop.cancel_quit();
                }
                Err(error) => {
                    desktop.report_install_failure("commit_worker", error.to_string());
                    desktop.cancel_quit();
                }
            }
        });
    }

    fn request_quit_service(&self) {
        if self.quit.get_untracked() != Quit::Idle {
            return;
        }
        if self.state.has_pending_window_close() {
            framework::quit::cancel(self.host);
            return;
        }
        self.quit_origin.set(self.presentation());
        batch(|| {
            self.quit.set(Quit::Confirming);
            self.set_choice(false);
        });
        let desktop = self.clone();
        let cancelled = self.clone();
        self.state.request_window_close(
            WindowClosePrompt::QuitService,
            Rc::new(move || desktop.stop_service_and_quit()),
            Rc::new(move || cancelled.cancel_quit()),
        );
        if self.state.close_pending() {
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
        self.staging.set(false);
        crate::nsh::install_exit::reset_install_state();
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
            #[cfg(all(target_arch = "aarch64", feature = "cef-browser"))]
            let can_quit = crate::nsh::chromium::shutdown().await;
            #[cfg(not(all(target_arch = "aarch64", feature = "cef-browser")))]
            let can_quit = true;
            if can_quit {
                desktop.state.flush_persistence();
                let _ = blocking(crate::nsh::process::finish_preferences).await;
                let _ = run_on_main_thread(|| {
                    framework::tray::clear();
                    framework::startup::release_desktop_resources();
                })
                .await;
                framework::quit::end(desktop.host).await;
            }
            framework::quit::cancel(desktop.host);
            desktop.quit.set(Quit::FinishFailed);
        });
    }
}

fn choice_dialog(desktop: Desktop) -> impl IntoElement + 'static {
    let copy = desktop.copy.get();
    let title = {
        let copy = copy.clone();
        move || copy.borrow_mut().tr(MessageId::WindowCloseChoiceTitle, &[])
    };
    let detail = {
        let copy = copy.clone();
        move || {
            copy.borrow_mut()
                .tr(MessageId::WindowCloseChoiceDetail, &[])
        }
    };
    let cancel_label = {
        let copy = copy.clone();
        move || copy.borrow_mut().tr(MessageId::WindowCloseCancel, &[])
    };
    let quit_label = {
        let copy = copy.clone();
        move || copy.borrow_mut().tr(MessageId::WindowQuitClient, &[])
    };
    let hide_label = move || copy.borrow_mut().tr(MessageId::WindowCloseHide, &[]);
    let hide = {
        let desktop = desktop.clone();
        move || desktop.hide_window()
    };
    let cancel = {
        let desktop = desktop.clone();
        move || desktop.dismiss_choice()
    };
    let quit = {
        let desktop = desktop.clone();
        move || desktop.request_close_client()
    };
    let escape = cancel.clone();
    on_key_with(
        "escape",
        KeyOptions {
            when: When::Always,
            repeat: false,
            pass_through: false,
            ..Default::default()
        },
        move |_| escape(),
    );
    let scrim = region(|| true);
    let card = region(|| true);
    occlusion_modal();
    let dismissed = cancel.clone();
    let dialog_title = title.clone();
    dialog::overlay(50)
        .test_id("close-choice")
        .label(move || SharedString::from(dialog_title()))
        .child(
            dialog::backdrop()
                .test_id("close-choice-backdrop")
                .element_ref(&scrim)
                .on_press(dismissed),
        )
        .child(
            dialog::card(400.0).element_ref(&card).child(
                style::quiet_scroll().min_h(px(0.0)).child(
                    view()
                        .flex_col()
                        .flex_none()
                        .p(px(dimension::DIALOG_INSET))
                        .gap(px(space::MD))
                        .child(dialog::heading("window-close", title))
                        .child(
                            text(detail)
                                .modern_type(typography::UI)
                                .text_color(style::color(ColorRole::Body)),
                        )
                        .child(
                            dialog::actions()
                                .child(
                                    dialog::action("close", Action::Neutral)
                                        .child(text(cancel_label))
                                        .on_press(cancel),
                                )
                                .child(
                                    dialog::action("circle-x", Action::Danger)
                                        .child(text(quit_label))
                                        .on_press(quit),
                                )
                                .child(
                                    dialog::action("eye-off", Action::Primary)
                                        .child(text(hide_label))
                                        .on_press(hide),
                                ),
                        ),
                ),
            ),
        )
}

fn spawn_quit_task(owner: &Owner, task: impl Future<Output = ()> + 'static) {
    owner.run(|| spawn(task));
}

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
            Status::ObservationUnavailable => MessageId::WindowTrayStartupFailed,
            _ => MessageId::WindowTrayStarting,
        };
        items.push(Item(tr(id), None));
        if status == Status::ObservationUnavailable {
            items.push(Item(tr(MessageId::WindowTrayRetry), Some(Retry)));
        }
    } else {
        items.push(Item(tr(MessageId::WindowTrayOpen), Some(Open)));
    }
    items.push(Separator);
    if open {
        items.push(Item(tr(MessageId::WindowQuitClient), Some(CloseClient)));
    }
    items.push(Item(tr(MessageId::WindowQuitService), Some(QuitService)));
    items
}

fn tray_update(cache: &RefCell<Vec<TrayEntry>>, entries: Vec<TrayEntry>) -> Option<Vec<TrayEntry>> {
    let mut cache = cache.borrow_mut();
    if *cache == entries {
        return None;
    }
    cache.clone_from(&entries);
    Some(entries)
}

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

fn ready(model: &Snapshot) -> bool {
    model.connected
        && model.registry_service.is_some()
        && model.registry_request == Some(model.request)
}

#[cfg(test)]
mod tests {
    use super::*;
    use octarium_domain::settings::locale::SupportedLocale;
    use octarium_i18n::I18n;

    #[test]
    fn tray_policy_covers_startup_running_and_quit_states() {
        let mut i18n = I18n::new(SupportedLocale::EnUs);
        let mut tr = |id| i18n.tr(id, &[]);
        let quit_label = tr(MessageId::WindowQuitService);
        let starting = tray_entries(false, true, Quit::Idle, Status::Connecting, &mut tr);
        assert!(matches!(starting.first(), Some(TrayEntry::Item(_, None))));
        assert!(starting.contains(&TrayEntry::Item(quit_label, Some(TrayAction::QuitService))));

        let failed_startup = tray_entries(
            false,
            true,
            Quit::Idle,
            Status::ObservationUnavailable,
            &mut tr,
        );
        assert!(
            failed_startup
                .iter()
                .any(|e| matches!(e, TrayEntry::Item(_, Some(TrayAction::Retry))))
        );

        let running = tray_entries(true, false, Quit::Idle, Status::Observing, &mut tr);
        assert!(
            running
                .iter()
                .any(|e| matches!(e, TrayEntry::Item(_, Some(TrayAction::Open))))
        );
        assert!(
            running
                .iter()
                .any(|e| matches!(e, TrayEntry::Item(_, Some(TrayAction::CloseClient))))
        );

        let quit_failed = tray_entries(true, false, Quit::Failed, Status::Observing, &mut tr);
        let (rows, actions) = tray_rows(quit_failed);
        assert_eq!(rows.len(), 5);
        assert_eq!(
            actions,
            vec![
                TrayAction::RetryShutdown,
                TrayAction::KeepRunning,
                TrayAction::QuitWithoutStopping,
            ]
        );
    }

    #[test]
    fn install_failure_copy_formats_in_english_and_chinese() {
        let message = UiText::message(MessageId::SettingsUpdatesInstallFailed)
            .with_arg("reason", UiValue::Text("disk full".into()));
        let mut en = I18n::new(SupportedLocale::EnUs);
        let en_text = en.render(&message);
        assert!(en_text.contains("disk full"), "{en_text}");
        assert!(en_text.contains("Could not install"), "{en_text}");

        let mut zh = I18n::new(SupportedLocale::ZhCn);
        let zh_text = zh.render(&message);
        assert!(zh_text.contains("disk full"), "{zh_text}");
        assert!(zh_text.contains("无法安装更新"), "{zh_text}");
    }
}
