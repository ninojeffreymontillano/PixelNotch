//! A small movable calendar window for the Windows desktop.

use std::sync::Mutex;

use windows::Win32::Foundation::{COLORREF, HWND, LPARAM, LRESULT, POINT, RECT, WPARAM};
use windows::Win32::Graphics::Gdi::{
    BeginPaint, CreateSolidBrush, DeleteObject, DrawTextW, EndPaint, FillRect,
    InvalidateRect, PAINTSTRUCT, DRAW_TEXT_FORMAT, DT_SINGLELINE, DT_VCENTER,
};
use windows::Win32::System::LibraryLoader::GetModuleHandleW;
use windows::Win32::UI::WindowsAndMessaging::{
    CreateWindowExW, DefWindowProcW, DestroyWindow, GetClientRect, GetCursorPos, GetWindowLongPtrW,
    HTCAPTION, HTCLIENT, IDC_ARROW, LoadCursorW, RegisterClassExW, GetWindowRect,
    SetWindowLongPtrW, ShowWindow, GWLP_USERDATA, SW_SHOW, WM_CREATE, WM_DESTROY,
    WM_ERASEBKGND, WM_EXITSIZEMOVE, WM_LBUTTONDOWN, WM_NCHITTEST, WM_PAINT,
    WNDCLASSEXW, WS_EX_NOACTIVATE, WS_EX_TOOLWINDOW, WS_POPUP, WS_VISIBLE,
};
use windows::core::{w, PCWSTR};

use super::dates::{Day, Month, week_start};
use super::remind::Reminders;
use crate::config;
use crate::settings::edit::save_keys;

const CLASS: PCWSTR = w!("PixelNotchDesktopCalendar");
const W: i32 = 300;
const H: i32 = 260;
const TITLE_H: i32 = 44;

static WIDGET: Mutex<Option<Widget>> = Mutex::new(None);

pub struct Widget {
    hwnd: isize,
}

#[derive(Default)]
struct State {
    month: Option<Month>,
    picked: Option<Day>,
}

fn rgb(r: u8, g: u8, b: u8) -> COLORREF {
    COLORREF(u32::from(r) | (u32::from(g) << 8) | (u32::from(b) << 16))
}

fn rect(x: i32, y: i32, w: i32, h: i32) -> RECT {
    RECT { left: x, top: y, right: x + w, bottom: y + h }
}

fn fill(hdc: windows::Win32::Graphics::Gdi::HDC, r: RECT, color: COLORREF) {
    unsafe {
        let brush = CreateSolidBrush(color);
        let _ = FillRect(hdc, &r, brush);
        let _ = DeleteObject(brush.into());
    }
}

fn text(hdc: windows::Win32::Graphics::Gdi::HDC, r: RECT, value: &str, color: COLORREF, size: i32) {
    unsafe {
        let _ = windows::Win32::Graphics::Gdi::SetBkMode(hdc, windows::Win32::Graphics::Gdi::TRANSPARENT);
        let _ = windows::Win32::Graphics::Gdi::SetTextColor(hdc, color);
        let font = windows::Win32::Graphics::Gdi::CreateFontW(
            size,
            0,
            0,
            0,
            600,
            0,
            0,
            0,
            windows::Win32::Graphics::Gdi::DEFAULT_CHARSET,
            windows::Win32::Graphics::Gdi::OUT_DEFAULT_PRECIS,
            windows::Win32::Graphics::Gdi::CLIP_DEFAULT_PRECIS,
            windows::Win32::Graphics::Gdi::DEFAULT_QUALITY,
            0,
            w!("Segoe UI"),
        );
        let old = windows::Win32::Graphics::Gdi::SelectObject(hdc, font.into());
        let mut r = r;
        let mut chars = value.encode_utf16().collect::<Vec<u16>>();
        let _ = DrawTextW(hdc, &mut chars, &mut r, DT_SINGLELINE | DRAW_TEXT_FORMAT(1) | DT_VCENTER);
        let _ = windows::Win32::Graphics::Gdi::SelectObject(hdc, old);
        let _ = DeleteObject(font.into());
    }
}

