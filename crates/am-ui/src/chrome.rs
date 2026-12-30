//! Native window chrome: a borderless window rounded by a Win32 window region,
//! with dragging and resizing left to the system through `WM_NCHITTEST`.
//!
//! The region is the shape of the window itself, so nothing inside the window
//! has to imitate rounded corners. Outside Windows the system decorations stay.

/// Height, in points, of the strip that drags the window.
pub const TITLE_BAR: f32 = 40.0;

/// Corner radius of the window, in points.
#[cfg(windows)]
const CORNER_RADIUS: f32 = 14.0;
/// Width, in points, of the edges that resize the window.
#[cfg(windows)]
const RESIZE_BORDER: f32 = 6.0;

#[cfg(windows)]
mod native {
    use std::sync::atomic::{AtomicBool, AtomicIsize, AtomicU32, Ordering};

    use rust_glass::winit::raw_window_handle::{HasWindowHandle, RawWindowHandle};
    use rust_glass::winit::window::Window;
    use windows_sys::Win32::Foundation::{HWND, LPARAM, LRESULT, RECT, WPARAM};
    use windows_sys::Win32::Graphics::Gdi::{CreateRoundRectRgn, DeleteObject, SetWindowRgn};
    use windows_sys::Win32::UI::HiDpi::GetDpiForWindow;
    use windows_sys::Win32::UI::Shell::{DefSubclassProc, RemoveWindowSubclass, SetWindowSubclass};
    use windows_sys::Win32::UI::WindowsAndMessaging::{
        GetWindowRect, IsIconic, IsZoomed, SetForegroundWindow, ShowWindow, HTBOTTOM, HTBOTTOMLEFT,
        HTBOTTOMRIGHT, HTCAPTION, HTCLIENT, HTLEFT, HTRIGHT, HTTOP, HTTOPLEFT, HTTOPRIGHT,
        SW_RESTORE, WM_NCDESTROY, WM_NCHITTEST, WM_SIZE,
    };

    const SUBCLASS_ID: usize = 0x414D;

    /// Widths, in points, of the parts of the title strip that stay clickable:
    /// the window buttons on the left and, in narrow windows, the account button
    /// on the right.
    static CLIENT_LEFT: AtomicU32 = AtomicU32::new(84);
    static CLIENT_RIGHT: AtomicU32 = AtomicU32::new(0);
    /// The window of the app, for the links that come from other programs.
    static MAIN: AtomicIsize = AtomicIsize::new(0);
    /// The window fills the monitor: square, and not to be moved or resized.
    static FULLSCREEN: AtomicBool = AtomicBool::new(false);

    #[derive(Clone, Copy)]
    pub struct WindowHandle(isize);

    impl WindowHandle {
        pub fn of(window: &Window) -> Option<Self> {
            match window.window_handle().ok()?.as_raw() {
                RawWindowHandle::Win32(handle) => Some(Self(handle.hwnd.get())),
                _ => None,
            }
        }

        fn raw(self) -> HWND {
            self.0 as HWND
        }

        /// Removes the system decorations and starts keeping the region in sync.
        pub fn install(self, _window: &Window) {
            // Decorations are set when the native window is created; changing
            // them here would resize an already restored client area.
            // SAFETY: the handle comes from the live winit window and this runs
            // on the thread that owns it. The procedure is removed on destroy.
            let installed =
                unsafe { SetWindowSubclass(self.raw(), Some(procedure), SUBCLASS_ID, 0) };
            if installed == 0 {
                tracing::warn!("can't hook the window: corners not updated");
            }
            apply_region(self.raw());
            MAIN.store(self.0, Ordering::Relaxed);
        }

        /// Call it before the window changes size, in either direction.
        pub fn set_fullscreen(self, on: bool) {
            FULLSCREEN.store(on, Ordering::Relaxed);
            apply_region(self.raw());
        }

        /// For what is put inside the window.
        pub fn borrowed(
            &self,
        ) -> Result<
            rust_glass::winit::raw_window_handle::WindowHandle<'_>,
            rust_glass::winit::raw_window_handle::HandleError,
        > {
            use rust_glass::winit::raw_window_handle as raw;
            let id = std::num::NonZeroIsize::new(self.0).ok_or(raw::HandleError::Unavailable)?;
            let handle = RawWindowHandle::Win32(raw::Win32WindowHandle::new(id));
            // SAFETY: it is the window of the app, open for as long as its pages.
            Ok(unsafe { raw::WindowHandle::borrow_raw(handle) })
        }
    }

    /// Brings the window of the app before the others, from any thread.
    pub fn raise() {
        let window = MAIN.load(Ordering::Relaxed) as HWND;
        if window.is_null() {
            return;
        }
        // SAFETY: a window closed in the meantime only makes the calls fail.
        unsafe {
            if IsIconic(window) != 0 {
                ShowWindow(window, SW_RESTORE);
            }
            SetForegroundWindow(window);
        }
    }

