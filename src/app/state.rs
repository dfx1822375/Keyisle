use crate::platform::{self, ClipboardConfirm, ClipboardToken, PendingClipboard, Target};
use crate::wallpaper;
use raw_window_handle::{HasWindowHandle, RawWindowHandle};
use slint::{ComponentHandle, Model, ModelRc, Timer, TimerMode, VecModel};
use std::{
    cell::{Cell, RefCell},
    collections::{BTreeSet, HashMap},
    path::PathBuf,
    rc::Rc,
    sync::{
        Arc,
        atomic::{AtomicBool, Ordering},
        mpsc,
    },
    time::{Duration, Instant},
};
use windows_password_manager::{
    FillMode, InputUnit, csv_import, maintenance,
    search::WindowTitle,
    security::{Grant, IdleSource, LockClock, ProtectedAction},
    session::{Session, VaultCache},
    settings,
    totp::{RolloverState, TotpConfig},
    update::{self, CheckOutcome, PreparedUpdate, UpdateManifest},
    vault::Vault,
};
use zeroize::Zeroizing;

use super::{AppWindow, BackupRow, EntryRow, TargetDetail};

pub(super) type WallpaperDraft = (Vec<u8>, slint::Image, slint::Image, slint::Image);

#[derive(Clone)]
pub(super) struct JobDispatcher {
    pub(super) sender: mpsc::Sender<JobResult>,
    pub(super) ui: slint::Weak<AppWindow>,
}

impl JobDispatcher {
    pub(super) fn send(&self, job: JobResult) {
        if self.sender.send(job).is_ok() {
            let _ = self.ui.upgrade_in_event_loop(|ui| {
                ui.invoke_process_jobs();
            });
        }
    }
}

pub(super) struct Pending {
    pub(super) target: Target,
    pub(super) mode: FillMode,
    pub(super) generation: u64,
    pub(super) data_revision: u64,
    pub(super) inputs: Zeroizing<Vec<InputUnit>>,
    pub(super) password: Zeroizing<Vec<InputUnit>>,
    pub(super) tab_sent: Option<Instant>,
    pub(super) rollover_wait: Option<(RolloverState, Instant)>,
    pub(super) panel: usize,
    pub(super) started: Instant,
    pub(super) restored: Option<Instant>,
    pub(super) record: i64,
    pub(super) application: String,
}

pub(super) struct State {
    pub(super) session: Rc<RefCell<Session>>,
    pub(super) panel: usize,
    pub(super) minimized_at: Option<Instant>,
    pub(super) clock: Arc<LockClock>,
    pub(super) requested: Option<(ProtectedAction, u64, Instant)>,
    pub(super) request_serial: u64,
    pub(super) auth_cancel: Arc<AtomicBool>,
    pub(super) grant: Option<Grant>,
    pub(super) editor_verified: Option<(i64, u64)>,
    pub(super) editing_id: i64,
    pub(super) delete_request: u64,
    pub(super) deleting_ids: Vec<i64>,
    pub(super) account_checks: BTreeSet<i64>,
    pub(super) target: Option<Target>,
    pub(super) target_application: String,
    pub(super) target_title: WindowTitle,
    pub(super) csv_request: u64,
    pub(super) csv_import: Option<csv_import::Import>,
    pub(super) csv_ambiguous: Option<(csv_import::Import, csv_import::Import)>,
    pub(super) csv_cancel: Arc<AtomicBool>,
    pub(super) details_id: Option<i64>,
    pub(super) matches: Vec<i64>,
    pub(super) pending: Option<Pending>,
    pub(super) totp_timer: Timer,
    pub(super) totp_config: Option<TotpConfig>,
    pub(super) backup_paths: Vec<PathBuf>,
    pub(super) backup_checks: BTreeSet<PathBuf>,
    pub(super) backup_sources: Vec<PathBuf>,
    pub(super) context_record: Option<(i64, u64)>,
}

pub(super) fn window_id(ui: &AppWindow) -> Result<usize, String> {
    match ui
        .window()
        .window_handle()
        .window_handle()
        .map_err(|e| e.to_string())?
        .as_raw()
    {
        RawWindowHandle::Win32(handle) => Ok(handle.hwnd.get() as usize),
        _ => Err("无法获取 Windows 窗口句柄。".into()),
    }
}

