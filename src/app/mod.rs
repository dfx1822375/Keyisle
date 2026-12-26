use crate::platform::{self, Event, FileDialog, Native, Target};
use crate::wallpaper;
use slint::winit_030::{EventResult, WinitWindowAccessor, winit::event::WindowEvent};
use slint::{ComponentHandle, Timer, TimerMode};
use std::{
    cell::{Cell, RefCell},
    collections::{BTreeSet, VecDeque},
    path::PathBuf,
    rc::Rc,
    sync::{
        Arc, Mutex,
        atomic::{AtomicBool, AtomicU64, Ordering},
        mpsc,
    },
    time::{Duration, Instant},
};
use windows_password_manager::{
    maintenance,
    search::WindowTitle,
    security::{self, LockClock, LockSettings},
    session::Session,
    settings,
    shortcut::Shortcut,
    startup,
    update,
    vault::Vault,
};
use zeroize::Zeroizing;
slint::include_modules!();


mod accounts;
mod fill;
mod jobs;
mod settings_ui;
mod state;

use state::*;

fn bind(
    ui: &AppWindow,
    session: Rc<RefCell<Session>>,
    jobs: JobDispatcher,
    clock: Arc<LockClock>,
    panel: usize,
    lock_signal: Arc<AtomicBool>,
    popup_watch: Option<Rc<Timer>>,
    clipboard_seq: Rc<Cell<u32>>,
    clipboard_timer: Rc<Timer>,
) -> (Rc<RefCell<State>>, Rc<Timer>) {
    ui.set_app_version(env!("CARGO_PKG_VERSION").into());
    ui.set_install_mode_label(
        if update::is_installed_mode() {
            "安装版"
        } else {
            "便携版"
        }
        .into(),
    );
    let state = Rc::new(RefCell::new(State {
        session: session.clone(),
        panel,
        minimized_at: None,
        clock: clock.clone(),
        requested: None,
        request_serial: 0,
        auth_cancel: Arc::new(AtomicBool::new(false)),
        grant: None,
        editor_verified: None,
        target: None,
        target_application: String::new(),
        target_title: WindowTitle::new(""),
        csv_request: 0,
        csv_import: None,
        csv_ambiguous: None,
        csv_cancel: Arc::new(AtomicBool::new(false)),
        details_id: None,
        matches: Vec::new(),
        pending: None,
        editing_id: 0,
        delete_request: 0,
        deleting_ids: Vec::new(),
        account_checks: BTreeSet::new(),
        backup_paths: Vec::new(),
        backup_checks: BTreeSet::new(),
        backup_sources: Vec::new(),
        context_record: None,
    }));
    let timer = Rc::new(Timer::default());
    accounts::bind_csv(ui, &state, &jobs);
    ui.on_master_strength_hint(|password| {
        let (level, message) = security::master_strength_hint(password.as_str());
        StrengthHint {
            level,
            message: message.into(),
        }
    });
    {
        let weak = ui.as_weak();
        ui.on_open_slint_site(move || {
            if let Some(ui) = weak.upgrade() {
                if let Err(message) = platform::open_web_url("https://slint.dev") {
                    ui.set_status(message.into());
                }
            }
        });
    }
    {
        let weak = ui.as_weak();
        ui.on_open_release_page(move || {
            if let Some(ui) = weak.upgrade() {
                if let Err(message) = platform::open_web_url(update::RELEASE_PAGE_URL) {
                    ui.set_update_error(message.into());
                }
            }
        });
    }
    {
        let weak = ui.as_weak();
        let state = state.clone();
        ui.on_open_about(move || {
            if let Some(ui) = weak.upgrade() {
                if ui.get_working() || ui.get_editing() || ui.get_verification_active() {
                    return;
                }
                state.borrow().clock.touch();
                ui.invoke_cancel_recording();
                clear_details(&ui);
                state.borrow_mut().details_id = None;
                ui.set_about_from_settings(ui.get_settings_open());
                ui.set_settings_open(false);
                ui.set_app_menu_open(false);
                ui.set_about_open(true);
                ui.invoke_focus_search();
            }
        });
    }
    {
        let weak = ui.as_weak();
        ui.on_close_about(move || {
            if let Some(ui) = weak.upgrade() {
                if ui.get_update_installing() {
                    return;
                }
                ui.set_about_open(false);
                ui.set_settings_open(ui.get_about_from_settings() && ui.get_unlocked());
                ui.invoke_focus_search();
            }
        });
    }
    {
        let weak = ui.as_weak();
        let state = state.clone();
        ui.on_minimize_window(move || {
            let weak = weak.clone();
            let state = state.clone();
            Timer::single_shot(Duration::ZERO, move || {
                if let Some(ui) = weak.upgrade() {
                    state.borrow_mut().minimized_at = Some(Instant::now());
                    ui.window().set_minimized(true);
                }
            });
        });
    }

    {
        let weak = ui.as_weak();
        let state = state.clone();
        ui.on_search_changed(move || {
            if let Some(ui) = weak.upgrade() {
                let mut state = state.borrow_mut();
                state.clock.touch();
                state.matches.clear();
                state.account_checks.clear();
                refresh(&ui, &mut state);
                ui.invoke_scroll_selected();
            }
        });
    }
    {
        let weak = ui.as_weak();
        let state = state.clone();
        let timer = timer.clone();
        let watch = popup_watch.clone();
        ui.on_cancel(move || {
            if let Some(ui) = weak.upgrade() {
                if ui.get_working() && !ui.get_compact() {
                    return;
                }
                if ui.get_compact()
                    && ui.get_working()
                    && !ui.get_verification_active()
                    && !ui.get_unlocked()
                {
                    ui.invoke_lock_vault();
                    return;
                }
                if ui.get_csv_open() {
                    ui.invoke_cancel_csv();
                    return;
                }
                if ui.get_reset_open() {
                    ui.invoke_close_reset();
                    return;
                }
                if guard_draft(&ui, 2) {
                    return;
                }
                cancel(&ui, &mut state.borrow_mut(), &timer, watch.as_deref());
                ui.invoke_session_changed();
            }
        });
    }
    {
        let weak = ui.as_weak();
        ui.window().on_close_requested(move || {
            if let Some(ui) = weak.upgrade() {
                ui.invoke_cancel();
            }
            slint::CloseRequestResponse::KeepWindowShown
        });
    }
    {
        let weak = ui.as_weak();
        ui.on_exit_app(move || {
            if let Some(ui) = weak.upgrade() {
                let surface_blocked_window = |ui: &AppWindow| {
                    if !ui.get_compact() {
                        if !ui.window().is_visible() {
                            let _ = show_window(ui, None);
                        }
                        ui.window().with_winit_window(|window| {
                            window.set_minimized(false);
                        });
                        ui.window().set_minimized(false);
                        if let Ok(hwnd) = window_id(ui) {
                            platform::activate(hwnd);
                        }
                    }
                };
                if ui.get_working() {
                    surface_blocked_window(&ui);
                    return;
                }
                if guard_draft(&ui, 3) {
                    surface_blocked_window(&ui);
                    return;
                }
            }
            let _ = slint::quit_event_loop();
        });
    }
    {
        let weak = ui.as_weak();
        let state = state.clone();
        let timer = timer.clone();
        let watch = popup_watch.clone();
        ui.on_finish_discard(move |discard| {
            let Some(ui) = weak.upgrade() else {
                return;
            };
            if !ui.get_discard_open() || !ui.get_unlocked() {
                return;
            }
            let action = ui.get_discard_action();
            ui.set_discard_action(0);
            if !discard {
                if ui.get_discard_settings() && ui.get_about_open() {
                    ui.invoke_close_about();
                } else {
                    ui.invoke_focus_search();
                }
                return;
            }
            if ui.get_discard_settings() {
                ui.invoke_reset_wallpaper_draft();
                ui.invoke_mark_settings_saved();
                ui.set_settings_open(false);
                ui.set_about_from_settings(false);
            } else {
                clear_editor(&ui);
                state.borrow_mut().editor_verified = None;
            }
            match action {
                2 => {
                    cancel(&ui, &mut state.borrow_mut(), &timer, watch.as_deref());
                    ui.invoke_session_changed();
                }
                3 => {
                    let _ = slint::quit_event_loop();
                }
                4 => {
                    ui.set_about_open(true);
                    ui.invoke_install_update();
                }
                _ => {
                    ui.set_status("已放弃未保存的修改。".into());
                    ui.invoke_focus_search();
                }
            }
        });
    }
    {
        let weak = ui.as_weak();
        let session = session.clone();
        let jobs = jobs.clone();
        ui.on_unlock(move || {
            let Some(ui) = weak.upgrade() else {
                return;
            };
            let mut session = session.borrow_mut();
            if session.working || session.vault.is_some() {
                return;
            }
            let creating = !session.path.exists();
            if !creating
                && let Some(message) = session.master_attempts.retry_message(Instant::now())
            {
                ui.set_status(message.into());
                return;
            }
            let master = Zeroizing::new(ui.get_master().to_string());
            let confirmation = Zeroizing::new(ui.get_confirmation().to_string());
            ui.set_master("".into());
            ui.set_confirmation("".into());
            reset_secret_masks(&ui);
            if creating && master.as_str() != confirmation.as_str() {
                ui.set_status("两次主密码不一致，请重新输入。".into());
                return;
            }
            if master.is_empty() {
                ui.set_status("请输入主密码。".into());
                return;
            }
            session.working = true;
            let generation = session.generation;
            let path = session.path.clone();
            let root = session.root.clone();
            drop(session);
            ui.set_status("".into());
            ui.invoke_session_changed();
            let jobs = jobs.clone();
            std::thread::spawn(move || {
                let result = maintenance::recover(&root)
                    .and_then(|_| {
                        if creating {
                            Vault::create(&path, &master)
                        } else {
                            Vault::open(&path, &master)
                        }
                    })
                    .and_then(|vault| {
                        vault.check()?;
                        Ok((vault, master))
                    });
                jobs.send(JobResult::Unlock(generation, result));
            });
        });
    }
    accounts::bind_entries(ui, &state, &clock, &clipboard_seq, &clipboard_timer);
    fill::bind_verification(ui, &state, &jobs, &clock, &lock_signal);
    settings_ui::bind_settings_panel(ui, &state);
    {
        let weak = ui.as_weak();
        let state = state.clone();
        ui.on_open_backups(move || {
            let Some(ui) = weak.upgrade() else {
                return;
            };
            if !available(&state.borrow()) {
                return;
            }
            ui.invoke_cancel_recording();
            clear_maintenance(&ui);
            match refresh_backups(&ui, &mut state.borrow_mut()) {
                Ok(()) => {
                    ui.set_backups_open(true);
                    ui.set_status("".into());
                    ui.invoke_focus_search();
                }
                Err(message) => ui.set_status(message.into()),
            }
            state.borrow().clock.touch();
        });
    }
    {
        let weak = ui.as_weak();
        let state = state.clone();
        ui.on_toggle_backup_batch(move || {
            let Some(ui) = weak.upgrade() else {
                return;
            };
            let mut state = state.borrow_mut();
            if !available(&state) || !ui.get_backups_open() || ui.get_backup_confirm_mode() != 0 {
                return;
            }
            state.backup_checks.clear();
            ui.set_backup_batch(!ui.get_backup_batch());
            state.clock.touch();
            match refresh_backups(&ui, &mut state) {
                Ok(()) => ui.set_status("".into()),
                Err(message) => ui.set_status(message.into()),
            }
        });
    }
    {
        let weak = ui.as_weak();
        let state = state.clone();
        ui.on_check_backup(move |index, checked| {
            let Some(ui) = weak.upgrade() else {
                return;
            };
            let mut state = state.borrow_mut();
            if !available(&state) || !ui.get_backup_batch() || ui.get_backup_confirm_mode() != 0 {
                return;
            }
            if let Some(path) = state.backup_paths.get(index as usize).cloned() {
                if checked {
                    state.backup_checks.insert(path);
                } else {
                    state.backup_checks.remove(&path);
                }
                ui.set_backup_checked(state.backup_checks.len() as i32);
                state.clock.touch();
            }
        });
    }
    {
        let weak = ui.as_weak();
        let state = state.clone();
        ui.on_refresh_backups(move || {
            let Some(ui) = weak.upgrade() else {
                return;
            };
            if !available(&state.borrow()) {
                return;
            }
            match refresh_backups(&ui, &mut state.borrow_mut()) {
                Ok(()) => success(&ui, "备份列表已刷新。".into()),
                Err(message) => ui.set_status(message.into()),
            }
            state.borrow().clock.touch();
        });
    }
    {
        let weak = ui.as_weak();
        let state = state.clone();
        ui.on_close_backups(move || {
            let Some(ui) = weak.upgrade() else {
                return;
            };
            if ui.get_working() {
                return;
            }
            let mut state = state.borrow_mut();
            state.backup_paths.clear();
            state.backup_checks.clear();
            state.backup_sources.clear();
            clear_backup_list(&ui);
            ui.set_status("".into());
            state.clock.touch();
        });
    }
    for restore in [false, true] {
        let weak = ui.as_weak();
        let state = state.clone();
        let jobs = jobs.clone();
        let operation = move || {
            let Some(ui) = weak.upgrade() else {
                return;
            };
            if !available(&state.borrow()) || !ui.get_backups_open() {
                return;
            }
            let batch = ui.get_backup_batch();
            if restore && batch {
                return;
            }
            let mode = if restore { 2 } else { 1 };
            if ui.get_backup_confirm_mode() != mode {
                let mut state = state.borrow_mut();
                let sources: Vec<_> = if batch {
                    state.backup_checks.iter().cloned().collect()
                } else {
                    state
                        .backup_paths
                        .get(ui.get_selected_backup() as usize)
                        .cloned()
                        .into_iter()
                        .collect()
                };
                if sources.is_empty() {
                    ui.set_status("请先选择要操作的备份。".into());
                    return;
                }
                if sources.len() == 1 && !batch {
                    ui.set_status(
                        format!(
                            "选中：{}",
                            sources[0].file_name().unwrap().to_string_lossy()
                        )
                        .into(),
                    );
                } else {
                    ui.set_status("".into());
                }
                ui.set_backup_delete_count(sources.len() as i32);
                state.backup_sources = sources;
                ui.set_backup_confirm_mode(mode);
                ui.set_backup_master("".into());
                reset_secret_masks(&ui);
                ui.invoke_focus_search();
                state.clock.touch();
                return;
            }
            if !restore
                && let Some(message) = state
                    .borrow()
                    .session
                    .borrow()
                    .master_attempts
                    .retry_message(Instant::now())
            {
                ui.set_status(message.into());
                return;
            }
            let master = Zeroizing::new(ui.get_backup_master().to_string());
            ui.set_backup_master("".into());
            reset_secret_masks(&ui);
            if master.is_empty() {
                ui.set_status("请输入本次操作所需的主密码。".into());
                return;
            }
            let cancel = Arc::new(AtomicBool::new(false));
            let (root, active, generation, sources) = {
                let mut state = state.borrow_mut();
                if state.backup_sources.is_empty() {
                    ui.set_backup_confirm_mode(0);
                    ui.set_status("所选备份已变化，请重新选择。".into());
                    return;
                }
                state.auth_cancel = cancel.clone();
                let sources = state.backup_sources.clone();
                let mut session = state.session.borrow_mut();
                session.working = true;
                (
                    session.root.clone(),
                    session.path.clone(),
                    session.generation,
                    sources,
                )
            };
            ui.invoke_session_changed();
            ui.set_status("正在验证并处理选中的备份…".into());
            let jobs = jobs.clone();
            std::thread::spawn(move || {
                let result = if restore {
                    maintenance::restore_backup(&root, &active, &sources[0], &master, &cancel)
                        .map(|(vault, path)| BackupOutcome::Restored(vault, path, master))
                } else {
                    maintenance::delete_backups(&root, &active, &sources, &master, &cancel)
                        .map(BackupOutcome::Deleted)
                };
                jobs.send(JobResult::Backup {
                    generation,
                    current_vault_master: !restore,
                    result,
                });
            });
        };
        if restore {
            ui.on_restore_backup(operation);
        } else {
            ui.on_delete_backup(operation);
        }
    }
    {
        let weak = ui.as_weak();
        let state = state.clone();
        ui.on_open_maintenance(move || {
            let Some(ui) = weak.upgrade() else {
                return;
            };
            if !available(&state.borrow()) {
                return;
            }
            ui.invoke_cancel_recording();
            let state = state.borrow();
            let session = state.session.borrow();
            match maintenance::local_backups(&session.root, &session.path) {
                Ok(paths) => {
                    let inactive = maintenance::inactive_vault_count(&session.root, &session.path);
                    clear_maintenance(&ui);
                    ui.set_backup_count(paths.len() as i32);
                    ui.set_inactive_vault_count(inactive as i32);
                    ui.set_maintenance_open(true);
                    ui.invoke_focus_search();
                    ui.set_status("".into());
                    state.clock.touch();
                }
                Err(message) => ui.set_status(message.into()),
            }
        });
    }
    {
        let weak = ui.as_weak();
        let state = state.clone();
        ui.on_close_maintenance(move || {
            if let Some(ui) = weak.upgrade() {
                clear_maintenance(&ui);
                ui.set_status("".into());
                state.borrow().clock.touch();
            }
        });
    }
    {
        let weak = ui.as_weak();
        let state = state.clone();
        ui.on_open_reset(move || {
            let Some(ui) = weak.upgrade() else {
                return;
            };
            if ui.get_compact() || !available(&state.borrow()) {
                return;
            }
            let state = state.borrow();
            let session = state.session.borrow();
            ui.invoke_cancel_recording();
            match maintenance::reset_inventory(&session.root, &session.path) {
                Ok(files) => {
                    let count = session
                        .vault
                        .as_ref()
                        .and_then(|v| v.list().ok())
                        .map(|v| v.len())
                        .unwrap_or(0);
                    ui.set_reset_summary(
                        format!(
                            "共 {count} 个账号、{} 个软件管理文件。此操作无法撤销。",
                            files.len()
                        )
                        .into(),
                    );
                    ui.set_reset_master("".into());
                    reset_secret_masks(&ui);
                    ui.set_reset_confirmed(false);
                    ui.set_reset_incomplete(false);
                    ui.set_status("".into());
                    ui.set_context_open(false);
                    ui.set_app_menu_open(false);
                    ui.set_reset_open(true);
                    ui.invoke_focus_search();
                }
                Err(message) => ui.set_status(message.into()),
            }
        });
    }
    {
        let weak = ui.as_weak();
        let state = state.clone();
        ui.on_close_reset(move || {
            let Some(ui) = weak.upgrade() else {
                return;
            };
            if ui.get_working() || ui.get_reset_incomplete() {
                return;
            }
            ui.set_reset_open(false);
            ui.set_reset_master("".into());
            reset_secret_masks(&ui);
            ui.set_reset_confirmed(false);
            ui.set_status("".into());
            state.borrow().clock.touch();
            ui.invoke_focus_search();
        });
    }
    for clear in [false, true] {
        let weak = ui.as_weak();
        let state = state.clone();
        let jobs = jobs.clone();
        let operation = move || {
            let Some(ui) = weak.upgrade() else {
                return;
            };
            if !available(&state.borrow()) || !ui.get_maintenance_open() {
                return;
            }
            if clear && !ui.get_backups_confirm() {
                ui.set_backups_confirm(true);
                ui.set_new_master("".into());
                ui.set_new_confirmation("".into());
                reset_secret_masks(&ui);
                ui.set_status("请核对备份数量，输入当前主密码，再确认清除。".into());
                state.borrow().clock.touch();
                return;
            }
            if let Some(message) = state
                .borrow()
                .session
                .borrow()
                .master_attempts
                .retry_message(Instant::now())
            {
                ui.set_status(message.into());
                return;
            }
            let old = Zeroizing::new(ui.get_current_master().to_string());
            let new = Zeroizing::new(ui.get_new_master().to_string());
            let confirmation = Zeroizing::new(ui.get_new_confirmation().to_string());
            reset_secret_masks(&ui);
            if old.is_empty() {
                ui.set_status("请输入当前主密码。".into());
                return;
            }
            if !clear {
                let validation = if new.as_str() != confirmation.as_str() {
                    Err("两次新主密码不一致，请重新输入。".to_string())
                } else {
                    maintenance::validate_change(&old, &new)
                };
                if let Err(message) = validation {
                    ui.set_status(message.into());
                    return;
                }
            }
            let count = ui.get_backup_count().max(0) as usize;
            let (root, path) = {
                let state = state.borrow();
                let session = state.session.borrow();
                (session.root.clone(), session.path.clone())
            };
            ui.invoke_lock_vault();
            let cancel = Arc::new(AtomicBool::new(false));
            {
                let mut state = state.borrow_mut();
                state.auth_cancel = cancel.clone();
                state.session.borrow_mut().working = true;
            }
            ui.invoke_session_changed();
            ui.set_status(
                if clear {
                    "正在验证主密码并清除本地备份…"
                } else {
                    "正在并行验证并重新加密密码库和全部本地备份；请勿关闭程序…"
                }
                .into(),
            );
            let jobs = jobs.clone();
            std::thread::spawn(move || {
                let result = if clear {
                    maintenance::clear_backups(&root, &path, &old, count, &cancel).map(|n| {
                        format!("已清除 {n} 个本地备份，当前密码库保留。请输入当前主密码解锁。")
                    })
                } else {
                    maintenance::change_master(&root, &path, &old, &new, &cancel).map(|n| {
                        format!("主密码已修改，已同步更新 {n} 个本地备份。请输入新主密码解锁。")
                    })
                };
                jobs.send(JobResult::Maintenance(result));
            });
        };
        if clear {
            ui.on_clear_backups(operation);
        } else {
            ui.on_change_master(operation);
        }
    }
    fill::bind_fill(ui, &state, &timer, &lock_signal, &popup_watch);
    accounts::bind_context(ui, &state);
    {
        let weak = ui.as_weak();
        let state = state.clone();
        ui.on_appearance_changed(move || {
            let weak = weak.clone();
            let state = state.clone();
            Timer::single_shot(Duration::ZERO, move || {
                if let Some(ui) = weak.upgrade() {
                    if ui.get_live_backdrop()
                        && let Ok(id) = window_id(&ui)
                    {
                        ui.set_live_backdrop(platform::apply_live_backdrop(
                            id,
                            ui.get_effective_dark(),
                            ui.get_compact(),
                        ));
                    }
                    if !ui.get_compact() || ui.window().is_visible() {
                        refresh(&ui, &mut state.borrow_mut());
                    }
                }
            });
        });
    }
    refresh(ui, &mut state.borrow_mut());
    (state, timer)
}

