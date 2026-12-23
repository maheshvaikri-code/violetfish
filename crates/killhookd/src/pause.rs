//! A switch for tests only (D-257): `KILLHOOK_TEST_PAUSE_BETWEEN_WRITES`
//! names a file, and an order or a reset then stops between its two writes,
//! its record in the audit log and its latch, so that a test can ask the
//! check service what it answers in between. `vf` reads it for its orders
//! and resets, and a run's supervisor for the holds its own rules issue.
//!
//! Debug builds only, as `KILLHOOK_TEST_START_DELAY_MS` is: a release build
//! ignores it, and says so. Either way a warning is printed whenever it is
//! set.

use std::path::PathBuf;
use std::sync::OnceLock;
use std::time::{Duration, Instant};

/// The switch's name.
pub const SWITCH: &str = "KILLHOOK_TEST_PAUSE_BETWEEN_WRITES";
/// How long a stop lasts at most, so that a test that fails cannot leave an
/// order unfinished for good.
const LONGEST: Duration = Duration::from_secs(60);

static FILE: OnceLock<Option<PathBuf>> = OnceLock::new();

/// Reads the switch from this process's environment, once: `who` names the
/// program in its warning. Later calls change nothing.
pub fn read_at_start(who: &str) {
    FILE.get_or_init(|| {
        let file = std::env::var_os(SWITCH).map(PathBuf::from)?;
        if cfg!(debug_assertions) {
            eprintln!(
                "{who}: warning: {SWITCH} is set, which is for tests only: an order or a reset stops between its two writes until the file it names is removed (D-257)"
            );
            Some(file)
        } else {
            eprintln!(
                "{who}: warning: {SWITCH} is set, which is for tests only, and a release build ignores it (D-257)"
            );
            None
        }
    });
}

/// With the switch read and set: creates its file, then waits until the
/// file is removed, for at most a minute. Otherwise returns at once.
pub fn between_writes() {
    let Some(Some(file)) = FILE.get() else {
        return;
    };
    if std::fs::write(file, b"paused between the two writes\n").is_err() {
        return;
    }
    let until = Instant::now() + LONGEST;
    while file.exists() && Instant::now() < until {
        std::thread::sleep(Duration::from_millis(10));
    }
}
