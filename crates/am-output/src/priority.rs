//! Which threads go first when the processor is busy. Sound needs little of it, but
//! always on time.

/// Puts the calling thread ahead of the ordinary ones. Where the system refuses, it
/// stays as it was.
#[cfg(target_os = "linux")]
pub fn first() {
    /// As high as RealtimeKit allows by itself.
    const NICE: i32 = -11;

    // SAFETY: both only tell which process and thread this is.
    let (process, thread) = unsafe { (libc::getpid() as u64, libc::gettid() as u64) };
    // Only a service of the system may raise a thread; the sound doesn't wait for it.
    std::thread::spawn(move || {
        let asked = zbus::blocking::Connection::system().and_then(|bus| {
            bus.call_method(
                Some("org.freedesktop.RealtimeKit1"),
                "/org/freedesktop/RealtimeKit1",
                Some("org.freedesktop.RealtimeKit1"),
                "MakeThreadHighPriorityWithPID",
                &(process, thread, NICE),
            )
        });
        if let Err(error) = asked {
            tracing::info!(%error, "the sound has no precedence");
        }
    });
}

#[cfg(windows)]
pub fn first() {
    use windows::Win32::System::Threading::{
        GetCurrentThread, SetThreadPriority, THREAD_PRIORITY_HIGHEST,
    };
    // SAFETY: the handle is that of the calling thread and needs no closing.
    if let Err(error) = unsafe { SetThreadPriority(GetCurrentThread(), THREAD_PRIORITY_HIGHEST) } {
        tracing::info!(%error, "the sound has no precedence");
    }
}

#[cfg(not(any(windows, target_os = "linux")))]
pub fn first() {}

/// Puts the calling thread behind the others, for what may be late unnoticed.
#[cfg(target_os = "linux")]
pub fn last() {
    // SAFETY: on Linux this changes the calling thread alone, and lowering is
    // always allowed.
    unsafe {
        libc::setpriority(libc::PRIO_PROCESS, 0, 10);
    }
}

#[cfg(windows)]
pub fn last() {
    use windows::Win32::System::Threading::{
        GetCurrentThread, SetThreadPriority, THREAD_PRIORITY_BELOW_NORMAL,
    };
    // SAFETY: the handle is that of the calling thread and needs no closing.
    let _ = unsafe { SetThreadPriority(GetCurrentThread(), THREAD_PRIORITY_BELOW_NORMAL) };
}

#[cfg(not(any(windows, target_os = "linux")))]
pub fn last() {}

#[cfg(all(test, target_os = "linux"))]
mod tests {
    #[test]
    #[ignore = "requires RealtimeKit"]
    fn a_thread_is_put_first() {
        super::first();
        // SAFETY: reads the priority of this thread.
        let nice = || unsafe { libc::getpriority(libc::PRIO_PROCESS, libc::gettid() as u32) };
        let limit = std::time::Instant::now() + std::time::Duration::from_secs(2);
        while nice() == 0 && std::time::Instant::now() < limit {
            std::thread::sleep(std::time::Duration::from_millis(10));
        }
        assert_eq!(nice(), -11);
    }
}
