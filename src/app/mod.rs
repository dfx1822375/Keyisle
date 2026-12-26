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
    FillMode, InputUnit, csv_import, fill_plan, maintenance,
    search::WindowTitle,
    security::{
        self, IdleSource, LOCK_MINUTES, LockClock, LockSettings, ProtectedAction,
        generate_password,
    },
    session::Session,
    settings,
    shortcut::Shortcut,
    startup,
    update,
    vault::{Credential, Vault},
};
use zeroize::Zeroizing;
slint::include_modules!();


mod jobs;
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
    {
        let weak = ui.as_weak();
        let state = state.clone();
        let jobs = jobs.clone();
        ui.on_choose_csv(move || {
            let Some(ui) = weak.upgrade() else { return };
            if ui.get_compact() || ui.get_csv_open() || !available(&state.borrow()) {
                return;
            }
            let (generation, data_dir) = {
                let current = state.borrow();
                let session = current.session.borrow();
                (session.generation, session.root.clone())
            };
            let home = std::env::var_os("USERPROFILE").map(PathBuf::from);
            let directory = home.as_deref().unwrap_or(&data_dir);
            match window_id(&ui)
                .and_then(|hwnd| platform::choose_path(hwnd, directory, FileDialog::Csv))
            {
                Ok(Some(path))
                    if available(&state.borrow())
                        && state.borrow().session.borrow().generation == generation =>
                {
                    let mut current = state.borrow_mut();
                    let request = current.csv_request.wrapping_add(1);
                    current.csv_request = request;
                    current.clock.touch();
                    ui.set_csv_count(0);
                    ui.set_csv_duplicates(0);
                    ui.set_csv_skipped(0);
                    ui.set_csv_message("".into());
                    ui.set_csv_ambiguous(false);
                    ui.set_csv_importing(false);
                    ui.set_csv_loading(true);
                    ui.set_csv_open(true);
                    let jobs = jobs.clone();
                    std::thread::spawn(move || {
                        jobs.send(JobResult::CsvParsed(
                            request,
                            generation,
                            csv_import::read(&path),
                        ))
                    });
                }
                Err(message) => ui.set_status(message.into()),
                _ => ui.invoke_focus_search(),
            }
        });
    }
    {
        let weak = ui.as_weak();
        let state = state.clone();
        ui.on_cancel_csv(move || {
            if let Some(ui) = weak.upgrade() {
                if ui.get_csv_importing() {
                    return;
                }
                clear_csv(&ui, &mut state.borrow_mut());
                ui.invoke_focus_search();
            }
        });
    }
    {
        let weak = ui.as_weak();
        let state = state.clone();
        ui.on_choose_csv_format(move |mode| {
            let Some(ui) = weak.upgrade() else { return };
            if !ui.get_csv_open() || ui.get_csv_loading() || ui.get_csv_importing() {
                return;
            }
            let mut current = state.borrow_mut();
            let Some((standard, legacy)) = current.csv_ambiguous.take() else {
                return;
            };
            let chosen = if mode == 1 { legacy } else { standard };
            let preview = current
                .session
                .borrow()
                .vault
                .as_ref()
                .ok_or("密码库已锁定。".to_string())
                .and_then(|vault| vault.preview_import(chosen));
            ui.set_csv_ambiguous(false);
            current.clock.touch();
            match preview {
                Ok(import) => {
                    ui.set_csv_count(import.records.len() as i32);
                    ui.set_csv_duplicates(import.duplicates as i32);
                    ui.set_csv_skipped(import.skipped as i32);
                    current.csv_import = Some(import);
                }
                Err(message) => ui.set_csv_message(message.into()),
            }
            ui.invoke_focus_search();
        });
    }
    {
        let weak = ui.as_weak();
        let state = state.clone();
        let jobs = jobs.clone();
        ui.on_confirm_csv(move || {
            let Some(ui) = weak.upgrade() else { return };
            if !ui.get_csv_open()
                || ui.get_csv_loading()
                || ui.get_csv_ambiguous()
                || ui.get_csv_importing()
                || !available(&state.borrow())
            {
                return;
            }
            let (generation, root, mut vault, import, cancel) = {
                let mut state = state.borrow_mut();
                let Some(import) = state.csv_import.take() else {
                    return;
                };
                let mut session = state.session.borrow_mut();
                let Some(vault) = session.vault.take() else {
                    return;
                };
                session.vault_busy = true;
                session.working = true;
                let generation = session.generation;
                let root = session.root.clone();
                drop(session);
                let cancel = Arc::new(AtomicBool::new(false));
                state.csv_cancel = cancel.clone();
                state.clock.touch();
                (generation, root, vault, import, cancel)
            };
            ui.set_csv_importing(true);
            ui.set_working(true);
            ui.set_blocked(true);
            let jobs = jobs.clone();
            std::thread::spawn(move || {
                let result = Session::import_with_vault(&root, &mut vault, import, &cancel);
                jobs.send(JobResult::CsvImported {
                    generation,
                    vault,
                    result,
                });
            });
        });
    }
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
    {
        let weak = ui.as_weak();
        let state = state.clone();
        let clock = clock.clone();
        ui.on_new_entry(move || {
            let Some(ui) = weak.upgrade() else {
                return;
            };
            if !available(&state.borrow()) {
                return;
            }
            if guard_draft(&ui, 1) {
                return;
            }
            clear_editor(&ui);
            ui.set_edit_is_new(true);
            state.borrow_mut().editing_id = 0;
            state.borrow_mut().editor_verified = None;
            clock.touch();
            ui.set_status("".into());
            ui.set_editing(true);
            ui.invoke_focus_search();
        });
    }
    {
        let weak = ui.as_weak();
        let state = state.clone();
        ui.on_generate_password(move || {
            let Some(ui) = weak.upgrade() else {
                return;
            };
            if !ui.get_editing() || ui.get_ui_blocked() {
                return;
            }
            state.borrow().clock.touch();
            let length = match ui.get_generator_length_choice() {
                0 => 12,
                1 => 16,
                _ => 20,
            };
            match generate_password(length, ui.get_generator_symbols()) {
                Ok(generated) => {
                    ui.set_edit_password(generated.as_str().into());
                    ui.set_edit_dirty(true);
                    success(&ui, format!("已生成 {length} 位随机密码，保存账号后生效。"));
                }
                Err(message) => ui.set_status(message.into()),
            }
        });
    }
    {
        let weak = ui.as_weak();
        let state = state.clone();
        ui.on_view_entry(move || {
            let Some(ui) = weak.upgrade() else {
                return;
            };
            if ui.get_compact() || ui.get_editing() || ui.get_delete_confirm() {
                return;
            }
            let mut state = state.borrow_mut();
            let Some(id) = selected_id(&ui, &state) else {
                return;
            };
            if !authorize(&ui, &mut state, ProtectedAction::View(id)) {
                drop(state);
                ui.invoke_session_changed();
                ui.invoke_focus_search();
                return;
            }
            let record = state
                .session
                .borrow()
                .vault
                .as_ref()
                .ok_or("密码库已锁定。".to_string())
                .and_then(|v| v.details(id));
            match record {
                Ok((record, has_password)) => {
                    clear_details(&ui);
                    state.details_id = Some(id);
                    state.clock.touch();
                    ui.set_details_title(record.title.into());
                    ui.set_details_sensitive(record.sensitive);
                    ui.set_details_user(record.username.into());
                    ui.set_details_has_password(has_password);
                    ui.set_details_category(record.category.into());
                    ui.set_details_tags(record.tags.into());
                    ui.set_details_url(record.url.into());
                    ui.set_details_notes(record.notes.into());
                    reset_secret_masks(&ui);
                    ui.set_status("".into());
                    ui.set_details_open(true);
                    ui.invoke_focus_search();
                }
                Err(message) => ui.set_status(message.into()),
            }
        });
    }
    {
        let weak = ui.as_weak();
        let clock = clock.clone();
        ui.on_append_edit_tag(move |tag| {
            let Some(ui) = weak.upgrade() else { return };
            if !ui.get_editing() || ui.get_ui_blocked() {
                return;
            }
            let raw = ui.get_edit_tags();
            let value = raw.trim();
            if value
                .split([',', '，', ';', '；'])
                .map(str::trim)
                .any(|part| part == tag.as_str())
            {
                return;
            }
            ui.set_edit_tags(if value.is_empty() {
                tag
            } else {
                format!("{value}, {tag}").into()
            });
            ui.set_edit_dirty(true);
            clock.touch();
        });
    }
    {
        let weak = ui.as_weak();
        let state = state.clone();
        ui.on_reveal_details_password(move |reveal| {
            let Some(ui) = weak.upgrade() else { return };
            if !reveal {
                ui.set_details_password("".into());
                return;
            }
            let state = state.borrow();
            if !ui.get_details_open() || !available(&state) {
                return;
            }
            if let Some(id) = state.details_id {
                state.clock.touch();
                match state.session.borrow().vault.as_ref().unwrap().password(id) {
                    Ok(password) => ui.set_details_password(password.as_str().into()),
                    Err(error) => ui.set_status(error.into()),
                }
            }
        });
    }
    for copy_secret in [false, true] {
        let weak = ui.as_weak();
        let state = state.clone();
        let seq_cell = clipboard_seq.clone();
        let timer_ref = clipboard_timer.clone();
        let handler = move || {
            let Some(ui) = weak.upgrade() else {
                return;
            };
            if !ui.get_details_open()
                || !available(&state.borrow())
                || state.borrow().details_id.is_none()
            {
                return;
            }
            let state = state.borrow();
            state.clock.touch();
            let value = if copy_secret {
                state
                    .session
                    .borrow()
                    .vault
                    .as_ref()
                    .unwrap()
                    .password(state.details_id.unwrap())
            } else {
                Ok(Zeroizing::new(ui.get_details_user().to_string()))
            };
            let result = value.and_then(|value| {
                window_id(&ui).and_then(|owner| platform::copy_protected_text(owner, &value))
            });
            match result {
                Ok(seq) => {
                    seq_cell.set(seq);
                    schedule_clipboard_clear(&seq_cell, &timer_ref, Duration::from_secs(15));
                    let label = if copy_secret { "密码" } else { "用户名" };
                    success(
                        &ui,
                        format!("已临时复制{label}（已排除剪贴板历史，15 秒后或锁库自动清除）。"),
                    );
                }
                Err(message) => ui.set_status(message.into()),
            }
        };
        if copy_secret {
            ui.on_copy_details_password(handler);
        } else {
            ui.on_copy_details_user(handler);
        }
    }
    {
        let weak = ui.as_weak();
        let state = state.clone();
        ui.on_close_details(move || {
            if let Some(ui) = weak.upgrade() {
                clear_details(&ui);
                state.borrow_mut().details_id = None;
                ui.set_status("".into());
                ui.invoke_focus_search();
            }
        });
    }
    {
        let weak = ui.as_weak();
        let state = state.clone();
        ui.on_open_entry_url(move || {
            if let Some(ui) = weak.upgrade() {
                if ui.get_details_open()
                    && available(&state.borrow())
                    && state.borrow().details_id.is_some()
                {
                    state.borrow().clock.touch();
                    if let Err(message) = platform::open_web_url(ui.get_details_url().as_str()) {
                        ui.set_status(message.into());
                    }
                }
            }
        });
    }
    {
        let weak = ui.as_weak();
        let state = state.clone();
        ui.on_edit_entry(move || {
            let Some(ui) = weak.upgrade() else {
                return;
            };
            let mut state = state.borrow_mut();
            let Some(id) = selected_id(&ui, &state) else {
                return;
            };
            if !authorize(&ui, &mut state, ProtectedAction::Edit(id)) {
                drop(state);
                ui.invoke_session_changed();
                ui.invoke_focus_search();
                return;
            }
            clear_details(&ui);
            state.details_id = None;
            state.clock.touch();
            let generation = state.session.borrow().generation;
            state.editor_verified = Some((id, generation));
            let record = state
                .session
                .borrow()
                .vault
                .as_ref()
                .ok_or("密码库已锁定。".to_string())
                .and_then(|v| v.get(id));
            match record {
                Ok(record) => {
                    clear_editor(&ui);
                    state.editing_id = record.id;
                    ui.set_edit_sensitive(record.sensitive);
                    ui.set_edit_title(record.title.into());
                    ui.set_edit_user(record.username.into());
                    ui.set_edit_password(record.password.as_str().into());
                    ui.set_edit_category(record.category.into());
                    ui.set_edit_tags(record.tags.into());
                    ui.set_edit_url(record.url.into());
                    ui.set_edit_notes(record.notes.into());
                    reset_secret_masks(&ui);
                    ui.set_status("".into());
                    ui.set_edit_is_new(false);
                    ui.set_edit_dirty(false);
                    ui.set_editing(true);
                    ui.invoke_focus_search();
                }
                Err(message) => ui.set_status(message.into()),
            }
        });
    }
    {
        let weak = ui.as_weak();
        let state = state.clone();
        ui.on_cancel_edit(move || {
            if let Some(ui) = weak.upgrade() {
                if guard_draft(&ui, 1) {
                    return;
                }
                clear_editor(&ui);
                state.borrow_mut().editor_verified = None;
                ui.set_status("".into());
                ui.invoke_focus_search();
            }
        });
    }
    {
        let weak = ui.as_weak();
        let state = state.clone();
        ui.on_save_entry(move || {
            let Some(ui) = weak.upgrade() else {
                return;
            };
            if !ui.get_editing() || ui.get_discard_open() || !available(&state.borrow()) {
                return;
            }
            state.borrow().clock.touch();
            let record = Credential {
                id: state.borrow().editing_id,
                title: ui.get_edit_title().trim().to_owned(),
                username: ui.get_edit_user().to_string(),
                password: Zeroizing::new(ui.get_edit_password().to_string()),
                category: ui.get_edit_category().trim().to_owned(),
                tags: ui.get_edit_tags().to_string(),
                url: ui.get_edit_url().trim().to_owned(),
                notes: ui.get_edit_notes().to_string(),
                sensitive: ui.get_edit_sensitive(),
            };
            let result = (|| {
                let state = state.borrow();
                let mut session = state.session.borrow_mut();
                if record.id != 0 {
                    if session
                        .vault
                        .as_ref()
                        .ok_or("密码库已锁定。")?
                        .is_sensitive(record.id)?
                        && state.editor_verified != Some((record.id, session.generation))
                    {
                        return Err("请重新验证后再编辑敏感账号。".into());
                    }
                    session.backup_before_change()?;
                }
                let id = session
                    .vault
                    .as_mut()
                    .ok_or("密码库已锁定。".to_string())?
                    .save(&record)?;
                session.invalidate_cache();
                Ok::<_, String>(id)
            })();
            match result {
                Ok(id) => {
                    clear_editor(&ui);
                    state.borrow_mut().editor_verified = None;
                    ui.set_query("".into());
                    ui.set_category("".into());
                    ui.set_tag("".into());
                    success(&ui, "账号已保存。".into());
                    ui.invoke_session_changed();
                    if let Some(index) = state
                        .borrow()
                        .matches
                        .iter()
                        .position(|record| *record == id)
                    {
                        ui.set_selected(index as i32);
                    }
                    ui.invoke_scroll_selected();
                    ui.invoke_focus_search();
                }
                Err(message) => ui.set_status(message.into()),
            }
        });
    }
    {
        let weak = ui.as_weak();
        let state = state.clone();
        ui.on_toggle_account_batch(move || {
            let Some(ui) = weak.upgrade() else {
                return;
            };
            let mut state = state.borrow_mut();
            if ui.get_compact() || ui.get_delete_confirm() || !available(&state) {
                return;
            }
            state.account_checks.clear();
            ui.set_account_batch(!ui.get_account_batch());
            ui.set_status("".into());
            state.clock.touch();
            refresh(&ui, &mut state);
        });
    }
    {
        let weak = ui.as_weak();
        let state = state.clone();
        ui.on_check_account(move |index, checked| {
            let Some(ui) = weak.upgrade() else {
                return;
            };
            let mut state = state.borrow_mut();
            if !ui.get_account_batch() || ui.get_delete_confirm() || !available(&state) {
                return;
            }
            if let Some(&id) = state.matches.get(index as usize) {
                if checked {
                    state.account_checks.insert(id);
                } else {
                    state.account_checks.remove(&id);
                }
                ui.set_account_checked(state.account_checks.len() as i32);
                state.clock.touch();
            }
        });
    }
    {
        let weak = ui.as_weak();
        let state = state.clone();
        ui.on_delete_entry(move || {
            let Some(ui) = weak.upgrade() else {
                return;
            };
            let mut state = state.borrow_mut();
            if !available(&state) {
                return;
            }
            state.clock.touch();
            if !ui.get_delete_confirm() {
                let ids: Vec<_> = if ui.get_account_batch() {
                    state.account_checks.iter().copied().collect()
                } else {
                    selected_id(&ui, &state).into_iter().collect()
                };
                if ids.is_empty() {
                    return;
                }
                let subject = if ids.len() == 1 && !ui.get_account_batch() {
                    let session = state.session.borrow();
                    match session.vault.as_ref().unwrap().title(ids[0]) {
                        Ok(title) => format!("账号「{title}」"),
                        Err(message) => {
                            ui.set_status(message.into());
                            return;
                        }
                    }
                } else {
                    format!("选中的 {} 个账号", ids.len())
                };
                state.deleting_ids = ids;
                state.delete_request = state.delete_request.wrapping_add(1);
                ui.set_delete_confirm(true);
                ui.set_status(format!("确认删除{subject}？本次删除不会创建新的加密备份。").into());
                return;
            }
            let action = ProtectedAction::Delete(state.delete_request);
            if !authorize(&ui, &mut state, action) {
                drop(state);
                ui.invoke_session_changed();
                ui.invoke_focus_search();
                return;
            }
            let count = state.deleting_ids.len();
            let result = (|| {
                let mut session = state.session.borrow_mut();
                session
                    .vault
                    .as_mut()
                    .ok_or("密码库已锁定。".to_string())?
                    .delete_many(&state.deleting_ids)?;
                session.invalidate_cache();
                Ok::<_, String>(())
            })();
            match result {
                Ok(()) => {
                    state.deleting_ids.clear();
                    state.account_checks.clear();
                    drop(state);
                    success(&ui, format!("已删除 {count} 个账号。"));
                    ui.invoke_session_changed();
                    ui.invoke_focus_search();
                }
                Err(message) => ui.set_status(message.into()),
            }
        });
    }
    {
        let clock = clock.clone();
        ui.on_activity(move || clock.touch());
    }
    {
        let weak = ui.as_weak();
        let state = state.clone();
        ui.on_cancel_verification(move || {
            if let Some(ui) = weak.upgrade() {
                cancel_auth(&ui, &mut state.borrow_mut());
                ui.set_status("验证已取消，未执行操作。".into());
                ui.invoke_session_changed();
                ui.invoke_focus_search();
            }
        });
    }
    for method in 0..3 {
        let weak = ui.as_weak();
        let state = state.clone();
        let jobs = jobs.clone();
        let signal = lock_signal.clone();
        let handler = move || {
            let Some(ui) = weak.upgrade() else {
                return;
            };
            let state = state.borrow();
            let Some((_, generation, requested)) = state.requested else {
                return;
            };
            if state.session.borrow().working || !ui.get_verification_active() {
                return;
            }
            if requested.elapsed() >= Duration::from_secs(60)
                || generation != state.session.borrow().generation
            {
                ui.set_status("验证请求已过期，请取消后重新选择。".into());
                return;
            }
            let owner = match window_id(&ui) {
                Ok(id) if platform::is_foreground(id) => id,
                _ => {
                    ui.set_status("请回到Keyisle再验证。".into());
                    return;
                }
            };
            if method == 0
                && let Some(message) = state
                    .session
                    .borrow()
                    .master_attempts
                    .retry_message(Instant::now())
            {
                ui.set_status(message.into());
                return;
            }
            let master = Zeroizing::new(ui.get_verify_master().to_string());
            ui.set_verify_master("".into());
            reset_secret_masks(&ui);
            if method == 0 && master.is_empty() {
                ui.set_status("请输入所选验证方式对应的密码。".into());
                return;
            }
            let serial = state.request_serial;
            let panel = state.panel;
            let path = state.session.borrow().path.clone();
            let title = ui.get_verification_label().to_string();
            if signal.load(Ordering::SeqCst) {
                return;
            }
            let cancellation = state.auth_cancel.clone();
            let session = state.session.clone();
            let jobs = jobs.clone();
            let signal = signal.clone();
            state.clock.touch();
            session.borrow_mut().working = true;
            drop(state);
            ui.set_status("正在验证…".into());
            ui.invoke_session_changed();
            let operation = if method == 1 {
                match platform::begin_hello(owner, &title) {
                    Ok(operation) => Some(operation),
                    Err(message) => {
                        session.borrow_mut().working = false;
                        ui.invoke_session_changed();
                        ui.set_status(message.into());
                        ui.invoke_focus_search();
                        return;
                    }
                }
            } else {
                None
            };
            let reply = move |result| {
                jobs.send(JobResult::Verify {
                    panel,
                    serial,
                    generation,
                    master_password: method == 0,
                    result,
                });
            };
            std::thread::spawn(move || {
                let result = if method == 2 {
                    crate::windows_auth::request(owner, &title, cancellation, signal)
                } else if let Some(operation) = operation {
                    platform::finish_hello(operation, cancellation, signal)
                } else {
                    Vault::verify_master(&path, &master)
                };
                reply(result);
            });
        };
        match method {
            0 => ui.on_verify_password(handler),
            1 => ui.on_verify_hello(handler),
            _ => ui.on_verify_windows(handler),
        }
    }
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

    {
        let weak = ui.as_weak();
        let state = state.clone();
        let timer = timer.clone();
        let watch = popup_watch.clone();
        ui.on_fill(move |action| {
            let Some(ui) = weak.upgrade() else {
                return;
            };
            let mut current = state.borrow_mut();
            if current.pending.is_some() {
                return;
            }
            let Some(target) = current.target else {
                return;
            };
            let Ok(index) = usize::try_from(ui.get_selected()) else {
                return;
            };
            let Some(&record) = current.matches.get(index) else {
                return;
            };
            let panel = match window_id(&ui) {
                Ok(panel) => panel,
                Err(error) => {
                    report(&ui, &mut current, error, watch.as_deref());
                    return;
                }
            };
            if !platform::is_foreground(panel) {
                report(
                    &ui,
                    &mut current,
                    "搜索窗口已失去焦点，已取消填充。".into(),
                    watch.as_deref(),
                );
                return;
            }
            let mode = match action {
                FillAction::Password => FillMode::Password,
                FillAction::Username => FillMode::Username,
                FillAction::Both => FillMode::Both,
            };
            if let Err(message) = target.validate() {
                report(&ui, &mut current, message, watch.as_deref());
                return;
            }
            if !authorize(&ui, &mut current, ProtectedAction::Fill(record, mode)) {
                drop(current);
                ui.invoke_session_changed();
                ui.invoke_focus_search();
                return;
            }
            current.clock.touch();
            let credential = match current
                .session
                .borrow()
                .vault
                .as_ref()
                .ok_or("密码库已锁定。".to_string())
                .and_then(|v| v.get(record))
            {
                Ok(value) => value,
                Err(message) => {
                    ui.set_status(message.into());
                    return;
                }
            };
            if lock_signal.load(Ordering::SeqCst) {
                return;
            }
            let mut inputs = Zeroizing::new(
                match fill_plan(&credential.username, &credential.password, mode) {
                    Ok(inputs) => inputs,
                    Err(error) => {
                        ui.set_status(format!("{error} 可选择其他账号或填充方式后重试。").into());
                        ui.invoke_focus_search();
                        return;
                    }
                },
            );
            let password = Zeroizing::new(
                if let Some(tab) = inputs
                    .iter()
                    .position(|unit| matches!(unit, InputUnit::Tab))
                {
                    inputs.split_off(tab + 1)
                } else {
                    Vec::new()
                },
            );
            current.pending = Some(Pending {
                target,
                inputs,
                password,
                tab_sent: None,
                panel,
                started: Instant::now(),
                restored: None,
                record,
                application: current.target_application.clone(),
            });
            ui.set_busy(true);
            ui.set_status("请松开快捷键、Enter 和鼠标按键…".into());
            drop(current);
            let weak = weak.clone();
            let state = state.clone();
            let lock_signal = lock_signal.clone();
            let session = current_session(&state);
            let timer_weak = Rc::downgrade(&timer);
            let watch_inner = watch.clone();
            timer.start(TimerMode::Repeated, Duration::from_millis(20), move || {
                let Some(ui) = weak.upgrade() else {
                    return;
                };
                let mut state = state.borrow_mut();
                if lock_signal.load(Ordering::SeqCst) || session.borrow().vault.is_none() {
                    state.pending = None;
                    state.target = None;
                    ui.set_busy(false);
                    ui.set_can_fill(false);
                    if let Some(timer) = timer_weak.upgrade() {
                        timer.stop();
                    }
                    return;
                }
                let Some(pending) = state.pending.as_mut() else {
                    return;
                };
                let outcome = if let Some(tab_sent) = pending.tab_sent {
                    match pending.target.verify_foreground() {
                        Err(error) => Some(Err(error)),
                        Ok(()) if tab_sent.elapsed() < Duration::from_millis(400) => None,
                        Ok(()) => match pending.target.after_tab() {
                            Ok(Some(target)) => Some(target.fill(&pending.password)),
                            Ok(None) if tab_sent.elapsed() < Duration::from_millis(1500) => None,
                            Ok(None) => Some(Err(
                                "Tab 未及时切换到下一输入框，已取消密码填充。请点击密码框后单独填入。"
                                    .into(),
                            )),
                            Err(message) => Some(Err(message)),
                        },
                    }
                } else if let Some(restored) = pending.restored {
                    if restored.elapsed() < Duration::from_millis(120) {
                        return;
                    }
                    match pending.target.fill(&pending.inputs) {
                        Ok(()) if !pending.password.is_empty() => {
                            pending.tab_sent = Some(Instant::now());
                            None
                        }
                        result => Some(result),
                    }
                } else if !platform::is_foreground(pending.panel) {
                    Some(Err("等待期间窗口已切换，已取消填充。".into()))
                } else if pending.started.elapsed() > Duration::from_secs(2) {
                    Some(Err("按键未及时释放，已取消填充。".into()))
                } else if platform::trigger_keys_released() {
                    match hide_window(&ui, watch_inner.as_deref())
                        .and_then(|_| pending.target.restore())
                    {
                        Ok(()) => {
                            pending.restored = Some(Instant::now());
                            None
                        }
                        Err(error) => Some(Err(error)),
                    }
                } else {
                    None
                };
                if let Some(result) = outcome {
                    if let Some(timer) = timer_weak.upgrade() {
                        timer.stop();
                    }
                    if result.is_ok() {
                        let record = state.pending.as_ref().unwrap().record;
                        let app_key = state.pending.as_ref().unwrap().application.clone();
                        let mut session = session.borrow_mut();
                        if session.vault.as_mut().is_some_and(|vault| {
                            vault.record_used_in_application(record, &app_key).is_err()
                        }) {
                            session.notice = Some(
                                "上次填充已完成，但最近使用记录未保存，请检查磁盘空间或权限。"
                                    .into(),
                            );
                        } else {
                            session.invalidate_cache();
                        }
                    }
                    state.pending = None;
                    state.target = None;
                    ui.set_busy(false);
                    ui.set_can_fill(false);
                    if let Err(error) = result {
                        report(&ui, &mut state, error, watch_inner.as_deref());
                    }
                }
            });
        });
    }
    {
        let weak = ui.as_weak();
        let state = state.clone();
        ui.on_request_context(move |x, y| {
            let Some(ui) = weak.upgrade() else {
                return false;
            };
            if !available(&state.borrow())
                || ui.get_editing()
                || ui.get_account_batch()
                || ui.get_delete_confirm()
                || ui.get_settings_open()
                || ui.get_maintenance_open()
                || ui.get_backups_open()
                || ui.get_verification_active()
            {
                ui.set_context_open(false);
                return false;
            }
            let left = ui.get_list_left();
            let top = ui.get_list_top();
            if x < left
                || x > left + ui.get_list_width()
                || y < top
                || y > top + ui.get_list_height()
            {
                ui.set_context_open(false);
                return false;
            }
            let relative = y - top - ui.get_list_scroll();
            let stride = ui.get_row_stride();
            let index = (relative / stride).floor() as usize;
            let mut state = state.borrow_mut();
            let record = if relative >= 0.0 && relative % stride < ui.get_row_height() {
                state.matches.get(index).copied()
            } else {
                None
            };
            state.context_record = record.map(|id| (id, state.session.borrow().generation));
            if record.is_some() {
                ui.set_selected(index as i32);
            }
            ui.set_delete_confirm(false);
            ui.set_context_has_record(record.is_some());
            ui.set_context_pinned(record.is_some_and(|id| {
                state.session.borrow().cache.as_ref().is_some_and(|cache| {
                    cache
                        .entries
                        .iter()
                        .any(|(row, _)| row.id == id && row.pinned)
                })
            }));
            ui.set_context_x(x);
            ui.set_context_y(y);
            ui.set_context_index(if record.is_some() { 0 } else { 3 });
            ui.set_context_open(true);
            ui.invoke_focus_context();
            state.clock.touch();
            true
        });
    }
    {
        let weak = ui.as_weak();
        let state = state.clone();
        ui.on_context_action(move |action| {
            let Some(ui) = weak.upgrade() else {
                return;
            };
            if !ui.get_context_open() || !available(&state.borrow()) {
                return;
            }
            ui.set_context_open(false);
            ui.set_delete_confirm(false);
            if action == 2 {
                if ui.get_compact() {
                    ui.invoke_manage_context(action);
                    return;
                }
                ui.invoke_new_entry();
                return;
            }
            let current = state.borrow();
            let Some((id, generation)) = current.context_record else {
                return;
            };
            if generation != current.session.borrow().generation {
                return;
            }
            let Some(index) = current.matches.iter().position(|r| *r == id) else {
                return;
            };
            drop(current);
            ui.set_selected(index as i32);
            if action == 4 {
                let result = {
                    let current = state.borrow();
                    let mut session = current.session.borrow_mut();
                    let result = session
                        .vault
                        .as_mut()
                        .ok_or("密码库已锁定。".to_string())
                        .and_then(|vault| vault.toggle_pin(id));
                    if result.is_ok() {
                        session.invalidate_cache();
                    }
                    result
                };
                match result {
                    Ok(pinned) => {
                        ui.invoke_session_changed();
                        ui.invoke_scroll_selected();
                        if !ui.get_compact() {
                            success(
                                &ui,
                                if pinned {
                                    "已置顶账号。"
                                } else {
                                    "已取消置顶。"
                                }
                                .into(),
                            );
                        } else {
                            ui.set_status("".into());
                        }
                    }
                    Err(message) => ui.set_status(message.into()),
                }
                ui.invoke_focus_search();
                return;
            }
            if ui.get_compact() {
                ui.invoke_manage_context(action);
                return;
            }
            if action == 0 {
                ui.invoke_edit_entry();
            } else if action == 1 {
                ui.invoke_delete_entry();
            } else if action == 3 {
                ui.invoke_view_entry();
            }
        });
    }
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