pub(super) fn reset_secret_masks(ui: &AppWindow) {
    ui.set_details_password("".into());
    ui.set_secret_serial(ui.get_secret_serial().wrapping_add(1));
}

pub(super) fn clear_totp_runtime(ui: &AppWindow, state: &mut State) {
    state.totp_timer.stop();
    state.totp_config = None;
    ui.set_edit_totp_preview("".into());
    ui.set_edit_totp_remaining(0);
    ui.set_edit_totp_period(30);
    ui.set_edit_totp_error("".into());
    ui.set_details_totp_code("".into());
    ui.set_details_totp_remaining(0);
    ui.set_details_totp_period(30);
    ui.set_details_totp_revealed(false);
}

pub(super) fn clear_editor(ui: &AppWindow) {
    ui.set_editing(false);
    ui.set_edit_dirty(false);
    ui.set_discard_action(0);
    ui.set_edit_title("".into());
    ui.set_edit_user("".into());
    ui.set_edit_password("".into());
    ui.set_edit_category("".into());
    ui.set_edit_tags("".into());
    ui.set_edit_category_choice(0);
    ui.set_edit_tag_choice(0);
    ui.set_edit_url("".into());
    ui.set_edit_notes("".into());
    ui.set_edit_sensitive(false);
    ui.set_edit_totp_mode(0);
    ui.set_edit_totp_existing_digits(0);
    ui.set_edit_totp_input("".into());
    ui.set_edit_totp_preview("".into());
    ui.set_edit_totp_remaining(0);
    ui.set_edit_totp_period(30);
    ui.set_edit_totp_error("".into());
    reset_secret_masks(ui);
}

pub(super) fn clear_details(ui: &AppWindow) {
    ui.set_details_open(false);
    ui.set_details_title("".into());
    ui.set_details_sensitive(false);
    ui.set_details_user("".into());
    ui.set_details_has_password(false);
    ui.set_details_totp_digits(0);
    ui.set_details_totp_revealed(false);
    ui.set_details_totp_code("".into());
    ui.set_details_totp_remaining(0);
    ui.set_details_totp_period(30);
    ui.set_details_category("".into());
    ui.set_details_tags("".into());
    ui.set_details_url("".into());
    ui.set_details_notes("".into());
    reset_secret_masks(ui);
}

pub(super) fn clear_maintenance(ui: &AppWindow) {
    ui.set_context_open(false);
    clear_backup_list(ui);
    ui.set_maintenance_open(false);
    ui.set_backups_confirm(false);
    ui.set_current_master("".into());
    ui.set_new_master("".into());
    ui.set_new_confirmation("".into());
    reset_secret_masks(ui);
}

pub(super) fn clear_backup_list(ui: &AppWindow) {
    ui.set_backups_open(false);
    ui.set_backup_batch(false);
    ui.set_backup_checked(0);
    ui.set_backup_master("".into());
    ui.set_backup_confirm_mode(0);
    ui.set_selected_backup(-1);
    ui.set_backup_rows(ModelRc::new(VecModel::from(Vec::<BackupRow>::new())));
    reset_secret_masks(ui);
}