fn paint(hwnd: HWND) {
    unsafe {
        let mut ps = PAINTSTRUCT::default();
        let hdc = BeginPaint(hwnd, &mut ps);
        let mut client = RECT::default();
        let _ = GetClientRect(hwnd, &mut client);
        let w = client.right - client.left;
        let h = client.bottom - client.top;

        fill(hdc, client, rgb(0x24, 0x26, 0x2E));

        let ptr = GetWindowLongPtrW(hwnd, GWLP_USERDATA) as *mut State;
        let state = if ptr.is_null() { None } else { Some(&*ptr) };
        let today = Day::today();
        let month = state.and_then(|s| s.month).unwrap_or(Month::of(today));
        let picked = state.and_then(|s| s.picked).unwrap_or(today);

        fill(hdc, rect(0, 0, w, TITLE_H), rgb(0x2E, 0x31, 0x3C));
        text(hdc, rect(44, 0, w - 88, TITLE_H), &month.first().text("MMMM yyyy"), rgb(0xFF, 0xFF, 0xFF), -18);
        text(hdc, rect(8, 0, 36, TITLE_H), "‹", rgb(0xCF, 0xD2, 0xDC), -22);
        text(hdc, rect(w - 44, 0, 36, TITLE_H), "›", rgb(0xCF, 0xD2, 0xDC), -22);
        text(hdc, rect(w - 80, 0, 36, TITLE_H), "×", rgb(0xCF, 0xD2, 0xDC), -18);

        let head_y = TITLE_H;
        let head_h = 24;
        let grid = month.grid(week_start());
        let cell_w = w / 7;
        let grid_y = head_y + head_h;
        let grid_h = (h - grid_y).max(1);
        let cell_h = grid_h / 6;

        for i in 0..7 {
            let name = grid[i].text("ddd");
            text(hdc, rect(i as i32 * cell_w, head_y, cell_w, head_h), &name, rgb(0xA9, 0xAE, 0xBC), -12);
        }

        let reminders = Reminders::load(config::data_dir().join("reminders.json"), None);
        for i in 0..42 {
            let d = grid[i];
            let x = (i % 7) as i32 * cell_w;
            let y = grid_y + (i / 7) as i32 * cell_h;
            let r = rect(x + 2, y + 2, cell_w - 4, cell_h - 4);

            if d == today {
                fill(hdc, r, rgb(0x6E, 0x5B, 0xF0));
            } else if d == picked {
                let brush = CreateSolidBrush(rgb(0x4A, 0x4E, 0x5A));
                let _ = FillRect(hdc, &r, brush);
                let _ = DeleteObject(brush.into());
            }

            let muted = d.month != month.month;
            text(hdc, r, &d.day.to_string(), if d == today { rgb(0xFF, 0xFF, 0xFF) } else if muted { rgb(0x68, 0x6D, 0x78) } else { rgb(0xE4, 0xE6, 0xEB) }, -14);

            if !reminders.on(d).is_empty() {
                let cx = x + cell_w - 9;
                let cy = y + cell_h - 9;
                let dot = CreateSolidBrush(rgb(0xF6, 0xC4, 0x4D));
                let dot_rect = rect(cx - 2, cy - 2, 5, 5);
                let _ = FillRect(hdc, &dot_rect, dot);
                let _ = DeleteObject(dot.into());
            }
        }

        let _ = EndPaint(hwnd, &ps);
    }
}

