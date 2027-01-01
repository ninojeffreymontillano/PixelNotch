//! The preview's window: glass in the middle of the screen, never taking
//! the keyboard. A dropped-file preview may take it when clicked so its
//! contents can scroll with the wheel.

use std::sync::Once;

use windows::Foundation::Numerics::Vector2;
use windows::Win32::Foundation::{HWND, LPARAM, LRESULT, POINT, RECT, WPARAM};
use windows::Win32::Graphics::Direct2D::ID2D1Bitmap1;
use windows::Win32::Graphics::Dwm::{DWMWA_USE_HOSTBACKDROPBRUSH, DwmSetWindowAttribute};
use windows::Win32::Graphics::Gdi::{MONITOR_DEFAULTTONEAREST, MonitorFromWindow};
use windows::Win32::System::LibraryLoader::GetModuleHandleW;
use windows::Win32::UI::Input::KeyboardAndMouse::{GetCapture, ReleaseCapture, SetCapture};
use windows::Win32::UI::WindowsAndMessaging::{
    CS_DBLCLKS, CreateWindowExW, DefWindowProcW, DestroyWindow, GWLP_ID, GWLP_USERDATA,
    GetClientRect, GetCursorPos, GetWindowLongPtrW, GetWindowRect, HWND_TOPMOST, IDC_ARROW, LoadCursorW,
    MA_ACTIVATE, MA_NOACTIVATE, PostMessageW, RegisterClassExW, SendMessageW, SWP_NOACTIVATE, SWP_SHOWWINDOW,
    SetWindowLongPtrW, SetWindowPos, WM_CAPTURECHANGED, WM_CLOSE, WM_KEYDOWN, WM_LBUTTONDBLCLK, WM_LBUTTONDOWN,
    WM_LBUTTONUP, WM_MOUSEACTIVATE, WM_MOUSEMOVE, WM_MOUSEWHEEL, WM_NCHITTEST, WNDCLASSEXW, WS_EX_NOACTIVATE,
    WS_EX_NOREDIRECTIONBITMAP, WS_EX_TOOLWINDOW, WS_EX_TOPMOST, WS_POPUP,
};
use windows::core::{BOOL, PCWSTR, Result, w};

use super::Signal;
use super::content::{Body, Item, Loaded};
use super::handler::Shown;
use crate::config::{Rgba, Theme};
use crate::events::{WM_APP_DROPPED_PREVIEW, WM_APP_PREVIEW};
use crate::layout::RectF;
use crate::log;
use crate::monitors::{self, MonitorInfo};
use crate::render::device::RenderDevice;
use crate::render::image::upload_pbgra;
use crate::render::island::IslandVisual;
use crate::ui::painter::{Align, Painter, TextCache, TextStyle, draw_on};

const CLASS: PCWSTR = w!("PixelNotchPreview");

/// Sizes in DIP.
const RADIUS: f32 = 18.0;
const HEAD: f32 = 52.0;
const PAD: f32 = 12.0;
const BUTTON: f32 = 36.0;
/// A picture never gets more of the screen than this, nor less room than that.
const SHARE: f32 = 0.78;
const LEAST: (f32, f32) = (400.0, 180.0);
const TEXT_PAGE: (f32, f32) = (780.0, 620.0);
const ICON_PAGE: (f32, f32) = (400.0, 190.0);
const FOLDER_PAGE: (f32, f32) = (480.0, 520.0);
/// Room for a page or a video shown by its handler.
const DOC_PAGE: (f32, f32) = (960.0, 720.0);
const ICON: f32 = 128.0;
const LINE_H: f32 = 18.0;
/// A folder's rows.
const ROW_H: f32 = 24.0;
const TEXT: f32 = 13.0;
/// How far one notch of the wheel goes.
const WHEEL_LINES: i32 = 3;
const DENSE: u8 = 0xF6;
const TAB: &str = "    ";

const GLYPH_OPEN: char = '\u{E8A7}';
const GLYPH_CLOSE: char = '\u{E711}';
const GLYPH_FULLSCREEN: char = '\u{E740}';
const GLYPH_RESTORE: char = '\u{E73F}';
const GLYPH_BACK: char = '\u{E72B}';
const GLYPH_FOLDER: char = '\u{E8B7}';
const GLYPH_FILE: char = '\u{E7C3}';

