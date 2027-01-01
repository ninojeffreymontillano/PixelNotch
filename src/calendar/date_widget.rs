//! A transparent, movable desktop date and clock.

use std::sync::Mutex;

use windows::Win32::Foundation::{COLORREF, HWND, LPARAM, LRESULT, POINT, RECT, WPARAM};
use windows::Win32::Graphics::Gdi::{
    BeginPaint, CreateSolidBrush, DRAW_TEXT_FORMAT, DT_SINGLELINE, DT_VCENTER, DeleteObject,
    DrawTextW, EndPaint, FillRect, InvalidateRect, PAINTSTRUCT,
};
use windows::Win32::System::LibraryLoader::GetModuleHandleW;
use windows::Win32::UI::Input::KeyboardAndMouse::{GetCapture, ReleaseCapture, SetCapture};
use windows::Win32::UI::WindowsAndMessaging::{
    CreateWindowExW, DefWindowProcW, DestroyWindow, GWLP_USERDATA, GetClientRect, GetCursorPos,
    GetWindowLongPtrW, GetWindowRect, IDC_ARROW, KillTimer, LWA_COLORKEY, LoadCursorW, MINMAXINFO,
    RegisterClassExW, SW_SHOW, SWP_NOACTIVATE, SWP_NOZORDER, SetLayeredWindowAttributes, SetTimer,
    SetWindowLongPtrW, SetWindowPos, ShowWindow, WM_CAPTURECHANGED, WM_CREATE, WM_DESTROY,
    WM_ERASEBKGND, WM_GETMINMAXINFO, WM_LBUTTONDOWN, WM_LBUTTONUP, WM_MOUSEMOVE, WM_NCHITTEST,
    WM_PAINT, WM_TIMER, WNDCLASSEXW, WS_EX_LAYERED, WS_EX_NOACTIVATE, WS_EX_TOOLWINDOW, WS_POPUP,
    WS_VISIBLE,
};
use windows::core::{PCWSTR, w};

use super::dates::Day;
use crate::config::{DateFormat, DateWidgetColor, DateWidgetStyle};
use crate::settings::edit::save_keys;

const CLASS: PCWSTR = w!("PixelNotchDesktopDate");
const W: i32 = 480;
const H: i32 = 210;
const MIN_W: i32 = 300;
const MIN_H: i32 = 140;
const RESIZE_EDGE: i32 = 14;
const TRANSPARENT_KEY: COLORREF = COLORREF(0x0003_0201);
const MK_LBUTTON: usize = 0x0001;

static DATE_WIDGET: Mutex<Option<Widget>> = Mutex::new(None);

pub struct Widget {
    hwnd: isize,
}

#[derive(Clone, Copy)]
struct WidgetState {
    format: DateFormat,
    style: DateWidgetStyle,
    color: DateWidgetColor,
    fixed: bool,
    drag: Option<Drag>,
}

#[derive(Clone, Copy)]
struct Drag {
    origin: POINT,
    rect: RECT,
    edges: Edges,
}

#[derive(Clone, Copy, Default)]
struct Edges {
    left: bool,
    right: bool,
    top: bool,
    bottom: bool,
}

impl Default for WidgetState {
    fn default() -> Self {
        Self {
            format: DateFormat::Full,
            style: DateWidgetStyle::Reference,
            color: DateWidgetColor::Rose,
            fixed: false,
            drag: None,
        }
    }
}

fn rgb(r: u8, g: u8, b: u8) -> COLORREF {
    COLORREF(u32::from(r) | (u32::from(g) << 8) | (u32::from(b) << 16))
}

fn accent(color: DateWidgetColor) -> COLORREF {
    match color {
        DateWidgetColor::Rose => rgb(0xFF, 0x9B, 0xAD),
        DateWidgetColor::Lavender => rgb(0xD1, 0xB1, 0xFF),
        DateWidgetColor::Mint => rgb(0xA3, 0xE8, 0xC8),
        DateWidgetColor::Sky => rgb(0xA4, 0xD8, 0xFF),
        DateWidgetColor::Peach => rgb(0xFF, 0xC2, 0x9E),
    }
}

