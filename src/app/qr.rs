use super::{
    AppWindow,
    state::{JobDispatcher, JobResult, State, available, reset_secret_masks, window_id},
};
use crate::platform::{self, FileDialog, qr_capture};
use slint::{ComponentHandle, Timer};
use std::{cell::RefCell, rc::Rc, time::Duration};
use windows_password_manager::qr_import::{self, Scan};

pub(super) fn clear(ui: &AppWindow, state: &mut State) {
    state.qr_request = state.qr_request.wrapping_add(1);
    state.qr_candidates.clear();
    ui.set_qr_labels(Default::default());
    ui.set_qr_busy(false);
    ui.set_qr_message("".into());
}

fn active(ui: &AppWindow, state: &State) -> bool {
    ui.get_unlocked()
        && available(state)
        && ui.get_editing()
        && !ui.get_ui_blocked()
        && !ui.get_verification_active()
        && matches!(ui.get_edit_totp_mode(), 0 | 2)
}

pub(super) fn bind(ui: &AppWindow, current: &Rc<RefCell<State>>, jobs: &JobDispatcher) {
    let weak = ui.as_weak();
    let state = current.clone();
    ui.on_choose_qr(move |index| {
        let Some(ui) = weak.upgrade() else { return };
        let candidate = {
            let mut st = state.borrow_mut();
            if index == -1 {
                clear(&ui, &mut st);
                return;
            }
            if !active(&ui, &st) || index as usize >= st.qr_candidates.len() {
                return;
            }
            let c = st.qr_candidates.swap_remove(index as usize);
            clear(&ui, &mut st);
            st.clock.touch();
            c
        };
        reset_secret_masks(&ui);
        ui.set_edit_totp_input(candidate.uri.as_str().into());
        ui.set_edit_dirty(true);
        ui.invoke_edit_totp_changed();
        if ui.get_edit_totp_error().is_empty() {
            ui.set_qr_message(candidate.confirmation().into());
        }
    });
    let weak = ui.as_weak();
    let state = current.clone();
    let jobs = jobs.clone();
    ui.on_scan_qr(move |source| {
        let Some(ui) = weak.upgrade() else { return };
        let Ok(owner) = window_id(&ui) else { return };
        let (request, generation, id, mode, root) = {
            let mut st = state.borrow_mut();
            if !active(&ui, &st) || ui.get_qr_busy() {
                return;
            }
            clear(&ui, &mut st);
            st.clock.touch();
            ui.set_qr_busy(true);
            let session = st.session.borrow();
            (
                st.qr_request,
                session.generation,
                st.editing_id,
                ui.get_edit_totp_mode(),
                session.root.clone(),
            )
        };
        let jobs = jobs.clone();
        let dispatch =
            move |result| jobs.send(JobResult::QrScanned(request, generation, id, mode, result));
        if source == 2 {
            qr_capture::hide_for_capture(owner, true);
            let weak = ui.as_weak();
            let state = state.clone();
            Timer::single_shot(Duration::from_millis(150), move || {
                let Some(ui) = weak.upgrade() else { return };
                let frames = if state.borrow().qr_request == request && active(&ui, &state.borrow())
                {
                    qr_capture::capture_screens_for_qr()
                } else {
                    Err("识别已取消。".into())
                };
                if ui.window().is_visible() {
                    qr_capture::hide_for_capture(owner, false);
                    super::window::restore_frame(&ui, owner);
                    ui.set_repaint_frame(!ui.get_repaint_frame());
                    ui.window().request_redraw();
                }
                std::thread::spawn(move || dispatch(frames.and_then(qr_import::scan)));
            });
            return;
        }
        let path = if source == 1 {
            let home = std::env::var_os("USERPROFILE")
                .map(std::path::PathBuf::from)
                .unwrap_or(root);
            let result = platform::choose_path(owner, &home, FileDialog::QrImage);
            if state.borrow().qr_request != request {
                return;
            }
            match result {
                Ok(Some(p)) => Some(p),
                other => {
                    ui.set_qr_busy(false);
                    if let Err(e) = other {
                        ui.set_qr_message(e.into())
                    }
                    return;
                }
            }
        } else {
            None
        };
        std::thread::spawn(move || {
            let frame = match path {
                Some(p) => qr_import::read(&p),
                None => qr_capture::read_clipboard_image(),
            };
            dispatch(frame.and_then(|frame| qr_import::scan(vec![frame])));
        });
    });
}

pub(super) fn finish(
    ui: &AppWindow,
    state: &RefCell<State>,
    request: u64,
    generation: u64,
    id: i64,
    mode: i32,
    result: Result<Scan, String>,
) {
    let mut st = state.borrow_mut();
    if st.qr_request != request {
        return;
    }
    ui.set_qr_busy(false);
    if !active(ui, &st)
        || st.session.borrow().generation != generation
        || st.editing_id != id
        || ui.get_edit_totp_mode() != mode
    {
        return;
    }
    let scan = match result {
        Ok(scan) => scan,
        Err(e) => {
            ui.set_qr_message(e.into());
            return;
        }
    };
    st.qr_candidates = scan.candidates;
    if st.qr_candidates.len() == 1 {
        drop(st);
        ui.invoke_choose_qr(0);
    } else {
        let labels = st
            .qr_candidates
            .iter()
            .enumerate()
            .map(|(i, c)| super::QrRow {
                label: format!("{}. {}", i + 1, c.label).into(),
                meta: format!("{} 位 · {}s", c.meta.digits, c.meta.period).into(),
            })
            .collect::<Vec<_>>();
        ui.set_qr_labels(std::rc::Rc::new(slint::VecModel::from(labels)).into());
    }
    if scan.skipped > 0 {
        ui.set_qr_message(
            format!(
                "{} 已跳过 {} 个不支持的令牌。",
                ui.get_qr_message(),
                scan.skipped
            )
            .into(),
        )
    }
}
