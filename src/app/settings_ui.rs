use crate::platform::{self, FileDialog, Native};
use crate::wallpaper;
use slint::{ComponentHandle, Timer};
use std::{
    cell::{Cell, RefCell},
    path::PathBuf,
    rc::Rc,
    sync::{
        Arc,
        atomic::{AtomicU64, Ordering},
    },
    time::Duration,
};
use windows_password_manager::{
    security::{IdleSource, LOCK_MINUTES, LockClock, LockSettings},
    session::Session,
    settings,
    shortcut::Shortcut,
    startup,
};

use super::AppWindow;
use super::state::{
    JobDispatcher, JobResult, State, UpdateController, WallpaperDraft, available, guard_draft,
    start_update_check, success, window_id,
};

pub(super) fn bind_settings_panel(ui: &AppWindow, state: &Rc<RefCell<State>>) {
    {
        let weak = ui.as_weak();
        let state = state.clone();
        ui.on_close_settings(move || {
            if let Some(ui) = weak.upgrade() {
                ui.invoke_cancel_recording();
                if !guard_draft(&ui, 5) {
                    ui.set_settings_open(false);
                    ui.set_status("".into());
                    ui.invoke_focus_search();
                }
                state.borrow().clock.touch();
            }
        });
    }
    {
        let weak = ui.as_weak();
        let state = state.clone();
        ui.on_open_settings(move || {
            let Some(ui) = weak.upgrade() else {
                return;
            };
            if !available(&state.borrow()) {
                return;
            }
            let root = state.borrow().session.borrow().root.clone();
            let backup_directory = match settings::backup_directory(&root) {
                Ok(path) => path.to_string_lossy().into_owned(),
                Err(_) => String::new(),
            };
            ui.set_backup_directory_choice(backup_directory.into());
            let shortcut = Shortcut::load(&root);
            match shortcut {
                Ok(shortcut) => ui.set_shortcut_input(shortcut.to_string().into()),
                Err(message) => {
                    ui.set_status(message.into());
                    return;
                }
            }
            let screen_protection =
                match windows_password_manager::settings::load_screen_protection(&root) {
                    Ok(enabled) => enabled,
                    Err(message) => {
                        ui.set_status(message.into());
                        return;
                    }
                };
            let auto_update = match windows_password_manager::settings::load_auto_update(&root) {
                Ok(enabled) => enabled,
                Err(message) => {
                    ui.set_status(message.into());
                    return;
                }
            };
            let stay_unlocked = match windows_password_manager::settings::load_stay_unlocked(&root) {
                Ok(enabled) => enabled,
                Err(message) => {
                    ui.set_status(message.into());
                    return;
                }
            };
            let settings = state.borrow().clock.settings();
            let lock_on_system_events = state.borrow().clock.lock_on_system_events();
            let launch = startup::load_tray(&root)
                .and_then(|tray| startup::enabled().map(|enabled| (tray, enabled)));
            match launch {
                Ok((tray, enabled)) => {
                    ui.set_start_in_tray(tray);
                    ui.set_start_at_logon(enabled);
                }
                Err(message) => {
                    ui.set_status(message.into());
                    return;
                }
            }
            ui.set_timeout_index(
                LOCK_MINUTES
                    .iter()
                    .position(|&m| m == settings.minutes)
                    .unwrap_or(1) as i32,
            );
            ui.set_idle_source_index(if settings.source == IdleSource::Computer {
                0
            } else {
                1
            });
            ui.set_theme_choice(ui.get_theme_index());
            ui.set_appearance_choice(ui.get_appearance_mode());
            ui.set_screen_protection_choice(screen_protection);
            ui.set_lock_on_system_events_choice(lock_on_system_events);
            ui.set_stay_unlocked_choice(stay_unlocked);
            ui.set_session_fill_choice(ui.get_session_fill());
            ui.set_auto_update_choice(auto_update);
            ui.invoke_reset_wallpaper_draft();
            ui.invoke_mark_settings_saved();
            ui.set_settings_open(true);
            ui.invoke_scroll_settings_top();
            ui.set_status("".into());
            state.borrow().clock.touch();
        });
    }
    {
        let weak = ui.as_weak();
        let state = state.clone();
        ui.on_choose_backup_directory(move || {
            let Some(ui) = weak.upgrade() else {
                return;
            };
            if !available(&state.borrow()) || !ui.get_settings_open() {
                return;
            }
            ui.invoke_cancel_recording();
            let root = state.borrow().session.borrow().root.clone();
            let draft = PathBuf::from(ui.get_backup_directory_choice().as_str());
            let result = (|| {
                let initial = if draft.is_absolute() && settings::backup_folder_available(&draft) {
                    draft
                } else {
                    settings::backup_dialog_directory(&root)?
                };
                if let Some(folder) =
                    platform::choose_path(window_id(&ui)?, &initial, FileDialog::Directory)?
                    && available(&state.borrow())
                    && ui.get_settings_open()
                {
                    ui.set_backup_directory_choice(folder.to_string_lossy().as_ref().into());
                    state.borrow().clock.touch();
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
pub(super) fn bind_wallpaper(
    main: &AppWindow,
    main_state: &Rc<RefCell<State>>,
    session: &Rc<RefCell<Session>>,
    wallpaper_serial: &Rc<Cell<u64>>,
    wallpaper_dialog_open: &Rc<Cell<bool>>,
    saved_wallpaper_preview: &Rc<RefCell<slint::Image>>,
    wallpaper_draft: &Rc<RefCell<Option<WallpaperDraft>>>,
    jobs: &JobDispatcher,
) {
    {
        let weak = main.as_weak();
        let serial = wallpaper_serial.clone();
        let draft = wallpaper_draft.clone();
        let saved_preview = saved_wallpaper_preview.clone();
        main.on_reset_wallpaper_draft(move || {
            if let Some(ui) = weak.upgrade() {
                serial.set(serial.get().wrapping_add(1));
                draft.borrow_mut().take();
                ui.set_wallpaper_importing(false);
                ui.set_wallpaper_preview(saved_preview.borrow().clone());
                ui.set_wallpaper_transparency_choice(ui.get_wallpaper_transparency());
                ui.set_wallpaper_revision(0);
            }
        });
    }
    {
        let weak = main.as_weak();
        let state = main_state.clone();
        let session = session.clone();
        let serial = wallpaper_serial.clone();
        let dialog_open = wallpaper_dialog_open.clone();
        let jobs = jobs.clone();
        main.on_choose_wallpaper(move || {
            let Some(ui) = weak.upgrade() else { return };
            if dialog_open.get()
                || !available(&state.borrow())
                || !ui.get_settings_open()
                || ui.get_wallpaper_loading()
                || ui.get_wallpaper_importing()
            {
                return;
            }
            ui.invoke_cancel_recording();
            dialog_open.set(true);
            let weak = weak.clone();
            let state = state.clone();
            let session = session.clone();
            let serial = serial.clone();
            let dialog_open = dialog_open.clone();
            let jobs = jobs.clone();
            // Defer modal COM file picker to next tick so the button click repaints cleanly first.
            Timer::single_shot(Duration::ZERO, move || {
                let Some(ui) = weak.upgrade() else {
                    dialog_open.set(false);
                    return;
                };
                let result = (|| {
                    if !available(&state.borrow())
                        || !ui.get_settings_open()
                        || ui.get_wallpaper_loading()
                        || ui.get_wallpaper_importing()
                    {
                        return Ok::<_, String>(());
                    }
                    let directory = std::env::var_os("USERPROFILE")
                        .map(|path| PathBuf::from(path).join("Pictures"))
                        .filter(|path| path.is_dir())
                        .unwrap_or_else(|| session.borrow().root.clone());
                    let request = serial.get();
                    if let Some(path) =
                        platform::choose_path(window_id(&ui)?, &directory, FileDialog::Wallpaper)?
                        && serial.get() == request
                        && available(&state.borrow())
                        && ui.get_settings_open()
                    {
                        ui.set_wallpaper_importing(true);
                        state.borrow().clock.touch();
                        let jobs = jobs.clone();
                        std::thread::spawn(move || {
                            jobs.send(JobResult::WallpaperImported(
                                request,
                                wallpaper::import(&path),
                            ));
                        });
                    }
                    Ok(())
                })();
                dialog_open.set(false);
                if let Err(message) = result {
                    ui.set_status(message.into());
                }
            });
        });
    }
    {
        let weak = main.as_weak();
        let state = main_state.clone();
        let draft = wallpaper_draft.clone();
        main.on_remove_wallpaper(move || {
            if let Some(ui) = weak.upgrade()
                && available(&state.borrow())
                && ui.get_settings_open()
                && !ui.get_wallpaper_importing()
                && ui.get_wallpaper_preview().size().width > 0
            {
                draft.borrow_mut().take();
                ui.set_wallpaper_preview(slint::Image::default());
                ui.set_wallpaper_transparency_choice(wallpaper::DEFAULT_TRANSPARENCY as f32);
                ui.set_wallpaper_revision(ui.get_wallpaper_revision().wrapping_add(1));
                state.borrow().clock.touch();
            }
        });
    }
}

#[allow(clippy::too_many_arguments)]
pub(super) fn bind_recording_and_save(
    main: &AppWindow,
    popup: &AppWindow,
    native: &Rc<Native>,
    active_recording: &Rc<RefCell<Option<crate::recording::Recorder>>>,
    recording_generation: &Arc<AtomicU64>,
    session: &Rc<RefCell<Session>>,
    clock: &Arc<LockClock>,
    screen_protection: &Rc<Cell<bool>>,
    stay_unlocked: &Rc<Cell<bool>>,
    auto_update: &Rc<Cell<bool>>,
    update_ctrl: &Rc<RefCell<UpdateController>>,
    jobs: &JobDispatcher,
    wallpaper_draft: &Rc<RefCell<Option<WallpaperDraft>>>,
    saved_wallpaper_preview: &Rc<RefCell<slint::Image>>,
) {
    for ui in [&main, &popup] {
        let weak = ui.as_weak();
        let recorder = native.clone();
        let active_capture = active_recording.clone();
        let capture_epoch = recording_generation.clone();
        ui.on_start_recording(move || {
            if let Some(ui) = weak.upgrade() {
                if ui.get_ui_blocked() || ui.get_discard_open() || !ui.get_settings_visible() {
                    return;
                }
                let owner = match window_id(&ui) {
                    Ok(owner) => owner,
                    Err(message) => {
                        ui.set_status(message.into());
                        return;
                    }
                };
                let generation = capture_epoch.fetch_add(1, Ordering::SeqCst).wrapping_add(1);
                let guard = capture_epoch.clone();
                let weak = ui.as_weak();
                ui.set_shortcut_before_record(ui.get_shortcut_input());
                ui.set_recording_shortcut(true);
                recorder.record_shortcut(true);
                match crate::recording::Recorder::start(owner, move |shortcut| {
                    let guard = guard.clone();
                    let _ = weak.upgrade_in_event_loop(move |ui| {
                        if guard.load(Ordering::SeqCst) == generation && ui.get_recording_shortcut()
                        {
                            match shortcut {
                                Ok(shortcut) => ui.invoke_captured_shortcut(
                                    shortcut.key as i32,
                                    shortcut.modifiers as i32,
                                ),
                                Err(message) => {
                                    ui.invoke_cancel_recording();
                                    ui.set_status(message.into());
                                }
                            }
                        }
                    });
                }) {
                    Ok(capture) => {
                        *active_capture.borrow_mut() = Some(capture);
                        ui.set_status("请按快捷键组合；Esc 取消。已占用的组合也可录入。".into());
                    }
                    Err(message) => {
                        ui.set_recording_shortcut(false);
                        recorder.record_shortcut(false);
                        ui.set_status(message.into());
                    }
                }
            }
        });
        let weak = ui.as_weak();
        let recorder = native.clone();
        let active_capture = active_recording.clone();
        let capture_epoch = recording_generation.clone();
        ui.on_cancel_recording(move || {
            if let Some(ui) = weak.upgrade() {
                if ui.get_recording_shortcut() {
                    ui.set_recording_shortcut(false);
                    capture_epoch.fetch_add(1, Ordering::SeqCst);
                    active_capture.borrow_mut().take();
                    ui.set_shortcut_input(ui.get_shortcut_before_record());
                    recorder.record_shortcut(false);
                    ui.set_status("录制已取消，原快捷键仍有效。".into());
                }
            }
        });
        let weak = ui.as_weak();
        let recorder = native.clone();
        let active_capture = active_recording.clone();
        let capture_epoch = recording_generation.clone();
        ui.on_captured_shortcut(move |key, modifiers| {
            if let Some(ui) = weak.upgrade() {
                if !ui.get_recording_shortcut() {
                    return;
                }
                let shortcut = Shortcut {
                    key: key as u32,
                    modifiers: modifiers as u32,
                };
                if !shortcut.valid() {
                    ui.set_status("请使用 Ctrl 或 Alt 加字母、数字或 F1～F24。".into());
                    return;
                }
                ui.set_shortcut_input(shortcut.to_string().into());
                ui.set_recording_shortcut(false);
                capture_epoch.fetch_add(1, Ordering::SeqCst);
                active_capture.borrow_mut().take();
                recorder.record_shortcut(false);
                ui.set_status("已识别组合键，点击保存设置后生效。".into());
            }
        });
        let weak = ui.as_weak();
        let recorder = native.clone();
        let session = session.clone();
        let clock = clock.clone();
        let main_weak = main.as_weak();
        let popup_weak = popup.as_weak();
        let protection = screen_protection.clone();
        let stay_unlocked_pref = stay_unlocked.clone();
        let auto_update_pref = auto_update.clone();
        let save_update_ctrl = update_ctrl.clone();
        let save_jobs = jobs.clone();
        let wallpaper_draft = wallpaper_draft.clone();
        let saved_preview = saved_wallpaper_preview.clone();
        ui.on_save_settings(move || {
            let Some(ui) = weak.upgrade() else {
                return;
            };
            if session.borrow().vault.is_none()
                || session.borrow().working
                || session.borrow().auth_owner.is_some()
                || ui.get_recording_shortcut()
                || ui.get_wallpaper_importing()
            {
                return;
            }
            let root = session.borrow().root.clone();
            let theme = ui.get_theme_choice();
            let appearance = ui.get_appearance_choice();
            let protect_screen = ui.get_screen_protection_choice();
            let lock_system_events = ui.get_lock_on_system_events_choice();
            let session_fill_choice = ui.get_session_fill_choice();
            let stay_unlocked_choice = ui.get_stay_unlocked_choice();
            let check_updates = ui.get_auto_update_choice();
            let backup_directory = ui.get_backup_directory_choice();
            let new_transparency = (ui.get_wallpaper_transparency_choice().round() as i32)
                .clamp(0, wallpaper::MAX_TRANSPARENCY);
            let wallpaper_changed = ui.get_wallpaper_revision() != 0
                || new_transparency != ui.get_wallpaper_transparency() as i32;
            let wallpaper_preview = ui.get_wallpaper_preview();
            let was_auto_update = auto_update_pref.get();
            let result = (|| {
                let shortcut = ui.get_shortcut_input().as_str().parse::<Shortcut>()?;
                let minutes = *LOCK_MINUTES
                    .get(usize::try_from(ui.get_timeout_index()).map_err(|_| "锁定时间无效。")?)
                    .ok_or("锁定时间无效。")?;
                let source = match ui.get_idle_source_index() {
                    0 => IdleSource::Computer,
                    1 => IdleSource::Vault,
                    _ => return Err("计时方式无效。".into()),
                };
                let settings = LockSettings { minutes, source };
                let snapshot = windows_password_manager::settings::Snapshot::capture(
                    &root,
                    wallpaper_changed,
                )?;
                recorder.prepare_shortcut(shortcut)?;
                let write = (|| {
                    shortcut.save(&root)?;
                    settings.save(&root)?;
                    windows_password_manager::settings::save_theme(&root, theme)?;
                    windows_password_manager::settings::save_appearance(&root, appearance)?;
                    windows_password_manager::settings::save_screen_protection(
                        &root,
                        protect_screen,
                    )?;
                    windows_password_manager::settings::save_lock_on_system_events(
                        &root,
                        lock_system_events,
                    )?;
                    windows_password_manager::settings::save_stay_unlocked(
                        &root,
                        stay_unlocked_choice,
                    )?;
                    settings::save_session_fill(&root, session_fill_choice)?;
                    if stay_unlocked_choice {
                        let s = session.borrow();
                        if let Some(master) = s.master_key.as_ref() {
                            platform::save_session_token(&root, &s.path, master.as_str())?;
                        }
                    }
                    windows_password_manager::settings::save_auto_update(&root, check_updates)?;
                    settings::save_backup_directory(&root, backup_directory.trim())?;
                    if wallpaper_changed {
                        wallpaper::save(
                            &root,
                            wallpaper_draft
                                .borrow()
                                .as_ref()
                                .map(|(png, _, _, _)| png.as_slice()),
                            wallpaper_preview.size().width == 0,
                            new_transparency,
                        )?;
                    }
                    startup::save(&root, ui.get_start_at_logon(), ui.get_start_in_tray())
                })();
                if let Err(message) = write {
                    recorder.abort_shortcut();
                    if !stay_unlocked_pref.get() {
                        platform::clear_session_token(&root);
                    }
                    return Err(match snapshot.restore() {
                        Ok(()) => format!("{message} 原设置已恢复。"),
                        Err(rollback) => format!("{message} {rollback}"),
                    });
                }
                recorder.commit_shortcut();
                clock.update(settings);
                clock.set_lock_on_system_events(lock_system_events);
                stay_unlocked_pref.set(stay_unlocked_choice);
                if !stay_unlocked_choice {
                    platform::clear_session_token(&root);
                }
                let protection_changed = protection.replace(protect_screen) != protect_screen;
                auto_update_pref.set(check_updates);
                for weak in [&main_weak, &popup_weak] {
                    if let Some(window) = weak.upgrade() {
                        let colors_changed = window.get_theme_index() != theme
                            || window.get_appearance_mode() != appearance;
                        window.set_shortcut_label(shortcut.to_string().into());
                        window.set_theme_index(theme);
                        window.set_appearance_mode(appearance);
                        window.set_screen_protection_choice(protect_screen);
                        window.set_lock_on_system_events_choice(lock_system_events);
                        window.set_stay_unlocked_choice(stay_unlocked_choice);
                        window.set_session_fill(session_fill_choice);
                        window.set_auto_update_choice(check_updates);
                        if wallpaper_changed {
                            if wallpaper_preview.size().width == 0 {
                                window.set_wallpaper_image(slint::Image::default());
                                if !window.get_compact() {
                                    *saved_preview.borrow_mut() = slint::Image::default();
                                }
                            } else if let Some((_, full, frosted, preview)) =
                                wallpaper_draft.borrow().as_ref()
                            {
                                if !window.get_compact() {
                                    window.set_wallpaper_image(full.clone());
                                    *saved_preview.borrow_mut() = preview.clone();
                                } else {
                                    window.set_wallpaper_image(frosted.clone());
                                }
                            }
                            window.set_wallpaper_transparency(new_transparency as f32);
                        }
                        window.invoke_apply_appearance();
                        // Hidden panels apply capture protection when shown.
                        if window.window().is_visible() {
                            if protection_changed && let Ok(hwnd) = window_id(&window) {
                                platform::set_screen_protection(hwnd, protect_screen);
                            }
                            if colors_changed || protection_changed || wallpaper_changed {
                                window.set_repaint_frame(!window.get_repaint_frame());
                                window.window().request_redraw();
                            }
                        }
                    }
                }
                if !was_auto_update
                    && check_updates
                    && save_update_ctrl.borrow().available.is_none()
                    && (std::env::var_os("PASSWORD_MANAGER_DATA_DIR").is_none()
                        || std::env::var_os("KEYISLE_UPDATE_URL").is_some())
                {
                    if let Some(main_win) = main_weak.upgrade() {
                        start_update_check(&main_win, &save_update_ctrl, &save_jobs, false);
                    }
                }
                Ok::<_, String>(())
            })();
            ui.invoke_session_changed();
            match result {
                Ok(()) => {
                    ui.invoke_reset_wallpaper_draft();
                    ui.invoke_mark_settings_saved();
                    success(&ui, "设置已保存。".into());
                }
                Err(message) => ui.set_status(message.into()),
            }
        });
    }
}