fn fill(hdc: windows::Win32::Graphics::Gdi::HDC, r: RECT, color: COLORREF) {
    unsafe {
        let brush = CreateSolidBrush(color);
        let _ = FillRect(hdc, &r, brush);
        let _ = DeleteObject(brush.into());
    }
}

fn draw_text(
    hdc: windows::Win32::Graphics::Gdi::HDC,
    r: RECT,
    value: &str,
    size: i32,
    weight: i32,
    face: PCWSTR,
    color: COLORREF,
) {
    unsafe {
        let _ = windows::Win32::Graphics::Gdi::SetBkMode(
            hdc,
            windows::Win32::Graphics::Gdi::TRANSPARENT,
        );
        let _ = windows::Win32::Graphics::Gdi::SetTextColor(hdc, color);
        let font = windows::Win32::Graphics::Gdi::CreateFontW(
            size,
            0,
            0,
            0,
            weight,
            0,
            0,
            0,
            windows::Win32::Graphics::Gdi::DEFAULT_CHARSET,
            windows::Win32::Graphics::Gdi::OUT_DEFAULT_PRECIS,
            windows::Win32::Graphics::Gdi::CLIP_DEFAULT_PRECIS,
            windows::Win32::Graphics::Gdi::DEFAULT_QUALITY,
            0,
            face,
        );
        let old = windows::Win32::Graphics::Gdi::SelectObject(hdc, font.into());
        let mut r = r;
        let mut chars = value.encode_utf16().collect::<Vec<u16>>();
        let _ = DrawTextW(
            hdc,
            &mut chars,
            &mut r,
            DT_SINGLELINE | DRAW_TEXT_FORMAT(1) | DT_VCENTER,
        );
        let _ = windows::Win32::Graphics::Gdi::SelectObject(hdc, old);
        let _ = DeleteObject(font.into());
    }
}

fn format_date(format: DateFormat, day: Day) -> String {
    match format {
        DateFormat::Full => day.text("dddd, MMMM d, yyyy"),
        DateFormat::Long => day.text("MMMM d, yyyy"),
        DateFormat::Short => day.text("M/d/yyyy"),
        DateFormat::Iso => format!("{:04}-{:02}-{:02}", day.year, day.month, day.day),
        DateFormat::Weekday => day.text("dddd"),
    }
}

fn spaced_letters(value: &str) -> String {
    let mut spaced = String::with_capacity(value.len() * 2);
    let mut previous_was_alphabetic = false;
    for ch in value.chars() {
        let alphabetic = ch.is_alphabetic();
        if alphabetic && previous_was_alphabetic {
            spaced.push(' ');
        }
        spaced.push(ch);
        previous_was_alphabetic = alphabetic;
    }
    spaced
}

fn resize_edges(point: POINT, rect: RECT) -> Edges {
    Edges {
        left: point.x - rect.left < RESIZE_EDGE,
        right: rect.right - point.x <= RESIZE_EDGE,
        top: point.y - rect.top < RESIZE_EDGE,
        bottom: rect.bottom - point.y <= RESIZE_EDGE,
    }
}

fn dragged_rect(drag: Drag, point: POINT) -> RECT {
    let dx = point.x - drag.origin.x;
    let dy = point.y - drag.origin.y;
    let mut rect = drag.rect;
    if drag.edges.left || drag.edges.right || drag.edges.top || drag.edges.bottom {
        if drag.edges.left {
            rect.left = (drag.rect.left + dx).min(drag.rect.right - MIN_W);
        } else if drag.edges.right {
            rect.right = (drag.rect.right + dx).max(drag.rect.left + MIN_W);
        }
        if drag.edges.top {
            rect.top = (drag.rect.top + dy).min(drag.rect.bottom - MIN_H);
        } else if drag.edges.bottom {
            rect.bottom = (drag.rect.bottom + dy).max(drag.rect.top + MIN_H);
        }
    } else {
        rect.left += dx;
        rect.right += dx;
        rect.top += dy;
        rect.bottom += dy;
    }
    rect
}

