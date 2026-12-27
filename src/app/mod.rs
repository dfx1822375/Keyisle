use crate::platform::{self, Event, Native};
use crate::wallpaper;
use slint::winit_030::WinitWindowAccessor;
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
mod qr;
mod maintenance_ui;
mod settings_ui;
mod state;
mod window;

use state::*;

fn bind(
    ui: &AppWindow,
    session: Rc<RefCell<Session>>,
    jobs: JobDispatcher,
    clock: Arc<LockClock>,
    panel: usize,
    lock_signal: Arc<AtomicBool>,
    popup_watch: Option<Rc<Timer>>,
    clipboard_state: Rc<Cell<ClipboardState>>,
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
        target_is_totp_context: false,
        target_title: WindowTitle::new(""),
        csv_request: 0,
        csv_import: None,
        csv_ambiguous: None,
        csv_cancel: Arc::new(AtomicBool::new(false)),
        details_id: None,
        matches: Vec::new(),
        pending: None,
        qr_request: 0,
        qr_candidates: Vec::new(),
        totp_timer: Timer::default(),
        totp_config: None,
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
    ui.on_seconds_left(|period| {
        windows_password_manager::totp::remaining_for_period(period as u32, std::time::SystemTime::now())
            .unwrap_or_default() as i32
    });
    qr::bind(ui, &state, &jobs);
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
                    let mut st = state.borrow_mut();
                    st.minimized_at = Some(Instant::now());
                    clear_totp_runtime(&ui, &mut st);
                    reset_secret_masks(&ui);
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
                clear_totp_runtime(&ui, &mut state.borrow_mut());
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
    accounts::bind_entries(ui, &state, &clock, &clipboard_state, &clipboard_timer);
    fill::bind_verification(ui, &state, &jobs, &clock, &lock_signal);
    settings_ui::bind_settings_panel(ui, &state);
    maintenance_ui::bind_panel_maintenance(ui, &state, &jobs);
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

pub fn run() -> Result<(), String> {
    let gpu_transparent = window::select_backend()?;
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
    window::bind_window_lifecycle(
        &main,
        &popup,
        theme,
        appearance,
        &screen_protection,
        lock_on_system_events,
        &stay_unlocked,
        session_fill,
        &auto_update,
        shortcut,
        gpu_transparent,
        &geometry_cache,
        &geometry_timer,
        &geometry_paused,
        &geometry_epoch,
        &geometry_mode,
        &resetting,
        &root,
    );
    let lock_signal = Arc::new(AtomicBool::new(false));
    let (jobs_tx, results) = mpsc::channel::<JobResult>();
    let jobs = JobDispatcher {
        sender: jobs_tx,
        ui: main.as_weak(),
    };
    let popup_watch_timer = Rc::new(Timer::default());
    let clipboard_state = Rc::new(Cell::new(ClipboardState::Empty));
    let clipboard_timer = Rc::new(Timer::default());

    let (main_state, main_timer) = bind(
        &main,
        session.clone(),
        jobs.clone(),
        clock.clone(),
        0,
        lock_signal.clone(),
        None,
        clipboard_state.clone(),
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
        clipboard_state.clone(),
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
            let clip_state = clipboard_state.clone();
            let clip_timer = clipboard_timer.clone();
            let lock_layout_cache = geometry_cache.clone();
            let lock_layout_paused = geometry_paused.clone();
            let lock_layout_mode = geometry_mode.clone();
            let lock_layout_disabled = resetting.clone();
            let lock_layout_root = root.clone();
            ui.on_lock_vault(move || {
                if let Some(main_win) = main_weak.upgrade() {
                    if window::capture_window_geometry(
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
                schedule_clipboard_clear(
                    Some(main_weak.clone()),
                    &clip_state,
                    &clip_timer,
                    Duration::ZERO,
                );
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
                        clear_totp_runtime(&ui, &mut state);
                        clear_editor(&ui);
                        clear_details(&ui);
                        state.details_id = None;
                        state.target_application.clear();
                        state.target_is_totp_context = false;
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
        maintenance_ui::bind_restore(
            ui,
            &main,
            &popup,
            &session,
            &popup_state,
            &popup_timer,
            &popup_watch_timer,
            &screen_protection,
        );
    }
    maintenance_ui::bind_backup(
        &main,
        &popup,
        &session,
        &main_state,
        &popup_state,
        &popup_timer,
        &popup_watch_timer,
    );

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
    maintenance_ui::bind_reset_profile(
        &main,
        &session,
        &main_state,
        &jobs,
        &resetting,
        &geometry_timer,
    );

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

    window::bind_popup_routing(
        &main,
        &popup,
        &main_state,
        &main_timer,
        &popup_state,
        &popup_timer,
        &popup_watch_timer,
        &lock_signal,
        &screen_protection,
        &resetting,
        mailbox,
    );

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
        window::show_panel(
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
    let _ = window::capture_window_geometry(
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
        if try_clear_clipboard_state(&clipboard_state) {
            break;
        }
        std::thread::sleep(Duration::from_millis(15));
    }
    main_timer.stop();
    popup_timer.stop();
    popup_watch_timer.stop();
    clear_totp_runtime(&main, &mut main_state.borrow_mut());
    clear_totp_runtime(&popup, &mut popup_state.borrow_mut());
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
