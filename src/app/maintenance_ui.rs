use crate::platform::{self, FileDialog};
use slint::{ComponentHandle, Timer};
use std::{
    cell::{Cell, RefCell},
    rc::Rc,
    sync::{Arc, atomic::AtomicBool},
    time::Instant,
};
use windows_password_manager::{maintenance, session::Session, settings, startup};
use zeroize::Zeroizing;

use super::AppWindow;
use super::state::{
    BackupOutcome, JobDispatcher, JobResult, State, available, cancel, clear_backup_list,
    clear_maintenance, refresh_backups, reset_secret_masks, success, window_id,
};

pub(super) fn bind_panel_maintenance(
    ui: &AppWindow,
    state: &Rc<RefCell<State>>,
    jobs: &JobDispatcher,
) {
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
}

#[allow(clippy::too_many_arguments)]
pub(super) fn bind_restore(
    ui: &AppWindow,
    main: &AppWindow,
    popup: &AppWindow,
    session: &Rc<RefCell<Session>>,
    popup_state: &Rc<RefCell<State>>,
    popup_timer: &Rc<Timer>,
    popup_watch_timer: &Rc<Timer>,
    screen_protection: &Rc<Cell<bool>>,
) {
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

#[allow(clippy::too_many_arguments)]
pub(super) fn bind_backup(
    main: &AppWindow,
    popup: &AppWindow,
    session: &Rc<RefCell<Session>>,
    main_state: &Rc<RefCell<State>>,
    popup_state: &Rc<RefCell<State>>,
    popup_timer: &Rc<Timer>,
    popup_watch_timer: &Rc<Timer>,
) {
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
}

#[allow(clippy::too_many_arguments)]
pub(super) fn bind_reset_profile(
    main: &AppWindow,
    session: &Rc<RefCell<Session>>,
    main_state: &Rc<RefCell<State>>,
    jobs: &JobDispatcher,
    resetting: &Rc<Cell<bool>>,
    geometry_timer: &Rc<Timer>,
) {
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
}