fn save_position(hwnd: HWND) {
    unsafe {
        let mut rect = RECT::default();
        let _ = GetWindowRect(hwnd, &mut rect);
        let x = rect.left.to_string();
        let y = rect.top.to_string();
        let width = (rect.right - rect.left).to_string();
        let height = (rect.bottom - rect.top).to_string();
        let _ = save_keys(
            "calendar",
            &[
                ("date_widget_x", &x),
                ("date_widget_y", &y),
                ("date_widget_width", &width),
                ("date_widget_height", &height),
            ],
        );
    }
}

fn paint(hwnd: HWND) {
    unsafe {
        let mut ps = PAINTSTRUCT::default();
        let hdc = BeginPaint(hwnd, &mut ps);
        let mut client = RECT::default();
        let _ = GetClientRect(hwnd, &mut client);
        fill(hdc, client, TRANSPARENT_KEY);

        let ptr = GetWindowLongPtrW(hwnd, GWLP_USERDATA) as *const WidgetState;
        let state = if ptr.is_null() {
            WidgetState::default()
        } else {
            *ptr
        };
        let day = Day::today();
        let weekday = day.text("dddd").to_uppercase();
        let date = format_date(state.format, day).to_uppercase();
        let time = crate::taskbar::clock::clock_text().0;
        let color = accent(state.color);
        let width = client.right - client.left;
        let height = client.bottom - client.top;
        let scale = (height as f32 / H as f32)
            .min(width as f32 / W as f32)
            .clamp(0.6, 2.5);
        let text_size = |base: i32| -((base as f32 * scale).round() as i32);
        let center = |top, bottom| RECT {
            left: 12,
            top: (top as f32 * scale).round() as i32,
            right: client.right - 12,
            bottom: (bottom as f32 * scale).round() as i32,
        };

        match state.style {
            DateWidgetStyle::Reference => {
                draw_text(
                    hdc,
                    center(12, 88),
                    &spaced_letters(&weekday),
                    text_size(48),
                    700,
                    w!("Segoe UI"),
                    color,
                );
                draw_text(
                    hdc,
                    center(92, 138),
                    &spaced_letters(&date),
                    text_size(20),
                    600,
                    w!("Segoe UI"),
                    color,
                );
                draw_text(
                    hdc,
                    center(145, 195),
                    &format!("- {time} -"),
                    text_size(19),
                    600,
                    w!("Segoe UI"),
                    color,
                );
            }
            DateWidgetStyle::Minimal => {
                draw_text(
                    hdc,
                    center(20, 85),
                    &weekday,
                    text_size(34),
                    400,
                    w!("Segoe UI Light"),
                    color,
                );
                draw_text(
                    hdc,
                    center(82, 140),
                    &date,
                    text_size(26),
                    500,
                    w!("Segoe UI"),
                    color,
                );
                draw_text(
                    hdc,
                    center(140, 190),
                    &time,
                    text_size(18),
                    400,
                    w!("Segoe UI"),
                    color,
                );
            }
            DateWidgetStyle::Digital => {
                draw_text(
                    hdc,
                    center(14, 78),
                    &weekday,
                    text_size(34),
                    700,
                    w!("Consolas"),
                    color,
                );
                draw_text(
                    hdc,
                    center(78, 136),
                    &date,
                    text_size(24),
                    600,
                    w!("Consolas"),
                    color,
                );
                draw_text(
                    hdc,
                    center(136, 196),
                    &time,
                    text_size(25),
                    600,
                    w!("Consolas"),
                    color,
                );
            }
        }

        if !state.fixed {
            let grip = [
                RECT {
                    left: client.right - 15,
                    top: client.bottom - 13,
                    right: client.right - 4,
                    bottom: client.bottom - 11,
                },
                RECT {
                    left: client.right - 11,
                    top: client.bottom - 9,
                    right: client.right - 4,
                    bottom: client.bottom - 7,
                },
                RECT {
                    left: client.right - 7,
                    top: client.bottom - 5,
                    right: client.right - 4,
                    bottom: client.bottom - 3,
                },
            ];
            for mark in grip {
                fill(hdc, mark, color);
            }
        }

        let _ = EndPaint(hwnd, &ps);
    }
}