fn show_panel(
    ui: &AppWindow,
    state: &RefCell<State>,
    timer: &Timer,
    popup_watch: Option<&Timer>,
    screen_protection: bool,
    target: Option<Target>,
) -> Result<(), String> {
    timer.stop();
    let mut state = state.borrow_mut();
    cancel_auth(ui, &mut state);
    let reopening = ui.get_compact() && ui.window().is_visible();
    let target = target.or_else(|| {
        if reopening {
            state.target.filter(|target| target.validate().is_ok())
        } else {
            None
        }
    });
    if !reopening {
        state.matches.clear();
    }
    state.clock.touch();
    state.pending = None;
    state.target = target;
    state.target_application = target
        .and_then(|target| target.application_key())
        .unwrap_or_default();
    if !ui.get_compact() {
        if ui.get_about_open() && ui.get_about_from_settings() && ui.get_unlocked() {
            ui.set_settings_open(true);
        }
        ui.set_about_open(false);
        clear_details(ui);
        state.details_id = None;
    }
    ui.set_busy(false);
    ui.set_can_fill(target.is_some() && state.session.borrow().vault.is_some());
    let title = target.map(|t| t.window_title()).unwrap_or_default();
    state.target_title = WindowTitle::new(&title);
    ui.set_target_label(
        target
            .map(|t| t.description(&title))
            .unwrap_or_else(|| format!("先点击外部输入框，再按 {}。", ui.get_shortcut_label()))
            .into(),
    );
    ui.set_target_location(
        target
            .map(|t| t.location_source())
            .unwrap_or_default()
            .into(),
    );
    let (prefix, coordinates, suffix) = target.map(|t| t.location_details()).unwrap_or_default();
    ui.set_target_detail(TargetDetail {
        prefix: prefix.into(),
        coordinates: coordinates.into(),
        suffix: suffix.into(),
    });
    ui.set_status("".into());
    if !reopening {
        ui.set_query("".into());
        if ui.get_compact() {
            ui.set_category("".into());
            ui.set_tag("".into());
        }
    }
    refresh(ui, &mut state);
    ui.invoke_scroll_selected();
    if let Some(notice) = state.session.borrow_mut().notice.take() {
        ui.set_status(notice.into());
    }
    let was_hidden = !ui.window().is_visible();
    if was_hidden {
        show_window(ui, popup_watch)?;
    }
    if let Ok(hwnd) = window_id(ui) {
        platform::set_screen_protection(hwnd, screen_protection);
        if was_hidden {
            ui.invoke_update_frame();
            if ui.get_live_backdrop() {
                ui.set_live_backdrop(platform::apply_live_backdrop(
                    hwnd,
                    ui.get_effective_dark(),
                    ui.get_compact(),
                ));
            }
        }
    }
    if !ui.get_compact() {
        ui.invoke_restore_layout();
    }
    if ui.get_compact() {
        ui.window().set_minimized(false);
        platform::present_popup(window_id(ui)?, target, !reopening)?;
    } else {
        let delay = if ui.window().is_minimized() {
            state
                .minimized_at
                .map(|at| Duration::from_millis(1500).saturating_sub(at.elapsed()))
                .unwrap_or_default()
        } else {
            Duration::ZERO
        };
        let weak = ui.as_weak();
        Timer::single_shot(delay, move || {
            if let Some(ui) = weak.upgrade() {
                if ui.window().is_visible() {
                    ui.window().with_winit_window(|window| {
                        window.set_minimized(false);
                    });
                    ui.window().set_minimized(false);
                    if ui.get_fixed_page() {
                        ui.invoke_resize_for_page();
                    }
                    if let Ok(window) = window_id(&ui) {
                        platform::activate(window);
                    }
                    ui.invoke_focus_search();
                }
            }
        });
    }
    ui.invoke_focus_search();
    Ok(())
}


