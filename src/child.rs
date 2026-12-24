//! A program that runs for minutes: its output goes into a log file, and at a time limit it is ended
//! together with everything it started.

use rustix::process::{Pid, Signal, getpgrp, getpid, kill_process, kill_process_group};
use std::fs::{self, File};
use std::io;
use std::os::unix::process::CommandExt;
use std::process::{Child, Command, ExitStatus, Stdio};
use std::thread;
use std::time::{Duration, Instant};

/// How often the program is looked at, and how long killed processes get before the next look.
const LOOK_EVERY: Duration = Duration::from_millis(50);
/// How long sysup goes on ending what the program started; only a process stuck in the kernel
/// takes longer than a moment.
const END_LIMIT: Duration = Duration::from_secs(10);

/// Runs the program with both output streams in `log` and nothing on its input. None when the
/// limit passed: the program and everything it started were ended.
///
/// The program gets a process group of its own, so that it can be ended as a whole; for the same
/// reason a terminal's Ctrl+C does not reach it.
pub fn run_with_log(
    command: &mut Command,
    log: &File,
    limit: Duration,
) -> io::Result<Option<ExitStatus>> {
    adopt_orphans();
    let mut child = command
        .stdin(Stdio::null())
        .stdout(log.try_clone()?)
        .stderr(log.try_clone()?)
        .process_group(0)
        .spawn()?;
    let started = Instant::now();
    loop {
        if let Some(status) = child.try_wait()? {
            return Ok(Some(status));
        }
        if started.elapsed() >= limit {
            end_with_everything_started(&mut child)?;
            return Ok(None);
        }
        thread::sleep(LOOK_EVERY);
    }
}

/// From now on a process whose parent ends becomes a child of sysup, not of the system's first
/// process: so a process that left the program's group (a daemon does) is still found.
#[cfg(target_os = "linux")]
fn adopt_orphans() {
    // Without it the program's group is still ended as a whole.
    let _ = rustix::process::set_child_subreaper(Some(getpid()));
}

#[cfg(not(target_os = "linux"))]
fn adopt_orphans() {}

/// Ends the program's group, then whatever had left the group: each such process becomes a child
/// of sysup once its parent has ended.
fn end_with_everything_started(child: &mut Child) -> io::Result<()> {
    // The program has not been waited for, so its id still names its group and no other. A group
    // that has just ended by itself is no error.
    let _ = kill_process_group(Pid::from_child(child), Signal::KILL);
    child.wait()?;
    let started = Instant::now();
    while started.elapsed() < END_LIMIT {
        // The processes just killed end first, so that what they started is sysup's by now.
        thread::sleep(LOOK_EVERY);
        let left = adopted();
        if left.is_empty() {
            break;
        }
        for id in left {
            let _ = kill_process(id, Signal::KILL);
        }
    }
    Ok(())
}

/// The living children of sysup outside its own process group: the ones it adopted. sysup never
/// waits for them, so none of these ids can have passed to another process. None where the system
/// has no `/proc`.
fn adopted() -> Vec<Pid> {
    let Ok(processes) = fs::read_dir("/proc") else {
        return Vec::new();
    };
    processes
        .filter_map(Result::ok)
        .filter_map(|process| fs::read(process.path().join("stat")).ok())
        .filter_map(|stat| adopted_in(&String::from_utf8_lossy(&stat), getpid(), getpgrp()))
        .collect()
}

