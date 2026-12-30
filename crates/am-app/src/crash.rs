//! What is left of a crash. The released Windows program has no console, so a panic
//! would close it without a word and leave nothing in the log.

use std::io::Write;
use std::path::{Path, PathBuf};

/// Records every panic in the log and in `crash.log`. When `tell` is set and the
/// panic is on this thread, the one the program can't do without, it also says so
/// in a window (Windows only).
pub fn watch(log_dir: Option<PathBuf>, tell: bool) {
    let main = std::thread::current().id();
    let default = std::panic::take_hook();
    std::panic::set_hook(Box::new(move |info| {
        default(info);
        // The panic's own text: `info` displays as "panicked at file:line:\nmessage".
        let text = info.to_string();
        tracing::error!("{text}");
        let saved = log_dir.as_deref().and_then(|dir| record(dir, &text).ok());
        #[cfg(windows)]
        if tell && std::thread::current().id() == main {
            show(&text, saved.as_deref());
        }
        #[cfg(not(windows))]
        let _ = (tell, main, saved);
    }));
}

/// Adds the crash to `crash.log`. Unlike `app.log`, it isn't started afresh at
/// every launch, so opening the app again doesn't lose it.
fn record(dir: &Path, text: &str) -> std::io::Result<PathBuf> {
    std::fs::create_dir_all(dir)?;
    let path = dir.join("crash.log");
    let mut file = std::fs::OpenOptions::new()
        .create(true)
        .append(true)
        .open(&path)?;
    let now = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(0, |time| time.as_secs());
    writeln!(
        file,
        "version {} on {}, unix time {now}\n{text}\n",
        env!("CARGO_PKG_VERSION"),
        std::env::consts::OS
    )?;
    Ok(path)
}

#[cfg(windows)]
fn show(text: &str, saved: Option<&Path>) {
    use windows::core::{w, HSTRING};
    use windows::Win32::UI::WindowsAndMessaging::{
        MessageBoxW, MB_ICONERROR, MB_OK, MB_SETFOREGROUND,
    };

    let mut message = format!("Apple Music Rust stopped because of an error.\n\n{text}");
    if let Some(path) = saved {
        message.push_str(&format!("\n\nSaved in {}", path.display()));
    }
    // On a thread of its own: the one that panicked may be inside the window's
    // message handler, which a message box would enter again.
    let _ = std::thread::spawn(move || {
        // SAFETY: both texts end with a null and live until the call returns.
        unsafe {
            MessageBoxW(
                None,
                &HSTRING::from(message),
                w!("Apple Music Rust"),
                MB_OK | MB_SETFOREGROUND | MB_ICONERROR,
            );
        }
    })
    .join();
}

#[cfg(test)]
mod tests {
    #[test]
    fn a_panic_is_kept_across_launches() {
        let dir = std::env::temp_dir().join(format!("am-crash-{}", std::process::id()));
        super::watch(Some(dir.clone()), false);
        for message in ["first failure", "second failure"] {
            assert!(std::thread::spawn(move || panic!("{message}"))
                .join()
                .is_err());
        }
        let _ = std::panic::take_hook();
        let log = std::fs::read_to_string(dir.join("crash.log")).expect("crash.log");
        std::fs::remove_dir_all(dir).expect("clean up");
        assert!(log.contains("first failure"), "{log}");
        assert!(log.contains("second failure"), "{log}");
        assert!(log.contains("crash.rs"), "the place of the panic: {log}");
        assert!(log.contains(env!("CARGO_PKG_VERSION")), "{log}");
    }
}
