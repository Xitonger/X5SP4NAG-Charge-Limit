#![windows_subsystem = "windows"]
//! X5SP4NAG-Charge-Limit：无主窗口，只挂系统托盘的电池充电上限小工具。
//!
//! 事件驱动：GetMessageW 循环 + 60 秒 WM_TIMER（每 5 次顺带刷新显示）
//! + WM_POWERBROADCAST（插拔电）。没有轮询线程、没有忙等。

mod autostart;
mod config;
mod ec;
mod icon;
mod log;

use config::Target;
use std::cell::RefCell;
use std::mem::size_of;
use windows::Win32::Foundation::{CloseHandle, GetLastError, ERROR_ALREADY_EXISTS, HANDLE};
use windows::Win32::System::Threading::CreateMutexW;
struct Instance(HANDLE);
impl Drop for Instance {
    fn drop(&mut self) {
        unsafe {
            let _ = CloseHandle(self.0);
        }
    }
}
const VERIFY: usize = 2;

use windows::core::{w, HSTRING, PCWSTR};
use windows::Win32::Foundation::{HINSTANCE, HWND, LPARAM, LRESULT, POINT, WPARAM};
use windows::Win32::System::LibraryLoader::GetModuleHandleW;
use windows::Win32::System::Power::{GetSystemPowerStatus, SYSTEM_POWER_STATUS};
use windows::Win32::UI::Shell::{
    Shell_NotifyIconW, NIF_ICON, NIF_INFO, NIF_MESSAGE, NIF_TIP, NIIF_ERROR, NIIF_INFO, NIM_ADD,
    NIM_DELETE, NIM_MODIFY, NOTIFYICONDATAW,
};
use windows::Win32::UI::WindowsAndMessaging::{
    AppendMenuW, CreatePopupMenu, CreateWindowExW, DefWindowProcW, DestroyIcon, DestroyMenu,
    DestroyWindow, DispatchMessageW, GetCursorPos, GetMessageW, KillTimer, PostMessageW,
    PostQuitMessage, RegisterClassExW, RegisterWindowMessageW, SetForegroundWindow, SetTimer,
    TrackPopupMenu, TranslateMessage, HICON, HMENU, MENU_ITEM_FLAGS, MF_CHECKED, MF_SEPARATOR,
    MF_STRING, MSG, TPM_BOTTOMALIGN, TPM_LEFTALIGN, TPM_RIGHTBUTTON, WINDOW_EX_STYLE, WINDOW_STYLE,
    WM_APP, WM_COMMAND, WM_CONTEXTMENU, WM_DESTROY, WM_LBUTTONDBLCLK, WM_LBUTTONUP, WM_NULL,
    WM_POWERBROADCAST, WM_RBUTTONUP, WM_TIMER, WNDCLASSEXW, SM_CXSMICON, SetProcessDPIAware,
};
use windows::Win32::UI::HiDpi::{
    GetDpiForSystem, GetDpiForWindow, GetSystemMetricsForDpi, SetProcessDpiAwarenessContext,
    DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2,
};
use windows::Win32::UI::Input::Ime::{ImmDisableIME, ImmDisableTextFrameService};

const WM_TRAY: u32 = WM_APP + 1;
const TIMER_REFRESH: usize = 1;
/// 每 60 秒一次：校验 0x07B9，每第 5 次（5 分钟）再刷新 tooltip
const TICK_MS: u32 = 60 * 1000;
const TICKS_PER_REFRESH: u32 = 5;
const LIMITS: [u8; 6] = [50, 60, 70, 80, 90, 100];
const IDM_LIMIT_BASE: u32 = 1000;
const IDM_AUTOSTART: u32 = 2001;
const IDM_EXIT: u32 = 2002;

struct Ctx {
    hwnd: HWND,
    hicon: HICON,
    tick: u32,
    limit: Option<u8>,
    pct: Option<u8>,
    ac: bool,
    charging: bool,
    target: Target,
    autostart: bool,
    retry: Retry,
    pending: Option<Pending>,
    reads: ReadHealth,
    taskbar_msg: u32,
    tray_added: bool,
}

