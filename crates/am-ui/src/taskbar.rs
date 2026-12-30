//! Previous, play/pause and next buttons under the window preview that the
//! Windows taskbar shows on hover. Elsewhere this does nothing.

/// A button of the taskbar preview.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[cfg_attr(not(windows), allow(dead_code))]
pub enum Button {
    Previous,
    TogglePlay,
    Next,
}

#[cfg(windows)]
mod native {
    use std::cell::RefCell;
    use std::sync::atomic::{AtomicIsize, AtomicU32, Ordering};
    use std::sync::OnceLock;

    use rust_glass::winit::raw_window_handle::{HasWindowHandle, RawWindowHandle};
    use rust_glass::winit::window::Window;
    use windows::Win32::System::Com::{CoCreateInstance, CLSCTX_INPROC_SERVER};
    use windows::Win32::UI::Shell::{
        ITaskbarList3, TaskbarList, THBF_DISABLED, THBF_ENABLED, THB_FLAGS, THB_ICON, THB_TOOLTIP,
        THUMBBUTTON,
    };
    use windows::Win32::UI::WindowsAndMessaging::HICON;
    use windows_sys::Win32::Foundation::{HWND, LPARAM, LRESULT, WPARAM};
    use windows_sys::Win32::UI::HiDpi::{GetDpiForWindow, GetSystemMetricsForDpi};
    use windows_sys::Win32::UI::Shell::{DefSubclassProc, RemoveWindowSubclass, SetWindowSubclass};
    use windows_sys::Win32::UI::WindowsAndMessaging::{
        CreateIcon, DestroyIcon, PostMessageW, RegisterWindowMessageW, SM_CXSMICON, WM_COMMAND,
        WM_NCDESTROY,
    };
    use zeno::{Mask, Transform};

    use super::Button;
    use crate::lang::tr;

    const SUBCLASS_ID: usize = 0x414E;
    /// Notification code of `WM_COMMAND` for a click on a thumbnail button.
    const THBN_CLICKED: usize = 0x1800;
    const HAS_TRACK: u32 = 1;
    const PLAYING: u32 = 2;

    // Shapes in a 24x24 box.
    const PREVIOUS: &str = "M21.5 5.5L12 12l9.5 6.5z M12 5.5L2.5 12L12 18.5z";
    const PLAY: &str = "M6.5 3.5L20.5 12L6.5 20.5z";
    const PAUSE: &str = "M6 4h4.5v16H6z M13.5 4H18v16h-4.5z";
    const NEXT: &str = "M2.5 5.5L12 12l-9.5 6.5z M12 5.5L21.5 12L12 18.5z";

    /// The window the buttons belong to, readable from any thread.
    static WINDOW: AtomicIsize = AtomicIsize::new(0);
    /// What the buttons have to show, as `HAS_TRACK | PLAYING` bits.
    static PLAYBACK: AtomicU32 = AtomicU32::new(0);

    struct Buttons {
        press: Box<dyn Fn(Button)>,
        /// Previous, play, pause, next.
        icons: [HICON; 4],
        /// `None` until the taskbar has a button for the window.
        taskbar: Option<ITaskbarList3>,
    }

    thread_local! {
        static BUTTONS: RefCell<Option<Buttons>> = const { RefCell::new(None) };
    }

    fn wide(text: &str) -> Vec<u16> {
        text.encode_utf16().chain(Some(0)).collect()
    }

    fn registered(message: &'static OnceLock<u32>, name: &str) -> u32 {
        // SAFETY: the name is a nul-terminated string for the whole call.
        *message.get_or_init(|| unsafe { RegisterWindowMessageW(wide(name).as_ptr()) })
    }

    /// Sent by Explorer when the taskbar button appears, also after a restart.
    fn created_message() -> u32 {
        static MESSAGE: OnceLock<u32> = OnceLock::new();
        registered(&MESSAGE, "TaskbarButtonCreated")
    }