unsafe extern "system" fn wndproc(hwnd: HWND, msg: u32, wp: WPARAM, lp: LPARAM) -> LRESULT {
    unsafe {
    match msg {
        WM_CREATE => {
            let today = Day::today();
            let state = Box::new(State { month: Some(Month::of(today)), picked: Some(today) });
            SetWindowLongPtrW(hwnd, GWLP_USERDATA, Box::into_raw(state) as isize);
            LRESULT(0)
        }
        WM_NCHITTEST => {
            let mut point = POINT::default();
            let _ = GetCursorPos(&mut point);
            let mut client = point;
            let mut window = RECT::default();
            let _ = GetWindowRect(hwnd, &mut window);
            client.x -= window.left;
            client.y -= window.top;
            if client.y < TITLE_H {
                if client.x >= 8 && client.x < 44 {
                    return LRESULT(HTCLIENT as isize);
                }
                if client.x >= (W - 80) && client.x < (W - 44) {
                    return LRESULT(HTCLIENT as isize);
                }
                if client.x >= (W - 44) && client.x < W {
                    return LRESULT(HTCLIENT as isize);
                }
                return LRESULT(HTCAPTION as isize);
            }
            LRESULT(HTCLIENT as isize)
        }
        WM_LBUTTONDOWN => {
            let point = POINT { x: (lp.0 & 0xffff) as i16 as i32, y: ((lp.0 >> 16) & 0xffff) as i16 as i32 };
            let ptr = GetWindowLongPtrW(hwnd, GWLP_USERDATA) as *mut State;
            if ptr.is_null() { return LRESULT(0); }
            let state = &mut *ptr;

            if point.y < TITLE_H {
                if point.x >= 8 && point.x < 44 {
                    if let Some(month) = state.month { state.month = Some(month.moved(-1)); }
                    let _ = InvalidateRect(Some(hwnd), None, true);
                } else if point.x >= W - 44 && point.x < W - 8 {
                    if let Some(month) = state.month { state.month = Some(month.moved(1)); }
                    let _ = InvalidateRect(Some(hwnd), None, true);
                } else if point.x >= W - 80 && point.x < W - 44 {
                    let _ = save_keys("calendar", &[("desktop_widget", "false")]);
                    if let Ok(mut guard) = WIDGET.lock() {
                        if let Some(widget) = guard.take() {
                            let _ = DestroyWindow(HWND(widget.hwnd as *mut _));
                        }
                    }
                }
                return LRESULT(0);
            }

            let mut client = RECT::default();
            let _ = GetClientRect(hwnd, &mut client);
            let w = client.right - client.left;
            let grid_y = TITLE_H + 24;
            let cell_w = w / 7;
            let grid_h = (client.bottom - grid_y).max(1);
            let cell_h = grid_h / 6;
            if point.y >= grid_y {
                let col = ((point.x / cell_w).clamp(0, 6)) as usize;
                let row = (((point.y - grid_y) / cell_h).clamp(0, 5)) as usize;
                if let Some(month) = state.month {
                    let grid = month.grid(week_start());
                    state.picked = Some(grid[row * 7 + col]);
                    let _ = InvalidateRect(Some(hwnd), None, true);
                }
            }
            LRESULT(0)
        }
        WM_EXITSIZEMOVE => {
            let mut rect = RECT::default();
            let _ = windows::Win32::UI::WindowsAndMessaging::GetWindowRect(hwnd, &mut rect);
            let sx = rect.left.to_string();
            let sy = rect.top.to_string();
            let _ = save_keys("calendar", &[("widget_x", &sx), ("widget_y", &sy)]);
            LRESULT(0)
        }
        WM_PAINT => { paint(hwnd); LRESULT(0) }
        WM_ERASEBKGND => LRESULT(1),
        WM_DESTROY => {
            let ptr = GetWindowLongPtrW(hwnd, GWLP_USERDATA) as *mut State;
            if !ptr.is_null() {
                drop(Box::from_raw(ptr));
                SetWindowLongPtrW(hwnd, GWLP_USERDATA, 0);
            }
            LRESULT(0)
        }
        _ => DefWindowProcW(hwnd, msg, wp, lp),
    }
    }
}

fn register() {
    unsafe {
        let instance = GetModuleHandleW(None).unwrap_or_default();
        let cursor = LoadCursorW(None, IDC_ARROW).unwrap_or_default();
        let wc = WNDCLASSEXW {
            cbSize: size_of::<WNDCLASSEXW>() as u32,
            lpfnWndProc: Some(wndproc),
            hInstance: instance.into(),
            hCursor: cursor,
            lpszClassName: CLASS,
            ..Default::default()
        };
        let _ = RegisterClassExW(&wc);
    }
}

/// Shows or hides the desktop calendar. `x` and `y` are used only for creation.
pub fn sync(enabled: bool, x: i32, y: i32) {
    let mut guard = match WIDGET.lock() { Ok(g) => g, Err(_) => return };
    if enabled {
        if guard.is_some() {
            return;
        }
        register();
        unsafe {
            let instance = GetModuleHandleW(None).unwrap_or_default();
            let hwnd = match CreateWindowExW(
                WS_EX_TOOLWINDOW | WS_EX_NOACTIVATE,
                CLASS,
                w!("PixelNotch Calendar"),
                WS_POPUP | WS_VISIBLE,
                x,
                y,
                W,
                H,
                None,
                None,
                Some(instance.into()),
                None,
            ) {
                Ok(h) => h,
                Err(_) => return,
            };
            let _ = ShowWindow(hwnd, SW_SHOW);
            *guard = Some(Widget { hwnd: hwnd.0 as isize });
        }
    } else if let Some(widget) = guard.take() {
        unsafe { let _ = DestroyWindow(HWND(widget.hwnd as *mut _)); }
    }
}
