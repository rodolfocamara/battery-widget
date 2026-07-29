use std::cell::RefCell;
use std::sync::OnceLock;
use windows::core::{w, PCWSTR};
use windows::Win32::Foundation::{HINSTANCE, HWND, LPARAM, LRESULT, RECT, WPARAM};
use windows::Win32::Graphics::Gdi::HBRUSH;
use windows::Win32::System::LibraryLoader::GetModuleHandleW;
use windows::Win32::UI::Accessibility::{SetWinEventHook, UnhookWinEvent, HWINEVENTHOOK};
use windows::Win32::UI::WindowsAndMessaging::*;

use crate::render::Renderer;

pub struct WindowState {
    pub renderer: Renderer,
    pub config: crate::config::Config,
    pub led_auto_off_day: Option<u32>,
    pub led_on_before_suspend: Option<bool>,
}

thread_local! {
    static STATE: RefCell<Option<WindowState>> = RefCell::new(None);
}

pub fn set_state(state: WindowState) {
    STATE.with(|s| *s.borrow_mut() = Some(state));
}

pub fn with_state<R>(f: impl FnOnce(&mut WindowState) -> R) -> Option<R> {
    STATE.with(|s| s.borrow_mut().as_mut().map(f))
}

use crate::render::layout;

const CLASS_NAME: PCWSTR = w!("BatteryWidget.WidgetClass");

pub const WM_APP_BLE: u32 = WM_APP + 1;
pub const WM_APP_FOREGROUND: u32 = WM_APP + 2;
pub const WM_APP_WINBATT: u32 = WM_APP + 3;
pub const WM_APP_STARTUP: u32 = WM_APP + 4;

pub const TIMER_LAYOUT: usize = 1;
pub const TIMER_STATUS: usize = 2;
pub const TIMER_WINBATT: usize = 3;
pub const TIMER_LED_AUTO_OFF: usize = 4;
pub const TIMER_FLASH: usize = 5;
pub const TIMER_ANIM: usize = 6;

const EVENT_SYSTEM_FOREGROUND: u32 = 0x0003;

// HWND is *mut c_void which is !Sync; wrap as isize (the underlying value) for the static.
struct SyncHwnd(isize);
unsafe impl Sync for SyncHwnd {}
unsafe impl Send for SyncHwnd {}

static MAIN_HWND: OnceLock<SyncHwnd> = OnceLock::new();

unsafe extern "system" fn fg_proc(
    _h: HWINEVENTHOOK,
    _e: u32,
    _w: HWND,
    _o: i32,
    _c: i32,
    _t: u32,
    _tm: u32,
) {
    if let Some(sh) = MAIN_HWND.get() {
        let hwnd = HWND(sh.0 as *mut _);
        let _ = PostMessageW(hwnd, WM_APP_FOREGROUND, WPARAM(0), LPARAM(0));
    }
}

pub fn install_foreground_hook(hwnd: HWND) -> HWINEVENTHOOK {
    let _ = MAIN_HWND.set(SyncHwnd(hwnd.0 as isize));
    unsafe {
        SetWinEventHook(
            EVENT_SYSTEM_FOREGROUND,
            EVENT_SYSTEM_FOREGROUND,
            None,
            Some(fg_proc),
            0,
            0,
            WINEVENT_OUTOFCONTEXT,
        )
    }
}

pub fn uninstall_hook(h: HWINEVENTHOOK) {
    unsafe {
        let _ = UnhookWinEvent(h);
    }
}