    fn refresh_message() -> u32 {
        static MESSAGE: OnceLock<u32> = OnceLock::new();
        registered(&MESSAGE, "AppleMusicRust.RefreshThumbBar")
    }

    pub fn install(window: &Window, press: impl Fn(Button) + 'static) {
        let Ok(handle) = window.window_handle() else {
            return;
        };
        let RawWindowHandle::Win32(handle) = handle.as_raw() else {
            return;
        };
        let hwnd = handle.hwnd.get() as HWND;
        // SAFETY: the handle is the live window of this thread.
        let dpi = unsafe { GetDpiForWindow(hwnd) }.max(96);
        // SAFETY: reads a system metric.
        let size = unsafe { GetSystemMetricsForDpi(SM_CXSMICON, dpi) }.max(16);
        // The preview follows the system theme, not the app's.
        let shade = if light_taskbar() { 0x20 } else { 0xFF };
        let icons = [PREVIOUS, PLAY, PAUSE, NEXT].map(|path| icon(path, size as u32, shade));
        BUTTONS.set(Some(Buttons {
            press: Box::new(press),
            icons,
            taskbar: None,
        }));
        // Registered before the taskbar can send it.
        created_message();
        // SAFETY: the window belongs to this thread and the procedure is
        // removed when it is destroyed.
        if unsafe { SetWindowSubclass(hwnd, Some(procedure), SUBCLASS_ID, 0) } == 0 {
            tracing::warn!("taskbar preview buttons not hooked");
            return;
        }
        WINDOW.store(hwnd as isize, Ordering::Release);
    }

    pub fn sync(has_track: bool, playing: bool) {
        let state = u32::from(has_track) * HAS_TRACK + u32::from(playing) * PLAYING;
        if PLAYBACK.swap(state, Ordering::AcqRel) == state {
            return;
        }
        let window = WINDOW.load(Ordering::Acquire);
        if window != 0 {
            // SAFETY: posting is allowed from any thread and fails harmlessly
            // once the window is gone.
            unsafe { PostMessageW(window as HWND, refresh_message(), 0, 0) };
        }
    }

    fn light_taskbar() -> bool {
        crate::system_theme::personalize("SystemUsesLightTheme").is_some_and(|light| light != 0)
    }

    /// Draws one shape as a `size` pixel icon with an alpha channel.
    fn icon(path: &str, size: u32, shade: u8) -> HICON {
        let mut coverage = vec![0u8; (size * size) as usize];
        let scale = size as f32 / 24.0;
        Mask::new(path)
            .size(size, size)
            .transform(Some(Transform::scale(scale, scale)))
            .render_into(&mut coverage, None);
        let color: Vec<u8> = coverage
            .iter()
            .flat_map(|&alpha| [shade, shade, shade, alpha])
            .collect();
        // One bit per pixel in rows padded to 16 bits; alpha does the masking.
        let mask = vec![0u8; (size.div_ceil(16) * 2 * size) as usize];
        // SAFETY: both buffers match the given dimensions and are copied.
        let handle = unsafe {
            CreateIcon(
                std::ptr::null_mut(),
                size as i32,
                size as i32,
                1,
                32,
                mask.as_ptr(),
                color.as_ptr(),
            )
        };
        HICON(handle)
    }

    fn describe(buttons: &Buttons) -> [THUMBBUTTON; 3] {
        let state = PLAYBACK.load(Ordering::Acquire);
        let flags = if state & HAS_TRACK != 0 {
            THBF_ENABLED
        } else {
            THBF_DISABLED
        };
        let [previous, play, pause, next] = buttons.icons;
        let (toggle, label) = if state & PLAYING != 0 {
            (pause, tr("Pause"))
        } else {
            (play, tr("Play"))
        };
        let button = |id: Button, icon: HICON, tip: &str| {
            let mut button = THUMBBUTTON {
                dwMask: THB_ICON | THB_TOOLTIP | THB_FLAGS,
                iId: id as u32,
                hIcon: icon,
                dwFlags: flags,
                ..Default::default()
            };
            for (slot, unit) in button.szTip.iter_mut().zip(tip.encode_utf16()) {
                *slot = unit;
            }
            button
        };
        [
            button(Button::Previous, previous, tr("Previous")),
            button(Button::TogglePlay, toggle, label),
            button(Button::Next, next, tr("Next")),
        ]
    }

