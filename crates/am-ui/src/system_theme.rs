//! Whether the system asks its programs for a light or a dark appearance.

/// A color setting of Windows. `None` when it has never been set.
#[cfg(windows)]
pub fn personalize(setting: &str) -> Option<u32> {
    use windows_sys::Win32::System::Registry::{RegGetValueW, HKEY_CURRENT_USER, RRF_RT_REG_DWORD};

    let wide = |text: &str| -> Vec<u16> { text.encode_utf16().chain([0]).collect() };
    let key = wide(r"Software\Microsoft\Windows\CurrentVersion\Themes\Personalize");
    let name = wide(setting);
    let mut value = 0u32;
    let mut size = 4u32;
    // SAFETY: `value` holds the `size` bytes that the call may write.
    let status = unsafe {
        RegGetValueW(
            HKEY_CURRENT_USER,
            key.as_ptr(),
            name.as_ptr(),
            RRF_RT_REG_DWORD,
            std::ptr::null_mut(),
            (&raw mut value).cast(),
            &mut size,
        )
    };
    (status == 0).then_some(value)
}

/// `None` where the system does not say.
#[cfg(windows)]
pub fn prefers_dark() -> Option<bool> {
    personalize("AppsUseLightTheme").map(|light| light == 0)
}

#[cfg(not(windows))]
pub fn prefers_dark() -> Option<bool> {
    None
}
