use std::{
    cell::{Cell, RefCell},
    mem::{size_of, zeroed},
    ptr::null_mut,
    sync::{
        Arc,
        atomic::{AtomicUsize, Ordering},
        mpsc,
    },
    thread,
    time::Duration,
};
use windows_sys::Win32::{
    Foundation::*,
    System::{
        LibraryLoader::GetModuleHandleW,
        RemoteDesktop::*,
        SystemInformation::GetTickCount,
        Threading::{CreateMutexW, GetCurrentProcessId},
    },
    UI::{Input::KeyboardAndMouse::*, Shell::*, WindowsAndMessaging::*},
};

use windows_password_manager::shortcut::Shortcut;

use super::{Target, failure, show_error, trigger_keys_released, wide};

const POPUP_ESCAPE: u32 = WM_APP + 7;
const WATCH_POPUP: u32 = WM_APP + 8;
const SET_UNLOCKED: u32 = WM_APP + 9;
static NATIVE_WINDOW: AtomicUsize = AtomicUsize::new(0);

const HOTKEY: i32 = 1;
const CHANGE_SHORTCUT: u32 = WM_APP + 2;
const COMMIT_SHORTCUT: u32 = WM_APP + 3;
const ABORT_SHORTCUT: u32 = WM_APP + 4;
const RECORD_SHORTCUT: u32 = WM_APP + 5;
const STOP_NATIVE: u32 = WM_APP + 6;
const RECORD_TIMER: usize = 3;
const TRAY_MESSAGE: u32 = WM_APP + 1;
const IDLE_TIMER: usize = 2;
const OPEN: usize = 1;
const EXIT: usize = 2;

thread_local! {
    static ESCAPE_WINDOW: Cell<usize> = const { Cell::new(0) };
    static ESCAPE_POPUP: Cell<usize> = const { Cell::new(0) };
    static ESCAPE_HELD: Cell<bool> = const { Cell::new(false) };
}
unsafe extern "system" fn popup_escape_hook(code: i32, wparam: WPARAM, lparam: LPARAM) -> LRESULT {
    unsafe {
        if code >= 0 && (*(lparam as *const KBDLLHOOKSTRUCT)).vkCode == VK_ESCAPE as u32 {
            let down = wparam as u32 == WM_KEYDOWN || wparam as u32 == WM_SYSKEYDOWN;
            let up = wparam as u32 == WM_KEYUP || wparam as u32 == WM_SYSKEYUP;
            let consumed = ESCAPE_HELD.with(Cell::get);
            let popup = ESCAPE_POPUP.with(Cell::get) as HWND;
            if down && (consumed || (!popup.is_null() && IsWindowVisible(popup) != 0)) {
                if !consumed {
                    ESCAPE_HELD.with(|held| held.set(true));
                    ESCAPE_WINDOW.with(|window| {
                        PostMessageW(window.get() as HWND, POPUP_ESCAPE, 0, 0);
                    });
                }
                return 1;
            }
            if up && consumed {
                ESCAPE_HELD.with(|held| held.set(false));
                if popup.is_null() {
                    ESCAPE_WINDOW.with(|window| {
                        PostMessageW(window.get() as HWND, WATCH_POPUP, 0, 0);
                    });
                }
                return 1;
            }
        }
        CallNextHookEx(null_mut(), code, wparam, lparam)
    }
}

// A GUI test must never activate the user's running instance.
fn isolated_gui_test() -> bool {
    std::env::var_os("PASSWORD_MANAGER_DATA_DIR").is_some()
        && std::env::var("PASSWORD_MANAGER_TEST_RUN_KEY")
            .is_ok_and(|key| key.starts_with(r"Software\PasswordHelperTests\GUI-Readme-"))
}

fn event_class() -> Vec<u16> {
    wide(if isolated_gui_test() { "KeyisleReadmeEvents" } else { "PasswordManagerPrototypeEvents" })
}

pub fn watch_popup(popup: Option<usize>) -> Result<(), String> {
    unsafe {
        let mut window = NATIVE_WINDOW.load(Ordering::SeqCst) as HWND;
        if window.is_null() {
            window = FindWindowW(
                event_class().as_ptr(),
                event_class().as_ptr(),
            );
        }
        if window.is_null() {
            return Err("全局 Esc 服务不可用。".into());
        }
        let mut result = 0;
        if SendMessageTimeoutW(
            window,
            WATCH_POPUP,
            popup.unwrap_or(0),
            0,
            SMTO_BLOCK | SMTO_ABORTIFHUNG,
            250,
            &mut result,
        ) == 0
            || result == 0
        {
            return Err("无法启用悬浮框的全局 Esc，请使用关闭按钮，或回到悬浮框按 Esc。".into());
        }
        Ok(())
    }
}