/// The body's size (DIP) for a file on a screen of `screen` DIP.
fn body_size(body: &Body, screen: (f32, f32), scale: f32, fullscreen: bool) -> (f32, f32) {
    if fullscreen {
        return (screen.0 - 2.0 * PAD, screen.1 - HEAD - PAD);
    }
    let most = (screen.0 * SHARE, screen.1 * SHARE - HEAD);
    match body {
        Body::Picture(p) => {
            let own = (p.size.0.max(1) as f32 / scale, p.size.1.max(1) as f32 / scale);
            let k = (most.0 / own.0).min(most.1 / own.1).min(1.0);
            ((own.0 * k).round(), (own.1 * k).round())
        }
        Body::Text(_) => (TEXT_PAGE.0.min(most.0), TEXT_PAGE.1.min(most.1)),
        Body::Icon(_) => ICON_PAGE,
        Body::Handler(..) => (DOC_PAGE.0.min(most.0), DOC_PAGE.1.min(most.1)),
        Body::Folder(_) => (FOLDER_PAGE.0.min(most.0), FOLDER_PAGE.1.min(most.1)),
    }
}

/// `text` in lines of at most `cols` characters.
fn lines(text: &str, cols: usize) -> Vec<String> {
    let cols = cols.max(8);
    let mut out = Vec::new();
    for line in text.lines() {
        let line = line.replace('\t', TAB);
        let chars: Vec<char> = line.chars().filter(|c| !c.is_control()).collect();
        if chars.is_empty() {
            out.push(String::new());
        }
        out.extend(chars.chunks(cols).map(|c| c.iter().collect::<String>()));
    }
    out
}

/// The theme with a thicker tint: what is behind must not show through the
/// words of a text.
fn dense(theme: &Theme) -> Theme {
    let t = theme.tint;
    Theme { tint: Rgba(t.0, t.1, t.2, t.3.max(DENSE)), ..theme.clone() }
}

/// What a click inside the window means, beside the open and close buttons.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Hit {
    Back,
    /// A folder's item, counted from its first.
    Item(usize),
}

/// Back to what was shown before, left of the name.
fn back_button() -> RectF {
    RectF { x: PAD - 4.0, y: (HEAD - BUTTON) / 2.0, w: BUTTON, h: BUTTON }
}

/// Which of the `page` rows in `list` is at (`x`, `y`).
fn row_at(list: RectF, page: usize, x: f32, y: f32) -> Option<usize> {
    let row = ((y - list.y) / ROW_H) as usize;
    (list.contains(x, y) && row < page).then_some(row)
}

