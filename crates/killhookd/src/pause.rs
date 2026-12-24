//! A switch for tests only (D-257): `KILLHOOK_TEST_PAUSE_BETWEEN_WRITES`
//! names a file, and an order or a reset then stops between its two writes,
//! its record in the audit log and its latch, so that a test can ask the
//! check service what it answers in between. `vf` reads it for its orders
//! and resets, and a run's supervisor for the holds its own rules issue.
//!
//! A second, `KILLHOOK_TEST_PAUSE_BEFORE_RELEASE` (D-265), stops the gate
//! of a run between its reading of the latches and its logging of a
//! call's release, so that a test can latch the run in between. Only a
//! run's supervisor reads it.
//!
//! Debug builds only, as every switch for tests is: a release build ignores
//! it, and says so. Either way a warning is printed whenever it is set
//! (`test_switch`).

use std::path::PathBuf;
use std::sync::OnceLock;
use std::time::{Duration, Instant};

/// The switch's name.
pub const SWITCH: &str = "KILLHOOK_TEST_PAUSE_BETWEEN_WRITES";
/// The gate's switch (D-265).
pub const RELEASE_SWITCH: &str = "KILLHOOK_TEST_PAUSE_BEFORE_RELEASE";
/// How long a stop lasts at most, so that a test that fails cannot leave an
/// order unfinished for good.
const LONGEST: Duration = Duration::from_secs(60);

static FILE: OnceLock<Option<PathBuf>> = OnceLock::new();
static RELEASE_FILE: OnceLock<Option<PathBuf>> = OnceLock::new();

/// The owner's rule for every switch for tests (23 December 2026): when
/// `name` is set, `who` warns that it is, saying what it does here, or, in a
/// release build, that it is ignored. Returns its value where it takes
/// effect, in a debug build; `None` where it is not set or is ignored.
pub fn test_switch(who: &str, name: &str, what: &str) -> Option<std::ffi::OsString> {
    let value = std::env::var_os(name)?;
    if cfg!(debug_assertions) {
        eprintln!("{who}: warning: {name} is set, which is for tests only: {what}");
        Some(value)
    } else {
        eprintln!(
            "{who}: warning: {name} is set, which is for tests only, and a release build ignores it"
        );
        None
    }
}

/// Reads the switch from this process's environment, once: `who` names the
/// program in its warning. Later calls change nothing.
pub fn read_at_start(who: &str) {
    FILE.get_or_init(|| {
        test_switch(
            who,
            SWITCH,
            "an order or a reset stops between its two writes until the file it names is removed (D-257)",
        )
        .map(PathBuf::from)
    });
}

/// Reads the gate's switch from this process's environment, once (D-265).
pub fn read_release_at_start(who: &str) {
    RELEASE_FILE.get_or_init(|| {
        test_switch(
            who,
            RELEASE_SWITCH,
            "the gate stops each call it would release between its reading of the latches and its logging of the release, until the file it names is removed (D-265)",
        )
        .map(PathBuf::from)
    });
}

/// With the switch read and set: creates its file, then waits until the
/// file is removed, for at most a minute. Otherwise returns at once.
pub fn between_writes() {
    if let Some(Some(file)) = FILE.get() {
        stop(file, b"paused between the two writes\n");
    }
}

/// With the gate's switch read and set: stops as `between_writes` does.
pub fn before_release() {
    if let Some(Some(file)) = RELEASE_FILE.get() {
        stop(file, b"paused before the release is logged\n");
    }
}

fn stop(file: &std::path::Path, text: &[u8]) {
    if std::fs::write(file, text).is_err() {
        return;
    }
    let until = Instant::now() + LONGEST;
    while file.exists() && Instant::now() < until {
        std::thread::sleep(Duration::from_millis(10));
    }
}