    fn add(hwnd: HWND) {
        // The call may pump messages, so nothing stays borrowed across it.
        let Some(described) = BUTTONS.with_borrow(|buttons| buttons.as_ref().map(describe)) else {
            return;
        };
        let window = windows::Win32::Foundation::HWND(hwnd);
        // SAFETY: winit initialises COM on the thread that owns its windows,
        // and `window` is the one receiving this message.
        let added = unsafe {
            CoCreateInstance::<_, ITaskbarList3>(&TaskbarList, None, CLSCTX_INPROC_SERVER).and_then(
                |taskbar| {
                    taskbar.HrInit()?;
                    taskbar.ThumbBarAddButtons(window, &described)?;
                    Ok(taskbar)
                },
            )
        };
        match added {
            Ok(taskbar) => {
                BUTTONS.with_borrow_mut(|buttons| {
                    if let Some(buttons) = buttons {
                        buttons.taskbar = Some(taskbar);
                    }
                });
                // Playback may have changed while the buttons were being added.
                refresh(hwnd);
            }
            Err(error) => tracing::warn!(%error, "taskbar buttons"),
        }
    }

    fn refresh(hwnd: HWND) {
        let Some((taskbar, described)) = BUTTONS.with_borrow(|buttons| {
            let buttons = buttons.as_ref()?;
            Some((buttons.taskbar.clone()?, describe(buttons)))
        }) else {
            return;
        };
        let window = windows::Win32::Foundation::HWND(hwnd);
        // SAFETY: the interface was created on this thread for this window.
        if let Err(error) = unsafe { taskbar.ThumbBarUpdateButtons(window, &described) } {
            tracing::debug!(%error, "updating the taskbar buttons");
        }
    }

    fn clicked(id: usize) {
        let button = [Button::Previous, Button::TogglePlay, Button::Next]
            .into_iter()
            .find(|button| *button as usize == id);
        BUTTONS.with_borrow(|buttons| {
            if let (Some(buttons), Some(button)) = (buttons, button) {
                (buttons.press)(button);
            }
        });
    }

    unsafe extern "system" fn procedure(
        hwnd: HWND,
        message: u32,
        wparam: WPARAM,
        lparam: LPARAM,
        id: usize,
        _data: usize,
    ) -> LRESULT {
        if message == created_message() {
            add(hwnd);
        } else if message == refresh_message() {
            refresh(hwnd);
        } else if message == WM_COMMAND && (wparam >> 16) & 0xFFFF == THBN_CLICKED {
            clicked(wparam & 0xFFFF);
            return 0;
        } else if message == WM_NCDESTROY {
            WINDOW.store(0, Ordering::Release);
            // SAFETY: removes exactly the subclass installed above.
            unsafe { RemoveWindowSubclass(hwnd, Some(procedure), id) };
            if let Some(buttons) = BUTTONS.take() {
                for icon in buttons.icons {
                    // SAFETY: created by `icon` and no longer referenced.
                    unsafe { DestroyIcon(icon.0) };
                }
            }
        }
        // SAFETY: forwards the untouched message to the next procedure.
        unsafe { DefSubclassProc(hwnd, message, wparam, lparam) }
    }
}

#[cfg(not(windows))]
mod native {
    use rust_glass::winit::window::Window;

    pub fn install(_window: &Window, _press: impl Fn(super::Button) + 'static) {}
    pub fn sync(_has_track: bool, _playing: bool) {}
}

pub use native::{install, sync};