// Rust 1.100 在 Windows 上对已使用 const 的宏展开仍发出此提示。
#[allow(clippy::missing_const_for_thread_local)]
mod context {
    use super::*;
    thread_local! {
        pub(super) static CTX: RefCell<Option<Ctx>> = const { RefCell::new(None) };
    }
}
use context::CTX;
fn with_ctx<R>(f: impl FnOnce(&mut Ctx) -> R) -> Option<R> {
    CTX.with(|cell| cell.borrow_mut().as_mut().map(f))
}

fn is_null_hwnd(h: HWND) -> bool {
    h.0.is_null()
}

// ---------------------------------------------------------------- 状态读取

fn power_status() -> (Option<u8>, bool, bool) {
    let mut status = SYSTEM_POWER_STATUS::default();
    if unsafe { GetSystemPowerStatus(&mut status) }.is_err() {
        return (None, false, false);
    }
    let pct = if status.BatteryLifePercent == 255 {
        None
    } else {
        Some(status.BatteryLifePercent)
    };
    let ac = status.ACLineStatus == 1;
    let charging = status.BatteryFlag != 255 && (status.BatteryFlag & 8) != 0;
    (pct, ac, charging)
}

fn tooltip_text(pct: Option<u8>, ac: bool, charging: bool, limit: Option<u8>) -> String {
    let power = match pct {
        Some(v) => format!("{}%", v),
        None => "电池 —".to_string(),
    };
    let state = if !ac {
        "放电中"
    } else if charging {
        "充电中"
    } else {
        "已停充"
    };
    let Some(limit) = limit else {
        return format!("{} · {} · 上限未知", power, state);
    };
    if limit >= 100 {
        format!("{} · {}", power, state)
    } else {
        format!("{} · {} · 上限{}%", power, state, limit)
    }
}

/// 托盘小图标的 DPI：优先窗口所在显示器，窗口还不可见时用系统 DPI。
fn current_dpi(hwnd: HWND) -> u32 {
    unsafe {
        let window = GetDpiForWindow(hwnd);
        let system = GetDpiForSystem();
        let dpi = if window > system { window } else { system };
        if dpi >= 96 {
            dpi
        } else {
            96
        }
    }
}

/// 高 DPI 下按 GetSystemMetricsForDpi(SM_CXSMICON) 出图，不固定 16px。
fn icon_size(dpi: u32) -> i32 {
    unsafe { GetSystemMetricsForDpi(SM_CXSMICON, dpi).max(16) }
}

fn notification(hwnd: HWND) -> NOTIFYICONDATAW {
    NOTIFYICONDATAW {
        cbSize: size_of::<NOTIFYICONDATAW>() as u32,
        hWnd: hwnd,
        uID: 1,
        ..Default::default()
    }
}
fn refresh() {
    let (pct, ac, charging) = power_status();
    let limit = ec::read_limit().map(display_limit);
    let Some(hwnd) = with_ctx(|c| c.hwnd) else {
        return;
    };
    let size = icon_size(current_dpi(hwnd));
    let Some((new_icon, old_icon, tray_added)) = with_ctx(|c| {
        c.pct = pct;
        c.ac = ac;
        c.charging = charging;
        c.limit = limit;
        let fresh = icon::create(pct, ac && !charging, size);
        let old = c.hicon;
        if let Some(h) = fresh {
            c.hicon = h;
        }
        (c.hicon, old, c.tray_added)
    }) else {
        return;
    };
    if is_null_hwnd(hwnd) {
        return;
    }

    let tip = tooltip_text(pct, ac, charging, limit);
    let mut nid = notification(hwnd);
    nid.uFlags = if tray_added {
        NIF_ICON | NIF_TIP
    } else {
        NIF_MESSAGE | NIF_ICON | NIF_TIP
    };
    nid.uCallbackMessage = WM_TRAY;
    nid.hIcon = new_icon;
    copy_wide(&mut nid.szTip, &tip);
    let r = unsafe { Shell_NotifyIconW(if tray_added { NIM_MODIFY } else { NIM_ADD }, &nid) };
    if !tray_added && r.as_bool() {
        with_ctx(|c| c.tray_added = true);
        log::write("tray icon added");
    }
    if !old_icon.0.is_null() && old_icon.0 != new_icon.0 {
        unsafe {
            let _ = DestroyIcon(old_icon);
        }
    }
}