pub(super) fn refresh_backups(ui: &AppWindow, state: &mut State) -> Result<(), String> {
    let selected = usize::try_from(ui.get_selected_backup())
        .ok()
        .and_then(|i| state.backup_paths.get(i))
        .cloned();
    let session = state.session.borrow();
    let backups = maintenance::backup_list(&session.root, &session.path)?;
    let directory = settings::backup_directory(&session.root)?;
    ui.set_backup_directory_label(
        if directory != session.root.join("backups")
            && !settings::backup_folder_available(&directory)
        {
            format!("默认目录不可用：{}", directory.display())
        } else {
            format!("默认目录：{}", directory.display())
        }
        .into(),
    );
    let inactive = maintenance::inactive_vault_count(&session.root, &session.path);
    state
        .backup_checks
        .retain(|path| ui.get_backup_batch() && backups.iter().any(|backup| backup.path == *path));
    let rows: Vec<_> = backups
        .iter()
        .map(|entry| BackupRow {
            title: entry.kind.into(),
            date: platform::backup_time(entry.nanos).into(),
            detail: format!(
                "{:.1} KiB · {}",
                entry.bytes as f64 / 1024.0,
                entry.path.file_name().unwrap().to_string_lossy()
            )
            .into(),
            checked: state.backup_checks.contains(&entry.path),
        })
        .collect();
    state.backup_paths = backups.into_iter().map(|b| b.path).collect();
    state.backup_sources.clear();
    ui.set_backup_checked(state.backup_checks.len() as i32);
    ui.set_backup_rows(ModelRc::new(VecModel::from(rows)));
    ui.set_backup_count(state.backup_paths.len() as i32);
    ui.set_inactive_vault_count(inactive as i32);
    ui.set_selected_backup(if state.backup_paths.is_empty() {
        -1
    } else {
        selected
            .and_then(|path| state.backup_paths.iter().position(|p| p == &path))
            .unwrap_or(0) as i32
    });
    ui.set_backup_confirm_mode(0);
    ui.set_backup_master("".into());
    reset_secret_masks(ui);
    Ok(())
}

pub(super) fn rich(color: &str, text: &str, spans: &[(&str, bool)]) -> slint::StyledText {
    if !spans.iter().any(|(_, hit)| *hit) {
        return slint::StyledText::from_plain_text(text);
    }
    let markup: String = spans
        .iter()
        .map(|(part, hit)| {
            let escaped = windows_password_manager::search::highlighted_markdown("", part);
            if *hit {
                format!("<font color=\"{color}\">**{escaped}**</font>")
            } else {
                escaped
            }
        })
        .collect();
    slint::StyledText::from_markdown(&markup)
        .unwrap_or_else(|_| slint::StyledText::from_plain_text(text))
}

pub(super) fn highlighter(tokens: &[String], text: &str) -> Vec<(String, bool)> {
    if text.is_empty() {
        return Vec::new();
    }
    windows_password_manager::search::highlights_for_tokens(tokens, text)
}

pub(super) fn success(ui: &AppWindow, message: String) {
    ui.set_status(message.clone().into());
    ui.set_success_status(message.clone().into());
    let serial = ui.get_status_serial().wrapping_add(1);
    ui.set_status_serial(serial);
    let weak = ui.as_weak();
    Timer::single_shot(Duration::from_secs(4), move || {
        if let Some(ui) = weak.upgrade() {
            if ui.get_status_serial() == serial
                && ui.get_status_success()
                && ui.get_status().as_str() == message
            {
                ui.set_status("".into());
            }
        }
    });
}

pub(super) fn changed_options(
    current: &ModelRc<slint::SharedString>,
    placeholder: &str,
    options: &[String],
) -> Option<ModelRc<slint::SharedString>> {
    let values = || std::iter::once(placeholder).chain(options.iter().map(String::as_str));
    if current.row_count() == options.len() + 1
        && current
            .iter()
            .zip(values())
            .all(|(old, new)| old.as_str() == new)
    {
        return None;
    }
    Some(ModelRc::new(VecModel::from(
        values().map(Into::into).collect::<Vec<_>>(),
    )))
}

