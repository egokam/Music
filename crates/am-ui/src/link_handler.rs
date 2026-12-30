//! Tells Windows that this app can open the links of Apple Music. Who opens
//! them is chosen by the user, in the settings of Windows.

#[cfg(windows)]
mod native {
    use windows_sys::Win32::System::Registry::{
        RegGetValueW, RegSetKeyValueW, HKEY_CURRENT_USER, REG_SZ, RRF_RT_REG_SZ,
    };

    const NAME: &str = "Apple Music Rust";
    const CLASS: &str = "AppleMusicRust.Link";
    const APP: &str = r"Software\AppleMusicRust\Capabilities";
    /// Those the links of Apple Music come with.
    const SCHEMES: [&str; 4] = ["music", "musics", "itms", "itmss"];

    fn wide(text: &str) -> Vec<u16> {
        text.encode_utf16().chain([0]).collect()
    }

    fn write(key: &str, name: &str, value: &str) -> std::io::Result<()> {
        let (key, name, value) = (wide(key), wide(name), wide(value));
        let bytes = (value.len() * 2) as u32;
        // SAFETY: the strings end with a zero and live until the call returns.
        let code = unsafe {
            RegSetKeyValueW(
                HKEY_CURRENT_USER,
                key.as_ptr(),
                name.as_ptr(),
                REG_SZ,
                value.as_ptr().cast(),
                bytes,
            )
        };
        match code {
            0 => Ok(()),
            code => Err(std::io::Error::from_raw_os_error(code as i32)),
        }
    }

    fn read(key: &str, name: &str) -> Option<String> {
        let (key, name) = (wide(key), wide(name));
        let mut value = [0u16; 256];
        let mut bytes = std::mem::size_of_val(&value) as u32;
        // SAFETY: `value` has room for `bytes` bytes.
        let code = unsafe {
            RegGetValueW(
                HKEY_CURRENT_USER,
                key.as_ptr(),
                name.as_ptr(),
                RRF_RT_REG_SZ,
                std::ptr::null_mut(),
                value.as_mut_ptr().cast(),
                &mut bytes,
            )
        };
        let length = (bytes as usize / 2).saturating_sub(1);
        (code == 0).then(|| String::from_utf16_lossy(&value[..length.min(value.len())]))
    }

    /// Adds the app to those Windows lets choose from.
    pub fn register() -> std::io::Result<()> {
        let program = std::env::current_exe()?.display().to_string();
        let class = format!(r"Software\Classes\{CLASS}");
        write(&class, "", NAME)?;
        write(&class, "URL Protocol", "")?;
        let icon = format!("\"{program}\",0");
        write(&format!(r"{class}\DefaultIcon"), "", &icon)?;
        let command = format!("\"{program}\" --open \"%1\"");
        write(&format!(r"{class}\shell\open\command"), "", &command)?;
        write(APP, "ApplicationName", NAME)?;
        write(APP, "ApplicationDescription", NAME)?;
        for scheme in SCHEMES {
            write(&format!(r"{APP}\URLAssociations"), scheme, CLASS)?;
        }
        write(r"Software\RegisteredApplications", NAME, APP)
    }

    /// Whether the links of Apple Music open here.
    pub fn chosen() -> bool {
        let key = r"Software\Microsoft\Windows\Shell\Associations\UrlAssociations";
        let key = format!(r"{key}\musics\UserChoice");
        read(&key, "ProgId").as_deref() == Some(CLASS)
    }

    pub const CHOICE: &str = "ms-settings:defaultapps?registeredAppUser=Apple%20Music%20Rust";
}

/// Adds the app to the choices of Windows and opens the page to choose it.
#[cfg(windows)]
pub fn ask() -> Result<(), String> {
    native::register().map_err(|e| e.to_string())?;
    am_platform::open_url(native::CHOICE).map_err(|e| e.to_string())
}

#[cfg(windows)]
pub use native::chosen;

#[cfg(not(windows))]
pub fn ask() -> Result<(), String> {
    Err("not supported on this system".into())
}

#[cfg(not(windows))]
pub fn chosen() -> bool {
    false
}

/// How a second copy of the app passes a link to the one already open.
#[cfg(windows)]
fn pipe_name() -> String {
    let user: String = std::env::var("USERNAME")
        .unwrap_or_default()
        .chars()
        .filter(|c| c.is_alphanumeric())
        .collect();
    format!(r"\\.\pipe\apple-music-rust-{user}")
}

/// Longer than any link of Apple Music.
#[cfg(windows)]
const LONGEST: usize = 2048;

/// Gives `link` to the copy of the app already open. False when there is none.
#[cfg(windows)]
pub fn hand_over(link: &str) -> bool {
    use std::io::Write;
    use windows_sys::Win32::UI::WindowsAndMessaging::{AllowSetForegroundWindow, ASFW_ANY};

    if link.len() > LONGEST {
        return false;
    }
    let Ok(mut pipe) = std::fs::OpenOptions::new().write(true).open(pipe_name()) else {
        return false;
    };
    // The click gave this process the right to come to the front.
    // SAFETY: it takes no pointers.
    unsafe { AllowSetForegroundWindow(ASFW_ANY) };
    pipe.write_all(link.as_bytes()).is_ok()
}

#[cfg(not(windows))]
pub fn hand_over(_link: &str) -> bool {
    false
}

/// Receives the links of later copies, for as long as the app is open.
#[cfg(windows)]
pub async fn receive(open: impl Fn(&str)) {
    use tokio::io::AsyncReadExt;
    use tokio::net::windows::named_pipe::ServerOptions;

    let make = |first: bool| {
        let mut options = ServerOptions::new();
        options.access_outbound(false).first_pipe_instance(first);
        options.create(pipe_name())
    };
    // Another copy is already receiving them.
    let Ok(mut pipe) = make(true) else {
        return;
    };
    while pipe.connect().await.is_ok() {
        let Ok(next) = make(false) else {
            return;
        };
        let client = std::mem::replace(&mut pipe, next);
        let mut link = Vec::new();
        let mut client = client.take(LONGEST as u64);
        let read = client.read_to_end(&mut link);
        let read = tokio::time::timeout(std::time::Duration::from_secs(2), read).await;
        // The end of a pipe closed by its writer may come as an error.
        if read.is_err() {
            continue;
        }
        if let Ok(link) = std::str::from_utf8(&link) {
            open(link.trim());
        }
    }
}

#[cfg(not(windows))]
pub async fn receive(_open: impl Fn(&str)) {}

#[cfg(all(test, windows))]
mod tests {
    #[tokio::test(flavor = "multi_thread")]
    async fn a_second_copy_passes_its_link() {
        std::env::set_var("USERNAME", format!("test{}", std::process::id()));
        assert!(!super::hand_over("musics://music.apple.com/it/album/x/1"));
        let (sender, mut links) = tokio::sync::mpsc::unbounded_channel();
        let server = tokio::spawn(super::receive(move |link| {
            let _ = sender.send(link.to_string());
        }));
        for number in 1..=2 {
            let link = format!("musics://music.apple.com/it/album/x/{number}");
            let sent = link.clone();
            let passed = tokio::task::spawn_blocking(move || {
                (0..100).any(|_| {
                    std::thread::sleep(std::time::Duration::from_millis(20));
                    super::hand_over(&sent)
                })
            });
            assert!(passed.await.expect("client"));
            assert_eq!(links.recv().await.as_deref(), Some(link.as_str()));
        }
        server.abort();
    }
}