pub fn create_main_window() -> windows::core::Result<HWND> {
    register_class()?;
    let hinstance = unsafe { GetModuleHandleW(None)? };
    // WS_EX_NOACTIVATE: clicks on the widget never change the foreground or
    // z-order. Combined with the WM_WINDOWPOSCHANGING pin below, this is what
    // keeps the widget rock-stable when the user clicks the taskbar.
    let ex_style = WS_EX_LAYERED | WS_EX_TOPMOST | WS_EX_TOOLWINDOW | WS_EX_NOACTIVATE;
    let h0 = layout::height(0);
    let hwnd = unsafe {
        CreateWindowExW(
            ex_style,
            CLASS_NAME,
            w!("Soundcore Battery"),
            WS_POPUP,
            0, 0, layout::width(), h0,
            None, None,
            HINSTANCE(hinstance.0),
            None,
        )?
    };
    unsafe { apply_window_region(hwnd, h0) };
    Ok(hwnd)
}

/// Layered windows with per-pixel alpha do hit-testing by alpha — any pixel
/// with alpha=0 (the rounded-corner cutoff) falls through to the window
/// below (the taskbar), making right-clicks near the corners no-ops. Force
/// hit-testing over the full rectangle by setting an explicit window region.
unsafe fn apply_window_region(hwnd: HWND, height: i32) {
    use windows::Win32::Graphics::Gdi::{CreateRectRgn, SetWindowRgn};
    let region = CreateRectRgn(0, 0, layout::width(), height);
    if !region.is_invalid() {
        // SetWindowRgn takes ownership of the region; Windows frees it on
        // window destroy. Don't DeleteObject afterwards.
        let _ = SetWindowRgn(hwnd, region, false);
    }
}

/// Resizes the window to the height the renderer wants (number of online
/// cells). Keeps the anchor at the top — the stack grows and shrinks downward.
unsafe fn sync_window_size(hwnd: HWND, renderer: &Renderer) {
    let h = renderer.desired_height();
    let mut rc = RECT::default();
    if GetWindowRect(hwnd, &mut rc).is_err() {
        return;
    }
    if rc.bottom - rc.top == h && rc.right - rc.left == layout::width() {
        return;
    }
    let _ = SetWindowPos(
        hwnd,
        HWND_TOPMOST,
        rc.left,
        rc.top,
        layout::width(),
        h,
        SWP_NOACTIVATE,
    );
    apply_window_region(hwnd, h);
    crate::log::write(&format!("sync_window_size -> {h}px"));
}

fn register_class() -> windows::core::Result<()> {
    static REGISTERED: OnceLock<()> = OnceLock::new();
    if REGISTERED.get().is_some() {
        return Ok(());
    }
    let hinstance = unsafe { GetModuleHandleW(None)? };
    // Set hCursor so Windows doesn't default to the wait spinner during
    // startup work (the system shows the busy cursor over windows whose
    // class has hCursor=NULL while their message queue is non-empty).
    let cursor = unsafe { LoadCursorW(None, IDC_ARROW)? };
    let wc = WNDCLASSEXW {
        cbSize: std::mem::size_of::<WNDCLASSEXW>() as u32,
        style: CS_HREDRAW | CS_VREDRAW,
        lpfnWndProc: Some(wndproc),
        hInstance: HINSTANCE(hinstance.0),
        lpszClassName: CLASS_NAME,
        hbrBackground: HBRUSH(std::ptr::null_mut()),
        hCursor: cursor,
        ..Default::default()
    };
    let atom = unsafe { RegisterClassExW(&wc) };
    if atom == 0 {
        return Err(windows::core::Error::from_win32());
    }
    let _ = REGISTERED.set(());
    Ok(())
}

