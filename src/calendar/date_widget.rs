//! A small movable desktop date window with several display formats.

use std::sync::Mutex;

use windows::Win32::Foundation::{COLORREF, HINSTANCE, HWND, LPARAM, LRESULT, RECT, WPARAM};
use windows::Win32::Graphics::Gdi::{
    BeginPaint, CreateSolidBrush, DeleteObject, DrawTextW, EndPaint, FillRect, GetClientRect,
    InvalidateRect, PAINTSTRUCT, DT_CENTER, DT_SINGLELINE, DT_VCENTER,
};
use windows::Win32::System::LibraryLoader::GetModuleHandleW;
use windows::Win32::UI::WindowsAndMessaging::{
    CreateWindowExW, DefWindowProcW, DestroyWindow, KillTimer, RegisterClassExW, SetTimer,
    SetWindowLongPtrW, ShowWindow, GWLP_USERDATA, IDC_ARROW, LoadCursorW, SW_SHOW,
    WM_CREATE, WM_DESTROY, WM_ERASEBKGND, WM_EXITSIZEMOVE, WM_LBUTTONDOWN,
    WM_NCHITTEST, WM_PAINT, WM_TIMER, WNDCLASSEXW, WS_EX_NOACTIVATE, WS_EX_TOOLWINDOW,
    WS_POPUP, WS_VISIBLE, HTCAPTION,
};
use windows::core::{w, HSTRING, PCWSTR};

use super::dates::Day;
use crate::config::DateFormat;
use crate::settings::edit::save_keys;

const CLASS: PCWSTR = w!("PixelNotchDesktopDate");
const W: i32 = 280;
const H: i32 = 130;

static DATE_WIDGET: Mutex<Option<Widget>> = Mutex::new(None);

pub struct Widget {
    hwnd: HWND,
    format: DateFormat,
}

impl Drop for Widget {
    fn drop(&mut self) {
        unsafe {
            let _ = DestroyWindow(self.hwnd);
        }
    }
}

fn rgb(r: u8, g: u8, b: u8) -> COLORREF {
    COLORREF(u32::from(r) | (u32::from(g) << 8) | (u32::from(b) << 16))
}

fn fill(hdc: windows::Win32::Graphics::Gdi::HDC, r: RECT, color: COLORREF) {
    unsafe {
        let brush = CreateSolidBrush(color);
        let _ = FillRect(hdc, &r, brush);
        let _ = DeleteObject(brush);
    }
}

fn draw_text(hdc: windows::Win32::Graphics::Gdi::HDC, r: RECT, value: &str, size: i32, color: COLORREF) {
    unsafe {
        let _ = windows::Win32::Graphics::Gdi::SetBkMode(hdc, windows::Win32::Graphics::Gdi::TRANSPARENT);
        let _ = windows::Win32::Graphics::Gdi::SetTextColor(hdc, color);
        let font = windows::Win32::Graphics::Gdi::CreateFontW(
            size, 0, 0, 0, 600, 0, 0, 0,
            windows::Win32::Graphics::Gdi::DEFAULT_CHARSET,
            windows::Win32::Graphics::Gdi::OUT_DEFAULT_PRECIS,
            windows::Win32::Graphics::Gdi::CLIP_DEFAULT_PRECIS,
            windows::Win32::Graphics::Gdi::DEFAULT_QUALITY,
            0,
            w!("Segoe UI"),
        );
        let old = windows::Win32::Graphics::Gdi::SelectObject(hdc, font.into());
        let mut r = r;
        let text = HSTRING::from(value);
        let mut chars = text.as_wide().to_vec();
        let _ = DrawTextW(hdc, &mut chars, &mut r, DT_SINGLELINE | DT_CENTER | DT_VCENTER);
        let _ = windows::Win32::Graphics::Gdi::SelectObject(hdc, old);
        let _ = DeleteObject(font);
    }
}

fn format_date(format: DateFormat) -> String {
    let day = Day::today();
    match format {
        DateFormat::Full => day.text("dddd, MMMM d, yyyy"),
        DateFormat::Long => day.text("MMMM d, yyyy"),
        DateFormat::Short => day.text("M/d/yyyy"),
        DateFormat::Iso => format!("{:04}-{:02}-{:02}", day.year, day.month, day.day),
        DateFormat::Weekday => day.text("dddd"),
    }
}

