use rust_glass::WindowIcon;

const APP_ICON: &[u8] = include_bytes!("../assets/app-icon.png");

/// Decodes the embedded PNG into the RGBA format expected by rust-glass.
pub(crate) fn load() -> Option<WindowIcon> {
    let decoded = match image::load_from_memory(APP_ICON) {
        Ok(decoded) => decoded,
        Err(error) => {
            tracing::warn!(%error, "the app icon can't be read");
            return None;
        }
    };
    let rgba = decoded.to_rgba8();
    let (width, height) = (rgba.width(), rgba.height());
    Some(WindowIcon {
        width,
        height,
        rgba: rgba.into_raw(),
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn embedded_icon_has_rgba_pixels() {
        let icon = load().expect("embedded icon");
        assert_eq!((icon.width, icon.height), (256, 256));
        assert_eq!(icon.rgba.len(), 256 * 256 * 4);
    }
}