unsafe extern "system" fn wndproc(hwnd: HWND, msg: u32, wp: WPARAM, lp: LPARAM) -> LRESULT {
    unsafe {
        match msg {
            WM_CREATE => {
                let state = Box::new(WidgetState::default());
                SetWindowLongPtrW(hwnd, GWLP_USERDATA, Box::into_raw(state) as isize);
                let _ = SetTimer(Some(hwnd), 1, 60_000, None);
                LRESULT(0)
            }
            WM_GETMINMAXINFO => {
                let info = &mut *(lp.0 as *mut MINMAXINFO);
                info.ptMinTrackSize.x = MIN_W;
                info.ptMinTrackSize.y = MIN_H;
                LRESULT(0)
            }
            WM_NCHITTEST => LRESULT(1),
            WM_TIMER => {
                let _ = InvalidateRect(Some(hwnd), None, true);
                LRESULT(0)
            }
            WM_LBUTTONDOWN => {
                let state = GetWindowLongPtrW(hwnd, GWLP_USERDATA) as *mut WidgetState;
                if state.is_null() || (*state).fixed {
                    return LRESULT(0);
                }
                let mut origin = POINT::default();
                let _ = GetCursorPos(&mut origin);
                let mut rect = RECT::default();
                let _ = GetWindowRect(hwnd, &mut rect);
                (*state).drag = Some(Drag {
                    origin,
                    rect,
                    edges: resize_edges(origin, rect),
                });
                let _ = SetCapture(hwnd);
                LRESULT(0)
            }
            WM_MOUSEMOVE if wp.0 & MK_LBUTTON != 0 => {
                let state = GetWindowLongPtrW(hwnd, GWLP_USERDATA) as *mut WidgetState;
                if state.is_null() || (*state).fixed {
                    return LRESULT(0);
                }
                let Some(drag) = (*state).drag else {
                    return LRESULT(0);
                };
                let mut point = POINT::default();
                let _ = GetCursorPos(&mut point);
                let rect = dragged_rect(drag, point);
                let _ = SetWindowPos(
                    hwnd,
                    None,
                    rect.left,
                    rect.top,
                    rect.right - rect.left,
                    rect.bottom - rect.top,
                    SWP_NOZORDER | SWP_NOACTIVATE,
                );
                LRESULT(0)
            }
            WM_LBUTTONUP => {
                let state = GetWindowLongPtrW(hwnd, GWLP_USERDATA) as *mut WidgetState;
                if !state.is_null() && (*state).drag.take().is_some() {
                    let _ = ReleaseCapture();
                    save_position(hwnd);
                }
                LRESULT(0)
            }
            WM_CAPTURECHANGED => {
                let state = GetWindowLongPtrW(hwnd, GWLP_USERDATA) as *mut WidgetState;
                if !state.is_null() && (*state).drag.take().is_some() {
                    save_position(hwnd);
                }
                LRESULT(0)
            }
            WM_MOUSEMOVE => LRESULT(0),
            WM_DESTROY => {
                let _ = KillTimer(Some(hwnd), 1);
                let ptr = GetWindowLongPtrW(hwnd, GWLP_USERDATA) as *mut WidgetState;
                if !ptr.is_null() {
                    drop(Box::from_raw(ptr));
                    SetWindowLongPtrW(hwnd, GWLP_USERDATA, 0);
                }
                LRESULT(0)
            }
            WM_PAINT => {
                paint(hwnd);
                LRESULT(0)
            }
            WM_ERASEBKGND => LRESULT(1),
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

/// Shows or hides the desktop date widget and updates its appearance.
pub fn sync(
    enabled: bool,
    format: DateFormat,
    style: DateWidgetStyle,
    color: DateWidgetColor,
    x: i32,
    y: i32,
    width: i32,
    height: i32,
    fixed: bool,
) {
    let mut guard = match DATE_WIDGET.lock() {
        Ok(g) => g,
        Err(_) => return,
    };
    if enabled {
        if let Some(widget) = guard.as_mut() {
            let hwnd = HWND(widget.hwnd as *mut _);
            let ptr = unsafe { GetWindowLongPtrW(hwnd, GWLP_USERDATA) } as *mut WidgetState;
            if !ptr.is_null() {
                unsafe {
                    if fixed && (*ptr).drag.is_some() && GetCapture() == hwnd {
                        let _ = ReleaseCapture();
                    }
                    *ptr = WidgetState {
                        format,
                        style,
                        color,
                        fixed,
                        drag: None,
                    }
                };
            }
            let _ = unsafe { InvalidateRect(Some(hwnd), None, true) };
            let _ = unsafe {
                SetWindowPos(
                    hwnd,
                    None,
                    x,
                    y,
                    width,
                    height,
                    SWP_NOZORDER | SWP_NOACTIVATE,
                )
            };
            return;
        }

        register();
        unsafe {
            let instance = GetModuleHandleW(None).unwrap_or_default();
            let hwnd = match CreateWindowExW(
                WS_EX_TOOLWINDOW | WS_EX_NOACTIVATE | WS_EX_LAYERED,
                CLASS,
                w!("PixelNotch Date"),
                WS_POPUP | WS_VISIBLE,
                x,
                y,
                width,
                height,
                None,
                None,
                Some(instance.into()),
                None,
            ) {
                Ok(h) => h,
                Err(_) => return,
            };

            let _ = SetLayeredWindowAttributes(hwnd, TRANSPARENT_KEY, 255, LWA_COLORKEY);
            let ptr = GetWindowLongPtrW(hwnd, GWLP_USERDATA) as *mut WidgetState;
            if !ptr.is_null() {
                *ptr = WidgetState {
                    format,
                    style,
                    color,
                    fixed,
                    drag: None,
                };
            }
            let _ = ShowWindow(hwnd, SW_SHOW);
            *guard = Some(Widget {
                hwnd: hwnd.0 as isize,
            });
        }
    } else if let Some(widget) = guard.take() {
        unsafe {
            let _ = DestroyWindow(HWND(widget.hwnd as *mut _));
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn rect() -> RECT {
        RECT {
            left: 100,
            top: 100,
            right: 580,
            bottom: 310,
        }
    }

    #[test]
    fn resizing_edges_keep_the_opposite_edge_and_respect_minimum_size() {
        let original = rect();
        let drag = Drag {
            origin: POINT {
                x: original.right,
                y: original.bottom,
            },
            rect: original,
            edges: Edges {
                right: true,
                bottom: true,
                ..Edges::default()
            },
        };
        let enlarged = dragged_rect(drag, POINT { x: 700, y: 400 });
        assert_eq!((enlarged.left, enlarged.top), (100, 100));
        assert_eq!((enlarged.right, enlarged.bottom), (700, 400));

        let too_small = dragged_rect(drag, POINT { x: 200, y: 200 });
        assert_eq!(
            (
                too_small.right - too_small.left,
                too_small.bottom - too_small.top
            ),
            (MIN_W, MIN_H)
        );
    }

    #[test]
    fn visible_bottom_right_grip_is_inside_both_resize_edges() {
        let original = rect();
        let point = POINT {
            x: original.right - 6,
            y: original.bottom - 4,
        };
        let edges = resize_edges(point, original);
        assert!(edges.right && edges.bottom);
    }

    #[test]
    fn dragging_from_inside_moves_without_resizing() {
        let original = rect();
        let drag = Drag {
            origin: POINT { x: 300, y: 200 },
            rect: original,
            edges: Edges::default(),
        };
        let moved = dragged_rect(drag, POINT { x: 350, y: 230 });
        assert_eq!((moved.left, moved.top), (150, 130));
        assert_eq!(
            (moved.right - moved.left, moved.bottom - moved.top),
            (480, 210)
        );
    }
}