/// The header's buttons for a window `w` DIP wide: fullscreen, open, close.
fn buttons(w: f32) -> [RectF; 3] {
    let y = (HEAD - BUTTON) / 2.0;
    let close = RectF { x: w - PAD - BUTTON + 4.0, y, w: BUTTON, h: BUTTON };
    let open = RectF { x: close.x - BUTTON, ..close };
    [RectF { x: open.x - BUTTON, ..close }, open, close]
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum HeaderHit {
    Fullscreen,
    Open,
    Close,
    Back,
    Drag,
    Body,
}

fn header_hit(w: f32, x: f32, y: f32, back: bool) -> HeaderHit {
    let [full, open, close] = buttons(w);
    if close.contains(x, y) {
        HeaderHit::Close
    } else if full.contains(x, y) {
        HeaderHit::Fullscreen
    } else if open.contains(x, y) {
        HeaderHit::Open
    } else if back && back_button().contains(x, y) {
        HeaderHit::Back
    } else if y >= 0.0 && y < HEAD {
        HeaderHit::Drag
    } else {
        HeaderHit::Body
    }
}

fn register_class() {
    static ONCE: Once = Once::new();
    ONCE.call_once(|| unsafe {
        let Ok(instance) = GetModuleHandleW(None) else { return };
        let wc = WNDCLASSEXW {
            cbSize: size_of::<WNDCLASSEXW>() as u32,
            lpfnWndProc: Some(wndproc),
            hInstance: instance.into(),
            hCursor: LoadCursorW(None, IDC_ARROW).unwrap_or_default(),
            // A double click opens an item of a folder.
            style: CS_DBLCLKS,
            lpszClassName: CLASS,
            ..Default::default()
        };
        RegisterClassExW(&wc);
    });
}

thread_local! {
    /// A double click was just told: the button going up after it is not a
    /// click of its own.
    static TWICE: std::cell::Cell<bool> = const { std::cell::Cell::new(false) };
    static DRAG: std::cell::Cell<Option<(HWND, POINT, RECT)>> = const { std::cell::Cell::new(None) };
    static ACTION: std::cell::Cell<Option<HeaderHit>> = const { std::cell::Cell::new(None) };
}

/// Input goes to the island's window, which owns the preview's state.
unsafe extern "system" fn wndproc(hwnd: HWND, msg: u32, wp: WPARAM, lp: LPARAM) -> LRESULT {
    unsafe {
        let say = |s: Signal, l: isize| {
            let island = HWND(GetWindowLongPtrW(hwnd, GWLP_USERDATA) as *mut _);
            let message = match GetWindowLongPtrW(hwnd, GWLP_ID) as u32 {
                0 => WM_APP_PREVIEW,
                message => message,
            };
            match s {
                Signal::Wheel | Signal::Fullscreen | Signal::Open => {
                    let _ = SendMessageW(island, message, Some(WPARAM(s as usize)), Some(LPARAM(l)));
                }
                Signal::Close | Signal::Toggle => {
                    let _ = PostMessageW(Some(island), message, WPARAM(s as usize), LPARAM(l));
                }
                _ => {
                    let _ = PostMessageW(Some(island), message, WPARAM(s as usize), LPARAM(l));
                }
            }
        };
        match msg {
            WM_CAPTURECHANGED => {
                DRAG.set(None);
                ACTION.set(None);
                LRESULT(0)
            }
            WM_MOUSEACTIVATE => {
                let dropped = GetWindowLongPtrW(hwnd, GWLP_ID) as u32 == WM_APP_DROPPED_PREVIEW;
                LRESULT(if dropped { MA_ACTIVATE as isize } else { MA_NOACTIVATE as isize })
            }
            WM_NCHITTEST => {
                let mut rect = RECT::default();
                let _ = GetWindowRect(hwnd, &mut rect);
                let scale = windows::Win32::UI::HiDpi::GetDpiForWindow(hwnd).max(96) as f32 / 96.0;
                let point = POINT { x: (lp.0 & 0xFFFF) as i16 as i32, y: ((lp.0 >> 16) & 0xFFFF) as i16 as i32 };
                let (x, y) = ((point.x - rect.left) as f32 / scale, (point.y - rect.top) as f32 / scale);
                let width = (rect.right - rect.left) as f32 / scale;
                match header_hit(width, x, y, false) {
                    HeaderHit::Drag => LRESULT(windows::Win32::UI::WindowsAndMessaging::HTCAPTION as isize),
                    _ => LRESULT(windows::Win32::UI::WindowsAndMessaging::HTCLIENT as isize),
                }
            }
            WM_LBUTTONDOWN => {
                // A new click. The last double click may have closed its
                // window before the button was let go.
                TWICE.set(false);
                let mut r = RECT::default();
                let _ = GetClientRect(hwnd, &mut r);
                let scale = windows::Win32::UI::HiDpi::GetDpiForWindow(hwnd).max(96) as f32 / 96.0;
                let (x, y) = ((lp.0 & 0xFFFF) as i16 as f32 / scale, ((lp.0 >> 16) & 0xFFFF) as i16 as f32 / scale);
                let action = header_hit(r.right as f32 / scale, x, y, true);
                ACTION.set(Some(action));
                match action {
                    HeaderHit::Drag => {
                        let mut cursor = POINT::default();
                        let mut window = RECT::default();
                        if GetCursorPos(&mut cursor).is_ok() && GetWindowRect(hwnd, &mut window).is_ok() {
                            DRAG.set(Some((hwnd, cursor, window)));
                            SetCapture(hwnd);
                        }
                    }
                    HeaderHit::Close
                    | HeaderHit::Fullscreen
                    | HeaderHit::Open
                    | HeaderHit::Back
                    | HeaderHit::Body => {}
                }
                LRESULT(0)
            }
            WM_MOUSEMOVE => {
                let drag = DRAG.take();
                if let Some((drag_hwnd, cursor, window)) = drag {
                    if drag_hwnd == hwnd && GetCapture() == hwnd {
                        let mut now = POINT::default();
                        if GetCursorPos(&mut now).is_ok() {
                            let dx = now.x - cursor.x;
                            let dy = now.y - cursor.y;
                            let _ = SetWindowPos(
                                hwnd,
                                Some(HWND_TOPMOST),
                                window.left + dx,
                                window.top + dy,
                                window.right - window.left,
                                window.bottom - window.top,
                                SWP_NOACTIVATE,
                            );
                            DRAG.set(Some((hwnd, now, RECT {
                                left: window.left + dx,
                                top: window.top + dy,
                                right: window.right + dx,
                                bottom: window.bottom + dy,
                            })));
                        } else {
                            let _ = ReleaseCapture();
                        }
                    } else {
                        let _ = ReleaseCapture();
                    }
                }
                LRESULT(0)
            }
            WM_LBUTTONUP => {
                if GetCapture() == hwnd {
                    let _ = ReleaseCapture();
                }
                DRAG.set(None);
                if TWICE.take() {
                    // The button let go after a double click: that click was
                    // the double click's.
                } else {
                    match ACTION.take() {
                        Some(HeaderHit::Close) => say(Signal::Close, 0),
                        Some(HeaderHit::Fullscreen) => say(Signal::Fullscreen, 0),
                        Some(HeaderHit::Open) => say(Signal::Open, 0),
                        Some(HeaderHit::Back | HeaderHit::Body) => say(Signal::Click, lp.0),
                        Some(HeaderHit::Drag) | None => {}
                    }
                }
                LRESULT(0)
            }
            WM_LBUTTONDBLCLK => {
                TWICE.set(true);
                say(Signal::Twice, lp.0);
                LRESULT(0)
            }
            WM_MOUSEWHEEL => {
                say(Signal::Wheel, ((wp.0 >> 16) & 0xFFFF) as i16 as isize);
                LRESULT(0)
            }
            WM_KEYDOWN if wp.0 as u32 == 0x1B => {
                say(Signal::Close, 0);
                LRESULT(0)
            }
            WM_CLOSE => {
                say(Signal::Close, 0);
                LRESULT(0)
            }
            _ => DefWindowProcW(hwnd, msg, wp, lp),
        }
    }
}

pub struct PreviewWindow {
    hwnd: HWND,
    visual: IslandVisual,
    file: Loaded,
    picture: Option<ID2D1Bitmap1>,
    lines: Vec<String>,
    /// There is something to go back to.
    back: bool,
    /// The first line on view.
    top: usize,
    size: (f32, f32),
    scale: f32,
    fullscreen: bool,
    restore_rect: Option<RECT>,
    /// The file as its preview handler shows it, while one does.
    shown: Option<Shown>,
}

impl PreviewWindow {
    pub fn open(file: Loaded, explorer: HWND, island: HWND, dropped: bool, dev: &RenderDevice, text: &TextCache, theme: &Theme) -> Result<PreviewWindow> {
        register_class();
        let ex = WS_EX_TOOLWINDOW | WS_EX_TOPMOST | WS_EX_NOREDIRECTIONBITMAP;
        let ex = if dropped { ex } else { ex | WS_EX_NOACTIVATE };
        let hwnd =
            unsafe { CreateWindowExW(ex, CLASS, w!("PixelNotch preview"), WS_POPUP, 0, 0, 16, 16, None, None, Some(GetModuleHandleW(None)?.into()), None)? };
        let on = BOOL(1);
        unsafe {
            SetWindowLongPtrW(hwnd, GWLP_USERDATA, island.0 as isize);
            SetWindowLongPtrW(hwnd, GWLP_ID, if dropped { WM_APP_DROPPED_PREVIEW as isize } else { WM_APP_PREVIEW as isize });
            let _ = DwmSetWindowAttribute(hwnd, DWMWA_USE_HOSTBACKDROPBRUSH, (&on as *const BOOL).cast(), size_of::<BOOL>() as u32);
        }
        let visual = IslandVisual::new(dev, hwnd).inspect_err(|_| unsafe {
            let _ = DestroyWindow(hwnd);
        })?;
        // From here on dropping it destroys the window.
        let mut w = PreviewWindow {
            hwnd,
            visual,
            file,
            picture: None,
            lines: Vec::new(),
            back: false,
            top: 0,
            size: LEAST,
            scale: 1.0,
            fullscreen: false,
            restore_rect: None,
            shown: None,
        };
        w.visual.set_theme(&dense(theme))?;
        w.refresh(explorer, dev, text, theme)?;
        let middle = Vector2 { x: w.size.0 * w.scale / 2.0, y: w.size.1 * w.scale / 2.0 };
        w.visual.pop(middle, true)?;
        Ok(w)
    }

    pub fn file(&self) -> &Loaded {
        &self.file
    }

    /// Shows another file in the same window; `back`: with a way back.
    pub fn show(&mut self, file: Loaded, back: bool, explorer: HWND, dev: &RenderDevice, text: &TextCache, theme: &Theme) -> Result<()> {
        self.file = file;
        self.back = back;
        self.refresh(explorer, dev, text, theme)
    }

    /// What is at `lp` (a mouse message's client pixels).
    pub fn hit(&self, lp: isize) -> Option<Hit> {
        let (x, y) = ((lp & 0xFFFF) as i16 as f32 / self.scale, ((lp >> 16) & 0xFFFF) as i16 as f32 / self.scale);
        if self.back && back_button().contains(x, y) {
            return Some(Hit::Back);
        }
        let Body::Folder(items) = &self.file.body else { return None };
        let i = self.top + row_at(self.body_rect().inset(PAD), self.page(), x, y)?;
        (i < items.len()).then_some(Hit::Item(i))
    }

    /// The path of item `i` of the folder on view.
    pub fn item_path(&self, i: usize) -> Option<String> {
        let Body::Folder(items) = &self.file.body else { return None };
        let item = items.get(i)?;
        Some(std::path::Path::new(&self.file.path).join(&item.name).to_string_lossy().into_owned())
    }

    fn refresh(&mut self, explorer: HWND, dev: &RenderDevice, text: &TextCache, theme: &Theme) -> Result<()> {
        let target = if self.fullscreen { self.hwnd } else { explorer };
        let mon: MonitorInfo = monitors::info_for(unsafe { MonitorFromWindow(target, MONITOR_DEFAULTTONEAREST) }).ok_or_else(windows::core::Error::empty)?;
        // The last file's handler goes before anything else is drawn.
        self.shown = None;
        let s = mon.scale;
        self.scale = s;
        let (bw, bh) = body_size(&self.file.body, (mon.rect.width() as f32 / s, mon.rect.height() as f32 / s), s, self.fullscreen);
        self.size = (bw.max(LEAST.0) + 2.0 * PAD, bh.max(LEAST.1) + HEAD + PAD);
        self.picture = match &self.file.body {
            Body::Picture(p) | Body::Icon(Some(p)) | Body::Handler(_, Some(p)) => Some(upload_pbgra(dev, p.size.0, p.size.1, &p.data)?),
            Body::Text(_) | Body::Icon(None) | Body::Handler(_, None) | Body::Folder(_) => None,
        };
        self.top = 0;
        self.lines = Vec::new();
        let (w, h) = ((self.size.0 * s).round(), (self.size.1 * s).round());
        self.visual.resize_content(dev, w, h)?;
        let radius = if self.fullscreen { 0.0 } else { RADIUS * s };
        self.visual.set_shape(Vector2 { x: w, y: h }, Vector2 { x: 0.0, y: 0.0 }, radius, None, 0.0, false)?;
        self.draw(dev, text, theme)?;
        let (x, y) = if self.fullscreen {
            (mon.rect.left, mon.rect.top)
        } else {
            (mon.rect.left + (mon.rect.width() - w as i32) / 2, mon.rect.top + (mon.rect.height() - h as i32) / 2)
        };
        unsafe { SetWindowPos(self.hwnd, Some(HWND_TOPMOST), x, y, w as i32, h as i32, SWP_NOACTIVATE | SWP_SHOWWINDOW)? };
        if let Body::Handler(clsid, _) = &self.file.body {
            let b = self.body_rect();
            let at = |v: f32| (v * s).round() as i32;
            let r = RECT { left: x + at(b.x), top: y + at(b.y), right: x + at(b.x + b.w), bottom: y + at(b.y + b.h) };
            // Failing, its thumbnail stays and the open button still works.
            self.shown = Some(Shown::open(*clsid, self.file.path.clone(), r));
        }
        Ok(())
    }

    fn body_rect(&self) -> RectF {
        RectF { x: PAD, y: HEAD, w: self.size.0 - 2.0 * PAD, h: self.size.1 - HEAD - PAD }
    }

    fn row_h(&self) -> f32 {
        if matches!(self.file.body, Body::Folder(_)) { ROW_H } else { LINE_H }
    }

    /// Lines of text, or a folder's rows, that fit.
    fn page(&self) -> usize {
        ((self.body_rect().h - 2.0 * PAD) / self.row_h()).floor().max(1.0) as usize
    }

    /// Lines of text, or a folder's rows, in all.
    fn rows(&self) -> usize {
        match &self.file.body {
            Body::Folder(items) => items.len(),
            _ => self.lines.len(),
        }
    }

    pub fn scroll(&mut self, delta: i32, dev: &RenderDevice, text: &TextCache, theme: &Theme) {
        let by = -(delta.signum() * WHEEL_LINES * (delta.abs() / 120).max(1));
        let last = self.rows().saturating_sub(self.page());
        let top = self.top.saturating_add_signed(by as isize).min(last);
        if top == self.top {
            return;
        }
        self.top = top;
        if let Err(e) = self.draw(dev, text, theme) {
            log::debug(&format!("preview redraw failed: {e}"));
        }
    }

    pub fn toggle_fullscreen(&mut self, dev: &RenderDevice, text: &TextCache, theme: &Theme) -> Result<()> {
        if self.fullscreen {
            let rect = self.restore_rect.ok_or_else(windows::core::Error::empty)?;
            self.fullscreen = false;
            self.resize_to_rect(rect, dev, text, theme)?;
            self.restore_rect = None;
        } else {
            let mut rect = RECT::default();
            unsafe { GetWindowRect(self.hwnd, &mut rect)? };
            self.restore_rect = Some(rect);
            let mon: MonitorInfo = monitors::info_for(unsafe {
                MonitorFromWindow(self.hwnd, MONITOR_DEFAULTTONEAREST)
            }).ok_or_else(windows::core::Error::empty)?;
            let full = RECT {
                left: mon.rect.left,
                top: mon.rect.top,
                right: mon.rect.right,
                bottom: mon.rect.bottom,
            };
            self.fullscreen = true;
            self.resize_to_rect(full, dev, text, theme)?;
        }
        Ok(())
    }

    fn resize_to_rect(&mut self, rect: RECT, dev: &RenderDevice, text: &TextCache, theme: &Theme) -> Result<()> {
        let mon: MonitorInfo = monitors::info_for(unsafe {
            MonitorFromWindow(self.hwnd, MONITOR_DEFAULTTONEAREST)
        }).ok_or_else(windows::core::Error::empty)?;
        let s = mon.scale;
        self.scale = s;
        self.size = (
            (rect.right - rect.left) as f32 / s,
            (rect.bottom - rect.top) as f32 / s,
        );
        self.picture = match &self.file.body {
            Body::Picture(p) | Body::Icon(Some(p)) | Body::Handler(_, Some(p)) => {
                Some(upload_pbgra(dev, p.size.0, p.size.1, &p.data)?)
            }
            Body::Text(_) | Body::Icon(None) | Body::Handler(_, None) | Body::Folder(_) => None,
        };
        self.top = 0;
        self.lines = Vec::new();
        let (w, h) = (
            ((self.size.0 * s).round()),
            ((self.size.1 * s).round()),
        );
        self.visual.resize_content(dev, w, h)?;
        let radius = if self.fullscreen { 0.0 } else { RADIUS * s };
        self.visual.set_shape(
            Vector2 { x: w, y: h },
            Vector2 { x: 0.0, y: 0.0 },
            radius,
            None,
            0.0,
            false,
        )?;
        self.draw(dev, text, theme)?;
        unsafe {
            SetWindowPos(
                self.hwnd,
                Some(HWND_TOPMOST),
                rect.left,
                rect.top,
                rect.right - rect.left,
                rect.bottom - rect.top,
                SWP_NOACTIVATE | SWP_SHOWWINDOW,
            )?;
        }
        self.shown = None;
        if let Body::Handler(clsid, _) = &self.file.body {
            let b = self.body_rect();
            let at = |v: f32| (v * s).round() as i32;
            let r = RECT {
                left: rect.left + at(b.x),
                top: rect.top + at(b.y),
                right: rect.left + at(b.x + b.w),
                bottom: rect.top + at(b.y + b.h),
            };
            self.shown = Some(Shown::open(*clsid, self.file.path.clone(), r));
        }
        Ok(())
    }

    fn draw(&mut self, dev: &RenderDevice, text: &TextCache, theme: &Theme) -> Result<()> {
        let body = self.body_rect();
        let mono = TextStyle { size: TEXT, color: theme.text, mono: true, ..TextStyle::default() };
        let (page, top) = (self.page(), self.top);
        let PreviewWindow { visual, file, picture, lines: shown, size, scale, back, fullscreen, .. } = self;
        draw_on(visual.content_surface(), &dev.dwrite, text, theme, *scale, |p| {
            draw_head(p, size.0, file, *back, *fullscreen, theme);
            match (&file.body, &*picture) {
                (Body::Picture(px) | Body::Handler(_, Some(px)), Some(bmp)) => p.image(bmp, fitted(px.size, body, *scale), 10.0),
                (Body::Icon(_), Some(bmp)) => p.scaled_image(bmp, RectF { x: body.x + (body.w - ICON) / 2.0, y: body.y + (body.h - ICON) / 2.0, w: ICON, h: ICON }),
                (Body::Text(t), _) => {
                    p.round_rect(body, 10.0, Rgba(theme.text.0, theme.text.1, theme.text.2, 0x0E));
                    let inner = body.inset(PAD);
                    if shown.is_empty() {
                        let one = p.text_width("0000000000", &mono) / 10.0;
                        *shown = lines(t, (inner.w / one.max(1.0)).floor() as usize);
                    }
                    for (k, l) in shown.iter().skip(top).take(page).enumerate() {
                        p.text(l, RectF { y: inner.y + k as f32 * LINE_H, h: LINE_H, ..inner }, &mono);
                    }
                }
                (Body::Folder(items), _) => draw_folder(p, body, items.iter().skip(top).take(page), theme),
                _ => {}
            }
        })
    }
}

/// A picture in the middle of `r`, no larger than it is.
fn fitted(px: (u32, u32), r: RectF, scale: f32) -> RectF {
    let own = (px.0.max(1) as f32 / scale, px.1.max(1) as f32 / scale);
    let k = (r.w / own.0).min(r.h / own.1).min(1.0);
    let (w, h) = (own.0 * k, own.1 * k);
    RectF { x: r.x + (r.w - w) / 2.0, y: r.y + (r.h - h) / 2.0, w, h }
}

fn draw_folder<'a>(p: &mut Painter, body: RectF, on_view: impl Iterator<Item = &'a Item>, theme: &Theme) {
    p.round_rect(body, 10.0, Rgba(theme.text.0, theme.text.1, theme.text.2, 0x0E));
    let list = body.inset(PAD);
    let name = TextStyle { size: TEXT, color: theme.text, ..TextStyle::default() };
    for (k, item) in on_view.enumerate() {
        let row = RectF { y: list.y + k as f32 * ROW_H, h: ROW_H, ..list };
        let (glyph, tint) = if item.folder { (GLYPH_FOLDER, theme.accent) } else { (GLYPH_FILE, theme.subtext) };
        p.icon(glyph, RectF { w: 20.0, ..row }, 14.0, tint);
        p.text(&item.name, RectF { x: row.x + 28.0, w: row.w - 28.0, ..row }, &name);
    }
}