pub enum Event {
    DismissPopup,
    Search(Option<Target>),
    Manage,
    Quit,
    Lock,
    ShortcutRecorded(Shortcut),
}
struct Context {
    notify: Box<dyn Fn(Event) + Send>,
    taskbar_message: u32,
    idle_notified: Cell<bool>,
    clock: Arc<windows_password_manager::security::LockClock>,
    shortcut: Cell<Shortcut>,
    hotkey_id: Cell<i32>,
    staged: Cell<Option<(Shortcut, i32)>>,
    recording: Cell<u8>,
    escape_hook: Cell<HHOOK>,
}

unsafe fn tray(window: HWND, action: u32) -> bool {
    unsafe {
        let mut data: NOTIFYICONDATAW = zeroed();
        data.cbSize = size_of::<NOTIFYICONDATAW>() as u32;
        data.hWnd = window;
        data.uID = 1;
        data.uFlags = NIF_MESSAGE | NIF_ICON | NIF_TIP;
        data.uCallbackMessage = TRAY_MESSAGE;
        data.hIcon = LoadImageW(
            GetModuleHandleW(null_mut()),
            1usize as *const u16,
            IMAGE_ICON,
            GetSystemMetrics(SM_CXSMICON),
            GetSystemMetrics(SM_CYSMICON),
            LR_SHARED,
        );
        if data.hIcon.is_null() {
            data.hIcon = LoadIconW(null_mut(), IDI_APPLICATION);
        }
        let tip = wide("Keyisle · 点击管理，右键退出");
        data.szTip[..tip.len()].copy_from_slice(&tip);
        Shell_NotifyIconW(action, &data) != 0
    }
}

// Cancel only our native modal dialogs; querying a Slint window title here can block its UI thread.
fn close_file_dialogs() {
    unsafe extern "system" fn visit(window: HWND, _: LPARAM) -> i32 {
        unsafe {
            let mut process = 0;
            GetWindowThreadProcessId(window, &mut process);
            if process == GetCurrentProcessId() {
                let mut class = [0u16; 32];
                let count = GetClassNameW(window, class.as_mut_ptr(), class.len() as i32);
                if String::from_utf16_lossy(&class[..count.max(0) as usize]) == "#32770" {
                    PostMessageW(window, WM_CLOSE, 0, 0);
                }
            }
            1
        }
    }
    unsafe {
        EnumWindows(Some(visit), 0);
    }
}

fn notify_lock(context: &Context) {
    (context.notify)(Event::Lock);
    close_file_dialogs();
}

