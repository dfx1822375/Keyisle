use crate::platform;
use slint::{ComponentHandle, Timer, TimerMode};
use std::{
    cell::RefCell,
    rc::Rc,
    sync::{
        Arc,
        atomic::{AtomicBool, Ordering},
    },
    time::{Duration, Instant},
};
use windows_password_manager::{
    FillMode, InputUnit, fill_plan,
    security::{LockClock, ProtectedAction},
    totp::{self, RolloverDecision},
    totp_input_units,
    vault::Vault,
};
use zeroize::Zeroizing;

use super::state::{
    JobDispatcher, JobResult, Pending, State, authorize, cancel_auth, current_session, hide_window,
    report, reset_secret_masks, window_id,
};
use super::{AppWindow, FillAction};

pub(super) fn bind_verification(
    ui: &AppWindow,
    state: &Rc<RefCell<State>>,
    jobs: &JobDispatcher,
    clock: &Arc<LockClock>,
    lock_signal: &Arc<AtomicBool>,
) {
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
}

pub(super) fn bind_fill(
    ui: &AppWindow,
    state: &Rc<RefCell<State>>,
    timer: &Rc<Timer>,
    lock_signal: &Arc<AtomicBool>,
    popup_watch: &Option<Rc<Timer>>,
) {
    let lock_signal = lock_signal.clone();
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
                FillAction::Totp => FillMode::Totp,
            };
            if let Err(message) = target.validate() {
                report(&ui, &mut current, message, watch.as_deref());
                return;
            }
            if mode == FillMode::Totp {
                let has_totp = match current
                    .session
                    .borrow()
                    .vault
                    .as_ref()
                    .ok_or("密码库已锁定。".to_string())
                    .and_then(|v| v.totp_digits(record))
                {
                    Ok(digits) => digits.is_some(),
                    Err(message) => {
                        ui.set_status(message.into());
                        return;
                    }
                };
                if !has_totp {
                    ui.set_status("该账号未配置两步验证。".into());
                    drop(current);
                    ui.invoke_focus_search();
                    return;
                }
            }
            if !authorize(&ui, &mut current, ProtectedAction::Fill(record, mode)) {
                drop(current);
                ui.invoke_session_changed();
                ui.invoke_focus_search();
                return;
            }
            current.clock.touch();
            let (generation, data_revision) = {
                let s = current.session.borrow();
                (s.generation, s.data_revision)
            };
            let (inputs, password) = if mode == FillMode::Totp {
                if lock_signal.load(Ordering::SeqCst) {
                    return;
                }
                // Never pre-generate or retain TOTP secrets/codes before final SendInput.
                (Zeroizing::new(Vec::new()), Zeroizing::new(Vec::new()))
            } else {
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
                            ui.set_status(
                                format!("{error} 可选择其他账号或填充方式后重试。").into(),
                            );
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
                (inputs, password)
            };
            current.pending = Some(Pending {
                target,
                mode,
                generation,
                data_revision,
                inputs,
                password,
                tab_sent: None,
                rollover_wait: None,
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
                let invalid_session = lock_signal.load(Ordering::SeqCst)
                    || session.borrow().vault.is_none()
                    || state.pending.as_ref().is_some_and(|pending| {
                        let s = session.borrow();
                        pending.generation != s.generation
                            || pending.data_revision != s.data_revision
                    });
                if invalid_session {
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
                let outcome = if pending.started.elapsed() > totp::MAX_PENDING_FILL_AGE {
                    Some(Err("填充请求已超时，已取消填充。".into()))
                } else if let Some(tab_sent) = pending.tab_sent {
                    match pending.target.verify_foreground() {
                        Err(error) => Some(Err(error)),
                        Ok(()) if tab_sent.elapsed() < Duration::from_millis(400) => None,
                        Ok(()) => match pending.target.after_tab() {
                            Ok(Some(target)) => {
                                if lock_signal.load(Ordering::SeqCst) {
                                    Some(Err("密码库已锁定，已取消填充。".into()))
                                } else {
                                    Some(target.fill(&pending.password))
                                }
                            }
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
                    if pending.mode == FillMode::Totp {
                        if let Err(error) = pending.target.verify_focus() {
                            Some(Err(error))
                        } else {
                            let generated = (|| {
                                let session = session.borrow();
                                let vault = session
                                    .vault
                                    .as_ref()
                                    .ok_or_else(|| "密码库已锁定。".to_string())?;
                                let config = vault
                                    .totp(pending.record)?
                                    .ok_or_else(|| "该账号未配置两步验证，已取消填充。".to_string())?;
                                let meta = config.meta();
                                let rev = session.data_revision;
                                let code = totp::generate_now(&config)?;
                                Ok::<_, String>((code, meta, rev))
                            })();
                            match generated {
                                Err(error) => Some(Err(error)),
                                Ok((code, meta, rev)) => {
                                    let wait_state = pending
                                        .rollover_wait
                                        .map(|(st, at)| (st, at.elapsed()));
                                    match totp::decide_totp_rollover(
                                        wait_state,
                                        code.step(),
                                        code.remaining(),
                                        meta,
                                        rev,
                                        pending.started.elapsed(),
                                        lock_signal.load(Ordering::SeqCst),
                                    ) {
                                        RolloverDecision::Wait(next_state) => {
                                            if pending.rollover_wait.is_none() {
                                                pending.rollover_wait =
                                                    Some((next_state, Instant::now()));
                                            }
                                            None
                                        }
                                        RolloverDecision::Cancel(message) => {
                                            Some(Err(message.to_string()))
                                        }
                                        RolloverDecision::SendNow => {
                                            if lock_signal.load(Ordering::SeqCst) {
                                                Some(Err("密码库已锁定，已取消两步验证码填充。".into()))
                                            } else {
                                                match totp_input_units(code.code()) {
                                                    Ok(units) => Some(pending.target.fill(&units)),
                                                    Err(error) => Some(Err(error.to_string())),
                                                }
                                            }
                                        }
                                    }
                                }
                            }
                        }
                    } else if lock_signal.load(Ordering::SeqCst) {
                        Some(Err("密码库已锁定，已取消填充。".into()))
                    } else {
                        match pending.target.fill(&pending.inputs) {
                            Ok(()) if !pending.password.is_empty() => {
                                pending.tab_sent = Some(Instant::now());
                                None
                            }
                            result => Some(result),
                        }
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
                        let pending = state.pending.as_ref().unwrap();
                        let record = pending.record;
                        let mode = pending.mode;
                        let app_key = &pending.application;
                        let mut session = session.borrow_mut();
                        session.record_fill_outcome(record, mode, app_key, Instant::now());
                        if session.vault.as_mut().is_some_and(|vault| {
                            vault.record_used_in_application(record, app_key).is_err()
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
}
