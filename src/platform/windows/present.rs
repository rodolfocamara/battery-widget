//! Frame presentation on Windows.
//!
//! The renderer hands over a premultiplied BGRA buffer; here it is copied
//! into a DIB section and published with `UpdateLayeredWindow`, which is the
//! only way to get a per-pixel alpha window without a DirectX surface.
//!
//! The DIB is created once and recreated only when the height changes (the
//! number of online cells varies) — allocating 22 KB on every repaint would
//! be waste in an app whose stated goal is a minimal footprint.

use std::cell::RefCell;

use windows::Win32::Foundation::{COLORREF, HWND, POINT, SIZE};
use windows::Win32::Graphics::Gdi::*;
// These two come from WindowsAndMessaging, not Gdi: they were left behind
// when the code moved out of window.rs into here.
use windows::Win32::UI::WindowsAndMessaging::{UpdateLayeredWindow, ULW_ALPHA};

use crate::render::canvas::Canvas;

struct Dib {
    dc: HDC,
    bitmap: HBITMAP,
    pixels: *mut u8,
    width: i32,
    height: i32,
}

impl Dib {
    fn new(width: i32, height: i32) -> Self {
        unsafe {
            let screen_dc = GetDC(None);
            let dc = CreateCompatibleDC(screen_dc);
            ReleaseDC(None, screen_dc);
            let bmi = BITMAPINFO {
                bmiHeader: BITMAPINFOHEADER {
                    biSize: std::mem::size_of::<BITMAPINFOHEADER>() as u32,
                    biWidth: width,
                    // Negativo = top-down, a mesma ordem de linhas do Canvas.
                    biHeight: -height,
                    biPlanes: 1,
                    biBitCount: 32,
                    biCompression: BI_RGB.0,
                    ..Default::default()
                },
                ..Default::default()
            };
            let mut pixels: *mut std::ffi::c_void = std::ptr::null_mut();
            let bitmap = CreateDIBSection(dc, &bmi, DIB_RGB_COLORS, &mut pixels, None, 0)
                .expect("CreateDIBSection");
            SelectObject(dc, bitmap);
            Self { dc, bitmap, pixels: pixels as *mut u8, width, height }
        }
    }
}

impl Drop for Dib {
    fn drop(&mut self) {
        unsafe {
            let _ = DeleteObject(self.bitmap);
            let _ = DeleteDC(self.dc);
        }
    }
}

thread_local! {
    static DIB: RefCell<Option<Dib>> = const { RefCell::new(None) };
}

/// Copies the canvas into the DIB and publishes it to the layered window.
pub fn update_layered_window(hwnd: HWND, canvas: &Canvas) {
    DIB.with(|cell| {
        let mut slot = cell.borrow_mut();
        let needs_new = match slot.as_ref() {
            Some(d) => d.width != canvas.width() || d.height != canvas.height(),
            None => true,
        };
        if needs_new {
            *slot = Some(Dib::new(canvas.width(), canvas.height()));
        }
        let dib = slot.as_ref().expect("DIB just created");

        let bytes = canvas.bytes();
        // SAFETY: the DIB was created with exactly these dimensions at 32 bpp,
        // so the destination buffer holds width*height*4 bytes.
        unsafe {
            std::ptr::copy_nonoverlapping(bytes.as_ptr(), dib.pixels, bytes.len());
        }

        let size = SIZE { cx: dib.width, cy: dib.height };
        let src = POINT { x: 0, y: 0 };
        let blend = BLENDFUNCTION {
            BlendOp: AC_SRC_OVER as u8,
            BlendFlags: 0,
            SourceConstantAlpha: 255,
            AlphaFormat: AC_SRC_ALPHA as u8,
        };
        unsafe {
            let _ = UpdateLayeredWindow(
                hwnd,
                HDC::default(),
                None,
                Some(&size as *const _),
                dib.dc,
                Some(&src as *const _),
                COLORREF(0),
                Some(&blend as *const _),
                ULW_ALPHA,
            );
        }
    });
}