fn capture_window_geometry(
    ui: &AppWindow,
    cache: &Cell<Option<windows_password_manager::settings::WindowLayout>>,
    paused: &Cell<bool>,
    mode: &Cell<Option<bool>>,
    disabled: &Cell<bool>,
) -> bool {
    if ui.get_compact()
        || disabled.get()
        || paused.get()
        || mode.get() != Some(ui.get_fixed_page())
        || !ui.window().is_visible()
        || !window_id(ui).is_ok()
        || ui.window().is_minimized()
    {
        return false;
    }
    let Ok(id) = window_id(ui) else {
        return false;
    };
    let scale = ui.window().scale_factor() as f64;
    if !ui.get_fixed_page() {
        if let Some(layout) = platform::window_layout(id, scale, cache.get()) {
            cache.set(Some(layout));
            return true;
        }
    } else if let Some((left, top)) = platform::window_position(id) {
        let next = if let Some(prev) = cache.get() {
            let span_w = (prev.right - prev.left).max(1);
            let span_h = (prev.bottom - prev.top).max(1);
            windows_password_manager::settings::WindowLayout {
                left,
                top,
                right: left + span_w,
                bottom: top + span_h,
                ..prev
            }
        } else {
            let width = ui.get_desktop_width().round().clamp(640.0, 16384.0) as u32;
            let height = ui.get_desktop_height().round().clamp(560.0, 16384.0) as u32;
            let span_w = (width as f64 * scale).round().max(640.0) as i32;
            let span_h = (height as f64 * scale).round().max(560.0) as i32;
            windows_password_manager::settings::WindowLayout {
                left,
                top,
                right: left + span_w,
                bottom: top + span_h,
                width,
                height,
                maximized: false,
            }
        };
        cache.set(Some(next));
        return true;
    }
    false
}