fn draw_head(p: &mut Painter, w: f32, file: &Loaded, back: bool, fullscreen: bool, theme: &Theme) {
    let [full, open, close] = buttons(w);
    if back {
        p.icon(GLYPH_BACK, back_button(), 14.0, theme.text);
    }
    let x = if back { PAD + BUTTON } else { PAD + 6.0 };
    let room = full.x - x - 8.0;
    p.text(&file.name, RectF { x, y: 8.0, w: room, h: 20.0 }, &TextStyle { size: 14.0, weight: 600, color: theme.text, ..TextStyle::default() });
    p.text(&file.facts, RectF { x, y: 27.0, w: room, h: 16.0 }, &TextStyle { size: 11.5, color: theme.subtext, align: Align::Left, ..TextStyle::default() });
    p.icon(if fullscreen { GLYPH_RESTORE } else { GLYPH_FULLSCREEN }, full, 14.0, theme.text);
    p.icon(GLYPH_OPEN, open, 14.0, theme.text);
    p.icon(GLYPH_CLOSE, close, 13.0, theme.text);
}

impl Drop for PreviewWindow {
    fn drop(&mut self) {
        // The handler is unloaded before its window's owner goes.
        self.shown = None;
        unsafe {
            let _ = DestroyWindow(self.hwnd);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::super::content::Pixels;
    use super::*;

    const SCREEN: (f32, f32) = (1536.0, 864.0);

    fn picture(w: u32, h: u32) -> Body {
        Body::Picture(Pixels { size: (w, h), data: Vec::new() })
    }

    #[test]
    fn pictures_keep_their_shape_and_fit_the_screen() {
        let (w, h) = body_size(&picture(4000, 3000), SCREEN, 1.25, false);
        assert!(w <= SCREEN.0 * SHARE && h + HEAD <= SCREEN.1 * SHARE + 1.0);
        assert!((w / h - 4.0 / 3.0).abs() < 0.01);
        // A small one isn't blown up.
        assert_eq!(body_size(&picture(125, 50), SCREEN, 1.25, false), (100.0, 40.0));
    }

    #[test]
    fn a_small_picture_sits_in_the_middle() {
        let r = fitted((125, 50), RectF { x: 0.0, y: 0.0, w: 300.0, h: 140.0 }, 1.25);
        assert_eq!(r, RectF { x: 100.0, y: 50.0, w: 100.0, h: 40.0 });
    }

    #[test]
    fn long_lines_go_on_below_and_empty_ones_stay() {
        assert_eq!(lines("0123456789ab\n\nx\ty", 10), ["0123456789", "ab", "", "x    y"]);
    }

    /// A double click opens an item and closes the preview before the button
    /// is let go: the next preview's first click still counts.
    #[test]
    fn a_double_click_that_closed_the_last_preview_takes_no_click_from_the_next() {
        use windows::Win32::UI::WindowsAndMessaging::{HWND_MESSAGE, MSG, PM_REMOVE, PeekMessageW, SendMessageW};
        register_class();
        unsafe {
            let instance = GetModuleHandleW(None).unwrap();
            let make = |class: PCWSTR, parent: Option<HWND>| CreateWindowExW(Default::default(), class, None, WS_POPUP, 0, 0, 400, 400, parent, None, Some(instance.into()), None).unwrap();
            let island = make(w!("STATIC"), Some(HWND_MESSAGE));
            let preview = || {
                let h = make(CLASS, None);
                SetWindowLongPtrW(h, GWLP_USERDATA, island.0 as isize);
                h
            };
            let at = LPARAM((200 << 16) | 100);
            let send = |h: HWND, m: u32| SendMessageW(h, m, None, Some(at));
            let told = || {
                let mut msg = MSG::default();
                std::iter::from_fn(|| PeekMessageW(&mut msg, Some(island), WM_APP_PREVIEW, WM_APP_PREVIEW, PM_REMOVE).as_bool().then(|| Signal::from_id(msg.wParam.0).unwrap())).collect::<Vec<_>>()
            };
            let first = preview();
            for m in [WM_LBUTTONDOWN, WM_LBUTTONUP, WM_LBUTTONDBLCLK] {
                send(first, m);
            }
            assert_eq!(told(), [Signal::Click, Signal::Twice]);
            let _ = DestroyWindow(first);
            let next = preview();
            for m in [WM_LBUTTONDOWN, WM_LBUTTONUP] {
                send(next, m);
            }
            assert_eq!(told(), [Signal::Click]);
            // Let go in the same window, a double click is still one thing.
            for m in [WM_LBUTTONDBLCLK, WM_LBUTTONUP] {
                send(next, m);
            }
            assert_eq!(told(), [Signal::Twice]);
            let _ = DestroyWindow(next);
            let _ = DestroyWindow(island);
        }
    }

    #[test]
    fn a_click_finds_the_row_it_is_on() {
        let list = RectF { x: 24.0, y: 64.0, w: 400.0, h: 3.5 * ROW_H };
        assert_eq!(row_at(list, 3, 30.0, 64.0), Some(0));
        assert_eq!(row_at(list, 3, 30.0, 64.0 + 2.5 * ROW_H), Some(2));
        // Below the last whole row, above the first, beside them.
        assert_eq!(row_at(list, 3, 30.0, 64.0 + 3.2 * ROW_H), None);
        assert_eq!(row_at(list, 3, 30.0, 60.0), None);
        assert_eq!(row_at(list, 3, 10.0, 70.0), None);
    }

    #[test]
    fn the_back_button_is_left_of_the_others() {
        let (back, [full, _, _]) = (back_button(), buttons(LEAST.0 + 2.0 * PAD));
        assert!(back.x >= 0.0 && back.y >= 0.0 && back.y + back.h <= HEAD && back.x + back.w < full.x);
    }

    #[test]
    fn the_buttons_are_inside_the_header() {
        let [full, open, close] = buttons(424.0);
        assert!(full.x + full.w <= open.x && open.x + open.w <= close.x && close.x + close.w <= 424.0);
        assert!(full.y >= 0.0 && full.y + full.h <= HEAD);
    }

    #[test]
    fn header_buttons_have_distinct_hit_targets() {
        let [full, open, close] = buttons(424.0);
        assert_eq!(header_hit(424.0, full.x + 1.0, full.y + 1.0, false), HeaderHit::Fullscreen);
        assert_eq!(header_hit(424.0, open.x + 1.0, open.y + 1.0, false), HeaderHit::Open);
        assert_eq!(header_hit(424.0, close.x + 1.0, close.y + 1.0, false), HeaderHit::Close);
        assert_eq!(header_hit(424.0, 100.0, 20.0, false), HeaderHit::Drag);
    }

    #[test]
    fn fullscreen_text_fills_the_available_screen() {
        let (w, h) = body_size(&Body::Text(String::new()), SCREEN, 1.0, true);
        assert_eq!(w, SCREEN.0 - 2.0 * PAD);
        assert_eq!(h, SCREEN.1 - HEAD - PAD);
    }
}
