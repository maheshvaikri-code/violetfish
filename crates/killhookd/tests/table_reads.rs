//! PT1 (D-296): a reading of the process table is whole while another
//! thread of the same process reaps every child that exits, as the anchor's
//! main thread does (`waitpid(-1)`) while its watchdog reads the table.
//!
//! The only test in this binary, so that the reaping takes no other test's
//! child.

use killhookd::procs;
use std::process::Command;
use std::thread;

#[test]
fn pt1_a_table_read_is_whole_while_another_thread_reaps_every_child() {
    let mut sleeper = Command::new("sleep").arg("60").spawn().unwrap();
    let target = sleeper.id() as i32;
    let reaper = thread::spawn(move || loop {
        let mut status = 0;
        // SAFETY: status points to a valid integer.
        let pid = unsafe { libc::waitpid(-1, &mut status, 0) };
        if pid == target || pid < 0 {
            break;
        }
    });
    let me = std::process::id() as i32;
    let (mut plain, mut with_start) = (0, 0);
    for _ in 0..100 {
        if !procs::snapshot().iter().any(|p| p.pid == me) {
            plain += 1;
        }
        if !procs::snapshot_with_start()
            .iter()
            .any(|(p, _)| p.pid == me)
        {
            with_start += 1;
        }
    }
    let _ = sleeper.kill();
    reaper.join().unwrap();
    // The reaper has taken its status already; this only says so.
    let _ = sleeper.wait();
    assert_eq!(
        (plain, with_start),
        (0, 0),
        "readings of 100 that did not hold this process: (snapshot, snapshot_with_start)"
    );
}