fn dx12_gpu_available(settings: &slint::wgpu_30::WGPUSettings) -> bool {
    use slint::wgpu_30::wgpu;
    let instance = wgpu::Instance::new(wgpu::InstanceDescriptor {
        backends: settings.backends,
        flags: settings.instance_flags,
        backend_options: settings.backend_options.clone(),
        memory_budget_thresholds: settings.instance_memory_budget_thresholds,
        display: None,
    });
    let mut ctx = std::task::Context::from_waker(std::task::Waker::noop());
    let fut = std::pin::pin!(instance.enumerate_adapters(settings.backends));
    match std::future::Future::poll(fut, &mut ctx) {
        std::task::Poll::Ready(adapters) => adapters
            .into_iter()
            .any(|adapter| adapter.get_info().device_type != wgpu::DeviceType::Cpu),
        std::task::Poll::Pending => false,
    }
}

fn select_backend() -> Result<bool, String> {
    use slint::winit_030::winit::platform::windows::WindowAttributesExtWindows;
    let mut wgpu_settings = slint::wgpu_30::WGPUSettings::default();
    wgpu_settings.backends = slint::wgpu_30::wgpu::Backends::DX12;
    wgpu_settings.backend_options.dx12.presentation_system =
        slint::wgpu_30::wgpu::Dx12SwapchainKind::DxgiFromVisual;
    if dx12_gpu_available(&wgpu_settings)
        && slint::BackendSelector::new()
            .backend_name("winit".into())
            .renderer_name("femtovg-wgpu".into())
            .require_wgpu_30(slint::wgpu_30::WGPUConfiguration::Automatic(wgpu_settings))
            .with_winit_window_attributes_hook(|attributes| {
                attributes
                    .with_transparent(true)
                    .with_no_redirection_bitmap(true)
            })
            .select()
            .is_ok()
    {
        return Ok(true);
    }
    slint::BackendSelector::new()
        .backend_name("winit".into())
        .renderer_name("software".into())
        .with_winit_window_attributes_hook(|attributes| attributes.with_transparent(false))
        .select()
        .map(|()| false)
        .map_err(|e| e.to_string())
}