fn paint(hwnd: HWND) {
    unsafe {
        let mut ps = PAINTSTRUCT::default();
        let hdc = BeginPaint(hwnd, &mut ps);
        let mut client = RECT::default();
        let _ = GetClientRect(hwnd, &mut client);
        fill(hdc, client, rgb(0x24, 0x26, 0x2E));

        let ptr = GetWindowLongPtrW(hwnd, GWLP_USERDATA) as *mut DateFormat;
        let format = if ptr.is_null() { DateFormat::Full } else { *ptr };
        let date = format_date(format);
        let day = Day::today();

        let large = if matches!(format, DateFormat::Weekday) { -34 } else { -26 };
        draw_text(hdc, RECT { left: 18, top: 18, right: client.right - 18, bottom: 82 }, &date, large, rgb(0xF3, 0xF4, 0xF7));
        draw_text(hdc, RECT { left: 18, top: 82, right: client.right - 18, bottom: 112 }, &day.text("MMMM yyyy"), -14, rgb(0xA9, 0xAE, 0xBC));

        let _ = EndPaint(hwnd, &ps);
    }
}

unsafe extern "system" fn wndproc(hwnd: HWND, msg: u32, wp: WPARAM, lp: LPARAM) -> LRESULT {
    match msg {
        WM_CREATE => {
            let format = Box::new(DateFormat::Full);
            SetWindowLongPtrW(hwnd, GWLP_USERDATA, Box::into_raw(format) as isize);
            let _ = SetTimer(Some(hwnd), 1, 60_000, None);
            LRESULT(0)
        }
        WM_NCHITTEST => LRESULT(HTCAPTION.0),
        WM_TIMER => {
            let _ = InvalidateRect(hwnd, None, true);
            LRESULT(0)
        }
        WM_EXITSIZEMOVE => {
            let mut rect = RECT::default();
            let _ = windows::Win32::UI::WindowsAndMessaging::GetWindowRect(hwnd, &mut rect);
            let sx = rect.left.to_string();
            let sy = rect.top.to_string();
            let _ = save_keys("calendar", &[("date_widget_x", &sx), ("date_widget_y", &sy)]);
            LRESULT(0)
        }
        WM_LBUTTONDOWN => LRESULT(0),
        WM_PAINT => {
            paint(hwnd);
            LRESULT(0)
        }
        WM_ERASEBKGND => LRESULT(1),
        WM_DESTROY => {
            let _ = KillTimer(Some(hwnd), 1);
            let ptr = GetWindowLongPtrW(hwnd, GWLP_USERDATA) as *mut DateFormat;
            if !ptr.is_null() {
                drop(Box::from_raw(ptr));
                SetWindowLongPtrW(hwnd, GWLP_USERDATA, 0);
            }
            LRESULT(0)
        }
        _ => DefWindowProcW(hwnd, msg, wp, lp),
    }
}

fn register() {
    unsafe {
        let instance = GetModuleHandleW(None).unwrap_or(HINSTANCE::default());
        let cursor = LoadCursorW(None, IDC_ARROW).unwrap_or_default();
        let wc = WNDCLASSEXW {
            cbSize: size_of::<WNDCLASSEXW>() as u32,
            lpfnWndProc: Some(wndproc),
            hInstance: instance,
            hCursor: cursor,
            lpszClassName: CLASS,
            ..Default::default()
        };
        let _ = RegisterClassExW(&wc);
    }
}

/// Shows or hides the desktop date widget and updates its format.
pub fn sync(enabled: bool, format: DateFormat, x: i32, y: i32) {
    let mut guard = match DATE_WIDGET.lock() { Ok(g) => g, Err(_) => return };
    if enabled {
        if let Some(widget) = guard.as_mut() {
            if widget.format != format {
                let ptr = GetWindowLongPtrW(widget.hwnd, GWLP_USERDATA) as *mut DateFormat;
                if !ptr.is_null() {
                    unsafe { *ptr = format; }
                }
                widget.format = format;
                let _ = unsafe { InvalidateRect(widget.hwnd, None, true) };
            }
            return;
        }

        register();
        unsafe {
            let instance = GetModuleHandleW(None).unwrap_or(HINSTANCE::default());
            let hwnd = match CreateWindowExW(
                WS_EX_TOOLWINDOW | WS_EX_NOACTIVATE,
                CLASS,
                w!("PixelNotch Date"),
                WS_POPUP | WS_VISIBLE,
                x,
                y,
                W,
                H,
                None,
                None,
                Some(instance),
                None,
            ) {
                Ok(h) => h,
                Err(_) => return,
            };

            let ptr = GetWindowLongPtrW(hwnd, GWLP_USERDATA) as *mut DateFormat;
            if !ptr.is_null() {
                *ptr = format;
            }
            let _ = ShowWindow(hwnd, SW_SHOW);
            *guard = Some(Widget { hwnd, format });
        }
    } else if let Some(widget) = guard.take() {
        unsafe { let _ = DestroyWindow(widget.hwnd); }
    }
}