fn copy_wide(buf: &mut [u16], text: &str) {
    let mut n = 0usize;
    for ch in text.encode_utf16() {
        if n + 1 >= buf.len() {
            break;
        }
        buf[n] = ch;
        n += 1;
    }
    buf[n] = 0;
}

// ---------------------------------------------------------------- 气泡 / 菜单

fn balloon(title: &str, text: &str, error: bool) {
    let hwnd = with_ctx(|c| c.hwnd).unwrap_or(HWND(std::ptr::null_mut()));
    if is_null_hwnd(hwnd) {
        return;
    }
    let mut nid = notification(hwnd);
    nid.uFlags = NIF_INFO;
    nid.dwInfoFlags = if error { NIIF_ERROR } else { NIIF_INFO };
    nid.Anonymous.uTimeout = 4000;
    copy_wide(&mut nid.szInfoTitle, title);
    copy_wide(&mut nid.szInfo, text);
    let shown = unsafe { Shell_NotifyIconW(NIM_MODIFY, &nid) }.as_bool();
    log::write(&format!("balloon '{}' shown={}", title, shown));
}

fn append_item(menu: HMENU, flags: MENU_ITEM_FLAGS, id: usize, text: &str) {
    let s = HSTRING::from(text);
    unsafe {
        let _ = AppendMenuW(menu, flags, id, PCWSTR::from_raw(s.as_ptr()));
    }
}

fn menu_flags(checked: bool) -> MENU_ITEM_FLAGS {
    MENU_ITEM_FLAGS(MF_STRING.0 | if checked { MF_CHECKED.0 } else { 0 })
}

fn show_menu() {
    refresh(); // 托盘交互时才读 EC，勾选项才准

    let Some((hwnd, limit, autostart_on)) = with_ctx(|c| (c.hwnd, c.limit, c.autostart)) else {
        return;
    };
    if is_null_hwnd(hwnd) {
        return;
    }

    unsafe {
        let Ok(menu) = CreatePopupMenu() else {
            return;
        };
        for pct in LIMITS {
            append_item(
                menu,
                menu_flags(Some(pct) == limit),
                (IDM_LIMIT_BASE as usize) + pct as usize,
                &format!("{}%", pct),
            );
        }
        append_item(menu, MF_SEPARATOR, 0, "");
        append_item(
            menu,
            menu_flags(autostart_on),
            IDM_AUTOSTART as usize,
            "开机自动启动",
        );
        append_item(menu, MF_STRING, IDM_EXIT as usize, "退出");

        let mut pt = POINT::default();
        let _ = GetCursorPos(&mut pt);
        let _ = SetForegroundWindow(hwnd);
        let _ = TrackPopupMenu(
            menu,
            TPM_LEFTALIGN | TPM_RIGHTBUTTON | TPM_BOTTOMALIGN,
            pt.x,
            pt.y,
            Some(0),
            hwnd,
            None,
        );
        let _ = PostMessageW(Some(hwnd), WM_NULL, WPARAM(0), LPARAM(0));
        let _ = DestroyMenu(menu);
    }
}

// ---------------------------------------------------------------- 设置上限

fn display_limit(v: u8) -> u8 {
    if v == 0 {
        100
    } else {
        v
    }
}
fn raw_limit(v: u8) -> u8 {
    if v == 100 {
        0
    } else {
        v
    }
}
#[derive(Default)]
struct Retry {
    failures: u32,
    skip: u32,
}
impl Retry {
    fn failed(&mut self) {
        self.failures = self.failures.saturating_add(1);
        self.skip = (1 << self.failures.min(5)) - 1;
    }
    fn ready(&mut self) -> bool {
        if self.skip == 0 {
            return true;
        }
        self.skip -= 1;
        false
    }
}
fn persist() -> bool {
    if let Some((Target::Known(n), auto)) = with_ctx(|c| (c.target, c.autostart)) {
        if let Err(e) = config::save(n, auto) {
            log::write(&format!("save failed: {e}"));
            balloon(
                "保存失败",
                "当前上限仅在本次运行中生效，请检查配置文件写入权限",
                true,
            );
            return false;
        }
        return true;
    }
    false
}
fn failure(manual: bool, reason: &str) {
    log::write(reason);
    if manual {
        balloon("设置失败", reason, true);
    } else if with_ctx(|c| {
        c.retry.failed();
        c.retry.failures
    }) == Some(3)
    {
        balloon("限充守护", "连续三次设置失败，已降低重试频率", true);
    }
    refresh();
}

