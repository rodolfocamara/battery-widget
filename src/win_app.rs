//! Widget lifecycle on Windows: single instance, layered window, timers
//! and message loop.

use windows::Win32::UI::WindowsAndMessaging::{ShowWindow, SW_SHOWNOACTIVATE};

use crate::config::Config;
use crate::platform::{ble, window};
use crate::render;

pub fn run(cfg: Config) {
    let _mutex_handle = unsafe {
        let m = windows::Win32::System::Threading::CreateMutexW(
            None,
            true,
            windows::core::w!("BatteryWidget.SoundcoreWidget.SingleInstance"),
        );
        if windows::Win32::Foundation::GetLastError()
            == windows::Win32::Foundation::ERROR_ALREADY_EXISTS
        {
            return;
        }
        m
    };

    let hwnd = match window::create_main_window() {
        Ok(h) => h,
        Err(e) => {
            crate::log::write(&format!("CreateWindow failed: {e:?}"));
            return;
        }
    };
    // Scale by the DPI of the taskbar's monitor — this has to happen before
    // creating the Renderer, so fonts and DIB are born at the right size.
    window::position_near_taskbar(hwnd);
    let dpi = unsafe { windows::Win32::UI::HiDpi::GetDpiForWindow(hwnd) };
    render::layout::set_scale(dpi as f32 / 96.0);
    crate::log::write(&format!("dpi={dpi} scale={}", render::layout::scale()));
    let mut renderer = render::Renderer::new();
    // With no data at startup the widget shows only the controls; cells
    // appear as devices answer (BLE or the system battery poll).
    renderer.set_slots(&cfg.devices);
    window::paint_initial(hwnd, &mut renderer);
    window::set_state(window::WindowState {
        renderer,
        config: cfg.clone(),
        led_auto_off_day: None,
        led_on_before_suspend: None,
    });
    window::position_near_taskbar(hwnd);
    unsafe {
        windows::Win32::UI::WindowsAndMessaging::SetTimer(hwnd, window::TIMER_LAYOUT, 10_000, None);
        windows::Win32::UI::WindowsAndMessaging::SetTimer(hwnd, window::TIMER_STATUS, 1_000, None);
        windows::Win32::UI::WindowsAndMessaging::SetTimer(hwnd, window::TIMER_WINBATT, 30_000, None);
        windows::Win32::UI::WindowsAndMessaging::SetTimer(
            hwnd,
            window::TIMER_LED_AUTO_OFF,
            60_000,
            None,
        );
    }
    let watcher = if !cfg.ble_disabled { Some(ble::BleWatcher::start(hwnd)) } else { None };
    let hook = window::install_foreground_hook(hwnd);
    unsafe {
        let _ = ShowWindow(hwnd, SW_SHOWNOACTIVATE);
    }
    // Defer heavy startup work (audio enumeration, winbatt poll) until after
    // the message loop starts pumping — otherwise the system shows the busy
    // cursor over the widget for the first second.
    unsafe {
        let _ = windows::Win32::UI::WindowsAndMessaging::PostMessageW(
            hwnd,
            window::WM_APP_STARTUP,
            windows::Win32::Foundation::WPARAM(0),
            windows::Win32::Foundation::LPARAM(0),
        );
        let _ = windows::Win32::UI::WindowsAndMessaging::PostMessageW(
            hwnd,
            window::WM_APP_WINBATT,
            windows::Win32::Foundation::WPARAM(0),
            windows::Win32::Foundation::LPARAM(0),
        );
    }
    window::run_message_loop();
    window::uninstall_hook(hook);
    if let Some(w) = watcher {
        w.stop();
    }
}