unsafe extern "system" fn wndproc(hwnd: HWND, msg: u32, wp: WPARAM, lp: LPARAM) -> LRESULT {
    match msg {
        WM_TIMER => {
            match wp.0 {
                TIMER_LAYOUT => {
                    position_near_taskbar(hwnd);
                    keep_above_taskbar(hwnd);
                    with_state(|s| {
                        let kind = crate::platform::audio::get_current_output(&s.config);
                        s.renderer.update_output(kind);
                        paint(hwnd, &mut s.renderer);
                    });
                }
                TIMER_STATUS => {
                    // Diagnostic: log when widget visibility changes so we can
                    // correlate with what mouse / taskbar event preceded it.
                    let visible = unsafe { IsWindowVisible(hwnd).as_bool() };
                    let topmost = unsafe {
                        (GetWindowLongPtrW(hwnd, GWL_EXSTYLE) as u32 & WS_EX_TOPMOST.0) != 0
                    };
                    static mut LAST_VISIBLE: bool = true;
                    static mut LAST_TOPMOST: bool = true;
                    if visible != LAST_VISIBLE || topmost != LAST_TOPMOST {
                        crate::log::write(&format!(
                            "VISIBILITY CHANGE visible={visible} topmost={topmost}"
                        ));
                        LAST_VISIBLE = visible;
                        LAST_TOPMOST = topmost;
                    }
                    with_state(|s| {
                        let purged = s.renderer.purge_expired();
                        if purged || s.renderer.tick_status() {
                            sync_window_size(hwnd, &s.renderer);
                            paint(hwnd, &mut s.renderer);
                        }
                    });
                }
                TIMER_WINBATT => {
                    // SetupDi poll runs in the WM_APP_WINBATT handler so this timer callback
                    // stays short.
                    let _ = PostMessageW(hwnd, WM_APP_WINBATT, WPARAM(0), LPARAM(0));
                }
                TIMER_LED_AUTO_OFF => run_led_auto_off(hwnd),
                TIMER_ANIM => {
                    let alive = with_state(|s| {
                        if s.renderer.any_charging() {
                            s.renderer.tick_anim();
                            paint(hwnd, &mut s.renderer);
                            true
                        } else {
                            false
                        }
                    })
                    .unwrap_or(false);
                    if !alive {
                        let _ = KillTimer(hwnd, TIMER_ANIM);
                    }
                }
                TIMER_FLASH => {
                    let alive = with_state(|s| {
                        let alive = s.renderer.tick_flash();
                        paint(hwnd, &mut s.renderer);
                        alive
                    })
                    .unwrap_or(false);
                    if !alive {
                        let _ = KillTimer(hwnd, TIMER_FLASH);
                    }
                }
                _ => {}
            }
            LRESULT(0)
        }
        m if m == WM_APP_BLE => {
            let ptr = lp.0 as *mut crate::battery::BatterySnapshot;
            if !ptr.is_null() {
                let snap = *Box::from_raw(ptr);
                let charging = with_state(|s| {
                    s.renderer.update_snapshot(snap);
                    sync_window_size(hwnd, &s.renderer);
                    paint(hwnd, &mut s.renderer);
                    s.renderer.any_charging()
                })
                .unwrap_or(false);
                if charging {
                    SetTimer(hwnd, TIMER_ANIM, crate::render::ANIM_INTERVAL.as_millis() as u32, None);
                }
            }
            LRESULT(0)
        }
        m if m == WM_APP_WINBATT => {
            // Collect the patterns outside the poll (which is slow) and the borrow.
            let devices = with_state(|s| s.config.devices.clone()).unwrap_or_default();
            let patterns: Vec<String> = devices.iter().map(|d| d.pattern.clone()).collect();
            let polls = crate::platform::devbatt::poll_all(&patterns);
            // Peripherals on a Logitech receiver (Bolt dongle) are invisible
            // ao stack BT — HID++ cobre esse caso e tem prioridade.
            let hidpp = crate::platform::hidpp::poll(&devices);
            let charging = with_state(|s| {
                s.renderer.apply_battery_polls(&polls, &hidpp);
                if s.renderer.tick_status() {
                    sync_window_size(hwnd, &s.renderer);
                    paint(hwnd, &mut s.renderer);
                }
                s.renderer.any_charging()
            })
            .unwrap_or(false);
            if charging {
                SetTimer(hwnd, TIMER_ANIM, crate::render::ANIM_INTERVAL.as_millis() as u32, None);
            }
            LRESULT(0)
        }
        m if m == WM_APP_FOREGROUND => {
            crate::log::write("WM_APP_FOREGROUND -> keep_above_taskbar");
            keep_above_taskbar(hwnd);
            LRESULT(0)
        }
        m if m == WM_APP_STARTUP => {
            // First-tick work: heavy audio enumeration and the initial audio
            // refresh. Deferred via PostMessage so it runs after ShowWindow,
            // keeping the system from showing a "busy" cursor during startup.
            for (name, state) in crate::platform::audio::list_all_endpoints() {
                let s = match state {
                    1 => "ACTIVE", 2 => "DISABLED", 4 => "NOTPRESENT", 8 => "UNPLUGGED",
                    _ => "?",
                };
                crate::log::write(&format!("audio endpoint [{s:>10}] {name}"));
            }
            with_state(|s| {
                let kind = crate::platform::audio::get_current_output(&s.config);
                s.renderer.update_output(kind);
                paint(hwnd, &mut s.renderer);
            });
            run_led_auto_off(hwnd);
            LRESULT(0)
        }
        WM_POWERBROADCAST => {
            match wp.0 as u32 {
                PBT_APMQUERYSUSPEND => {
                    crate::log::write("WM_POWERBROADCAST PBT_APMQUERYSUSPEND");
                    LRESULT(1)
                }
                PBT_APMSUSPEND | PBT_APMSTANDBY => {
                    crate::log::write(&format!(
                        "WM_POWERBROADCAST suspend/standby event={:#x} -> LED off",
                        wp.0
                    ));
                    suspend_led(hwnd);
                    LRESULT(1)
                }
                PBT_APMRESUMEAUTOMATIC | PBT_APMRESUMESUSPEND | PBT_APMRESUMESTANDBY => {
                    crate::log::write(&format!("WM_POWERBROADCAST resume event={:#x}", wp.0));
                    resume_led(hwnd);
                    LRESULT(1)
                }
                _ => DefWindowProcW(hwnd, msg, wp, lp),
            }
        }
        WM_WINDOWPOSCHANGING => {
            // Defensive: any time someone tries to move us in the z-order,
            // pin us back to HWND_TOPMOST and block any attempt to hide us.
            let pwp = lp.0 as *mut WINDOWPOS;
            if !pwp.is_null() {
                let before_flags = (*pwp).flags.0;
                let before_after = (*pwp).hwndInsertAfter.0 as isize;
                (*pwp).hwndInsertAfter = HWND_TOPMOST;
                (*pwp).flags &= !SWP_HIDEWINDOW;
                // Extra guard: a resize to 0 makes the window invisible —
                // treat it as no resize, wherever it comes from.
                if !(*pwp).flags.contains(SWP_NOSIZE) && ((*pwp).cx <= 0 || (*pwp).cy <= 0) {
                    (*pwp).flags |= SWP_NOSIZE;
                }
                crate::log::write(&format!(
                    "WM_WINDOWPOSCHANGING in_flags={:#x} in_after={} -> pinned",
                    before_flags, before_after
                ));
            }
            DefWindowProcW(hwnd, msg, wp, lp)
        }
        WM_LBUTTONUP => {
            let x = (lp.0 & 0xFFFF) as i16 as i32;
            let y = ((lp.0 >> 16) & 0xFFFF) as i16 as i32;
            match layout::hit_control(x, y) {
                Some(0) => {
                    unsafe { SetTimer(hwnd, TIMER_FLASH, crate::render::FLASH_INTERVAL.as_millis() as u32, None); }
                    with_state(|s| {
                        s.renderer.start_flash(0);
                        let next = !s.renderer.led_on();
                        if crate::quicklight::apply(
                            &s.config.quicklight.interpreter,
                            &s.config.quicklight.script,
                            !next,
                        ) {
                            s.renderer.set_led(next);
                            paint(hwnd, &mut s.renderer);
                            crate::log::write(&format!("LED toggled -> {}", if next { "on" } else { "off" }));
                        }
                    });
                }
                Some(_) => {
                    crate::log::write("WM_LBUTTONUP audio control -> toggle_output");
                    unsafe { SetTimer(hwnd, TIMER_FLASH, crate::render::FLASH_INTERVAL.as_millis() as u32, None); }
                    with_state(|s| {
                        s.renderer.start_flash(1);
                        if crate::platform::audio::toggle_output(&s.config) {
                            let k = crate::platform::audio::get_current_output(&s.config);
                            s.renderer.update_output(k);
                            paint(hwnd, &mut s.renderer);
                        }
                    });
                }
                None => {}
            }
            LRESULT(0)
        }
        WM_MBUTTONUP => {
            crate::log::write("WM_MBUTTONUP -> play alert sound");
            crate::alert::play_low_battery();
            LRESULT(0)
        }
        // Tell Windows not to activate us on mouse click. Even with
        // WS_EX_NOACTIVATE, DefWindowProcW's default for WM_MOUSEACTIVATE in
        // owned popups can cause the owner (taskbar) to react and momentarily
        // disturb our z-order — clicks in handler-less regions visibly flicker.
        WM_MOUSEACTIVATE => LRESULT(MA_NOACTIVATE as isize),
        // Eat mouse-button DOWN messages too. The UP variants already return
        // LRESULT(0) above; routing DOWN through DefWindowProcW is what was
        // forwarding the activation request to the taskbar.
        WM_LBUTTONDOWN | WM_RBUTTONDOWN | WM_MBUTTONDOWN
        | WM_LBUTTONDBLCLK | WM_RBUTTONDBLCLK | WM_MBUTTONDBLCLK
        | WM_RBUTTONUP => LRESULT(0),
        WM_DESTROY => {
            PostQuitMessage(0);
            LRESULT(0)
        }
        // Catch-all logger — MUST be after every specific handler, otherwise
        // it absorbs WM_LBUTTONUP / WM_RBUTTONUP / WM_MBUTTONUP (all in the
        // 0x0046..0x0400 range) and silently kills our click responses.
        m if (0x0046..0x0400).contains(&m) && m != WM_TIMER && m != WM_PAINT
            && m != WM_NCHITTEST && m != WM_SETCURSOR && m != WM_MOUSEMOVE
            && m != WM_NCMOUSEMOVE && m != WM_MOUSEFIRST => {
            crate::log::write(&format!("wndproc msg={:#06x} wp={:#x} lp={:#x}", m, wp.0, lp.0));
            DefWindowProcW(hwnd, msg, wp, lp)
        }
        _ => DefWindowProcW(hwnd, msg, wp, lp),
    }
}