/// The process of one `/proc/ID/stat` text, `ID (NAME) STATE PARENT GROUP …`, when it is alive, a
/// child of `parent` and not in `group`. The name may hold spaces and parentheses.
fn adopted_in(stat: &str, parent: Pid, group: Pid) -> Option<Pid> {
    let (id, _) = stat.split_once(' ')?;
    let (_, after_name) = stat.rsplit_once(')')?;
    let mut fields = after_name.split_whitespace();
    let state = fields.next()?;
    let mut next_id = || Pid::from_raw(fields.next()?.parse().ok()?);
    let is_adopted = next_id()? == parent && next_id()? != group && state != "Z";
    is_adopted
        .then(|| Pid::from_raw(id.parse().ok()?))
        .flatten()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::flow_tests::one_logged_program_at_a_time;
    use std::path::{Path, PathBuf};

    /// An empty folder for this test's files, inside the crate's build folder.
    fn scratch(name: &str) -> PathBuf {
        let dir = Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("target/test-scratch/child")
            .join(name);
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();
        dir
    }

    /// Runs the shell script in the folder; its log is the file `log` there.
    fn run_script(folder: &Path, script: &str, limit: Duration) -> Option<ExitStatus> {
        let log = File::create(folder.join("log")).unwrap();
        let mut command = Command::new("/bin/sh");
        command.args(["-c", script]).current_dir(folder);
        run_with_log(&mut command, &log, limit).unwrap()
    }

    /// Whether the process whose id the file holds still runs.
    fn runs(id_file: &Path) -> bool {
        let id = fs::read_to_string(id_file).unwrap();
        let ps = Command::new("ps")
            .args(["-o", "stat=", "-p", id.trim()])
            .output()
            .unwrap();
        let state = String::from_utf8(ps.stdout).unwrap();
        !(state.trim().is_empty() || state.trim().starts_with('Z'))
    }

    #[test]
    fn a_program_that_ends_in_time_gives_its_status_and_both_streams_in_the_log() {
        let _turn = one_logged_program_at_a_time();
        let folder = scratch("in_time");
        let script = "echo out; echo error >&2; cat; exit 3";
        let status = run_script(&folder, script, Duration::from_secs(20)).unwrap();
        assert_eq!(status.code(), Some(3));
        assert_eq!(
            fs::read_to_string(folder.join("log")).unwrap(),
            "out\nerror\n"
        );
    }

    #[test]
    fn at_the_limit_the_program_and_a_child_it_started_are_ended() {
        let _turn = one_logged_program_at_a_time();
        let folder = scratch("limit");
        let script = "echo $$ >program; sleep 60 & echo $! >child; wait";
        let started = Instant::now();
        assert_eq!(
            run_script(&folder, script, Duration::from_millis(500)),
            None
        );
        assert!(started.elapsed() < Duration::from_secs(20));
        assert!(!runs(&folder.join("program")));
        assert!(!runs(&folder.join("child")));
    }

    /// A daemon and the child it starts: both are in a session of their own, and the daemon's
    /// parent has ended before the limit.
    #[cfg(target_os = "linux")]
    #[test]
    fn at_the_limit_a_daemon_that_left_the_group_is_ended_too_with_what_it_started() {
        let _turn = one_logged_program_at_a_time();
        let folder = scratch("daemon");
        fs::write(
            folder.join("daemon.sh"),
            "echo $$ >daemon; sleep 60 & echo $! >of_daemon; wait\n",
        )
        .unwrap();
        let script = "(setsid sh daemon.sh &); sleep 60";
        assert_eq!(run_script(&folder, script, Duration::from_secs(1)), None);
        assert!(!runs(&folder.join("daemon")));
        assert!(!runs(&folder.join("of_daemon")));
    }

    #[test]
    fn only_a_living_child_outside_the_own_group_counts_as_adopted() {
        let id = |n| Pid::from_raw(n).unwrap();
        let read = |stat: &str| adopted_in(stat, id(10), id(9));
        assert_eq!(read("77 (a) b (c) S 10 70 70 0 -1"), Some(id(77)));
        assert_eq!(read("77 (ended) Z 10 70 70 0 -1"), None);
        assert_eq!(read("77 (another's child) S 11 70 70 0 -1"), None);
        assert_eq!(read("77 (started by sysup itself) S 10 9 9 0 -1"), None);
        assert_eq!(read(""), None);
    }
}