pub(super) fn refresh(ui: &AppWindow, state: &mut State) {
    let previously_selected = selected_id(ui, state);
    let mut session = state.session.borrow_mut();
    ui.set_blocked(session.working || session.auth_owner.is_some());
    let settings = state.clock.settings();
    ui.set_policy_label(
        format!(
            "{}空闲 {} 分钟锁定",
            if settings.source == IdleSource::Computer {
                "电脑"
            } else {
                "密码库"
            },
            settings.minutes
        )
        .into(),
    );
    ui.set_unlocked(session.is_unlocked());
    ui.set_working(session.working);
    ui.set_new_vault(!session.path.exists());
    ui.set_vault_path(session.path.to_string_lossy().as_ref().into());
    state.matches.clear();

    if let Err(message) = session.ensure_cache() {
        ui.set_status(message.into());
    }
    let application_usage = session
        .vault
        .as_ref()
        .map(|vault| vault.recent_for_application(&state.target_application))
        .transpose()
        .unwrap_or_else(|message| {
            ui.set_status(message.into());
            None
        })
        .unwrap_or_default();

    let query = ui.get_query();
    let empty_query = query.trim().is_empty();
    let suggest = ui.get_compact() && empty_query;
    let tokens = windows_password_manager::search::query_tokens(query.as_str());
    let (categories, tags, mut ranked) = if let Some(cache) = session.cache.as_ref() {
        if !cache
            .categories
            .iter()
            .any(|c| c == ui.get_category().as_str())
        {
            ui.set_category("".into());
        }
        if !cache.tags.iter().any(|t| t == ui.get_tag().as_str()) {
            ui.set_tag("".into());
        }
        let cat_str = ui.get_category();
        let tag_str = ui.get_tag();
        let ranked: Vec<_> = cache
            .entries
            .iter()
            .filter_map(|(record, prepared)| {
                prepared
                    .rank_tokens(
                        record,
                        tokens.as_deref()?,
                        cat_str.as_str(),
                        tag_str.as_str(),
                    )
                    .map(|score| {
                        let pinned = empty_query && record.pinned;
                        let title_score = if suggest {
                            state.target_title.score(&record.title, &record.url)
                        } else {
                            0
                        };
                        ((score, pinned, title_score), record.clone())
                    })
            })
            .collect();
        (cache.categories.clone(), cache.tags.clone(), ranked)
    } else {
        ui.set_category("".into());
        ui.set_tag("".into());
        (Vec::new(), Vec::new(), Vec::new())
    };
    let unlocked = session.is_unlocked();
    drop(session);

    if !unlocked {
        ui.set_account_batch(false);
        state.deleting_ids.clear();
        state.backup_paths.clear();
        state.backup_checks.clear();
        state.backup_sources.clear();
    }
    if !ui.get_account_batch() {
        state.account_checks.clear();
    }
    ui.set_account_checked(state.account_checks.len() as i32);

    ranked.sort_by(|(a_score, a), (b_score, b)| {
        b_score
            .cmp(a_score)
            .then_with(|| {
                application_usage
                    .get(&b.id)
                    .copied()
                    .unwrap_or(0)
                    .cmp(&application_usage.get(&a.id).copied().unwrap_or(0))
            })
            .then_with(|| b.last_used.cmp(&a.last_used))
            .then_with(|| a.title.cmp(&b.title))
            .then(a.id.cmp(&b.id))
    });

    let color = ui.get_match_color();
    let tokens = tokens.as_deref().unwrap_or_default();
    let compact = ui.get_compact();
    let mut rows = Vec::with_capacity(ranked.len());
    let mut shared_metadata = HashMap::new();
    let mut metadata_spans = |value: String| {
        Rc::clone(
            shared_metadata
                .entry(value.clone())
                .or_insert_with(|| Rc::new(highlighter(tokens, &value))),
        )
    };
    for ((_, _, title_score), record) in ranked {
        state.matches.push(record.id);
        let username = if record.sensitive {
            "用户名已隐藏".to_string()
        } else {
            record.username
        };
        let initial = record
            .title
            .trim()
            .chars()
            .next()
            .map(|c| c.to_ascii_uppercase().to_string())
            .unwrap_or_default();
        let mut row = EntryRow {
            title: record.title.as_str().into(),
            username: username.as_str().into(),
            sensitive: record.sensitive,
            pinned: record.pinned,
            has_totp: record.totp_digits.is_some(),
            initial: initial.into(),
            title_matched: title_score > 0 && !record.pinned,
            checked: state.account_checks.contains(&record.id),
            ..EntryRow::default()
        };
        if tokens.is_empty() {
            if !query.is_empty() {
                row.title_rich = slint::StyledText::from_plain_text(&record.title);
            }
            if compact {
                row.hint_rich = slint::StyledText::from_plain_text(&username);
                row.hint = row.username.clone();
            } else {
                let detail = match (record.category.is_empty(), record.tags.is_empty()) {
                    (_, true) => record.category,
                    (true, false) => record.tags,
                    (false, false) => format!("{} · {}", record.category, record.tags),
                };
                row.user_rich = slint::StyledText::from_plain_text(&username);
                row.detail_rich = slint::StyledText::from_plain_text(&detail);
                row.detail = detail.into();
            }
            rows.push(row);
            continue;
        }

        let username_spans = highlighter(if record.sensitive { &[] } else { tokens }, &username);
        let category = metadata_spans(record.category);
        let tags = metadata_spans(record.tags);
        let url = metadata_spans(record.url);
        let mut metadata = Vec::new();
        if compact {
            metadata.extend(
                username_spans
                    .iter()
                    .map(|(part, hit)| (part.as_str(), *hit)),
            );
        }
        for (label, field) in [("分类：", &category), ("标签：", &tags), ("网址：", &url)]
        {
            let matched = field.iter().any(|(_, hit)| *hit);
            if field.is_empty() || (!matched && (compact || label == "网址：")) {
                continue;
            }
            if !metadata.is_empty() {
                metadata.push((" · ", false));
            }
            if compact || label == "网址：" {
                metadata.push((label, false));
            }
            metadata.extend(field.iter().map(|(part, hit)| (part.as_str(), *hit)));
        }
        let meta_text: String = metadata.iter().map(|(part, _)| *part).collect();
        let meta_rich = rich(color.as_str(), &meta_text, &metadata);
        if compact {
            row.hint = meta_text.into();
            row.hint_rich = meta_rich;
        } else {
            let user = username_spans
                .iter()
                .map(|(part, hit)| (part.as_str(), *hit))
                .collect::<Vec<_>>();
            row.detail = meta_text.into();
            row.detail_rich = meta_rich;
            row.user_rich = rich(color.as_str(), &username, &user);
        }
        let title = highlighter(tokens, &record.title);
        let title_spans = title
            .iter()
            .map(|(part, hit)| (part.as_str(), *hit))
            .collect::<Vec<_>>();
        row.title_rich = rich(color.as_str(), &record.title, &title_spans);
        rows.push(row);
    }
    if !compact {
        if let Some(model) = changed_options(&ui.get_edit_categories(), "选择已有分类", &categories)
        {
            ui.set_edit_categories(model);
        }
        if let Some(model) = changed_options(&ui.get_edit_tag_options(), "添加已有标签", &tags)
        {
            ui.set_edit_tag_options(model);
        }
        if let Some(model) = changed_options(&ui.get_categories(), "全部分类", &categories) {
            ui.set_categories(model);
        }
        if let Some(model) = changed_options(&ui.get_tags(), "全部标签", &tags) {
            ui.set_tags(model);
        }
    }
    ui.set_category_index(
        categories
            .iter()
            .position(|s| s == ui.get_category().as_str())
            .map_or(0, |i| i as i32 + 1),
    );
    ui.set_tag_index(
        tags.iter()
            .position(|s| s == ui.get_tag().as_str())
            .map_or(0, |i| i as i32 + 1),
    );
    ui.set_entries(ModelRc::new(VecModel::from(rows)));
    ui.set_selected(
        previously_selected
            .and_then(|id| state.matches.iter().position(|&item| item == id))
            .map(|i| i as i32)
            .unwrap_or(if state.matches.is_empty() { -1 } else { 0 }),
    );
    ui.invoke_scroll_selected();
    ui.set_delete_confirm(false);
    if !unlocked {
        clear_totp_runtime(ui, state);
        clear_editor(ui);
        clear_details(ui);
        state.details_id = None;
        ui.set_master("".into());
        ui.set_confirmation("".into());
        reset_secret_masks(ui);
        ui.set_can_fill(false);
    }
}