#[derive(Clone, Copy)]
struct Pending {
    pct: u8,
    manual: bool,
    attempts: u8,
    exit: bool,
}
#[derive(PartialEq, Debug, Clone, Copy)]
enum Check {
    Wait,
    Confirmed,
    Failed,
}
impl Pending {
    fn new(pct: u8, manual: bool) -> Self {
        Self {
            pct,
            manual,
            attempts: 0,
            exit: false,
        }
    }
    fn check(&mut self, raw: Option<u8>) -> Check {
        self.attempts += 1;
        if raw == Some(raw_limit(self.pct)) {
            Check::Confirmed
        } else if self.manual && self.attempts < 3 {
            Check::Wait
        } else {
            Check::Failed
        }
    }
    fn finish(self, result: Check, old: Target) -> Target {
        if result == Check::Confirmed {
            Target::Known(self.pct)
        } else if self.manual {
            Target::Invalid
        } else {
            old
        }
    }
}
#[derive(Default)]
struct ReadHealth(u8);
impl ReadHealth {
    fn observe(&mut self, actual: Option<u8>) -> bool {
        if actual.is_some() {
            self.0 = 0;
        } else {
            self.0 = self.0.saturating_add(1);
        }
        self.0 == 3
    }
}
fn schedule(hwnd: HWND, delay: u32) {
    if unsafe { SetTimer(Some(hwnd), VERIFY, delay, None) } == 0 {
        std::thread::sleep(std::time::Duration::from_millis(delay.into()));
        verify(hwnd);
    }
}
fn apply_limit(pct: u8, manual: bool) {
    let Some((hwnd, None)) = with_ctx(|c| (c.hwnd, c.pending)) else {
        if manual {
            balloon("正在校验", "请稍后重新选择上限", true);
        }
        return;
    };
    if !LIMITS.contains(&pct) {
        return;
    }
    if manual {
        if let Err(e) = config::begin_change() {
            log::write(&format!("marker error: {e}"));
            balloon("设置失败", "无法记录待校验状态，未写入 EC", true);
            return;
        }
        with_ctx(|c| c.target = Target::Invalid);
    }
    let raw = raw_limit(pct);
    log::write(&format!("apply {pct}% -> 0x07B9={raw}"));
    if !ec::write_limit(raw.into()) {
        failure(
            manual,
            if manual {
                "写入失败，已暂停守护，请重新选择上限"
            } else {
                "EC 写入失败"
            },
        );
        return;
    }
    with_ctx(|c| c.pending = Some(Pending::new(pct, manual)));
    schedule(hwnd, 300);
}
fn verify(hwnd: HWND) {
    unsafe {
        let _ = KillTimer(Some(hwnd), VERIFY);
    }
    let Some(Some(mut pending)) = with_ctx(|c| c.pending) else {
        return;
    };
    let actual = ec::read_limit();
    let result = pending.check(actual);
    if result == Check::Wait {
        with_ctx(|c| c.pending = Some(pending));
        schedule(hwnd, if pending.attempts == 1 { 700 } else { 1500 });
        return;
    }
    with_ctx(|c| {
        c.pending = None;
        c.target = pending.finish(result, c.target);
        if result == Check::Confirmed {
            c.retry = Retry::default();
        }
    });
    let pct = pending.pct;
    if result == Check::Failed {
        log::write(&format!("verify failed: {pct}% got {actual:?}"));
        failure(
            pending.manual,
            if pending.manual {
                "校验未通过，已暂停守护，请重新选择上限"
            } else {
                "守护回读校验失败"
            },
        );
    } else {
        log::write(&format!("verified {pct}%"));
        if pending.manual && persist() {
            match config::finish_change() {
                Ok(()) => balloon(
                    "电池充电上限",
                    &format!("已设为 {pct}%，回读校验通过"),
                    false,
                ),
                Err(e) => {
                    log::write(&format!("remove marker: {e}"));
                    balloon("配置异常", "校验标记清理失败，下次启动将暂停守护", true);
                }
            }
        }
        refresh();
    }
    if pending.exit {
        request_exit();
    }
}
fn defer_exit(pending: &mut Option<Pending>) -> bool {
    if let Some(p) = pending {
        p.exit = true;
        true
    } else {
        false
    }
}
fn request_exit() {
    if let Some((hwnd, false)) = with_ctx(|c| (c.hwnd, defer_exit(&mut c.pending))) {
        unsafe {
            let _ = DestroyWindow(hwnd);
        }
    }
}
fn toggle_autostart() {
    let current = with_ctx(|c| c.autostart).unwrap_or(false);
    let want = !current;
    if autostart::set(want) {
        with_ctx(|c| c.autostart = want);
        persist();
        log::write(&format!("autostart -> {}", want));
        balloon(
            "开机自动启动",
            if want {
                "已加入开机自启动"
            } else {
                "已取消开机自动启动"
            },
            false,
        );
    } else {
        balloon("开机自动启动", "写注册表失败", true);
    }
}