unsafe extern "system" fn window_proc(
    window: HWND,
    message: u32,
    wparam: WPARAM,
    lparam: LPARAM,
) -> LRESULT {
    unsafe {
        if message == WM_NCCREATE {
            let create = &*(lparam as *const CREATESTRUCTW);
            SetWindowLongPtrW(window, GWLP_USERDATA, create.lpCreateParams as isize);
        }
        let context = GetWindowLongPtrW(window, GWLP_USERDATA) as *const Context;
        if !context.is_null() {
            let context = &*context;
            if message == context.taskbar_message {
                tray(window, NIM_ADD);
                return 0;
            }
            match message {
                WATCH_POPUP => {
                    ESCAPE_WINDOW.with(|value| value.set(window as usize));
                    ESCAPE_POPUP.with(|value| value.set(wparam));
                    if wparam != 0 && context.escape_hook.get().is_null() {
                        let hook = SetWindowsHookExW(
                            WH_KEYBOARD_LL,
                            Some(popup_escape_hook),
                            GetModuleHandleW(null_mut()),
                            0,
                        );
                        if hook.is_null() {
                            return 0;
                        }
                        context.escape_hook.set(hook);
                    } else if wparam == 0 && !ESCAPE_HELD.with(Cell::get) {
                        let hook = context.escape_hook.replace(null_mut());
                        if !hook.is_null() {
                            UnhookWindowsHookEx(hook);
                        }
                    }
                    return 1;
                }
                POPUP_ESCAPE => {
                    (context.notify)(Event::DismissPopup);
                    return 0;
                }
                RECORD_SHORTCUT => {
                    context.recording.set(if wparam != 0 { 1 } else { 2 });
                    if wparam != 0 {
                        KillTimer(window, RECORD_TIMER);
                    } else {
                        SetTimer(window, RECORD_TIMER, 20, None);
                    }
                    return 0;
                }
                WM_TIMER if wparam == RECORD_TIMER => {
                    if trigger_keys_released() {
                        context.recording.set(0);
                        KillTimer(window, RECORD_TIMER);
                    }
                    return 0;
                }
                COMMIT_SHORTCUT => {
                    if let Some((shortcut, id)) = context.staged.take() {
                        if context.hotkey_id.get() != 0 {
                            UnregisterHotKey(window, context.hotkey_id.get());
                        }
                        context.hotkey_id.set(id);
                        context.shortcut.set(shortcut);
                    }
                    return 0;
                }
                ABORT_SHORTCUT => {
                    if let Some((_, id)) = context.staged.take() {
                        UnregisterHotKey(window, id);
                    }
                    return 0;
                }
                SET_UNLOCKED => {
                    if wparam != 0 {
                        context.idle_notified.set(false);
                        SetTimer(window, IDLE_TIMER, 1000, None);
                    } else {
                        context.idle_notified.set(true);
                        KillTimer(window, IDLE_TIMER);
                    }
                    return 0;
                }
                WM_TIMER if wparam == IDLE_TIMER => {
                    if idle_expired(&context.clock) {
                        if !context.idle_notified.replace(true) {
                            notify_lock(context);
                        }
                    } else {
                        context.idle_notified.set(false);
                    }
                    return 0;
                }
                CHANGE_SHORTCUT => {
                    let shortcut = Shortcut {
                        modifiers: wparam as u32,
                        key: lparam as u32,
                    };
                    if !shortcut.valid() {
                        return 3;
                    }
                    if shortcut == context.shortcut.get() && context.hotkey_id.get() != 0 {
                        return 0;
                    }
                    let next_id = if context.hotkey_id.get() == HOTKEY {
                        HOTKEY + 1
                    } else {
                        HOTKEY
                    };
                    if RegisterHotKey(
                        window,
                        next_id,
                        shortcut.modifiers | MOD_NOREPEAT,
                        shortcut.key,
                    ) == 0
                    {
                        return 1;
                    }
                    context.staged.set(Some((shortcut, next_id)));
                    return 0;
                }
                WM_HOTKEY if wparam == context.hotkey_id.get() as usize => {
                    if context.recording.get() != 0 {
                        if context.recording.get() == 1 {
                            (context.notify)(Event::ShortcutRecorded(context.shortcut.get()));
                        }
                        return 0;
                    }
                    // Capture before the Slint window takes foreground focus.
                    (context.notify)(Event::Search(Target::capture()));
                    return 0;
                }
                TRAY_MESSAGE => {
                    match lparam as u32 {
                        WM_LBUTTONUP => (context.notify)(Event::Manage),
                        WM_RBUTTONUP => {
                            let menu = CreatePopupMenu();
                            AppendMenuW(menu, MF_STRING, OPEN, wide("打开主界面").as_ptr());
                            AppendMenuW(menu, MF_STRING, EXIT, wide("退出").as_ptr());
                            let mut point: POINT = zeroed();
                            GetCursorPos(&mut point);
                            SetForegroundWindow(window);
                            let choice = TrackPopupMenu(
                                menu,
                                TPM_RETURNCMD | TPM_NONOTIFY,
                                point.x,
                                point.y,
                                0,
                                window,
                                null_mut(),
                            );
                            DestroyMenu(menu);
                            PostMessageW(window, WM_NULL, 0, 0);
                            if choice as usize == OPEN {
                                (context.notify)(Event::Manage);
                            }
                            if choice as usize == EXIT {
                                close_file_dialogs();
                                (context.notify)(Event::Quit);
                            }
                        }
                        _ => (),
                    }
                    return 0;
                }
                WM_WTSSESSION_CHANGE
                    if wparam as u32 == WTS_SESSION_LOCK
                        || wparam as u32 == WTS_SESSION_LOGOFF
                        || wparam as u32 == WTS_REMOTE_DISCONNECT
                        || wparam as u32 == WTS_CONSOLE_DISCONNECT =>
                {
                    if context.clock.lock_on_system_events() {
                        notify_lock(context);
                    }
                    return 0;
                }
                WM_POWERBROADCAST if wparam as u32 == PBT_APMSUSPEND => {
                    if context.clock.lock_on_system_events() {
                        notify_lock(context);
                    }
                    return 1;
                }
                STOP_NATIVE => {
                    close_file_dialogs();
                    PostQuitMessage(0);
                    return 0;
                }
                WM_CLOSE => {
                    close_file_dialogs();
                    (context.notify)(Event::Quit);
                    return 0;
                }
                _ => (),
            }
        }
        DefWindowProcW(window, message, wparam, lparam)
    }
}

