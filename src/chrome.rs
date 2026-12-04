use windows_sys::Win32::Foundation::{HWND, POINT, RECT};
use windows_sys::Win32::UI::HiDpi::GetDpiForWindow;
use windows_sys::Win32::UI::WindowsAndMessaging::*;

// Match WindowBar in ui/app.slint. Leave button hit testing to Slint.
const CAPTION_HEIGHT: f64 = 34.0;
const CAPTION_BUTTONS_WIDTH: f64 = 102.0;
const RESIZE_EDGE: f64 = 6.0;

pub fn install(hwnd: HWND) {
    if !hwnd.is_null() {
        unsafe { windows_sys::Win32::UI::Shell::SetWindowSubclass(hwnd, Some(chrome_proc), 2, 0) };
    }
}

unsafe extern "system" fn chrome_proc(
    hwnd: HWND,
    message: u32,
    wparam: usize,
    lparam: isize,
    subclass_id: usize,
    _: usize,
) -> isize {
    use windows_sys::Win32::Graphics::Gdi::ScreenToClient;
    use windows_sys::Win32::UI::Shell::{DefSubclassProc, RemoveWindowSubclass};

    match message {
        WM_NCHITTEST => {
            // LPARAM packs signed screen coordinates, including monitors left of the primary.
            let mut point = POINT { x: lparam as i16 as i32, y: (lparam >> 16) as i16 as i32 };
            let mut bounds: RECT = std::mem::zeroed();
            if ScreenToClient(hwnd, &mut point) != 0
                && GetClientRect(hwnd, &mut bounds) != 0
                && point.x >= 0
                && point.x < bounds.right
                && point.y >= 0
                && point.y < bounds.bottom
            {
                let scale = f64::from(match GetDpiForWindow(hwnd) {
                    0 => 96,
                    dpi => dpi,
                }) / 96.0;
                let device_pixels = |logical: f64| (logical * scale).round() as i32;
                if IsZoomed(hwnd) == 0 {
                    let edge = device_pixels(RESIZE_EDGE);
                    let top = point.y < edge;
                    let bottom = point.y >= bounds.bottom - edge;
                    let left = point.x < edge;
                    let right = point.x >= bounds.right - edge;
                    let hit = match (top, bottom, left, right) {
                        (true, _, true, _) => HTTOPLEFT,
                        (true, _, _, true) => HTTOPRIGHT,
                        (_, true, true, _) => HTBOTTOMLEFT,
                        (_, true, _, true) => HTBOTTOMRIGHT,
                        (true, _, _, _) => HTTOP,
                        (_, true, _, _) => HTBOTTOM,
                        (_, _, true, _) => HTLEFT,
                        (_, _, _, true) => HTRIGHT,
                        _ => HTCLIENT,
                    };
                    if hit != HTCLIENT {
                        return hit as isize;
                    }
                }
                if point.y < device_pixels(CAPTION_HEIGHT)
                    && point.x < bounds.right - device_pixels(CAPTION_BUTTONS_WIDTH)
                {
                    return HTCAPTION as isize;
                }
                return HTCLIENT as isize;
            }
        }
        WM_NCLBUTTONDBLCLK if wparam == HTCAPTION as usize => {
            ShowWindow(hwnd, if IsZoomed(hwnd) == 0 { SW_MAXIMIZE } else { SW_RESTORE });
            return 0;
        }
        WM_NCDESTROY => {
            RemoveWindowSubclass(hwnd, Some(chrome_proc), subclass_id);
        }
        _ => {}
    }
    DefSubclassProc(hwnd, message, wparam, lparam)
}