// ---------------------------------------------------------------- 消息处理

fn on_tray_message(lp: LPARAM) {
    match lp.0 as u32 {
        WM_RBUTTONUP | WM_CONTEXTMENU | WM_LBUTTONDBLCLK => show_menu(),
        WM_LBUTTONUP => {
            refresh();
            let (pct, ac, charging, limit) = with_ctx(|c| (c.pct, c.ac, c.charging, c.limit))
                .unwrap_or((None, false, false, None));
            balloon(
                "电池充电上限",
                &tooltip_text(pct, ac, charging, limit),
                false,
            );
        }
        _ => {}
    }
}

fn on_command(wp: WPARAM) {
    let id = (wp.0 & 0xFFFF) as u32;
    if (IDM_LIMIT_BASE + 50..=IDM_LIMIT_BASE + 100).contains(&id) {
        let pct = (id - IDM_LIMIT_BASE) as u8;
        if LIMITS.contains(&pct) {
            apply_limit(pct, true);
        }
    } else if id == IDM_AUTOSTART {
        toggle_autostart();
    } else if id == IDM_EXIT {
        request_exit();
    }
}

// ---------------------------------------------------------------- 运行期守护

#[derive(Debug, PartialEq)]
enum Action {
    Skip,
    Adopt(u8),
    Suspend,
    Matched,
    Write(u8),
}
fn decide(target: Target, actual: Option<u8>) -> Action {
    match (target, actual.map(display_limit)) {
        (Target::Invalid, _) | (_, None) => Action::Skip,
        (Target::Missing, Some(n)) if LIMITS.contains(&n) => Action::Adopt(n),
        (Target::Missing, _) => Action::Suspend,
        (Target::Known(n), _) if !LIMITS.contains(&n) => Action::Skip,
        (Target::Known(n), Some(v)) if n == v => Action::Matched,
        (Target::Known(n), _) => Action::Write(n),
    }
}
fn guard() {
    let Some((target, None)) = with_ctx(|c| (c.target, c.pending)) else {
        return;
    };
    let actual = ec::read_limit();
    if with_ctx(|c| c.reads.observe(actual)) == Some(true) {
        log::write("EC unavailable for three checks");
        balloon("限充守护", "连续三次无法读取 EC，正在等待驱动恢复", true);
    }
    match decide(target, actual) {
        Action::Suspend => {
            with_ctx(|c| c.target = Target::Invalid);
            balloon(
                "限充守护",
                "当前上限不在菜单范围内，仅显示。请选择上限以启用守护。",
                true,
            );
        }
        Action::Skip => {}
        Action::Adopt(n) => {
            with_ctx(|c| c.target = Target::Known(n));
            persist();
            refresh();
        }
        Action::Matched => {
            with_ctx(|c| c.retry = Retry::default());
        }
        Action::Write(n) => {
            if with_ctx(|c| c.retry.ready()) == Some(true) {
                log::write(&format!(
                    "guard: drift {} -> wrote {}",
                    actual.unwrap_or(0),
                    n
                ));
                apply_limit(n, false);
            }
        }
    }
}
#[test]
fn decisions() {
    for t in [Target::Invalid, Target::Missing, Target::Known(100)] {
        assert_eq!(decide(t, None), Action::Skip);
    }
    assert_eq!(decide(Target::Invalid, Some(80)), Action::Skip);
    assert_eq!(decide(Target::Missing, Some(80)), Action::Adopt(80));
    assert_eq!(decide(Target::Known(100), Some(0)), Action::Matched);
    assert_eq!(decide(Target::Known(80), Some(60)), Action::Write(80));
    for n in 1..=100 {
        assert_eq!(display_limit(raw_limit(n)), n);
    }
}
#[test]
fn backoff() {
    let mut r = Retry::default();
    for delay in [2, 4, 8, 16, 32, 32] {
        r.failed();
        for _ in 1..delay {
            assert!(!r.ready());
        }
        assert!(r.ready());
    }
}
/// WM_TIMER：先校验，每第 5 次再顺带刷新 tooltip/图标。
fn on_tick() {
    let tick = with_ctx(|c| {
        c.tick = c.tick.wrapping_add(1);
        c.tick
    })
    .unwrap_or(0);
    guard();
    if tick % TICKS_PER_REFRESH == 0 {
        refresh();
    }
}