pub(super) fn master_attempt_result<T>(session: &mut Session, result: Result<T, String>) -> Result<T, String> {
    match &result {
        Ok(_) => session.master_attempts.accepted(),
        Err(message) if message == windows_password_manager::vault::MASTER_REJECTED => {
            if let Some(wait) = session.master_attempts.rejected(Instant::now()) {
                return Err(format!("{message} {wait}"));
            }
        }
        Err(_) => {}
    }
    result
}

pub(super) fn selected_id(ui: &AppWindow, state: &State) -> Option<i64> {
    usize::try_from(ui.get_selected())
        .ok()
        .and_then(|i| state.matches.get(i).copied())
}

pub(super) enum JobResult {
    CsvParsed(u64, u64, Result<csv_import::ParsedCsv, String>),
    CsvImported {
        generation: u64,
        vault: Vault,
        result: Result<(usize, usize, Option<VaultCache>), String>,
    },
    WallpaperLoaded(u64, Result<Option<(wallpaper::WallpaperPixels, i32)>, String>),
    WallpaperImported(u64, Result<wallpaper::ImportedWallpaper, String>),
    Reset(Result<(), String>),
    Unlock(u64, Result<(Vault, Zeroizing<String>), String>),
    Maintenance(Result<String, String>),
    Backup {
        generation: u64,
        current_vault_master: bool,
        result: Result<BackupOutcome, String>,
    },
    Verify {
        panel: usize,
        serial: u64,
        generation: u64,
        master_password: bool,
        result: Result<(), String>,
    },
    UpdateCheck {
        serial: u64,
        manual: bool,
        result: Result<CheckOutcome, String>,
    },
    UpdateProgress {
        serial: u64,
        received: u64,
        total: u64,
    },
    UpdatePrepared {
        serial: u64,
        result: Result<PreparedUpdate, String>,
    },
}