fn run_led_auto_off(hwnd: HWND) {
    with_state(|s| {
        let Some(threshold) = s.config.led.auto_off_after_minutes else { return };
        let now = crate::platform::time::local_time();
        let today = now.day_key();
        if s.led_auto_off_day == Some(today) {
            return;
        }
        if now.minutes_of_day() < threshold {
            return;
        }
        if !s.renderer.led_on() {
            s.led_auto_off_day = Some(today);
            return;
        }
        if apply_led_off(s, hwnd, "daily auto-off") {
            s.led_auto_off_day = Some(today);
            crate::log::write(&format!(
                "LED auto-off after {:02}:{:02}",
                threshold / 60,
                threshold % 60
            ));
        }
    });
}

fn suspend_led(hwnd: HWND) {
    with_state(|s| {
        s.led_on_before_suspend = Some(s.renderer.led_on());
        let _ = apply_led_off(s, hwnd, "power suspend");
    });
}

fn resume_led(hwnd: HWND) {
    with_state(|s| {
        if s.led_on_before_suspend.take() != Some(true) {
            return;
        }
        if crate::quicklight::apply(
            &s.config.quicklight.interpreter,
            &s.config.quicklight.script,
            false,
        ) {
            s.renderer.set_led(true);
            paint(hwnd, &mut s.renderer);
            crate::log::write("LED restored after resume");
        }
    });
}