fn on_destroy(hwnd: HWND) {
    unsafe {
        let nid = notification(hwnd);
        let _ = Shell_NotifyIconW(NIM_DELETE, &nid);
        let _ = KillTimer(Some(hwnd), TIMER_REFRESH);
    }
    let icon = with_ctx(|c| c.hicon).unwrap_or(HICON(std::ptr::null_mut()));
    if !icon.0.is_null() {
        unsafe {
            let _ = DestroyIcon(icon);
        }
    }
    log::write("exit");
    unsafe {
        PostQuitMessage(0);
    }
}

fn on_taskbar_created() {
    with_ctx(|c| c.tray_added = false);
    log::write("TaskbarCreated -> re-add icon");
    refresh();
}

unsafe extern "system" fn wndproc(hwnd: HWND, msg: u32, wp: WPARAM, lp: LPARAM) -> LRESULT {
    let taskbar_msg = with_ctx(|c| c.taskbar_msg).unwrap_or(0);
    if taskbar_msg != 0 && msg == taskbar_msg {
        on_taskbar_created();
        return LRESULT(0);
    }
    match msg {
        WM_TRAY => {
            on_tray_message(lp);
            LRESULT(0)
        }
        WM_COMMAND => {
            on_command(wp);
            LRESULT(0)
        }
        WM_TIMER => {
            if wp.0 == VERIFY {
                verify(hwnd);
            } else if wp.0 == TIMER_REFRESH {
                on_tick();
            }
            LRESULT(0)
        }
        WM_POWERBROADCAST => {
            refresh();
            LRESULT(0)
        }
        windows::Win32::UI::WindowsAndMessaging::WM_CLOSE => {
            request_exit();
            LRESULT(0)
        }
        WM_DESTROY => {
            on_destroy(hwnd);
            LRESULT(0)
        }
        _ => DefWindowProcW(hwnd, msg, wp, lp),
    }
}

