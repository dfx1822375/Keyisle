use crate::platform;
use crate::wallpaper;
use slint::{ComponentHandle, Timer, TimerMode};
use std::{
    cell::{Cell, RefCell},
    rc::Rc,
    sync::{
        Arc,
        atomic::{AtomicBool, Ordering},
        mpsc,
    },
    time::{Duration, Instant},
};
use windows_password_manager::{
    FillMode, csv_import, maintenance,
    security::{Grant, LockClock, ProtectedAction},
    session::Session,
    update::{self, CheckOutcome},
};

use super::state::{
    BackupOutcome, JobDispatcher, JobResult, State, UpdateController, WallpaperDraft, cancel_auth,
    clear_csv, guard_draft, master_attempt_result, refresh_backups, reset_secret_masks,
    start_update_check, state_index, success, window_id,
};
use super::{AppWindow, FillAction};

pub(super) fn bind_updates(
    main: &AppWindow,
    popup: &AppWindow,
    session: &Rc<RefCell<Session>>,
    update_ctrl: &Rc<RefCell<UpdateController>>,
    resetting: &Rc<Cell<bool>>,
    auto_update: &Rc<Cell<bool>>,
    jobs: &JobDispatcher,
) -> (Rc<Timer>, Rc<Timer>) {
    // Manual & one-click in-app update handlers + background auto-check timers.
    let auto_check_initial = Rc::new(Timer::default());
    let auto_check_periodic = Rc::new(Timer::default());
    {
        let main_weak = main.as_weak();
        let ctrl = update_ctrl.clone();
        let jobs_ref = jobs.clone();
        main.on_check_update(move || {
            if let Some(main) = main_weak.upgrade() {
                start_update_check(&main, &ctrl, &jobs_ref, true);
            }
        });
    }
    {
        let main_weak = main.as_weak();
        let ctrl = update_ctrl.clone();
        main.on_cancel_update(move || {
            if let Some(main) = main_weak.upgrade().filter(|ui| ui.get_update_downloading()) {
                ctrl.borrow().cancel.store(true, Ordering::SeqCst);
                main.set_update_canceling(true);
                main.set_update_progress_text("正在取消下载…".into());
            }
        });
    }
    {
        let main_weak = main.as_weak();
        let ctrl = update_ctrl.clone();
        let session_ref = session.clone();
        let reset_ref = resetting.clone();
        let jobs_ref = jobs.clone();
        main.on_install_update(move || {
            let Some(main) = main_weak.upgrade() else {
                return;
            };
            if session_ref.borrow().working
                || session_ref.borrow().auth_owner.is_some()
                || reset_ref.get()
            {
                main.set_update_error("请先完成当前验证或维护操作，再执行覆盖升级。".into());
                return;
            }
            if main.get_csv_open() || guard_draft(&main, 4) {
                main.set_about_open(false);
                return;
            }
            let mut c = ctrl.borrow_mut();
            if c.busy {
                return;
            }
            let Some(manifest) = c.available.clone() else {
                return;
            };
            c.serial = c.serial.wrapping_add(1);
            let serial = c.serial;
            let cancel = Arc::new(AtomicBool::new(false));
            c.cancel = cancel.clone();
            c.busy = true;
            drop(c);

            main.set_update_error("".into());
            main.set_update_status("".into());
            main.set_update_downloading(true);
            main.set_update_progress(0.0);
            main.set_update_progress_text("正在连接下载源…".into());

            let root_dir = session_ref.borrow().root.clone();
            let jobs_bg = jobs_ref.clone();
            std::thread::spawn(move || {
                let mut last_tick: Option<Instant> = None;
                let progress_jobs = jobs_bg.clone();
                let result = update::prepare_update_install(
                    &root_dir,
                    &manifest,
                    &cancel,
                    |received, total| {
                        let should_emit = received == 0
                            || received == total
                            || last_tick.is_none_or(|t| t.elapsed() >= Duration::from_millis(80));
                        if should_emit {
                            last_tick = Some(Instant::now());
                            progress_jobs.send(JobResult::UpdateProgress {
                                serial,
                                received,
                                total,
                            });
                        }
                    },
                );
                jobs_bg.send(JobResult::UpdatePrepared { serial, result });
            });
        });
    }
    if std::env::var_os("PASSWORD_MANAGER_DATA_DIR").is_none()
        || std::env::var_os("KEYISLE_UPDATE_URL").is_some()
    {
        for (timer_handle, interval, repeated) in [
            (&auto_check_initial, Duration::from_secs(4), false),
            (&auto_check_periodic, Duration::from_secs(6 * 3600), true),
        ] {
            let main_weak = main.as_weak();
            let popup_weak = popup.as_weak();
            let auto_pref = auto_update.clone();
            let reset_flag = resetting.clone();
            let ctrl = update_ctrl.clone();
            let jobs_ref = jobs.clone();
            timer_handle.start(
                if repeated {
                    TimerMode::Repeated
                } else {
                    TimerMode::SingleShot
                },
                interval,
                move || {
                    if !auto_pref.get() || reset_flag.get() {
                        return;
                    }
                    let (Some(main), Some(popup)) = (main_weak.upgrade(), popup_weak.upgrade())
                    else {
                        return;
                    };
                    if popup.window().is_visible()
                        || main.get_verification_active()
                        || popup.get_verification_active()
                        || main.get_busy()
                        || popup.get_busy()
                        || main.get_working()
                    {
                        return;
                    }
                    start_update_check(&main, &ctrl, &jobs_ref, false);
                },
            );
        }
    }

    (auto_check_initial, auto_check_periodic)
}