pub(super) enum BackupOutcome {
    Restored(Vault, PathBuf, Zeroizing<String>),
    Deleted(usize),
}

pub(super) struct UpdateController {
    pub(super) available: Option<UpdateManifest>,
    pub(super) busy: bool,
    pub(super) cancel: Arc<AtomicBool>,
    pub(super) serial: u64,
    pub(super) pending_launch: Option<PreparedUpdate>,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(super) enum ClipboardState {
    #[default]
    Empty,
    Confirmed(ClipboardToken),
    PendingConfirm(PendingClipboard, Instant),
}

pub(super) fn try_clear_clipboard_state(state: &Cell<ClipboardState>) -> bool {
    match state.get() {
        ClipboardState::Empty => true,
        ClipboardState::Confirmed(token) => {
            if platform::clear_clipboard_if_matches(token) {
                state.set(ClipboardState::Empty);
                true
            } else {
                false
            }
        }
        ClipboardState::PendingConfirm(pending, started) => {
            match platform::try_confirm_clipboard(pending) {
                ClipboardConfirm::Confirmed(token) => {
                    if platform::clear_clipboard_if_matches(token) {
                        state.set(ClipboardState::Empty);
                        true
                    } else {
                        state.set(ClipboardState::Confirmed(token));
                        false
                    }
                }
                ClipboardConfirm::Replaced => {
                    state.set(ClipboardState::Empty);
                    true
                }
                ClipboardConfirm::Busy => {
                    if started.elapsed() > Duration::from_secs(5) {
                        state.set(ClipboardState::Empty);
                        true
                    } else {
                        false
                    }
                }
            }
        }
    }
}

pub(super) fn schedule_clipboard_clear(
    state: &Rc<Cell<ClipboardState>>,
    timer: &Rc<Timer>,
    delay: Duration,
) {
    timer.stop();
    if matches!(state.get(), ClipboardState::Empty) {
        return;
    }
    if delay.is_zero() && try_clear_clipboard_state(state) {
        return;
    }
    let state = state.clone();
    let timer_weak = Rc::downgrade(timer);
    let deadline = Instant::now() + delay;
    timer.start(TimerMode::Repeated, Duration::from_millis(100), move || {
        let done = match state.get() {
            ClipboardState::Empty => true,
            ClipboardState::Confirmed(token) => {
                if Instant::now() >= deadline && platform::clear_clipboard_if_matches(token) {
                    state.set(ClipboardState::Empty);
                    true
                } else {
                    false
                }
            }
            ClipboardState::PendingConfirm(pending, started) => {
                match platform::try_confirm_clipboard(pending) {
                    ClipboardConfirm::Confirmed(token) => {
                        state.set(ClipboardState::Confirmed(token));
                        if Instant::now() >= deadline && platform::clear_clipboard_if_matches(token)
                        {
                            state.set(ClipboardState::Empty);
                            true
                        } else {
                            false
                        }
                    }
                    ClipboardConfirm::Replaced => {
                        state.set(ClipboardState::Empty);
                        true
                    }
                    ClipboardConfirm::Busy => {
                        if started.elapsed() > Duration::from_secs(5) {
                            state.set(ClipboardState::Empty);
                            true
                        } else {
                            false
                        }
                    }
                }
            }
        };
        if done {
            if let Some(timer) = timer_weak.upgrade() {
                timer.stop();
            }
        }
    });
}

pub(super) fn start_update_check(
    main: &AppWindow,
    ctrl: &RefCell<UpdateController>,
    jobs: &JobDispatcher,
    manual: bool,
) {
    let mut c = ctrl.borrow_mut();
    if c.busy {
        return;
    }
    c.serial = c.serial.wrapping_add(1);
    let serial = c.serial;
    let cancel = Arc::new(AtomicBool::new(false));
    c.cancel = cancel.clone();
    c.busy = true;
    drop(c);

    main.set_update_checking(true);
    if manual {
        main.set_update_error("".into());
        main.set_update_status("".into());
        if main.get_settings_open() {
            main.set_status("".into());
        }
    }
    let jobs = jobs.clone();
    std::thread::spawn(move || {
        let result = update::check_for_updates(&cancel);
        jobs.send(JobResult::UpdateCheck {
            serial,
            manual,
            result,
        });
    });
}

pub(super) fn cancel_auth(ui: &AppWindow, state: &mut State) {
    state.auth_cancel.store(true, Ordering::SeqCst);
    state.request_serial = state.request_serial.wrapping_add(1);
    state.requested = None;
    state.grant = None;
    if state.session.borrow().auth_owner == Some(state.panel) {
        state.session.borrow_mut().auth_owner = None;
    }
    ui.set_verification_active(false);
    ui.set_verify_master("".into());
    ui.set_verification_label("".into());
    reset_secret_masks(ui);
}

pub(super) fn available(state: &State) -> bool {
    let session = state.session.borrow();
    session.vault.is_some() && !session.working && session.auth_owner.is_none()
}

pub(super) fn authorize(ui: &AppWindow, state: &mut State, action: ProtectedAction) -> bool {
    if !available(state) {
        ui.set_status("请先完成或取消当前验证。".into());
        return false;
    }
    let result = (|| {
        let session = state.session.borrow();
        let vault = session.vault.as_ref().unwrap();
        let (sensitive, title) = if let Some(id) = action.record() {
            (vault.is_sensitive(id)?, vault.title(id)?)
        } else {
            if action != ProtectedAction::Delete(state.delete_request)
                || state.deleting_ids.is_empty()
            {
                return Err("删除请求已失效，请重新选择。".into());
            }
            let sensitive = state
                .deleting_ids
                .iter()
                .try_fold(false, |sensitive, &id| {
                    vault.is_sensitive(id).map(|current| current || sensitive)
                })?;
            let title = if state.deleting_ids.len() == 1 {
                vault.title(state.deleting_ids[0])?
            } else {
                format!("已选 {} 个账号", state.deleting_ids.len())
            };
            (sensitive, title)
        };
        Ok::<_, String>((sensitive, title, session.generation))
    })();
    let (sensitive, title, generation) = match result {
        Ok(value) => value,
        Err(message) => {
            ui.set_status(message.into());
            return false;
        }
    };
    if !sensitive || action.allows_session_fill(ui.get_session_fill(), platform::session_unlocked) {
        state.grant = None;
        return true;
    }
    if Grant::consume(&mut state.grant, action, generation) {
        return true;
    }
    state.clock.touch();
    state.request_serial = state.request_serial.wrapping_add(1);
    state.auth_cancel = Arc::new(AtomicBool::new(false));
    state.requested = Some((action, generation, Instant::now()));
    state.session.borrow_mut().auth_owner = Some(state.panel);
    clear_totp_runtime(ui, state);
    reset_secret_masks(ui);
    ui.set_verification_active(true);
    ui.set_verify_source(0);
    ui.set_verify_master("".into());
    let operation = match action {
        ProtectedAction::View(_) => "查看账号详情",
        ProtectedAction::Edit(_) => "查看或编辑账号",
        ProtectedAction::Delete(_) => "删除账号",
        ProtectedAction::Fill(_, FillMode::Password) => "填入密码",
        ProtectedAction::Fill(_, FillMode::Username) => "填入用户名",
        ProtectedAction::Fill(_, FillMode::Both) => "连填用户名和密码",
        ProtectedAction::Fill(_, FillMode::Totp) => "填入两步验证码",
    };
    ui.set_verification_label(format!("{operation} · {title}").into());
    ui.set_status("".into());
    false
}

pub(super) fn clear_csv(ui: &AppWindow, state: &mut State) {
    state.csv_request = state.csv_request.wrapping_add(1);
    state.csv_cancel.store(true, Ordering::SeqCst);
    state.csv_import = None;
    state.csv_ambiguous = None;
    ui.set_csv_ambiguous(false);
    ui.set_csv_importing(false);
    ui.set_csv_invalid_totp(0);
    ui.set_csv_open(false);
}

pub(super) fn guard_draft(ui: &AppWindow, action: i32) -> bool {
    let settings_route =
        ui.get_settings_open() || (ui.get_about_open() && ui.get_about_from_settings());
    if settings_route {
        ui.invoke_cancel_recording();
    }
    let settings_draft = settings_route && ui.get_settings_dirty();
    if ui.get_unlocked() && ((ui.get_editing() && ui.get_edit_dirty()) || settings_draft) {
        ui.set_discard_settings(settings_draft);
        ui.set_discard_action(action);
        ui.invoke_focus_discard();
        true
    } else {
        false
    }
}

pub(super) fn hide_window(ui: &AppWindow, popup_watch: Option<&Timer>) -> Result<(), String> {
    if ui.get_compact() {
        if let Some(watch) = popup_watch {
            watch.stop();
        }
        let _ = platform::watch_popup(None);
    }
    ui.hide().map_err(|error| error.to_string())
}

pub(super) fn show_window(ui: &AppWindow, popup_watch: Option<&Timer>) -> Result<(), String> {
    ui.show().map_err(|error| error.to_string())?;
    if ui.get_compact() {
        platform::watch_popup(Some(window_id(ui)?))?;
        if let Some(watch) = popup_watch {
            watch.restart();
        }
    }
    Ok(())
}

pub(super) fn cancel(ui: &AppWindow, state: &mut State, timer: &Timer, popup_watch: Option<&Timer>) {
    state.clock.touch();
    timer.stop();
    cancel_auth(ui, state);
    state.editor_verified = None;
    ui.set_settings_open(false);
    ui.set_about_open(false);
    ui.set_context_open(false);
    ui.set_app_menu_open(false);
    clear_maintenance(ui);
    ui.set_account_batch(false);
    state.pending = None;
    state.deleting_ids.clear();
    state.backup_paths.clear();
    state.backup_checks.clear();
    state.backup_sources.clear();
    state.target = None;
    state.target_application.clear();
    state.target_title = WindowTitle::new("");
    state.details_id = None;
    clear_totp_runtime(ui, state);
    clear_details(ui);
    ui.set_busy(false);
    ui.set_can_fill(false);
    ui.set_target_label("".into());
    ui.set_target_detail(TargetDetail::default());
    ui.set_master("".into());
    ui.set_confirmation("".into());
    clear_editor(ui);
    let _ = hide_window(ui, popup_watch);
}

pub(super) fn report(ui: &AppWindow, state: &mut State, message: String, popup_watch: Option<&Timer>) {
    state.pending = None;
    state.target = None;
    ui.set_busy(false);
    ui.set_can_fill(false);
    ui.set_status(message.into());
    ui.set_target_label("本次填充已取消；请重新点击输入框并按呼出快捷键。".into());
    ui.set_target_detail(TargetDetail::default());
    let _ = show_window(ui, popup_watch);
    if let Ok(window) = window_id(ui) {
        platform::activate(window);
    }
    ui.invoke_focus_search();
}


pub(super) fn state_index(state: &RefCell<State>, id: i64) -> Option<usize> {
    state.borrow().matches.iter().position(|&item| item == id)
}

pub(super) fn current_session(state: &RefCell<State>) -> Rc<RefCell<Session>> {
    state.borrow().session.clone()
}