fn main() {
    unsafe {
        // 第一件事：在任何类注册 / 窗口 / 菜单 / 图标之前声明 Per-Monitor V2。
        // 失败（老系统）再退回 Win7 时代的 SetProcessDPIAware。
        let dpi_mode = if SetProcessDpiAwarenessContext(DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2)
            .is_ok()
        {
            "pmv2"
        } else if SetProcessDPIAware().as_bool() {
            "system"
        } else {
            "none"
        };
        // 托盘程序永远不需要文本输入：关掉本线程的 TSF，
        // 免得第一次弹菜单时把输入法那整套 DLL（wetype_tip/dwrite/d2d1/CoreMessaging…）拉进来。
        let tsf_disabled = ImmDisableTextFrameService(0).as_bool();
        let ime_disabled = ImmDisableIME(0).as_bool();

        let Ok(handle) = CreateMutexW(None, false, w!("Global\\X5SP4NAGChargeLimit.SingleInstance")) else {
            return;
        };
        let _instance = Instance(handle);
        if GetLastError() == ERROR_ALREADY_EXISTS
            || windows::Win32::UI::WindowsAndMessaging::FindWindowW(
                w!("ChargeTrayWnd"),
                PCWSTR::null(),
            )
            .is_ok()
        {
            return;
        }
        let Ok(module) = GetModuleHandleW(None) else {
            return;
        };
        let hinst = HINSTANCE::from(module);

        let taskbar_name = HSTRING::from("TaskbarCreated");
        let taskbar_msg = RegisterWindowMessageW(PCWSTR::from_raw(taskbar_name.as_ptr()));

        let wc = WNDCLASSEXW {
            cbSize: size_of::<WNDCLASSEXW>() as u32,
            lpfnWndProc: Some(wndproc),
            hInstance: hinst,
            lpszClassName: w!("X5SP4NAGChargeLimitWnd"),
            ..Default::default()
        };
        if RegisterClassExW(&wc) == 0 {
            return;
        }

        let Ok(hwnd) = CreateWindowExW(
            WINDOW_EX_STYLE(0),
            w!("X5SP4NAGChargeLimitWnd"),
            w!("X5SP4NAG-Charge-Limit"),
            WINDOW_STYLE(0),
            0,
            0,
            0,
            0,
            None,
            None,
            Some(hinst),
            None,
        ) else {
            return;
        };
        if is_null_hwnd(hwnd) {
            return;
        }

        let target = config::load();
        let autostart = autostart::is_enabled();
        CTX.with(|cell| {
            *cell.borrow_mut() = Some(Ctx {
                hwnd,
                hicon: HICON(std::ptr::null_mut()),
                tick: 0,
                limit: None,
                pct: None,
                ac: false,
                charging: false,
                target,
                autostart,
                retry: Retry::default(),
                pending: None,
                reads: ReadHealth::default(),
                taskbar_msg,
                tray_added: false,
            });
        });

        let timer = SetTimer(Some(hwnd), TIMER_REFRESH, TICK_MS, None);
        let dpi = current_dpi(hwnd);
        log::write(&format!(
            "start dpi={} icon={}px tsf-off={} ime-off={} aware={}",
            dpi,
            icon_size(dpi),
            tsf_disabled,
            ime_disabled,
            dpi_mode
        ));
        refresh(); // 读 EC + 电量，挂上托盘图标

        if target == Target::Invalid {
            log::write("invalid config; guard suspended");
            balloon(
                "配置异常",
                "配置异常或上次设置未确认。已暂停守护，请重新选择上限。",
                true,
            );
        }
        guard();
        if timer == 0 {
            log::write("guard timer failed");
            balloon("定时器异常", "限充守护无法运行，请重新启动程序", true);
        }
        let mut msg = MSG::default();
        while GetMessageW(&mut msg, None, 0, 0).0 > 0 {
            let _ = TranslateMessage(&msg);
            DispatchMessageW(&msg);
        }
    }
}

#[test]
fn delayed_success_and_exit() {
    let mut pending = Some(Pending::new(60, true));
    assert!(defer_exit(&mut pending));
    let mut p = pending.unwrap();
    assert_eq!(p.check(None), Check::Wait);
    assert_eq!(p.check(Some(80)), Check::Wait);
    let result = p.check(Some(60));
    assert_eq!(result, Check::Confirmed);
    assert_eq!(p.finish(result, Target::Known(80)), Target::Known(60));
    assert!(p.exit);
    assert!(!defer_exit(&mut None));
}
#[test]
fn failure_never_replays_old_manual_target() {
    for manual in [true, false] {
        let mut p = Pending::new(60, manual);
        if manual {
            for _ in 0..2 {
                assert_eq!(p.check(None), Check::Wait);
            }
        }
        let result = p.check(None);
        assert_eq!(result, Check::Failed);
        let next = p.finish(result, Target::Known(80));
        assert_eq!(
            decide(next, Some(60)),
            if manual {
                Action::Skip
            } else {
                Action::Write(80)
            }
        );
    }
}
#[test]
fn unsupported_values_are_display_only() {
    for n in 1..100 {
        if !LIMITS.contains(&n) {
            assert_eq!(decide(Target::Missing, Some(n)), Action::Suspend);
            assert_eq!(decide(Target::Known(n), Some(80)), Action::Skip);
            assert_eq!(display_limit(n), n);
        }
    }
}
#[test]
fn read_alert_resets_after_recovery() {
    let mut r = ReadHealth::default();
    for _ in 0..2 {
        for n in 1..=300 {
            assert_eq!(r.observe(None), n == 3);
        }
        assert!(!r.observe(Some(0)));
    }
}
