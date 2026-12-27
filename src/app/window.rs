use crate::platform::{self, Event, Target};
use slint::winit_030::{EventResult, WinitWindowAccessor, winit::event::WindowEvent};
use slint::{ComponentHandle, Timer, TimerMode};
use std::{
    cell::{Cell, RefCell},
    collections::VecDeque,
    path::PathBuf,
    rc::Rc,
    sync::{
        Arc, Mutex,
        atomic::{AtomicBool, Ordering},
    },
    time::Duration,
};
use windows_password_manager::{
    maintenance,
    search::WindowTitle,
    shortcut::Shortcut,
};

use super::state::{
    State, cancel, cancel_auth, clear_backup_list, clear_details, clear_maintenance,
    clear_totp_runtime, refresh, selected_id, show_window, state_index, window_id,
};
use super::{AppWindow, TargetDetail};

pub(super) fn restore_frame(ui: &AppWindow, hwnd: usize) {
    ui.invoke_update_frame();
    if ui.get_live_backdrop() {
        ui.set_live_backdrop(platform::apply_live_backdrop(
            hwnd,
            ui.get_effective_dark(),
            ui.get_compact(),
        ));
    }
}

pub(super) fn show_panel(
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
        clear_totp_runtime(ui, &mut state);
        clear_details(ui);
        state.details_id = None;
    }
    ui.set_busy(false);
    ui.set_can_fill(target.is_some() && state.session.borrow().vault.is_some());
    let title = target.map(|t| t.window_title()).unwrap_or_default();
    state.target_is_totp_context = windows_password_manager::totp::is_totp_context_hint(&title);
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
            restore_frame(ui, hwnd);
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


pub(super) fn capture_window_geometry(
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

pub(super) fn select_backend() -> Result<bool, String> {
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

#[allow(clippy::too_many_arguments)]
pub(super) fn bind_window_lifecycle(
    main: &AppWindow,
    popup: &AppWindow,
    theme: i32,
    appearance: i32,
    screen_protection: &Rc<Cell<bool>>,
    lock_on_system_events: bool,
    stay_unlocked: &Rc<Cell<bool>>,
    session_fill: bool,
    auto_update: &Rc<Cell<bool>>,
    shortcut: Shortcut,
    gpu_transparent: bool,
    geometry_cache: &Rc<Cell<Option<windows_password_manager::settings::WindowLayout>>>,
    geometry_timer: &Rc<Timer>,
    geometry_paused: &Rc<Cell<bool>>,
    geometry_epoch: &Rc<Cell<u64>>,
    geometry_mode: &Rc<Cell<Option<bool>>>,
    resetting: &Rc<Cell<bool>>,
    root: &PathBuf,
) {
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
                    if !ui.get_compact()
                        && ui.get_unlocked()
                        && ui.get_editing()
                        && !ui.get_verification_active()
                        && ui.window().is_visible()
                        && !ui.window().is_minimized()
                        && !ui.get_edit_totp_input().is_empty()
                        && ui.get_edit_totp_preview().is_empty()
                        && ui.get_edit_totp_error().is_empty()
                    {
                        let weak_preview = ui.as_weak();
                        Timer::single_shot(Duration::ZERO, move || {
                            if let Some(ui) = weak_preview.upgrade() {
                                ui.invoke_edit_totp_changed();
                            }
                        });
                    }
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
}

#[allow(clippy::too_many_arguments)]
pub(super) fn bind_popup_routing(
    main: &AppWindow,
    popup: &AppWindow,
    main_state: &Rc<RefCell<State>>,
    main_timer: &Rc<Timer>,
    popup_state: &Rc<RefCell<State>>,
    popup_timer: &Rc<Timer>,
    popup_watch_timer: &Rc<Timer>,
    lock_signal: &Arc<AtomicBool>,
    screen_protection: &Rc<Cell<bool>>,
    resetting: &Rc<Cell<bool>>,
    mailbox: Arc<Mutex<VecDeque<Event>>>,
) {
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
}