fn apply_led_off(s: &mut WindowState, hwnd: HWND, reason: &str) -> bool {
    if crate::quicklight::apply(
        &s.config.quicklight.interpreter,
        &s.config.quicklight.script,
        true,
    ) {
        s.renderer.set_led(false);
        paint(hwnd, &mut s.renderer);
        crate::log::write(&format!("LED off ({reason})"));
        true
    } else {
        false
    }
}



/// Primeiro paint, feito antes de o estado da janela existir.
pub fn paint_initial(hwnd: HWND, renderer: &mut Renderer) {
    paint(hwnd, renderer);
}

/// Composes the frame and publishes it to the layered window. The renderer
/// knows nothing about `HWND`; presentation belongs to this layer.
fn paint(hwnd: HWND, renderer: &mut Renderer) {
    crate::platform::present::update_layered_window(hwnd, renderer.compose_frame());
}

pub fn run_message_loop() {
    let mut msg = MSG::default();
    unsafe {
        while GetMessageW(&mut msg, None, 0, 0).into() {
            let _ = TranslateMessage(&msg);
            DispatchMessageW(&msg);
        }
    }
}

pub fn position_near_taskbar(hwnd: HWND) {
    unsafe {
        let Ok(tb) = FindWindowW(w!("Shell_TrayWnd"), None) else { return; };
        let mut rect = RECT::default();
        if GetWindowRect(tb, &mut rect).is_err() { return; }
        let mut wrc = RECT::default();
        if GetWindowRect(hwnd, &mut wrc).is_err() { return; }
        // Nunca confiar num rect degenerado (janela zerada por SetWindowPos
        // outside): the width is constant and the minimum height is that of the
        // controls — the next paint/sync corrects it to the exact height.
        let w = layout::width();
        let h = (wrc.bottom - wrc.top).max(layout::height(0));
        attach_to_taskbar(hwnd, tb);
        let tb_w = rect.right - rect.left;
        let tb_h = rect.bottom - rect.top;
        // Taskbar vertical: ancora no topo, centrado na largura da barra —
        // the cell stack grows downward from there.
        let (x, y) = if tb_w < tb_h {
            (rect.left + (tb_w - w) / 2, rect.top + 12)
        } else {
            (rect.left + 12, rect.top + (tb_h - h) / 2)
        };
        let _ = SetWindowPos(hwnd, HWND_TOPMOST, x, y, w, h, SWP_NOACTIVATE | SWP_SHOWWINDOW);
    }
}

/// Make Shell_TrayWnd the owner of the widget. Owned popups are kept above
/// their owner in z-order by the window manager itself — with WS_EX_NOACTIVATE
/// the widget never tries to "activate", so this no longer causes the
/// click-on-widget side effects we saw earlier. Idempotent.
unsafe fn attach_to_taskbar(hwnd: HWND, taskbar: HWND) {
    let current = GetWindowLongPtrW(hwnd, GWLP_HWNDPARENT);
    if current != taskbar.0 as isize {
        let _ = SetWindowLongPtrW(hwnd, GWLP_HWNDPARENT, taskbar.0 as isize);
    }
}

pub fn keep_above_taskbar(hwnd: HWND) {
    unsafe {
        // SWP_NOSIZE is vital: without it this SetWindowPos applies cx=cy=0 and
        // janela some (era a causa do "widget sumiu" em todo foreground
        // change — o pythonw do LED, alt-tab, etc.).
        let _ = SetWindowPos(
            hwnd,
            HWND_TOPMOST,
            0,
            0,
            0,
            0,
            SWP_NOMOVE | SWP_NOSIZE | SWP_NOACTIVATE | SWP_SHOWWINDOW,
        );
    }
}