pub struct Native {
    window: usize,
    worker: RefCell<Option<thread::JoinHandle<()>>>,
    pub shortcut_registered: bool,
}

impl Native {
    pub fn prepare_shortcut(&self, shortcut: Shortcut) -> Result<(), String> {
        if !shortcut.valid() {
            return Err("快捷键无效。".into());
        }
        match unsafe {
            SendMessageW(
                self.window as HWND,
                CHANGE_SHORTCUT,
                shortcut.modifiers as usize,
                shortcut.key as isize,
            )
        } {
            0 => Ok(()),
            1 => Err("快捷键已被占用或由系统保留，原快捷键保持有效。".into()),
            _ => Err("快捷键无效。".into()),
        }
    }
    pub fn commit_shortcut(&self) {
        unsafe {
            SendMessageW(self.window as HWND, COMMIT_SHORTCUT, 0, 0);
        }
    }
    pub fn abort_shortcut(&self) {
        unsafe {
            SendMessageW(self.window as HWND, ABORT_SHORTCUT, 0, 0);
        }
    }
    pub fn record_shortcut(&self, active: bool) {
        unsafe {
            SendMessageW(self.window as HWND, RECORD_SHORTCUT, active as usize, 0);
        }
    }
    pub fn set_unlocked(&self, unlocked: bool) {
        unsafe {
            PostMessageW(self.window as HWND, SET_UNLOCKED, unlocked as usize, 0);
        }
    }
    pub fn start(
        clock: Arc<windows_password_manager::security::LockClock>,
        root: std::path::PathBuf,
        notify: impl Fn(Event) + Send + 'static,
    ) -> Result<Option<Self>, String> {
        let shortcut = if windows_password_manager::maintenance::reset_pending(&root) {
            Shortcut::default()
        } else {
            Shortcut::load(&root)?
        };
        let (sender, receiver) = mpsc::sync_channel(1);
        let worker = thread::spawn(move || unsafe {
            let mutex = CreateMutexW(
                null_mut(),
                0,
                wide(if isolated_gui_test() {
                    r"Local\KeyisleReadme"
                } else {
                    r"Local\WindowsPasswordManagerPrototype"
                }).as_ptr(),
            );
            if mutex.is_null() {
                let _ = sender.send(Err(failure("无法创建单实例锁")));
                return;
            }
            if GetLastError() == ERROR_ALREADY_EXISTS {
                CloseHandle(mutex);
                let mut opened = false;
                for _ in 0..40 {
                    let existing = FindWindowW(
                        event_class().as_ptr(),
                        event_class().as_ptr(),
                    );
                    if !existing.is_null() {
                        let mut process = 0;
                        GetWindowThreadProcessId(existing, &mut process);
                        AllowSetForegroundWindow(process);
                        opened =
                            PostMessageW(existing, TRAY_MESSAGE, 0, WM_LBUTTONUP as isize) != 0;
                        break;
                    }
                    thread::sleep(Duration::from_millis(50));
                }
                let _ = sender.send(if opened {
                    Ok(None)
                } else {
                    Err("已有实例正在启动，请稍后再打开。".into())
                });
                return;
            }
            let instance = GetModuleHandleW(null_mut());
            let class_name = event_class();
            let class = WNDCLASSW {
                lpfnWndProc: Some(window_proc),
                hInstance: instance,
                lpszClassName: class_name.as_ptr(),
                ..zeroed()
            };
            if RegisterClassW(&class) == 0 {
                let _ = sender.send(Err(failure("无法注册窗口类")));
                CloseHandle(mutex);
                return;
            }
            let mut context = Box::new(Context {
                notify: Box::new(notify),
                taskbar_message: RegisterWindowMessageW(wide("TaskbarCreated").as_ptr()),
                idle_notified: Cell::new(false),
                clock,
                shortcut: Cell::new(shortcut),
                hotkey_id: Cell::new(HOTKEY),
                staged: Cell::new(None),
                recording: Cell::new(0),
                escape_hook: Cell::new(null_mut()),
            });
            let window = CreateWindowExW(
                WS_EX_TOOLWINDOW,
                class_name.as_ptr(),
                class_name.as_ptr(),
                WS_OVERLAPPED,
                0,
                0,
                0,
                0,
                null_mut(),
                null_mut(),
                instance,
                (&mut *context as *mut Context).cast(),
            );
            if window.is_null() {
                let _ = sender.send(Err(failure("无法创建事件窗口")));
                CloseHandle(mutex);
                return;
            }
            NATIVE_WINDOW.store(window as usize, Ordering::SeqCst);
            let registered = RegisterHotKey(
                window,
                HOTKEY,
                shortcut.modifiers | MOD_NOREPEAT,
                shortcut.key,
            ) != 0;
            if !registered {
                context.hotkey_id.set(0);
            }
            if !tray(window, NIM_ADD) {
                let _ = sender.send(Err(failure("无法创建托盘图标")));
                NATIVE_WINDOW.store(0, Ordering::SeqCst);
                UnregisterHotKey(window, context.hotkey_id.get());
                DestroyWindow(window);
                CloseHandle(mutex);
                return;
            }
            if WTSRegisterSessionNotification(window, NOTIFY_FOR_THIS_SESSION) == 0 {
                let _ = sender.send(Err(failure("无法注册系统锁屏通知")));
                NATIVE_WINDOW.store(0, Ordering::SeqCst);
                tray(window, NIM_DELETE);
                UnregisterHotKey(window, context.hotkey_id.get());
                DestroyWindow(window);
                CloseHandle(mutex);
                return;
            }
            let _ = sender.send(Ok(Some((window as usize, registered))));
            let mut message: MSG = zeroed();
            loop {
                let result = GetMessageW(&mut message, null_mut(), 0, 0);
                if result <= 0 {
                    if result < 0 {
                        show_error(&failure("Windows 消息循环失败"));
                        (context.notify)(Event::Quit);
                    }
                    break;
                }
                TranslateMessage(&message);
                DispatchMessageW(&message);
            }
            if !context.escape_hook.get().is_null() {
                UnhookWindowsHookEx(context.escape_hook.get());
            }
            ESCAPE_POPUP.with(|popup| popup.set(0));
            NATIVE_WINDOW.store(0, Ordering::SeqCst);
            KillTimer(window, IDLE_TIMER);
            WTSUnRegisterSessionNotification(window);
            tray(window, NIM_DELETE);
            UnregisterHotKey(window, context.hotkey_id.get());
            DestroyWindow(window);
            UnregisterClassW(class_name.as_ptr(), instance);
            CloseHandle(mutex);
        });
        match receiver
            .recv()
            .map_err(|_| "Windows 事件线程启动失败。".to_string())?
        {
            Ok(Some((window, registered))) => Ok(Some(Self {
                window,
                worker: RefCell::new(Some(worker)),
                shortcut_registered: registered,
            })),
            Ok(None) => {
                let _ = worker.join();
                Ok(None)
            }
            Err(error) => {
                let _ = worker.join();
                Err(error)
            }
        }
    }
}

impl Native {
    pub fn stop(&self) {
        if let Some(worker) = self.worker.borrow_mut().take() {
            unsafe {
                PostMessageW(self.window as HWND, STOP_NATIVE, 0, 0);
            }
            let _ = worker.join();
        }
    }
}
impl Drop for Native {
    fn drop(&mut self) {
        self.stop();
    }
}

pub fn idle_expired(clock: &windows_password_manager::security::LockClock) -> bool {
    unsafe {
        let mut info = LASTINPUTINFO {
            cbSize: size_of::<LASTINPUTINFO>() as u32,
            dwTime: 0,
        };
        if GetLastInputInfo(&mut info) == 0 {
            return clock.expired(None);
        }
        let mut process = 0;
        GetWindowThreadProcessId(GetForegroundWindow(), &mut process);
        clock.observe_input(info.dwTime, process == GetCurrentProcessId());
        clock.expired(Some(GetTickCount().wrapping_sub(info.dwTime) / 1000))
    }
}
