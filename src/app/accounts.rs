use crate::platform::{self, FileDialog};
use slint::{ComponentHandle, Timer, TimerMode};
use std::{
    cell::{Cell, RefCell},
    path::PathBuf,
    rc::Rc,
    sync::{Arc, atomic::AtomicBool},
    time::{Duration, Instant},
};
use windows_password_manager::{
    csv_import,
    security::{LockClock, ProtectedAction, generate_password},
    session::Session,
    totp::{self, TotpConfig},
    vault::{Credential, TotpChange},
};
use zeroize::Zeroizing;

use super::AppWindow;
use super::state::{
    ClipboardState, JobDispatcher, JobResult, State, authorize, available, clear_csv,
    clear_details, clear_editor, clear_totp_runtime, guard_draft, refresh, reset_secret_masks,
    schedule_clipboard_clear, selected_id, success, window_id,
};

pub(super) fn bind_csv(ui: &AppWindow, state: &Rc<RefCell<State>>, jobs: &JobDispatcher) {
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
                    ui.set_csv_invalid_totp(0);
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
                    ui.set_csv_invalid_totp(import.invalid_totp as i32);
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
}

pub(super) fn bind_entries(
    ui: &AppWindow,
    state: &Rc<RefCell<State>>,
    clock: &Arc<LockClock>,
    clipboard_state: &Rc<Cell<ClipboardState>>,
    clipboard_timer: &Rc<Timer>,
) {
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
            clear_totp_runtime(&ui, &mut state.borrow_mut());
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
        ui.on_edit_totp_changed(move || {
            let Some(ui) = weak.upgrade() else {
                return;
            };
            if !ui.get_editing() || ui.get_ui_blocked() {
                return;
            }
            super::qr::clear(&ui, &mut state.borrow_mut());
            let raw = Zeroizing::new(ui.get_edit_totp_input().to_string());
            if totp::trim_ascii_spaces(raw.as_str()).is_empty() {
                clear_totp_runtime(&ui, &mut state.borrow_mut());
                return;
            }
            match TotpConfig::parse(raw.as_str()) {
                Err(message) => {
                    let mut st = state.borrow_mut();
                    clear_totp_runtime(&ui, &mut st);
                    ui.set_edit_totp_error(message.into());
                }
                Ok(config) => match totp::generate_now(&config) {
                    Err(message) => {
                        let mut st = state.borrow_mut();
                        clear_totp_runtime(&ui, &mut st);
                        ui.set_edit_totp_error(message.into());
                    }
                    Ok(code) => {
                        let formatted = code.formatted();
                        ui.set_edit_totp_error("".into());
                        ui.set_edit_totp_preview(formatted.as_str().into());
                        ui.set_edit_totp_remaining(code.remaining() as i32);
                        ui.set_edit_totp_period(code.period() as i32);
                        let mut st = state.borrow_mut();
                        st.totp_config = Some(config);
                        let weak_tick = weak.clone();
                        let state_tick = state.clone();
                        // Refresh editor preview every 1s without resetting the idle-lock clock.
                        st.totp_timer
                            .start(TimerMode::Repeated, Duration::from_secs(1), move || {
                                let Some(ui) = weak_tick.upgrade() else {
                                    return;
                                };
                                let mut st = state_tick.borrow_mut();
                                if !ui.get_editing()
                                    || !ui.get_unlocked()
                                    || ui.get_verification_active()
                                    || !ui.window().is_visible()
                                    || ui.window().is_minimized()
                                {
                                    clear_totp_runtime(&ui, &mut st);
                                    return;
                                }
                                let Some(cfg) = st.totp_config.as_ref() else {
                                    st.totp_timer.stop();
                                    return;
                                };
                                match totp::generate_now(cfg) {
                                    Ok(next) => {
                                        let formatted = next.formatted();
                                        ui.set_edit_totp_preview(formatted.as_str().into());
                                        ui.set_edit_totp_remaining(next.remaining() as i32);
                                        ui.set_edit_totp_period(next.period() as i32);
                                    }
                                    Err(message) => {
                                        clear_totp_runtime(&ui, &mut st);
                                        ui.set_edit_totp_error(message.into());
                                    }
                                }
                            });
                    }
                },
            }
        });
    }
    {
        let weak = ui.as_weak();
        let state = state.clone();
        ui.on_begin_replace_totp(move || {
            let Some(ui) = weak.upgrade() else { return };
            if !ui.get_editing() || ui.get_ui_blocked() || ui.get_edit_totp_mode() != 1 {
                return;
            }
            let mut st = state.borrow_mut();
            st.clock.touch();
            clear_totp_runtime(&ui, &mut st);
            ui.set_edit_totp_input("".into());
            ui.set_edit_totp_mode(2);
            ui.set_edit_dirty(true);
            reset_secret_masks(&ui);
        });
    }
    {
        let weak = ui.as_weak();
        let state = state.clone();
        ui.on_mark_remove_totp(move || {
            let Some(ui) = weak.upgrade() else { return };
            if !ui.get_editing() || ui.get_ui_blocked() || ui.get_edit_totp_mode() != 1 {
                return;
            }
            let mut st = state.borrow_mut();
            st.clock.touch();
            clear_totp_runtime(&ui, &mut st);
            ui.set_edit_totp_input("".into());
            ui.set_edit_totp_mode(3);
            ui.set_edit_dirty(true);
            reset_secret_masks(&ui);
        });
    }
    {
        let weak = ui.as_weak();
        let state = state.clone();
        ui.on_cancel_totp_change(move || {
            let Some(ui) = weak.upgrade() else { return };
            if !ui.get_editing() || ui.get_ui_blocked() || ui.get_edit_totp_existing_digits() <= 0 {
                return;
            }
            let mut st = state.borrow_mut();
            st.clock.touch();
            clear_totp_runtime(&ui, &mut st);
            ui.set_edit_totp_input("".into());
            ui.set_edit_totp_mode(1);
            reset_secret_masks(&ui);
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
                Ok((record, has_password, totp_digits, period)) => {
                    clear_totp_runtime(&ui, &mut state);
                    clear_details(&ui);
                    state.details_id = Some(id);
                    state.clock.touch();
                    ui.set_details_title(record.title.into());
                    ui.set_details_sensitive(record.sensitive);
                    ui.set_details_user(record.username.into());
                    ui.set_details_has_password(has_password);
                    ui.set_details_totp_digits(totp_digits.map_or(0, i32::from));
                    ui.set_details_category(record.category.into());
                    ui.set_details_totp_period(period.unwrap_or_default() as i32);
                    let tags = record.tags.split([',', '，', ';', '；'])
                        .map(str::trim)
                        .filter(|tag| !tag.is_empty())
                        .map(slint::SharedString::from)
                        .collect::<Vec<_>>();
                    ui.set_details_tags(Rc::new(slint::VecModel::from(tags)).into());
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
    {
        let weak = ui.as_weak();
        let state = state.clone();
        ui.on_reveal_details_totp(move |reveal| {
            let Some(ui) = weak.upgrade() else { return };
            if !reveal {
                clear_totp_runtime(&ui, &mut state.borrow_mut());
                return;
            }
            let config = {
                let st = state.borrow();
                if !ui.get_details_open() || !available(&st) {
                    return;
                }
                let Some(id) = st.details_id else {
                    return;
                };
                st.clock.touch();
                st.session
                    .borrow()
                    .vault
                    .as_ref()
                    .ok_or_else(|| "密码库已锁定。".to_string())
                    .and_then(|v| v.totp(id))
            };
            match config {
                Ok(Some(config)) => match totp::generate_now(&config) {
                    Ok(code) => {
                        let formatted = code.formatted();
                        ui.set_details_totp_code(formatted.as_str().into());
                        ui.set_details_totp_remaining(code.remaining() as i32);
                        ui.set_details_totp_period(code.period() as i32);
                        ui.set_details_totp_revealed(true);
                        let mut st = state.borrow_mut();
                        st.totp_config = Some(config);
                        let weak_tick = weak.clone();
                        let state_tick = state.clone();
                        // Refresh revealed TOTP every 1s without resetting the idle-lock clock.
                        st.totp_timer
                            .start(TimerMode::Repeated, Duration::from_secs(1), move || {
                                let Some(ui) = weak_tick.upgrade() else {
                                    return;
                                };
                                let mut st = state_tick.borrow_mut();
                                if !ui.get_details_open()
                                    || !ui.get_unlocked()
                                    || ui.get_verification_active()
                                    || !ui.window().is_visible()
                                    || ui.window().is_minimized()
                                {
                                    clear_totp_runtime(&ui, &mut st);
                                    return;
                                }
                                let Some(cfg) = st.totp_config.as_ref() else {
                                    st.totp_timer.stop();
                                    return;
                                };
                                match totp::generate_now(cfg) {
                                    Ok(next) => {
                                        let formatted = next.formatted();
                                        ui.set_details_totp_code(formatted.as_str().into());
                                        ui.set_details_totp_remaining(next.remaining() as i32);
                                        ui.set_details_totp_period(next.period() as i32);
                                    }
                                    Err(message) => {
                                        clear_totp_runtime(&ui, &mut st);
                                        ui.set_status(message.into());
                                    }
                                }
                            });
                    }
                    Err(message) => {
                        clear_totp_runtime(&ui, &mut state.borrow_mut());
                        ui.set_status(message.into());
                    }
                },
                Ok(None) => {
                    clear_totp_runtime(&ui, &mut state.borrow_mut());
                    ui.set_details_totp_digits(0);
                    ui.set_status("该账号未配置两步验证。".into());
                }
                Err(message) => {
                    clear_totp_runtime(&ui, &mut state.borrow_mut());
                    ui.set_status(message.into());
                }
            }
        });
    }
    {
        let weak = ui.as_weak();
        let state = state.clone();
        let clip_state = clipboard_state.clone();
        let timer_ref = clipboard_timer.clone();
        ui.on_copy_details_totp(move || {
            let Some(ui) = weak.upgrade() else { return };
            let generated = {
                let st = state.borrow();
                if !ui.get_details_open() || !available(&st) {
                    return;
                }
                let Some(id) = st.details_id else {
                    return;
                };
                st.clock.touch();
                st.session
                    .borrow()
                    .vault
                    .as_ref()
                    .ok_or_else(|| "密码库已锁定。".to_string())
                    .and_then(|v| v.totp(id))
                    .and_then(|cfg| {
                        let cfg = cfg.ok_or_else(|| "该账号未配置两步验证。".to_string())?;
                        totp::generate_now(&cfg)
                    })
            };
            match generated {
                Err(message) => ui.set_status(message.into()),
                Ok(code) => {
                    let copy_started = Instant::now();
                    let copy_res = window_id(&ui)
                        .and_then(|owner| platform::copy_protected_text(owner, code.code()));
                    let clear_delay = code
                        .remaining_duration()
                        .min(Duration::from_secs(15))
                        .saturating_sub(copy_started.elapsed());
                    let label_secs = clear_delay
                        .as_secs()
                        .saturating_add(u64::from(clear_delay.subsec_nanos() > 0))
                        .clamp(1, 15);
                    match copy_res {
                        Ok(platform::ClipboardCopyOutcome::Confirmed(token)) => {
                            clip_state.set(ClipboardState::Confirmed(token));
                            schedule_clipboard_clear(
                                Some(weak.clone()),
                                &clip_state,
                                &timer_ref,
                                clear_delay,
                            );
                            success(
                                &ui,
                                format!(
                                    "已临时复制两步验证码（已排除剪贴板历史，约 {label_secs} 秒后或锁库自动清除）。"
                                ),
                            );
                        }
                        Ok(platform::ClipboardCopyOutcome::PendingConfirm(pending)) => {
                            clip_state.set(ClipboardState::PendingConfirm {
                                pending,
                                started: Instant::now(),
                                warned: false,
                            });
                            schedule_clipboard_clear(
                                Some(weak.clone()),
                                &clip_state,
                                &timer_ref,
                                clear_delay,
                            );
                            success(
                                &ui,
                                format!(
                                    "已复制两步验证码（剪贴板暂被占用，待确认后约 {label_secs} 秒内自动清除）。"
                                ),
                            );
                        }
                        Ok(platform::ClipboardCopyOutcome::Replaced) => {
                            clip_state.set(ClipboardState::Empty);
                            timer_ref.stop();
                            success(
                                &ui,
                                "已复制两步验证码（剪贴板已被其他程序更新，无法保证自动清除）。"
                                    .into(),
                            );
                        }
                        Err(message) => ui.set_status(message.into()),
                    }
                }
            }
        });
    }
    for copy_secret in [false, true] {
        let weak = ui.as_weak();
        let state = state.clone();
        let clip_state = clipboard_state.clone();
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
                Ok(platform::ClipboardCopyOutcome::Confirmed(token)) => {
                    clip_state.set(ClipboardState::Confirmed(token));
                    schedule_clipboard_clear(
                        Some(weak.clone()),
                        &clip_state,
                        &timer_ref,
                        Duration::from_secs(15),
                    );
                    let label = if copy_secret { "密码" } else { "用户名" };
                    success(
                        &ui,
                        format!("已临时复制{label}（已排除剪贴板历史，15 秒后或锁库自动清除）。"),
                    );
                }
                Ok(platform::ClipboardCopyOutcome::PendingConfirm(pending)) => {
                    clip_state.set(ClipboardState::PendingConfirm {
                        pending,
                        started: Instant::now(),
                        warned: false,
                    });
                    schedule_clipboard_clear(
                        Some(weak.clone()),
                        &clip_state,
                        &timer_ref,
                        Duration::from_secs(15),
                    );
                    let label = if copy_secret { "密码" } else { "用户名" };
                    success(
                        &ui,
                        format!("已复制{label}（剪贴板暂被占用，待确认后将自动清除）。"),
                    );
                }
                Ok(platform::ClipboardCopyOutcome::Replaced) => {
                    clip_state.set(ClipboardState::Empty);
                    timer_ref.stop();
                    let label = if copy_secret { "密码" } else { "用户名" };
                    success(
                        &ui,
                        format!("已复制{label}（剪贴板已被其他程序更新，无法保证自动清除）。"),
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
                clear_totp_runtime(&ui, &mut state.borrow_mut());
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
            clear_totp_runtime(&ui, &mut state);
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
                .and_then(|v| Ok((v.get(id)?, v.totp_digits(id)?)));
            match record {
                Ok((record, totp_digits)) => {
                    clear_totp_runtime(&ui, &mut state);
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
                    if let Some(digits) = totp_digits {
                        ui.set_edit_totp_mode(1);
                        ui.set_edit_totp_existing_digits(digits as i32);
                    } else {
                        ui.set_edit_totp_mode(0);
                        ui.set_edit_totp_existing_digits(0);
                    }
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
                clear_totp_runtime(&ui, &mut state.borrow_mut());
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
            let totp_mode = ui.get_edit_totp_mode();
            let raw_totp = Zeroizing::new(ui.get_edit_totp_input().to_string());
            let totp_change = match totp_mode {
                1 => Ok(TotpChange::Keep),
                3 => Ok(TotpChange::Clear),
                2 => {
                    if totp::trim_ascii_spaces(raw_totp.as_str()).is_empty() {
                        Err("请输入新的两步验证密钥，或点击「取消更换」保留原配置。".into())
                    } else {
                        TotpConfig::parse(raw_totp.as_str()).map(TotpChange::Set)
                    }
                }
                _ => {
                    if totp::trim_ascii_spaces(raw_totp.as_str()).is_empty() {
                        Ok(TotpChange::Keep)
                    } else {
                        TotpConfig::parse(raw_totp.as_str()).map(TotpChange::Set)
                    }
                }
            };
            let totp_change = match totp_change {
                Ok(change) => change,
                Err(message) => {
                    ui.set_edit_totp_error(message.clone().into());
                    ui.set_status(message.into());
                    return;
                }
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
                    .save_with_totp(&record, &totp_change)?;
                session.invalidate_cache();
                Ok::<_, String>(id)
            })();
            match result {
                Ok(id) => {
                    clear_totp_runtime(&ui, &mut state.borrow_mut());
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
                if session
                    .last_password_fill
                    .as_ref()
                    .is_some_and(|(id, _, _)| state.deleting_ids.contains(id))
                {
                    session.last_password_fill = None;
                }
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
}

pub(super) fn bind_context(ui: &AppWindow, state: &Rc<RefCell<State>>) {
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
}