    pub fn set_title_bar_insets(left: f32, right: f32) {
        CLIENT_LEFT.store(left.max(0.0) as u32, Ordering::Relaxed);
        CLIENT_RIGHT.store(right.max(0.0) as u32, Ordering::Relaxed);
    }

    fn scale(hwnd: HWND) -> f32 {
        // SAFETY: the handle is the window that received the message.
        let dpi = unsafe { GetDpiForWindow(hwnd) };
        if dpi == 0 {
            1.0
        } else {
            dpi as f32 / 96.0
        }
    }

    fn window_rect(hwnd: HWND) -> Option<RECT> {
        let mut rect = RECT {
            left: 0,
            top: 0,
            right: 0,
            bottom: 0,
        };
        // SAFETY: `rect` is a valid out pointer for the duration of the call.
        (unsafe { GetWindowRect(hwnd, &mut rect) } != 0).then_some(rect)
    }

    /// Rounds the window, or clears the region while it fills the screen.
    fn apply_region(hwnd: HWND) {
        let Some(rect) = window_rect(hwnd) else {
            return;
        };
        let diameter = (super::CORNER_RADIUS * 2.0 * scale(hwnd)).round() as i32;
        // SAFETY: the region is handed to the system on success and deleted
        // otherwise; a null region restores the rectangular window.
        unsafe {
            if IsZoomed(hwnd) != 0 || FULLSCREEN.load(Ordering::Relaxed) {
                SetWindowRgn(hwnd, std::ptr::null_mut(), 1);
                return;
            }
            let region = CreateRoundRectRgn(
                0,
                0,
                rect.right - rect.left + 1,
                rect.bottom - rect.top + 1,
                diameter,
                diameter,
            );
            if !region.is_null() && SetWindowRgn(hwnd, region, 1) == 0 {
                DeleteObject(region);
            }
        }
    }

    fn hit_test(hwnd: HWND, lparam: LPARAM) -> Option<u32> {
        if FULLSCREEN.load(Ordering::Relaxed) {
            return Some(HTCLIENT);
        }
        let rect = window_rect(hwnd)?;
        // Screen coordinates are signed: monitors can sit left of the primary.
        let x = i32::from((lparam & 0xFFFF) as u16 as i16);
        let y = i32::from(((lparam >> 16) & 0xFFFF) as u16 as i16);
        let scale = scale(hwnd);
        let points = |value: i32| value as f32 / scale;
        let (from_left, from_right) = (points(x - rect.left), points(rect.right - x));
        let (from_top, from_bottom) = (points(y - rect.top), points(rect.bottom - y));

        // SAFETY: the handle is the window that received the message.
        if unsafe { IsZoomed(hwnd) } == 0 {
            let border = super::RESIZE_BORDER;
            let left = from_left < border;
            let right = from_right <= border;
            let top = from_top < border;
            let bottom = from_bottom <= border;
            let edge = match (left, right, top, bottom) {
                (true, _, true, _) => Some(HTTOPLEFT),
                (_, true, true, _) => Some(HTTOPRIGHT),
                (true, _, _, true) => Some(HTBOTTOMLEFT),
                (_, true, _, true) => Some(HTBOTTOMRIGHT),
                (true, ..) => Some(HTLEFT),
                (_, true, ..) => Some(HTRIGHT),
                (_, _, true, _) => Some(HTTOP),
                (_, _, _, true) => Some(HTBOTTOM),
                _ => None,
            };
            if edge.is_some() {
                return edge;
            }
        }
        let in_title_bar = from_top < super::TITLE_BAR
            && from_left >= CLIENT_LEFT.load(Ordering::Relaxed) as f32
            && from_right > CLIENT_RIGHT.load(Ordering::Relaxed) as f32;
        Some(if in_title_bar { HTCAPTION } else { HTCLIENT })
    }

    unsafe extern "system" fn procedure(
        hwnd: HWND,
        message: u32,
        wparam: WPARAM,
        lparam: LPARAM,
        id: usize,
        _data: usize,
    ) -> LRESULT {
        match message {
            WM_NCHITTEST => {
                if let Some(hit) = hit_test(hwnd, lparam) {
                    return hit as LRESULT;
                }
            }
            WM_SIZE => apply_region(hwnd),
            WM_NCDESTROY => {
                // SAFETY: removes exactly the subclass installed above.
                unsafe { RemoveWindowSubclass(hwnd, Some(procedure), id) };
            }
            _ => {}
        }
        // SAFETY: forwards the untouched message to winit's window procedure.
        unsafe { DefSubclassProc(hwnd, message, wparam, lparam) }
    }
}

#[cfg(not(windows))]
mod native {
    use rust_glass::winit::window::Window;

    #[derive(Clone, Copy)]
    pub struct WindowHandle;

    #[allow(dead_code)]
    impl WindowHandle {
        pub fn of(_window: &Window) -> Option<Self> {
            None
        }
        pub fn install(self, _window: &Window) {}
        pub fn set_fullscreen(self, _on: bool) {}
    }

    pub fn raise() {}

    pub fn set_title_bar_insets(_left: f32, _right: f32) {}
}

pub use native::{raise, set_title_bar_insets, WindowHandle};
