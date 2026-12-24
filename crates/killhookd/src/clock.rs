//! The machine's monotonic clock and which boot it counts from (D-261), for
//! the times on the audit log's entries.

use std::sync::OnceLock;

/// CLOCK_MONOTONIC in nanoseconds: the clock `kh-receiver` stamps its
/// events with (D-159), one for every process on the machine, which
/// nothing can adjust or step. Its zero is arbitrary and is reset when the
/// machine starts again, so a reading means something only beside another
/// of the same `boot`. On macOS this clock goes on counting while the
/// machine sleeps, as `mach_continuous_time` does.
// The fields' types vary between platforms; on some the conversion is none.
#[allow(clippy::useless_conversion)]
pub fn monotonic_ns() -> Option<i64> {
    let mut now = libc::timespec {
        tv_sec: 0,
        tv_nsec: 0,
    };
    // SAFETY: clock_gettime writes the timespec given, nothing else.
    let read = unsafe { libc::clock_gettime(libc::CLOCK_MONOTONIC, &mut now) };
    (read == 0).then(|| i64::from(now.tv_sec) * 1_000_000_000 + i64::from(now.tv_nsec))
}

/// Which start of the machine the monotonic clock counts from: Linux's
/// boot id, or macOS's boot session. `None` when it cannot be read. Read
/// once a process: it cannot change while the process lives.
pub fn boot() -> Option<&'static str> {
    static BOOT: OnceLock<Option<String>> = OnceLock::new();
    BOOT.get_or_init(read_boot).as_deref()
}

#[cfg(target_os = "linux")]
fn read_boot() -> Option<String> {
    let text = std::fs::read_to_string("/proc/sys/kernel/random/boot_id").ok()?;
    let boot = text.trim();
    (!boot.is_empty()).then(|| boot.to_string())
}

#[cfg(target_os = "macos")]
fn read_boot() -> Option<String> {
    let name = c"kern.bootsessionuuid";
    let mut buffer = [0u8; 64];
    let mut length = buffer.len();
    // SAFETY: sysctlbyname writes at most `length` bytes to the buffer and
    // sets `length` to how many it wrote; nothing is set (new is null).
    let read = unsafe {
        libc::sysctlbyname(
            name.as_ptr(),
            buffer.as_mut_ptr().cast(),
            &mut length,
            std::ptr::null_mut(),
            0,
        )
    };
    if read != 0 {
        return None;
    }
    let bytes = &buffer[..length.min(buffer.len())];
    let bytes = bytes.split(|b| *b == 0).next().unwrap_or_default();
    let boot = std::str::from_utf8(bytes).ok()?.trim();
    (!boot.is_empty()).then(|| boot.to_string())
}

#[cfg(not(any(target_os = "linux", target_os = "macos")))]
fn read_boot() -> Option<String> {
    None
}