pub fn run() -> Result<(), String> {
    let gpu_transparent = select_backend()?;
    let root = if let Some(path) = std::env::var_os("PASSWORD_MANAGER_DATA_DIR") {
        PathBuf::from(path)
    } else {
        PathBuf::from(std::env::var_os("LOCALAPPDATA").ok_or("无法定位当前用户的数据目录。")?)
            .join("PasswordHelper")
    };
    let reset_boot = maintenance::reset_pending(&root);
    let session = Rc::new(RefCell::new(Session::new(root.clone())?));
    let clock = Arc::new(LockClock::new(if reset_boot {
        LockSettings::default()
    } else {
        LockSettings::load(&root)?
    }));
    let lock_on_system_events = if reset_boot {
        true
    } else {
        windows_password_manager::settings::load_lock_on_system_events(&root)?
    };
    clock.set_lock_on_system_events(lock_on_system_events);
    let session_fill = !reset_boot && settings::load_session_fill(&root);
    let stay_unlocked = Rc::new(Cell::new(if reset_boot {
        false
    } else {
        windows_password_manager::settings::load_stay_unlocked(&root)?
    }));
    let geometry_cache = Rc::new(Cell::new(if reset_boot {
        None
    } else {
        match windows_password_manager::settings::WindowLayout::load(&root) {
            Ok(layout) => layout,
            Err(message) => {
                session.borrow_mut().notice = Some(message);
                None
            }
        }
    }));
    let geometry_timer = Rc::new(Timer::default());
    let geometry_paused = Rc::new(Cell::new(false));
    let geometry_epoch = Rc::new(Cell::new(0u64));
    let geometry_mode = Rc::new(Cell::new(None));
    let resetting = Rc::new(Cell::new(reset_boot));
    let restart_after_reset = Rc::new(Cell::new(false));
    let main = AppWindow::new().map_err(|e| e.to_string())?;
    let popup = AppWindow::new().map_err(|e| e.to_string())?;
    popup.set_compact(true);
    let shortcut = if reset_boot {
        Shortcut::default()
    } else {
        Shortcut::load(&root)?
    };
    let theme = if reset_boot {
        windows_password_manager::settings::DEFAULT_THEME
    } else {
        windows_password_manager::settings::load_theme(&root)?
    };
    let appearance = if reset_boot {
        0
    } else {
        windows_password_manager::settings::load_appearance(&root)?
    };
    let screen_protection = Rc::new(Cell::new(if reset_boot {
        false
    } else {
        windows_password_manager::settings::load_screen_protection(&root)?
    }));
    let auto_update = Rc::new(Cell::new(if reset_boot {
        true
    } else {
        windows_password_manager::settings::load_auto_update(&root)?
    }));
    let update_ctrl = Rc::new(RefCell::new(UpdateController {
        available: None,
        busy: false,
        cancel: Arc::new(AtomicBool::new(false)),
        serial: 0,
        pending_launch: None,
    }));
    if let Some(layout) = geometry_cache.get() {
        main.set_desktop_width(layout.width as f32);
        main.set_desktop_height(layout.height as f32);
        main.window()
            .set_position(slint::PhysicalPosition::new(layout.left, layout.top));
    }
    {
        let main_weak = main.as_weak();
        platform::set_max_hover_callback(move |hwnd, hovered| {
            let _ = main_weak.upgrade_in_event_loop(move |ui| {
                if window_id(&ui).ok() == Some(hwnd) {
                    ui.set_max_hovered(hovered);
                }
            });
        });
    }
    for ui in [&main, &popup] {
        let weak = ui.as_weak();
        ui.on_apply_fluent_accent(move |color| {
            if let Some(ui) = weak.upgrade() {
                // Fluent reads the backend accent and adjusts its lightness for the color scheme.
                slint::private_unstable_api::re_exports::WindowInner::from_pub(ui.window())
                    .context()
                    .set_accent_color(color);
            }
        });
        ui.set_theme_index(theme);
        ui.set_system_dark(platform::system_dark());
        ui.set_appearance_mode(appearance);
        ui.set_screen_protection_choice(screen_protection.get());
        ui.set_lock_on_system_events_choice(lock_on_system_events);
        ui.set_stay_unlocked_choice(stay_unlocked.get());
        ui.set_session_fill(session_fill);
        ui.set_session_fill_choice(session_fill);
        ui.set_auto_update_choice(auto_update.get());
        ui.invoke_apply_appearance();
        let weak = ui.as_weak();
        let cache = geometry_cache.clone();
        let paused = geometry_paused.clone();
        let epoch = geometry_epoch.clone();
        let mode = geometry_mode.clone();
        let disabled = resetting.clone();
        ui.on_restore_layout(move || {
            let Some(ui) = weak.upgrade() else {
                return;
            };
            if ui.get_compact()
                || disabled.get()
                || !ui.window().is_visible()
                || ui.window().is_minimized()
            {
                return;
            }
            if window_id(&ui).is_err() {
                if let Some(layout) = cache.get() {
                    ui.window()
                        .set_position(slint::PhysicalPosition::new(layout.left, layout.top));
                }
                return;
            }
            let fixed = ui.get_fixed_page();
            let old = mode.get();
            if old == Some(fixed) {
                return;
            }
            mode.set(Some(fixed));
            paused.set(true);
            epoch.set(epoch.get().wrapping_add(1));
            let serial = epoch.get();
            let weak = ui.as_weak();
            let cache = cache.clone();
            let paused = paused.clone();
            let epoch = epoch.clone();
            let disabled = disabled.clone();
            let mode = mode.clone();
            Timer::single_shot(Duration::ZERO, move || {
                if let Some(ui) = weak.upgrade() {
                    if epoch.get() != serial {
                        return;
                    }
                    if !ui.window().is_visible() || disabled.get() {
                        mode.set(old);
                        paused.set(false);
                        return;
                    }
                    if let Some(layout) = cache.get() {
                        if let Ok(id) = window_id(&ui) {
                            let scale = ui.window().scale_factor() as f64;
                            if let Err(message) =
                                platform::restore_window_layout(id, layout, fixed, scale)
                            {
                                ui.set_status(message.into());
                            }
                            if !fixed {
                                ui.window().set_size(slint::LogicalSize::new(
                                    layout.width as f32,
                                    layout.height as f32,
                                ));
                                ui.window().set_maximized(layout.maximized);
                            }
                        }
                    }
                    let weak = ui.as_weak();
                    Timer::single_shot(Duration::from_millis(120), move || {
                        if epoch.get() == serial && !disabled.get() {
                            paused.set(false);
                            if let Some(ui) = weak.upgrade() {
                                if !ui.get_fixed_page() {
                                    if let Ok(id) = window_id(&ui) {
                                        if let Some(layout) = platform::window_layout(
                                            id,
                                            ui.window().scale_factor() as f64,
                                            cache.get(),
                                        ) {
                                            cache.set(Some(layout));
                                        }
                                    }
                                }
                            }
                        }
                    });
                }
            });
        });
        let weak = ui.as_weak();
        ui.on_resize_for_page(move || {
            let weak = weak.clone();
            Timer::single_shot(Duration::ZERO, move || {
                if let Some(ui) = weak.upgrade() {
                    if ui.window().is_minimized() {
                        return;
                    }
                    if ui.get_fixed_page() {
                        ui.window().set_maximized(false);
                    }
                    ui.invoke_restore_layout();
                    let size = ui.window().size().to_logical(ui.window().scale_factor());
                    let (width, height) = (ui.get_page_width(), ui.get_page_height());
                    if (size.width - width).abs() > 1.0 || (size.height - height).abs() > 1.0 {
                        ui.window().set_size(slint::LogicalSize::new(width, height));
                    }
                    if ui.window().is_visible()
                        && !ui.get_editing()
                        && !ui.get_settings_open()
                        && !ui.get_backups_open()
                        && !ui.get_maintenance_open()
                    {
                        if let Ok(window) = window_id(&ui) {
                            if platform::is_foreground(window) {
                                ui.invoke_focus_search();
                            }
                        }
                    }
                }
            });
        });
        let weak = ui.as_weak();
        ui.on_drag_window(move || {
            let weak = weak.clone();
            Timer::single_shot(Duration::ZERO, move || {
                if let Some(ui) = weak.upgrade() {
                    ui.window().with_winit_window(|window| {
                        let _ = window.drag_window();
                    });
                }
            });
        });
        let weak = ui.as_weak();
        ui.on_maximize_window(move || {
            if let Some(ui) = weak.upgrade() {
                ui.window().set_maximized(!ui.window().is_maximized());
            }
        });
        let backdrop_state = Rc::new(Cell::new(None::<(usize, bool)>));
        let weak = ui.as_weak();
        let frame_backdrop = backdrop_state.clone();
        ui.on_update_frame(move || {
            if let Some(ui) = weak.upgrade() {
                if let Ok(id) = window_id(&ui) {
                    match platform::configure_frameless_window(
                        id,
                        !ui.get_fixed_page() && !ui.get_discard_open() && !ui.get_csv_open(),
                        ui.window().scale_factor() as f64,
                    ) {
                        Ok(true) => {
                            frame_backdrop.set(None);
                            if gpu_transparent {
                                let dark = ui.get_effective_dark();
                                frame_backdrop.set(Some((id, dark)));
                                ui.set_live_backdrop(platform::apply_live_backdrop(
                                    id,
                                    dark,
                                    ui.get_compact(),
                                ));
                            }
                        }
                        Ok(false) => {}
                        Err(message) => {
                            ui.set_status(message.into());
                        }
                    }
                }
            }
        });
        let weak = ui.as_weak();
        ui.on_system_menu(move || {
            let weak = weak.clone();
            Timer::single_shot(Duration::ZERO, move || {
                if let Some(ui) = weak.upgrade() {
                    if !ui.get_discard_open() && !ui.get_csv_open() {
                        if let Ok(id) = window_id(&ui) {
                            platform::system_menu(id);
                        }
                    }
                }
            });
        });
        ui.set_shortcut_label(shortcut.to_string().into());
        let weak = ui.as_weak();
        let modifiers = Cell::new(slint::winit_030::winit::keyboard::ModifiersState::empty());
        let rounded_bounds = Cell::new(None::<(usize, u32, u32, bool, u64)>);
        let layout_cache = geometry_cache.clone();
        let layout_timer = geometry_timer.clone();
        let layout_paused = geometry_paused.clone();
        let layout_mode = geometry_mode.clone();
        let layout_disabled = resetting.clone();
        let layout_root = root.clone();
        let capture_protection = screen_protection.clone();
        ui.window().on_winit_window_event(move |window, event| {
            use slint::winit_030::winit::{
                event::ElementState,
                keyboard::{KeyCode, PhysicalKey},
            };
            if let WindowEvent::ModifiersChanged(value) = event {
                modifiers.set(value.state());
            }
            if let Some(ui) = weak.upgrade() {
                if matches!(event, WindowEvent::ThemeChanged(_)) {
                    ui.set_system_dark(platform::system_dark());
                    // Winit applies its system accent after this hook returns.
                    let weak = weak.clone();
                    Timer::single_shot(Duration::ZERO, move || {
                        if let Some(ui) = weak.upgrade() {
                            ui.invoke_apply_appearance();
                        }
                    });
                }
                if !ui.get_compact()
                    && !layout_paused.get()
                    && !layout_disabled.get()
                    && layout_mode.get() == Some(ui.get_fixed_page())
                    && (matches!(event, WindowEvent::Moved(_))
                        || (!ui.get_fixed_page() && matches!(event, WindowEvent::Resized(_))))
                {
                    if capture_window_geometry(
                        &ui,
                        &layout_cache,
                        &layout_paused,
                        &layout_mode,
                        &layout_disabled,
                    ) {
                        let cache = layout_cache.clone();
                        let disabled = layout_disabled.clone();
                        let root = layout_root.clone();
                        let weak = ui.as_weak();
                        layout_timer.start(
                            TimerMode::SingleShot,
                            Duration::from_millis(250),
                            move || {
                                if !disabled.get() && !maintenance::reset_pending(&root) {
                                    if let Some(layout) = cache.get() {
                                        if let Err(message) = layout.save(&root) {
                                            if let Some(ui) = weak.upgrade() {
                                                ui.set_status(message.into());
                                            }
                                        }
                                    }
                                }
                            },
                        );
                    }
                }
                if ui.get_compact() && !ui.get_busy() && !ui.get_working() {
                    if let WindowEvent::KeyboardInput { event, .. } = event {
                        let m = modifiers.get();
                        if event.state == ElementState::Pressed
                            && !event.repeat
                            && event.physical_key == PhysicalKey::Code(KeyCode::KeyM)
                            && m.control_key()
                            && !m.alt_key()
                            && m.shift_key()
                            && !m.super_key()
                        {
                            let target = ui.as_weak();
                            Timer::single_shot(Duration::ZERO, move || {
                                if let Some(ui) = target.upgrade() {
                                    ui.invoke_open_management();
                                }
                            });
                            return EventResult::PreventDefault;
                        }
                    }
                }
                if ui.get_recording_shortcut() {
                    if matches!(event, WindowEvent::Focused(false)) {
                        ui.invoke_cancel_recording();
                    }
                    if let WindowEvent::KeyboardInput { event, .. } = event {
                        if event.state == ElementState::Pressed && !event.repeat {
                            if event.physical_key == PhysicalKey::Code(KeyCode::Escape) {
                                ui.invoke_cancel_recording();
                            } else if let PhysicalKey::Code(code) = event.physical_key {
                                if let Some(key) = platform::shortcut_key(code) {
                                    let m = modifiers.get();
                                    let flags = (m.alt_key() as i32)
                                        | ((m.control_key() as i32) * 2)
                                        | ((m.shift_key() as i32) * 4)
                                        | ((m.super_key() as i32) * 8);
                                    ui.invoke_captured_shortcut(key as i32, flags);
                                }
                            }
                        }
                        return EventResult::PreventDefault;
                    }
                }
            }

            if matches!(
                event,
                WindowEvent::Focused(true)
                    | WindowEvent::Occluded(false)
                    | WindowEvent::Resized(_)
                    | WindowEvent::ScaleFactorChanged { .. }
            ) {
                if let Some(ui) = weak.upgrade() {
                    if matches!(
                        event,
                        WindowEvent::Focused(true) | WindowEvent::Occluded(false)
                    ) {
                        let dark = platform::system_dark();
                        if ui.get_system_dark() != dark {
                            ui.set_system_dark(dark);
                            ui.invoke_apply_appearance();
                        }
                    }
                    if let Ok(id) = window_id(&ui) {
                        match platform::configure_frameless_window(
                            id,
                            !ui.get_fixed_page() && !ui.get_discard_open() && !ui.get_csv_open(),
                            window.scale_factor() as f64,
                        ) {
                            Ok(true) => {
                                backdrop_state.set(None);
                            }
                            Ok(false) => {}
                            Err(message) => {
                                ui.set_status(message.into());
                            }
                        }
                        if !ui.get_compact() {
                            if layout_mode.get().is_none() {
                                ui.invoke_restore_layout();
                            }
                            platform::fit_window_to_work_area(id);
                        }
                    }
                    if !ui.get_compact()
                        && !ui.get_fixed_page()
                        && let Some(size) = window.with_winit_window(|native| {
                            native.inner_size().to_logical::<f32>(native.scale_factor())
                        })
                        && size.width >= ui.get_desktop_min_width()
                        && size.height >= ui.get_desktop_min_height()
                    {
                        ui.set_list_width_basis(size.width);
                    }
                    if !ui.get_fixed_page()
                        && !layout_paused.get()
                        && layout_mode.get() == Some(false)
                        && matches!(event, WindowEvent::Resized(_))
                    {
                        if let Some((size, maximized, minimized)) =
                            window.with_winit_window(|native| {
                                (
                                    native.inner_size(),
                                    native.is_maximized(),
                                    native.is_minimized().unwrap_or(false),
                                )
                            })
                        {
                            if !maximized && !minimized && size.width > 0 && size.height > 0 {
                                let size = size.to_logical::<f32>(window.scale_factor() as f64);
                                ui.set_desktop_width(size.width.max(ui.get_desktop_min_width()));
                                ui.set_desktop_height(size.height.max(ui.get_desktop_min_height()));
                            }
                        }
                    }
                    if ui.get_fixed_page() && matches!(event, WindowEvent::Resized(_)) {
                        ui.invoke_resize_for_page();
                    }
                    ui.set_is_maximized(
                        window
                            .with_winit_window(|native| native.is_maximized())
                            .unwrap_or(false),
                    );
                    if let Ok(id) = window_id(&ui) {
                        if let Some(bounds) = window.with_winit_window(|native| {
                            let size = native.inner_size();
                            (
                                id,
                                size.width,
                                size.height,
                                native.is_maximized(),
                                native.scale_factor().to_bits(),
                            )
                        }) {
                            if bounds.1 > 0 && bounds.2 > 0 && rounded_bounds.get() != Some(bounds)
                            {
                                rounded_bounds.set(Some(bounds));
                                ui.set_system_popup_frame(platform::round_window(
                                    id,
                                    ui.get_window_radius(),
                                    window.scale_factor() as f64,
                                    ui.get_compact(),
                                ));
                            }
                        }
                        let dark = ui.get_effective_dark();
                        if gpu_transparent && backdrop_state.get() != Some((id, dark)) {
                            backdrop_state.set(Some((id, dark)));
                            ui.set_live_backdrop(platform::apply_live_backdrop(
                                id,
                                dark,
                                ui.get_compact(),
                            ));
                        }
                    }
                    // Apply protection after winit has created and sized the visible native window.
                    if capture_protection.get()
                        && ui.window().is_visible()
                        && let Ok(id) = window_id(&ui)
                    {
                        platform::set_screen_protection(id, true);
                    }
                    ui.set_repaint_frame(!ui.get_repaint_frame());
                }
                window.request_redraw();
                if matches!(event, WindowEvent::Focused(true)) {
                    let weak = weak.clone();
                    Timer::single_shot(Duration::ZERO, move || {
                        if let Some(ui) = weak.upgrade() {
                            if ui.get_compact() && !ui.get_busy() {
                                ui.invoke_focus_search();
                            }
                        }
                    });
                }
            }
            EventResult::Propagate
        });
    }

    let lock_signal = Arc::new(AtomicBool::new(false));
    let (jobs_tx, results) = mpsc::channel::<JobResult>();
    let jobs = JobDispatcher {
        sender: jobs_tx,
        ui: main.as_weak(),
    };
    let popup_watch_timer = Rc::new(Timer::default());
    let clipboard_seq = Rc::new(Cell::new(0u32));
    let clipboard_timer = Rc::new(Timer::default());

    let (main_state, main_timer) = bind(
        &main,
        session.clone(),
        jobs.clone(),
        clock.clone(),
        0,
        lock_signal.clone(),
        None,
        clipboard_seq.clone(),
        clipboard_timer.clone(),
    );
    let (popup_state, popup_timer) = bind(
        &popup,
        session.clone(),
        jobs.clone(),
        clock.clone(),
        1,
        lock_signal.clone(),
        Some(popup_watch_timer.clone()),
        clipboard_seq.clone(),
        clipboard_timer.clone(),
    );

    // Target-validity watcher runs ONLY while the quick-fill popup is visible.
    {
        let popup_weak = popup.as_weak();
        let popup_state = popup_state.clone();
        let watch_weak = Rc::downgrade(&popup_watch_timer);
        popup_watch_timer.start(TimerMode::Repeated, Duration::from_millis(250), move || {
            let Some(popup) = popup_weak.upgrade() else {
                return;
            };
            if !popup.window().is_visible() {
                if let Some(watch) = watch_weak.upgrade() {
                    watch.stop();
                }
                return;
            }
            if !popup.get_busy() && !popup.get_verification_active() {
                let mut state = popup_state.borrow_mut();
                if let Some(error) = state.target.and_then(|target| target.validate().err()) {
                    state.target = None;
                    popup.set_can_fill(false);
                    popup.set_target_label("目标已失效，请重新点击输入框并按呼出快捷键。".into());
                    popup.set_target_detail(TargetDetail::default());
                    popup.set_status(error.into());
                }
            }
        });
        popup_watch_timer.stop();
    }

    let mailbox = Arc::new(Mutex::new(VecDeque::<Event>::new()));
    let weak = main.as_weak();
    let incoming = mailbox.clone();
    let signal = lock_signal.clone();
    let native = Native::start(clock.clone(), session.borrow().root.clone(), move |event| {
        if matches!(event, Event::Lock) {
            signal.store(true, Ordering::SeqCst);
        }
        incoming.lock().unwrap().push_back(event);
        let _ = weak.upgrade_in_event_loop(|ui| {
            ui.invoke_native_open();
        });
    })?;
    let Some(native) = native else {
        return Ok(());
    };
    let native = Rc::new(native);
    if !reset_boot {
        update::cleanup_staging(&root);
    }
    for ui in [&main, &popup] {
        ui.set_wallpaper_transparency(wallpaper::DEFAULT_TRANSPARENCY as f32);
        ui.set_wallpaper_max_transparency(wallpaper::MAX_TRANSPARENCY as f32);
    }
    let wallpaper_generation = Rc::new(Cell::new(None::<u64>));
    let wallpaper_serial = Rc::new(Cell::new(0u64));
    let wallpaper_dialog_open = Rc::new(Cell::new(false));
    let saved_wallpaper_preview = Rc::new(RefCell::new(slint::Image::default()));
    let wallpaper_draft = Rc::new(RefCell::new(
        None::<(Vec<u8>, slint::Image, slint::Image, slint::Image)>,
    ));
    settings_ui::bind_wallpaper(
        &main,
        &main_state,
        &session,
        &wallpaper_serial,
        &wallpaper_dialog_open,
        &saved_wallpaper_preview,
        &wallpaper_draft,
        &jobs,
    );

    for ui in [&main, &popup] {
        {
            let main_weak = main.as_weak();
            let popup_weak = popup.as_weak();
            let main_state = main_state.clone();
            let popup_state = popup_state.clone();
            let native_sync = native.clone();
            let session_sync = session.clone();
            let wallpaper_generation = wallpaper_generation.clone();
            let wallpaper_jobs = jobs.clone();
            let saved_preview = saved_wallpaper_preview.clone();
            ui.on_session_changed(move || {
                let current = session_sync.borrow();
                let unlocked = current.is_unlocked();
                let generation = current.generation;
                let root = if unlocked
                    && wallpaper_generation.replace(Some(generation)) != Some(generation)
                {
                    Some(current.root.clone())
                } else {
                    None
                };
                drop(current);
                native_sync.set_unlocked(unlocked);
                if let (Some(main), Some(popup)) = (main_weak.upgrade(), popup_weak.upgrade()) {
                    if let Some(root) = root {
                        main.set_wallpaper_loading(true);
                        let jobs = wallpaper_jobs.clone();
                        std::thread::spawn(move || {
                            jobs.send(JobResult::WallpaperLoaded(
                                generation,
                                wallpaper::load(&root),
                            ));
                        });
                    } else if !unlocked && wallpaper_generation.take().is_some() {
                        for window in [&main, &popup] {
                            window.set_wallpaper_image(slint::Image::default());
                            window
                                .set_wallpaper_transparency(wallpaper::DEFAULT_TRANSPARENCY as f32);
                        }
                        *saved_preview.borrow_mut() = slint::Image::default();
                        main.set_wallpaper_loading(false);
                        main.invoke_reset_wallpaper_draft();
                    }
                    refresh(&main, &mut main_state.borrow_mut());
                    if popup.window().is_visible() {
                        refresh(&popup, &mut popup_state.borrow_mut());
                    } else {
                        let s = session_sync.borrow();
                        popup.set_unlocked(s.is_unlocked());
                        popup.set_working(s.working);
                        popup.set_blocked(s.working || s.auth_owner.is_some());
                        popup.set_new_vault(!s.path.exists());
                    }
                    popup.set_can_fill(
                        popup_state.borrow().target.is_some() && popup.get_unlocked(),
                    );
                }
            });
        }
        {
            let session = session.clone();
            let main_weak = main.as_weak();
            let popup_weak = popup.as_weak();
            let main_state = main_state.clone();
            let popup_state = popup_state.clone();
            let main_timer = main_timer.clone();
            let popup_timer = popup_timer.clone();
            let popup_watch = popup_watch_timer.clone();
            let native_lock = native.clone();
            let clip_seq = clipboard_seq.clone();
            let clip_timer = clipboard_timer.clone();
            let lock_layout_cache = geometry_cache.clone();
            let lock_layout_paused = geometry_paused.clone();
            let lock_layout_mode = geometry_mode.clone();
            let lock_layout_disabled = resetting.clone();
            let lock_layout_root = root.clone();
            ui.on_lock_vault(move || {
                if let Some(main_win) = main_weak.upgrade() {
                    if capture_window_geometry(
                        &main_win,
                        &lock_layout_cache,
                        &lock_layout_paused,
                        &lock_layout_mode,
                        &lock_layout_disabled,
                    ) && !maintenance::reset_pending(&lock_layout_root)
                    {
                        if let Some(layout) = lock_layout_cache.get() {
                            let _ = layout.save(&lock_layout_root);
                        }
                    }
                }
                schedule_clipboard_clear(&clip_seq, &clip_timer, Duration::ZERO);
                platform::clear_session_token(&lock_layout_root);
                session.borrow_mut().lock();
                native_lock.set_unlocked(false);
                for (weak, state, timer) in [
                    (&main_weak, &main_state, &main_timer),
                    (&popup_weak, &popup_state, &popup_timer),
                ] {
                    if let Some(ui) = weak.upgrade() {
                        timer.stop();
                        let mut state = state.borrow_mut();
                        cancel_auth(&ui, &mut state);
                        state.editor_verified = None;
                        clear_csv(&ui, &mut state);
                        ui.invoke_reset_wallpaper_draft();
                        ui.set_settings_open(false);
                        ui.set_about_open(false);
                        ui.set_reset_master("".into());
                        if !ui.get_working() && !ui.get_reset_incomplete() {
                            ui.set_reset_open(false);
                            ui.set_reset_confirmed(false);
                        }
                        clear_maintenance(&ui);
                        state.pending = None;
                        state.target = None;
                        ui.set_query("".into());
                        ui.set_category("".into());
                        ui.set_tag("".into());
                        ui.set_master("".into());
                        ui.set_confirmation("".into());
                        ui.set_busy(false);
                        ui.set_can_fill(false);
                        ui.set_target_label("".into());
                        ui.set_target_detail(TargetDetail::default());
                        ui.set_status("密码库已锁定。".into());
                        clear_editor(&ui);
                        clear_details(&ui);
                        state.details_id = None;
                        state.target_application.clear();
                        state.target_title = WindowTitle::new("");
                        refresh(&ui, &mut state);
                    }
                }
                if let Some(popup) = popup_weak.upgrade() {
                    let _ = hide_window(&popup, Some(&popup_watch));
                }
                if let Some(main) = main_weak.upgrade() {
                    main.invoke_session_changed();
                }
            });
        }
        {
            let weak = ui.as_weak();
            let main_weak = main.as_weak();
            let popup_weak = popup.as_weak();
            let session = session.clone();
            let popup_state = popup_state.clone();
            let popup_timer = popup_timer.clone();
            let popup_watch = popup_watch_timer.clone();
            let protection = screen_protection.clone();
            ui.on_restore(move || {
                let Some(ui) = weak.upgrade() else {
                    return;
                };
                if session.borrow().working || session.borrow().auth_owner.is_some() {
                    return;
                }
                if let Some(popup) = popup_weak.upgrade() {
                    cancel(
                        &popup,
                        &mut popup_state.borrow_mut(),
                        &popup_timer,
                        Some(&popup_watch),
                    );
                }
                let result = (|| {
                    let folder = settings::backup_dialog_directory(&session.borrow().root)?;
                    let selected =
                        platform::choose_path(window_id(&ui)?, &folder, FileDialog::Restore)?;
                    if let Some(source) = selected {
                        session.borrow_mut().restore_copy(&source)?;
                        ui.invoke_lock_vault();
                        ui.invoke_session_changed();
                        if let Some(main) = main_weak.upgrade() {
                            main.set_status(
                                "已创建恢复副本。请输入备份的主密码；原密码库保持不变。".into(),
                            );
                            main.show().map_err(|e| e.to_string())?;
                            let id = window_id(&main)?;
                            platform::set_screen_protection(id, protection.get());
                            platform::activate(id);
                            main.invoke_focus_search();
                        }
                    }
                    Ok::<_, String>(())
                })();
                if let Err(message) = result {
                    ui.set_status(message.into());
                }
            });
        }
    }
    {
        let weak = main.as_weak();
        let session = session.clone();
        let main_state = main_state.clone();
        let popup_weak = popup.as_weak();
        let popup_state = popup_state.clone();
        let popup_timer = popup_timer.clone();
        let popup_watch = popup_watch_timer.clone();
        main.on_backup(move || {
            if session.borrow().working || session.borrow().auth_owner.is_some() {
                return;
            }
            let Some(ui) = weak.upgrade() else {
                return;
            };
            if let Some(popup) = popup_weak.upgrade() {
                cancel(
                    &popup,
                    &mut popup_state.borrow_mut(),
                    &popup_timer,
                    Some(&popup_watch),
                );
            }
            let result = (|| {
                let folder = settings::backup_dialog_directory(&session.borrow().root)?;
                if let Some(path) =
                    platform::choose_path(window_id(&ui)?, &folder, FileDialog::Save)?
                {
                    session
                        .borrow_mut()
                        .vault
                        .as_mut()
                        .ok_or("密码库已锁定。".to_string())?
                        .backup(&path)?;
                    if ui.get_backups_open() {
                        if let Err(error) = refresh_backups(&ui, &mut main_state.borrow_mut()) {
                            return Err(format!("已保存加密备份，但未能刷新列表。{error}"));
                        }
                    }
                    success(&ui, format!("已保存加密备份：{}", path.display()));
                }
                Ok::<_, String>(())
            })();
            if let Err(message) = result {
                ui.set_status(message.into());
            }
        });
    }

    if !reset_boot {
        if let Err(message) = startup::relocate_registration() {
            session.borrow_mut().notice.get_or_insert(message);
        }
    }
    if reset_boot {
        maintenance::validate_reset(&root)?;
        startup::remove_registration()?;
        maintenance::finish_reset(&root)?;
        session.borrow_mut().path = root.join("vault.db");
        session.borrow_mut().notice = Some("已完成上次中断的还原。请创建新的密码库。".into());
        resetting.set(false);
    }
    {
        let weak = main.as_weak();
        let session = session.clone();
        let state = main_state.clone();
        let jobs = jobs.clone();
        let resetting = resetting.clone();
        let geometry_timer = geometry_timer.clone();
        main.on_reset_profile(move || {
            let Some(ui) = weak.upgrade() else {
                return;
            };
            if !ui.get_reset_open()
                || session.borrow().working
                || session.borrow().auth_owner.is_some()
            {
                return;
            }
            if ui.get_update_downloading() {
                ui.set_status("请先等待更新下载结束，或取消下载后再还原。".into());
                return;
            }
            let resume = ui.get_reset_incomplete();
            if !resume && (!ui.get_reset_confirmed() || ui.get_reset_master().is_empty()) {
                return;
            }
            if !resume
                && let Some(message) = session
                    .borrow()
                    .master_attempts
                    .retry_message(Instant::now())
            {
                ui.set_status(message.into());
                return;
            }
            let master = Zeroizing::new(ui.get_reset_master().to_string());
            ui.set_reset_master("".into());
            reset_secret_masks(&ui);
            let root = session.borrow().root.clone();
            let active = session.borrow().path.clone();
            ui.invoke_lock_vault();
            let cancel = Arc::new(AtomicBool::new(false));
            state.borrow_mut().auth_cancel = cancel.clone();
            session.borrow_mut().working = true;
            resetting.set(true);
            geometry_timer.stop();
            ui.set_reset_open(true);
            ui.set_reset_incomplete(resume);
            ui.invoke_session_changed();
            ui.set_status("正在验证并还原；完成后软件将重新启动…".into());
            ui.invoke_focus_search();
            let jobs = jobs.clone();
            std::thread::spawn(move || {
                let result = (|| {
                    if !resume {
                        maintenance::begin_reset(&root, &active, &master, &cancel)?;
                    }
                    maintenance::validate_reset(&root)?;
                    startup::remove_registration()?;
                    maintenance::finish_reset(&root)
                })();
                jobs.send(JobResult::Reset(result));
            });
        });
    }

    let resumed_master_change = maintenance::recover(&session.borrow().root)?;
    let active_recording = Rc::new(RefCell::new(None::<crate::recording::Recorder>));
    let recording_generation = Arc::new(AtomicU64::new(0));
    settings_ui::bind_recording_and_save(
        &main,
        &popup,
        &native,
        &active_recording,
        &recording_generation,
        &session,
        &clock,
        &screen_protection,
        &stay_unlocked,
        &auto_update,
        &update_ctrl,
        &jobs,
        &wallpaper_draft,
        &saved_wallpaper_preview,
    );

    {
        let main_weak = main.as_weak();
        let popup_weak = popup.as_weak();
        let main_state = main_state.clone();
        let main_timer = main_timer.clone();
        let popup_state = popup_state.clone();
        let popup_timer = popup_timer.clone();
        let popup_watch = popup_watch_timer.clone();
        let signal = lock_signal.clone();
        let navigate_main = main.as_weak();
        let navigate_popup = popup.as_weak();
        let navigate_main_state = main_state.clone();
        let navigate_popup_state = popup_state.clone();
        let navigate_main_timer = main_timer.clone();
        let navigate_popup_timer = popup_timer.clone();
        let navigate_popup_watch = popup_watch_timer.clone();
        let navigate_protection = screen_protection.clone();
        let context_main = main.as_weak();
        let context_popup = popup.as_weak();
        let context_main_state = main_state.clone();
        let context_popup_state = popup_state.clone();
        let context_main_timer = main_timer.clone();
        let context_popup_timer = popup_timer.clone();
        let context_popup_watch = popup_watch_timer.clone();
        let context_protection = screen_protection.clone();
        popup.on_manage_context(move |action| {
            let (Some(main), Some(popup)) = (context_main.upgrade(), context_popup.upgrade())
            else {
                return;
            };
            let record = selected_id(&popup, &context_popup_state.borrow());
            cancel(
                &popup,
                &mut context_popup_state.borrow_mut(),
                &context_popup_timer,
                Some(&context_popup_watch),
            );
            if let Err(message) = show_panel(
                &main,
                &context_main_state,
                &context_main_timer,
                None,
                context_protection.get(),
                None,
            ) {
                main.set_status(message.into());
                return;
            }
            if main.get_editing()
                || main.get_account_batch()
                || main.get_verification_active()
                || main.get_blocked()
                || (main.get_settings_open() && main.get_settings_dirty())
            {
                main.set_status("请先完成主界面的操作，再从悬浮窗管理账号。".into());
                return;
            }
            main.set_settings_open(false);
            clear_maintenance(&main);
            clear_backup_list(&main);
            main.set_query("".into());
            main.set_category("".into());
            main.set_tag("".into());
            refresh(&main, &mut context_main_state.borrow_mut());
            if action == 2 {
                main.invoke_new_entry();
                return;
            }
            if let Some(index) = record.and_then(|id| state_index(&context_main_state, id)) {
                main.set_selected(index as i32);
                main.invoke_scroll_selected();
                if action == 0 {
                    main.invoke_edit_entry();
                } else if action == 1 {
                    main.invoke_delete_entry();
                } else if action == 3 {
                    main.invoke_view_entry();
                }
            }
        });
        popup.on_open_management(move || {
            if let (Some(main), Some(popup)) = (navigate_main.upgrade(), navigate_popup.upgrade()) {
                cancel(
                    &popup,
                    &mut navigate_popup_state.borrow_mut(),
                    &navigate_popup_timer,
                    Some(&navigate_popup_watch),
                );
                if let Err(message) = show_panel(
                    &main,
                    &navigate_main_state,
                    &navigate_main_timer,
                    None,
                    navigate_protection.get(),
                    None,
                ) {
                    main.set_status(message.into());
                }
            }
        });
        let reset_events = resetting.clone();
        let native_protection = screen_protection.clone();
        main.on_native_open(move || {
            let (Some(main), Some(popup)) = (main_weak.upgrade(), popup_weak.upgrade()) else {
                return;
            };
            let events: Vec<_> = mailbox.lock().unwrap().drain(..).collect();
            for event in events {
                if (reset_events.get() || main.get_reset_open() || main.get_csv_open())
                    && matches!(
                        event,
                        Event::Search(_) | Event::Manage | Event::ShortcutRecorded(_)
                    )
                {
                    continue;
                }
                let result = match event {
                    Event::DismissPopup => {
                        if popup.window().is_visible() {
                            popup.invoke_cancel();
                        }
                        Ok(())
                    }
                    Event::Search(target) => {
                        if signal.load(Ordering::SeqCst) {
                            main.invoke_lock_vault();
                            signal.store(false, Ordering::SeqCst);
                        }
                        show_panel(
                            &popup,
                            &popup_state,
                            &popup_timer,
                            Some(&popup_watch),
                            native_protection.get(),
                            target,
                        )
                    }
                    Event::ShortcutRecorded(shortcut) => {
                        main.invoke_captured_shortcut(
                            shortcut.key as i32,
                            shortcut.modifiers as i32,
                        );
                        Ok(())
                    }
                    Event::Manage => {
                        cancel(
                            &popup,
                            &mut popup_state.borrow_mut(),
                            &popup_timer,
                            Some(&popup_watch),
                        );
                        show_panel(
                            &main,
                            &main_state,
                            &main_timer,
                            None,
                            native_protection.get(),
                            None,
                        )
                    }
                    Event::Lock => {
                        main.invoke_lock_vault();
                        signal.store(false, Ordering::SeqCst);
                        Ok(())
                    }
                    Event::Quit => {
                        main.invoke_exit_app();
                        Ok(())
                    }
                };
                if let Err(message) = result {
                    platform::show_error(&message);
                }
            }
        });
    }

    let (auto_check_initial, auto_check_periodic) = jobs::bind_updates(
        &main,
        &popup,
        &session,
        &update_ctrl,
        &resetting,
        &auto_update,
        &jobs,
    );
    jobs::bind_job_processor(
        &main,
        &popup,
        &session,
        &main_state,
        &popup_state,
        &clock,
        &lock_signal,
        &resetting,
        &restart_after_reset,
        &stay_unlocked,
        &update_ctrl,
        &wallpaper_serial,
        &saved_wallpaper_preview,
        &wallpaper_draft,
        results,
    );

    if reset_boot || resumed_master_change || !stay_unlocked.get() {
        platform::clear_session_token(&root);
    } else {
        let vault_path = session.borrow().path.clone();
        if vault_path.exists()
            && let Some(master) = platform::load_session_token(&root, &vault_path)
        {
            match Vault::open(&vault_path, &master).and_then(|vault| {
                vault.check()?;
                Ok(vault)
            }) {
                Ok(vault) => {
                    if session.borrow_mut().accept(vault).is_ok() {
                        session.borrow_mut().master_key = Some(master);
                        clock.touch();
                        main.invoke_session_changed();
                    } else {
                        platform::clear_session_token(&root);
                    }
                }
                Err(_) => {
                    platform::clear_session_token(&root);
                }
            }
        }
    }

    if !std::env::args().any(|arg| arg == "--autostart")
        || !startup::load_tray(&session.borrow().root)?
        || resumed_master_change
        || !native.shortcut_registered
    {
        show_panel(
            &main,
            &main_state,
            &main_timer,
            None,
            screen_protection.get(),
            None,
        )?;
    }
    if resumed_master_change {
        main.set_status("已完成上次中断的主密码切换，请使用新主密码解锁。".into());
    }
    if !native.shortcut_registered {
        main.set_status("呼出快捷键被占用，请从托盘打开主界面，在设置中修改。".into());
    }
    let result = slint::run_event_loop_until_quit().map_err(|e| e.to_string());
    auto_check_initial.stop();
    auto_check_periodic.stop();
    update_ctrl.borrow().cancel.store(true, Ordering::SeqCst);
    geometry_timer.stop();
    let _ = capture_window_geometry(
        &main,
        &geometry_cache,
        &geometry_paused,
        &geometry_mode,
        &resetting,
    );
    let layout_result = if !resetting.get() && !maintenance::reset_pending(&root) {
        geometry_cache
            .get()
            .map_or(Ok(()), |layout| layout.save(&root))
    } else {
        Ok(())
    };
    clipboard_timer.stop();
    for _ in 0..20 {
        if platform::clear_clipboard_if_matches(clipboard_seq.get()) {
            break;
        }
        std::thread::sleep(Duration::from_millis(15));
    }
    main_timer.stop();
    popup_timer.stop();
    popup_watch_timer.stop();
    if stay_unlocked.get() {
        let s = session.borrow();
        if s.is_unlocked()
            && let Some(master) = s.master_key.as_ref()
        {
            let _ = platform::save_session_token(&s.root, &s.path, master.as_str());
        } else {
            platform::clear_session_token(&s.root);
        }
    } else {
        platform::clear_session_token(&root);
    }
    session.borrow_mut().lock();
    main_state
        .borrow()
        .auth_cancel
        .store(true, Ordering::SeqCst);
    popup_state
        .borrow()
        .auth_cancel
        .store(true, Ordering::SeqCst);
    recording_generation.fetch_add(1, Ordering::SeqCst);
    active_recording.borrow_mut().take();
    native.stop();
    drop(native);
    if let Some(prepared) = update_ctrl.borrow_mut().pending_launch.take() {
        update::launch_prepared_update(&prepared)?;
    } else if restart_after_reset.get() {
        std::process::Command::new(
            std::env::current_exe().map_err(|_| "无法定位程序以重新启动。")?,
        )
        .spawn()
        .map_err(|_| "还原已完成，请手动重新启动Keyisle。")?;
    }
    result.and(layout_result)
}