#[allow(clippy::too_many_arguments)]
pub(super) fn bind_job_processor(
    main: &AppWindow,
    popup: &AppWindow,
    session: &Rc<RefCell<Session>>,
    main_state: &Rc<RefCell<State>>,
    popup_state: &Rc<RefCell<State>>,
    clock: &Arc<LockClock>,
    lock_signal: &Arc<AtomicBool>,
    resetting: &Rc<Cell<bool>>,
    restart_after_reset: &Rc<Cell<bool>>,
    stay_unlocked: &Rc<Cell<bool>>,
    update_ctrl: &Rc<RefCell<UpdateController>>,
    wallpaper_serial: &Rc<Cell<u64>>,
    saved_wallpaper_preview: &Rc<RefCell<slint::Image>>,
    wallpaper_draft: &Rc<RefCell<Option<WallpaperDraft>>>,
    results: mpsc::Receiver<JobResult>,
) {
    let wallpaper_serial = wallpaper_serial.clone();
    let saved_wallpaper_preview = saved_wallpaper_preview.clone();
    let wallpaper_draft = wallpaper_draft.clone();
    {
        let session = session.clone();
        let main_weak = main.as_weak();
        let popup_weak = popup.as_weak();
        let signal = lock_signal.clone();
        let main_state = main_state.clone();
        let popup_state = popup_state.clone();
        let clock = clock.clone();
        let reset_state = resetting.clone();
        let reset_restart = restart_after_reset.clone();
        let job_stay_unlocked = stay_unlocked.clone();
        let job_update_ctrl = update_ctrl.clone();
        main.on_process_jobs(move || {
            let (Some(main), Some(popup)) = (main_weak.upgrade(), popup_weak.upgrade()) else {
                return;
            };
            if signal.swap(false, Ordering::SeqCst) {
                main.invoke_lock_vault();
            }
            while let Ok(job) = results.try_recv() {
                match job {
                    JobResult::QrScanned(request, generation, id, mode, result) => {
                        super::qr::finish(&main, &main_state, request, generation, id, mode, result);
                    }
                    JobResult::CsvParsed(request, generation, result) => {
                        let mut state = main_state.borrow_mut();
                        if state.csv_request != request
                            || !main.get_csv_open()
                            || state.session.borrow().generation != generation
                        {
                            continue;
                        }
                        main.set_csv_loading(false);
                        match result {
                            Ok(csv_import::ParsedCsv::Ambiguous { standard, legacy }) => {
                                state.csv_ambiguous = Some((standard, legacy));
                                main.set_csv_ambiguous(true);
                            }
                            Ok(csv_import::ParsedCsv::Ready(import)) => {
                                let preview = state
                                    .session
                                    .borrow()
                                    .vault
                                    .as_ref()
                                    .ok_or("密码库已锁定。".to_string())
                                    .and_then(|vault| vault.preview_import(import));
                                match preview {
                                    Ok(import) => {
                                        main.set_csv_count(import.records.len() as i32);
                                        main.set_csv_duplicates(import.duplicates as i32);
                                        main.set_csv_skipped(import.skipped as i32);
                                        main.set_csv_invalid_totp(import.invalid_totp as i32);
                                        state.csv_import = Some(import);
                                    }
                                    Err(message) => main.set_csv_message(message.into()),
                                }
                            }
                            Err(message) => main.set_csv_message(message.into()),
                        }
                    }
                    JobResult::CsvImported {
                        generation,
                        vault,
                        result,
                    } => {
                        let accepted = {
                            let mut session = session.borrow_mut();
                            session.working = false;
                            if session.generation == generation && session.vault_busy {
                                session.vault_busy = false;
                                session.vault = Some(vault);
                                true
                            } else {
                                session.vault_busy = false;
                                drop(vault);
                                false
                            }
                        };
                        if !accepted {
                            clear_csv(&main, &mut main_state.borrow_mut());
                            main.invoke_session_changed();
                            continue;
                        }
                        clear_csv(&main, &mut main_state.borrow_mut());
                        match result {
                            Ok((count, invalid_totp, cache)) => {
                                if count > 0 {
                                    {
                                        let mut s = session.borrow_mut();
                                        s.invalidate_cache();
                                        if let Some(cache) = cache {
                                            s.cache = Some(cache);
                                        }
                                    }
                                    main.set_query("".into());
                                    main.set_category("".into());
                                    main.set_tag("".into());
                                    main.invoke_session_changed();
                                    let message = if invalid_totp > 0 {
                                        format!(
                                            "已导入 {count} 个账号（其中 {invalid_totp} 个账号的两步验证配置无效已跳过），并完成导入前加密备份。"
                                        )
                                    } else {
                                        format!("已导入 {count} 个账号，并完成导入前加密备份。")
                                    };
                                    success(&main, message);
                                } else {
                                    main.invoke_session_changed();
                                    main.set_status("没有需要导入的新账号。".into());
                                }
                            }
                            Err(message) => {
                                main.invoke_session_changed();
                                main.set_status(message.into());
                            }
                        }
                        main.invoke_focus_search();
                    }
                    JobResult::WallpaperLoaded(generation, result) => {
                        let current = session.borrow();
                        if current.generation != generation || current.vault.is_none() {
                            continue;
                        }
                        drop(current);
                        main.set_wallpaper_loading(false);
                        match result {
                            Ok(Some((pixels, transparency))) => {
                                main.set_wallpaper_image(wallpaper::slint_image(pixels.original));
                                popup.set_wallpaper_image(wallpaper::slint_image(pixels.frosted));
                                *saved_wallpaper_preview.borrow_mut() =
                                    wallpaper::slint_image(pixels.preview);
                                for window in [&main, &popup] {
                                    window.set_wallpaper_transparency(transparency as f32);
                                }
                                main.invoke_reset_wallpaper_draft();
                            }
                            Ok(None) => {}
                            Err(message) => main.set_status(message.into()),
                        }
                    }
                    JobResult::WallpaperImported(request, result) => {
                        if wallpaper_serial.get() != request || session.borrow().vault.is_none() {
                            continue;
                        }
                        main.set_wallpaper_importing(false);
                        if !main.get_settings_open() {
                            continue;
                        }
                        match result {
                            Ok(asset) => {
                                let preview = wallpaper::slint_image(asset.pixels.preview);
                                main.set_wallpaper_preview(preview.clone());
                                *wallpaper_draft.borrow_mut() = Some((
                                    asset.png,
                                    wallpaper::slint_image(asset.pixels.original),
                                    wallpaper::slint_image(asset.pixels.frosted),
                                    preview,
                                ));
                                main.set_wallpaper_revision(
                                    main.get_wallpaper_revision().wrapping_add(1),
                                );
                                main.set_status("".into());
                            }
                            Err(message) => main.set_status(message.into()),
                        }
                    }
                    JobResult::Reset(result) => {
                        session.borrow_mut().working = false;
                        let result = master_attempt_result(&mut session.borrow_mut(), result);
                        match result {
                            Ok(()) => {
                                reset_restart.set(true);
                                let _ = slint::quit_event_loop();
                            }
                            Err(message) => {
                                let pending = maintenance::reset_pending(&session.borrow().root);
                                reset_state.set(pending);
                                main.invoke_session_changed();
                                main.set_reset_incomplete(pending);
                                main.set_reset_open(true);
                                main.set_reset_master("".into());
                                reset_secret_masks(&main);
                                main.set_status(message.into());
                                main.invoke_focus_search();
                            }
                        }
                    }
                    JobResult::Backup {
                        generation,
                        current_vault_master,
                        result,
                    } => {
                        session.borrow_mut().working = false;
                        let current = session.borrow().generation == generation
                            && session.borrow().vault.is_some()
                            && !signal.load(Ordering::SeqCst)
                            && !main_state.borrow().auth_cancel.load(Ordering::SeqCst);
                        if !current {
                            if let Ok(BackupOutcome::Restored(vault, path, _)) = result {
                                drop(vault);
                                let _ = std::fs::remove_file(path);
                            }
                            main.invoke_session_changed();
                            continue;
                        }
                        let result = if current_vault_master {
                            master_attempt_result(&mut session.borrow_mut(), result)
                        } else {
                            result
                        };
                        match result {
                            Ok(BackupOutcome::Restored(vault, path, master)) => {
                                main.invoke_lock_vault();
                                let previous = session.borrow().path.clone();
                                session.borrow_mut().path = path;
                                let result = session.borrow_mut().accept(vault);
                                if result.is_err() {
                                    session.borrow_mut().path = previous;
                                } else {
                                    if job_stay_unlocked.get() {
                                        let s = session.borrow();
                                        let _ = platform::save_session_token(
                                            &s.root,
                                            &s.path,
                                            master.as_str(),
                                        );
                                    }
                                    session.borrow_mut().master_key = Some(master);
                                }
                                main.invoke_session_changed();
                                match result {
                                    Ok(()) => success(
                                        &main,
                                        "已验证并恢复到独立副本，原密码库与备份均保留。".into(),
                                    ),
                                    Err(e) => main.set_status(e.into()),
                                }
                                clock.touch();
                            }
                            outcome => {
                                main.invoke_session_changed();
                                let refreshed = if main.get_backups_open() {
                                    refresh_backups(&main, &mut main_state.borrow_mut())
                                } else {
                                    Ok(())
                                };
                                match outcome {
                                    Ok(BackupOutcome::Deleted(count)) => match refreshed {
                                        Ok(()) => {
                                            success(&main, format!("已删除 {count} 份备份。"))
                                        }
                                        Err(e) => main.set_status(
                                            format!("已删除 {count} 份备份。{e}").into(),
                                        ),
                                    },
                                    Err(e) => main.set_status(e.into()),
                                    Ok(BackupOutcome::Restored(..)) => unreachable!(),
                                }
                                if main.get_backups_open() {
                                    main.invoke_focus_search();
                                }
                            }
                        }
                    }
                    JobResult::Maintenance(result) => {
                        session.borrow_mut().working = false;
                        let result = master_attempt_result(&mut session.borrow_mut(), result);
                        main.invoke_session_changed();
                        match result {
                            Ok(message) => success(&main, message),
                            Err(message) => main.set_status(message.into()),
                        }
                        main.invoke_focus_search();
                    }
                    JobResult::Unlock(generation, result) => {
                        let mut session = session.borrow_mut();
                        session.working = false;
                        let outcome = if generation != session.generation {
                            None
                        } else {
                            let result = master_attempt_result(&mut session, result);
                            Some(result.and_then(|(vault, master)| {
                                session.accept(vault)?;
                                if job_stay_unlocked.get() {
                                    let _ = platform::save_session_token(
                                        &session.root,
                                        &session.path,
                                        master.as_str(),
                                    );
                                }
                                session.master_key = Some(master);
                                Ok(())
                            }))
                        };
                        drop(session);
                        main.invoke_session_changed();
                        match outcome {
                            Some(Ok(())) => {
                                clock.touch();
                                success(&main, "已解锁。".into());
                                if popup.window().is_visible() {
                                    success(&popup, "已解锁。".into());
                                } else {
                                    popup.set_status("".into());
                                }
                            }
                            Some(Err(message)) => {
                                main.set_status(message.clone().into());
                                popup.set_status(message.into());
                            }
                            None => {}
                        }
                    }
                    JobResult::Verify {
                        panel,
                        serial,
                        generation,
                        master_password,
                        result,
                    } => {
                        let (ui, state) = if panel == 0 {
                            (&main, &main_state)
                        } else {
                            (&popup, &popup_state)
                        };
                        session.borrow_mut().working = false;
                        let mut state = state.borrow_mut();
                        let current = session.borrow().generation == generation
                            && session.borrow().auth_owner == Some(panel)
                            && serial == state.request_serial
                            && ui.get_verification_active()
                            && !state.auth_cancel.load(Ordering::SeqCst);
                        if !current {
                            if session.borrow().generation == generation
                                && session.borrow().auth_owner == Some(panel)
                                && serial == state.request_serial
                                && state.requested.is_some()
                                && state.auth_cancel.load(Ordering::SeqCst)
                            {
                                cancel_auth(ui, &mut state);
                                ui.set_status("系统验证已取消或过期，请重新选择账号。".into());
                            }
                            drop(state);
                            main.invoke_session_changed();
                            continue;
                        }
                        let Some((action, _, started)) = state.requested else {
                            continue;
                        };
                        let result = if master_password {
                            master_attempt_result(&mut session.borrow_mut(), result)
                        } else {
                            result
                        };
                        let result = result.and_then(|_| {
                            if started.elapsed() >= Duration::from_secs(60) {
                                return Err("验证请求已过期，请取消后重试。".into());
                            }
                            let mut fg_ok = window_id(ui).is_ok_and(platform::is_foreground);
                            if !fg_ok && !signal.load(Ordering::SeqCst) {
                                for _ in 0..4 {
                                    std::thread::sleep(Duration::from_millis(20));
                                    if window_id(ui).is_ok_and(platform::is_foreground) {
                                        fg_ok = true;
                                        break;
                                    }
                                }
                            }
                            if signal.load(Ordering::SeqCst) || !fg_ok {
                                return Err(
                                    "验证后窗口已切换，本次操作未获授权。请回到Keyisle重试。"
                                        .into(),
                                );
                            }
                            if let ProtectedAction::Fill(_, _) = action {
                                state.target.ok_or("填充目标已失效。")?.validate()?;
                            }
                            Ok(())
                        });
                        match result {
                            Err(message) => {
                                drop(state);
                                main.invoke_session_changed();
                                ui.set_status(message.into());
                                ui.invoke_focus_search();
                            }
                            Ok(()) => {
                                state.grant = Some(Grant::new(action, generation));
                                state.requested = None;
                                session.borrow_mut().auth_owner = None;
                                ui.set_verification_active(false);
                                ui.set_verify_master("".into());
                                reset_secret_masks(ui);
                                ui.set_status("".into());
                                drop(state);
                                clock.touch();
                                main.invoke_session_changed();
                                let owner_state = if panel == 0 {
                                    &main_state
                                } else {
                                    &popup_state
                                };
                                if let Some(id) = action.record() {
                                    let Some(index) = state_index(owner_state, id) else {
                                        owner_state.borrow_mut().grant = None;
                                        ui.set_status("账号列表已变化，请重新选择。".into());
                                        continue;
                                    };
                                    ui.set_selected(index as i32);
                                }
                                match action {
                                    ProtectedAction::View(_) => ui.invoke_view_entry(),
                                    ProtectedAction::Edit(_) => ui.invoke_edit_entry(),
                                    ProtectedAction::Delete(request) => {
                                        let unchanged = {
                                            let state = owner_state.borrow();
                                            state.delete_request == request
                                                && !state.deleting_ids.is_empty()
                                        };
                                        if unchanged {
                                            ui.set_delete_confirm(true);
                                            ui.invoke_delete_entry();
                                        }
                                    }
                                    ProtectedAction::Fill(_, mode) => ui.invoke_fill(match mode {
                                        FillMode::Password => FillAction::Password,
                                        FillMode::Username => FillAction::Username,
                                        FillMode::Both => FillAction::Both,
                                        FillMode::Totp => FillAction::Totp,
                                    }),
                                }
                                owner_state.borrow_mut().grant = None;
                            }
                        }
                    }
                    JobResult::UpdateCheck {
                        serial,
                        manual,
                        result,
                    } => {
                        let mut ctrl = job_update_ctrl.borrow_mut();
                        if serial != ctrl.serial {
                            continue;
                        }
                        ctrl.busy = false;
                        main.set_update_checking(false);
                        let settings_visible =
                            main.get_settings_visible() && main.window().is_visible();
                        let report = manual
                            || settings_visible
                            || (main.get_about_open() && main.window().is_visible());
                        match result {
                            Ok(CheckOutcome::Available(manifest)) => {
                                let ver = manifest.version.clone();
                                main.set_update_available(true);
                                main.set_update_version(ver.clone().into());
                                main.set_update_notes(manifest.notes.clone().into());
                                main.set_update_error("".into());
                                main.set_update_status("".into());
                                ctrl.available = Some(manifest);
                                if manual && settings_visible {
                                    success(
                                        &main,
                                        format!(
                                            "发现新版本 v{ver}，点击“前往更新”即可直接覆盖安装。"
                                        ),
                                    );
                                }
                            }
                            Ok(CheckOutcome::UpToDate) => {
                                ctrl.available = None;
                                main.set_update_available(false);
                                if report {
                                    let message = format!(
                                        "当前已是最新版本（v{}）。",
                                        env!("CARGO_PKG_VERSION")
                                    );
                                    main.set_update_error("".into());
                                    main.set_update_status(message.clone().into());
                                    if settings_visible {
                                        success(&main, message);
                                    }
                                }
                            }
                            Err(message) => {
                                if report {
                                    main.set_update_error(message.clone().into());
                                    if settings_visible {
                                        main.set_status(message.into());
                                    }
                                }
                            }
                        }
                    }
                    JobResult::UpdateProgress {
                        serial,
                        received,
                        total,
                    } => {
                        let ctrl = job_update_ctrl.borrow();
                        if serial == ctrl.serial
                            && main.get_update_downloading()
                            && !main.get_update_canceling()
                        {
                            let pct = if total > 0 {
                                (received as f32 * 100.0 / total as f32).clamp(0.0, 100.0)
                            } else {
                                0.0
                            };
                            main.set_update_progress(pct);
                            main.set_update_progress_text(
                                format!(
                                    "{:.2} / {:.2} MiB（{:.0}%）",
                                    received as f64 / 1_048_576.0,
                                    total as f64 / 1_048_576.0,
                                    pct
                                )
                                .into(),
                            );
                        }
                    }
                    JobResult::UpdatePrepared { serial, result } => {
                        let mut ctrl = job_update_ctrl.borrow_mut();
                        if serial != ctrl.serial {
                            continue;
                        }
                        ctrl.busy = false;
                        let was_canceled = ctrl.cancel.load(Ordering::SeqCst);
                        drop(ctrl);
                        main.set_update_downloading(false);
                        main.set_update_canceling(false);
                        if was_canceled {
                            main.set_update_status("已取消下载。".into());
                            continue;
                        }
                        match result {
                            Err(message) => {
                                main.set_update_error(message.into());
                            }
                            Ok(prepared) => {
                                if session.borrow().working
                                    || session.borrow().auth_owner.is_some()
                                    || reset_state.get()
                                {
                                    main.set_update_error(
                                        "请先完成当前的密码库验证或维护操作，再点击覆盖安装。"
                                            .into(),
                                    );
                                    continue;
                                }
                                if main.get_csv_open() || guard_draft(&main, 4) {
                                    main.set_about_open(false);
                                    continue;
                                }
                                main.set_update_installing(true);
                                job_update_ctrl.borrow_mut().pending_launch = Some(prepared);
                                let _ = slint::quit_event_loop();
                            }
                        }
                    }
                }
            }
        });
    }
}
