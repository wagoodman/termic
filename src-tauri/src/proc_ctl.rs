//! Process signalling, one API over two process models.
//!
//! Unix: children the app spawns with `new_group` lead their own process
//! group, and `signal_group(pgid)` is `kill(-pgid, sig)`, so a language
//! server's `cargo check` or a run script's dev server dies with its
//! leader. `signal_pid` is a plain `kill(pid, sig)`.
//!
//! Windows has no process groups in that sense (CREATE_NEW_PROCESS_GROUP
//! only scopes console Ctrl events). The equivalent here is a tree kill:
//! snapshot the process table, collect every descendant of the root by
//! parent pid, and TerminateProcess each one, children first. There is
//! no graceful SIGTERM for console programs either, so `Sig::Term` is
//! forceful on Windows; the callers that wait for a graceful exit (the
//! run-script port release, the transcript flush before archive) just
//! see the process gone sooner. A PTY child is tree-killed too: its
//! leader is often `cmd.exe` running an npm `.cmd` shim, and killing
//! only the shim would leave `node.exe` holding the worktree open, which
//! blocks archive from deleting it.

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Sig {
    Term,
    Kill,
    /// Terminal hangup. Unix only: a shell writes its history file on HUP,
    /// and zsh in particular exits on SIGTERM WITHOUT saving it, so a
    /// history-preserving shutdown has to start here.
    #[cfg(unix)]
    Hup,
}

/// Signal one process.
pub fn signal_pid(pid: i32, sig: Sig) {
    imp::signal_pid(pid, sig)
}

/// Signal a process group (unix) or a process tree (Windows) led by
/// `pgid`. The child must have been spawned through `new_group`.
pub fn signal_group(pgid: i32, sig: Sig) {
    imp::signal_group(pgid, sig)
}

/// Whether `pid` is still running (a probe, sends nothing).
pub fn pid_alive(pid: i32) -> bool {
    imp::pid_alive(pid)
}

/// Whether any member of the group led by `pgid` is still running. On
/// Windows this is the leader only.
pub fn group_alive(pgid: i32) -> bool {
    imp::group_alive(pgid)
}

/// Make `cmd`'s child lead its own group, so `signal_group` reaches its
/// descendants. On Windows it also suppresses the console window a GUI
/// app's console child would otherwise flash.
pub fn new_group(cmd: &mut std::process::Command) -> &mut std::process::Command {
    imp::new_group(cmd)
}

/// Keep a background console program from flashing a console window.
/// A no-op off Windows. Every `Command` the app runs for its own
/// purposes (git, gh, rg, docker, LSPs) goes through this or
/// `new_group`; a PTY child does not need it (ConPTY owns its console).
pub fn hide_console(cmd: &mut std::process::Command) -> &mut std::process::Command {
    imp::hide_console(cmd)
}

#[cfg(unix)]
mod imp {
    use super::Sig;

    fn raw(sig: Sig) -> libc::c_int {
        match sig {
            Sig::Term => libc::SIGTERM,
            Sig::Kill => libc::SIGKILL,
            Sig::Hup => libc::SIGHUP,
        }
    }

    pub fn signal_pid(pid: i32, sig: Sig) {
        // SAFETY: kill(2) takes plain ints; a stale pid just fails.
        unsafe { libc::kill(pid, raw(sig)) };
    }

    pub fn signal_group(pgid: i32, sig: Sig) {
        // SAFETY: as above; a negative pid addresses the process group.
        unsafe { libc::kill(-pgid, raw(sig)) };
    }

    pub fn pid_alive(pid: i32) -> bool {
        // kill(pid, 0) probes without signalling; a reaped pid is ESRCH.
        unsafe { libc::kill(pid, 0) == 0 }
    }

    pub fn group_alive(pgid: i32) -> bool {
        unsafe { libc::kill(-pgid, 0) == 0 }
    }

    pub fn new_group(cmd: &mut std::process::Command) -> &mut std::process::Command {
        use std::os::unix::process::CommandExt;
        cmd.process_group(0)
    }

    pub fn hide_console(cmd: &mut std::process::Command) -> &mut std::process::Command {
        cmd
    }
}

#[cfg(windows)]
mod imp {
    use super::Sig;
    use std::os::windows::process::CommandExt;
    use windows_sys::Win32::Foundation::{CloseHandle, INVALID_HANDLE_VALUE, STILL_ACTIVE};
    use windows_sys::Win32::System::Diagnostics::ToolHelp::{
        CreateToolhelp32Snapshot, Process32FirstW, Process32NextW, PROCESSENTRY32W, TH32CS_SNAPPROCESS,
    };
    use windows_sys::Win32::System::Threading::{
        GetExitCodeProcess, OpenProcess, TerminateProcess, PROCESS_QUERY_LIMITED_INFORMATION,
        PROCESS_TERMINATE,
    };

    const CREATE_NO_WINDOW: u32 = 0x0800_0000;
    const CREATE_NEW_PROCESS_GROUP: u32 = 0x0000_0200;

    fn terminate(pid: u32) {
        // SAFETY: plain Win32 calls; a stale pid just fails to open.
        unsafe {
            let h = OpenProcess(PROCESS_TERMINATE, 0, pid);
            if !h.is_null() {
                TerminateProcess(h, 1);
                CloseHandle(h);
            }
        }
    }

    /// Every (pid, parent pid) pair in the process table.
    fn process_table() -> Vec<(u32, u32)> {
        let mut out = Vec::new();
        // SAFETY: standard ToolHelp snapshot walk over a zeroed entry
        // whose dwSize is set as the API requires.
        unsafe {
            let snap = CreateToolhelp32Snapshot(TH32CS_SNAPPROCESS, 0);
            if snap == INVALID_HANDLE_VALUE {
                return out;
            }
            let mut e: PROCESSENTRY32W = std::mem::zeroed();
            e.dwSize = std::mem::size_of::<PROCESSENTRY32W>() as u32;
            if Process32FirstW(snap, &mut e) != 0 {
                loop {
                    out.push((e.th32ProcessID, e.th32ParentProcessID));
                    if Process32NextW(snap, &mut e) == 0 {
                        break;
                    }
                }
            }
            CloseHandle(snap);
        }
        out
    }

    /// Process creation time (FILETIME ticks), or None if the process is
    /// gone or not ours to query.
    fn created(pid: u32) -> Option<u64> {
        use windows_sys::Win32::Foundation::FILETIME;
        use windows_sys::Win32::System::Threading::GetProcessTimes;
        // SAFETY: query-only handle, closed before return; FILETIMEs are
        // plain out-params.
        unsafe {
            let h = OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, 0, pid);
            if h.is_null() {
                return None;
            }
            let z = FILETIME { dwLowDateTime: 0, dwHighDateTime: 0 };
            let (mut c, mut e, mut k, mut u) = (z, z, z, z);
            let ok = GetProcessTimes(h, &mut c, &mut e, &mut k, &mut u) != 0;
            CloseHandle(h);
            ok.then(|| ((c.dwHighDateTime as u64) << 32) | c.dwLowDateTime as u64)
        }
    }

    /// The root and all its descendants, deepest first.
    ///
    /// Windows never updates a process's parent pid when the parent dies,
    /// and it reuses pids. So an unrelated orphan whose long-dead parent
    /// happened to hold one of these pids would look like a child. A real
    /// child is created after its parent, so anything created earlier than
    /// the pid it claims as parent is not adopted. `created` is injected
    /// so the ordering logic is testable without real processes.
    pub(super) fn tree(
        root: u32,
        table: &[(u32, u32)],
        created: &dyn Fn(u32) -> Option<u64>,
    ) -> Vec<u32> {
        let mut order = vec![root];
        let mut i = 0;
        while i < order.len() {
            let parent = order[i];
            let parent_born = created(parent);
            for &(pid, ppid) in table {
                if ppid != parent || pid == 0 || order.contains(&pid) {
                    continue;
                }
                let adopt = match (parent_born, created(pid)) {
                    (Some(p), Some(c)) => c >= p,
                    // Cannot tell (the process exited meanwhile, or is not
                    // queryable): leave it alone rather than risk a stranger.
                    _ => false,
                };
                if adopt {
                    order.push(pid);
                }
            }
            i += 1;
        }
        order.reverse();
        order
    }

    pub fn signal_pid(pid: i32, _sig: Sig) {
        // Tree kill even for a single pid: see the module doc.
        signal_group(pid, Sig::Kill)
    }

    pub fn signal_group(pgid: i32, _sig: Sig) {
        if pgid <= 0 {
            return;
        }
        for pid in tree(pgid as u32, &process_table(), &created) {
            terminate(pid);
        }
    }

    pub fn pid_alive(pid: i32) -> bool {
        if pid <= 0 {
            return false;
        }
        // SAFETY: query-only handle, closed before return.
        unsafe {
            let h = OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, 0, pid as u32);
            if h.is_null() {
                return false;
            }
            let mut code = 0u32;
            let ok = GetExitCodeProcess(h, &mut code) != 0;
            CloseHandle(h);
            ok && code == STILL_ACTIVE as u32
        }
    }

    pub fn group_alive(pgid: i32) -> bool {
        pid_alive(pgid)
    }

    pub fn new_group(cmd: &mut std::process::Command) -> &mut std::process::Command {
        cmd.creation_flags(CREATE_NEW_PROCESS_GROUP | CREATE_NO_WINDOW)
    }

    pub fn hide_console(cmd: &mut std::process::Command) -> &mut std::process::Command {
        cmd.creation_flags(CREATE_NO_WINDOW)
    }
}

#[cfg(all(test, windows))]
mod tests {
    #[test]
    fn tree_orders_descendants_first_and_skips_stale_parent_pids() {
        // 10 -> 11 -> 13, 10 -> 12; 20 is unrelated. 14 claims 10 as its
        // parent but was created BEFORE 10: a reused pid, not a child.
        let table = [(10, 1), (11, 10), (12, 10), (13, 11), (20, 1), (14, 10)];
        let born = |p: u32| Some(match p { 14 => 1, 10 => 5, _ => 9 });
        let t = super::imp::tree(10, &table, &born);
        assert_eq!(*t.last().unwrap(), 10);
        let pos = |p| t.iter().position(|&x| x == p).unwrap();
        assert!(pos(13) < pos(11));
        assert!(t.contains(&12));
        assert!(!t.contains(&20));
        assert!(!t.contains(&14));
    }
}

#[cfg(all(test, unix))]
mod tests {
    use super::*;

    #[test]
    fn group_kill_reaches_the_leader_and_reports_it_gone() {
        let mut cmd = std::process::Command::new("sleep");
        cmd.arg("30");
        new_group(&mut cmd);
        let mut child = cmd.spawn().unwrap();
        let pid = child.id() as i32;
        assert!(pid_alive(pid));
        signal_group(pid, Sig::Kill);
        child.wait().unwrap();
        assert!(!pid_alive(pid));
    }
}

/// Method-chain form of `new_group`, for builder chains
/// like `Command::new(x).stdout(..).new_group().spawn()`.
pub trait CommandProcExt {
    fn new_group(&mut self) -> &mut Self;
}

impl CommandProcExt for std::process::Command {
    fn new_group(&mut self) -> &mut Self {
        new_group(self)
    }
}

/// `Command::new` for the app's own background work (git, gh, rg, docker,
/// language servers, scripts): identical off Windows, and on Windows it
/// never flashes a console window. Release builds are GUI-subsystem, so
/// every console child would otherwise get a fresh black window for the
/// length of its run, which for a `git status` poll means a flicker every
/// few seconds.
pub fn command(program: impl AsRef<std::ffi::OsStr>) -> std::process::Command {
    let mut cmd = std::process::Command::new(program);
    hide_console(&mut cmd);
    // A Linux AppImage's bundled-library environment stops here: a no-op
    // everywhere else. See appimage_env.rs.
    crate::appimage_env::scrub(&mut cmd);
    cmd
}

/// A finished `run_bounded` child.
pub struct Bounded {
    pub status: std::process::ExitStatus,
    pub stdout: Vec<u8>,
    pub stderr: Vec<u8>,
}

#[derive(Debug)]
pub enum BoundedErr {
    /// It never started (`NotFound` when the binary is gone), or waiting on
    /// it failed.
    Io(std::io::Error),
    /// Past the deadline: its group was killed. What it wrote to stderr.
    Timeout(Vec<u8>),
}

/// Run `cmd` with stdin null, in its own group, killed with that group past
/// `timeout`. Each stream keeps at most `cap` bytes; the rest is drained and
/// dropped, so a chatty child never blocks on a full pipe.
///
/// Completion is the child's exit, not its pipes' EOF: a descendant that
/// inherited them (a helper daemon) would otherwise hold every call to the
/// deadline. Past exit the pipes get `GRACE` to close, then the group is
/// killed, and after one more `GRACE` whatever was read is kept even if a
/// straggler outlived the kill (it left the group, or a cage would not let
/// the signal through). A waiter thread blocks on `wait()` and the caller on
/// a channel, never a sleep poll (performance.md, bear trap 9).
pub fn run_bounded(mut cmd: std::process::Command, timeout: std::time::Duration, cap: u64) -> Result<Bounded, BoundedErr> {
    use std::io::Read;
    use std::process::Stdio;
    use std::sync::{mpsc, Arc, Mutex};
    use std::time::{Duration, Instant};
    const GRACE: Duration = Duration::from_secs(2);
    // None once collected: a straggler still writing is drained and dropped.
    type Drained = (Arc<Mutex<Option<Vec<u8>>>>, mpsc::Receiver<()>);
    // the buffer is shared, not sent at EOF, so a pipe held open past the
    // grace still hands back what it already said.
    // ponytail: a drain whose pipe a straggler holds forever blocks in
    // `read` forever (one thread, one fd). Closing it under a blocked read
    // is not reliable on macOS; a pipe-closing poll loop is the upgrade.
    fn drain(r: Option<impl Read + Send + 'static>, cap: usize) -> Drained {
        let buf = Arc::new(Mutex::new(Some(Vec::new())));
        let (tx, rx) = mpsc::channel();
        let b = buf.clone();
        std::thread::spawn(move || {
            if let Some(mut r) = r {
                let mut chunk = [0u8; 8192];
                loop {
                    match r.read(&mut chunk) {
                        Ok(0) => break,
                        Ok(n) => {
                            if let Some(b) = b.lock().unwrap_or_else(|e| e.into_inner()).as_mut() {
                                let room = cap.saturating_sub(b.len());
                                b.extend_from_slice(&chunk[..n.min(room)]);
                            }
                        }
                        Err(e) if e.kind() == std::io::ErrorKind::Interrupted => {}
                        Err(_) => break,
                    }
                }
            }
            let _ = tx.send(());
        });
        (buf, rx)
    }
    cmd.stdin(Stdio::null()).stdout(Stdio::piped()).stderr(Stdio::piped());
    new_group(&mut cmd);
    let mut child = cmd.spawn().map_err(BoundedErr::Io)?;
    let pid = child.id() as i32;
    let cap = usize::try_from(cap).unwrap_or(usize::MAX);
    let streams = [drain(child.stdout.take(), cap), drain(child.stderr.take(), cap)];
    // the waiter sees the exit but leaves the child unreaped and hands it
    // back, so `pid` cannot be reused (unix) and its handle stays open
    // (Windows) while the group kill below still targets it.
    let (tx, rx) = mpsc::channel();
    std::thread::spawn(move || { let r = exited(&mut child); let _ = tx.send((r, child)); });
    // both pipes closed within GRACE, else kill the group and give them one
    // more; then take what each one read.
    let collect = |streams: [Drained; 2]| {
        let wait_all = |by: Instant| streams.iter().all(|(_, done)| done.recv_timeout(by.saturating_duration_since(Instant::now())).is_ok());
        if !wait_all(Instant::now() + GRACE) {
            signal_group(pid, Sig::Kill);
            wait_all(Instant::now() + GRACE);
        }
        streams.map(|(b, _)| b.lock().unwrap_or_else(|e| e.into_inner()).take().unwrap_or_default())
    };
    match rx.recv_timeout(timeout) {
        Ok((Ok(()), mut child)) => {
            let [stdout, stderr] = collect(streams);
            let status = child.wait().map_err(BoundedErr::Io)?;
            Ok(Bounded { status, stdout, stderr })
        }
        Ok((Err(e), mut child)) => {
            let _ = child.wait();
            Err(BoundedErr::Io(e))
        }
        Err(_) => {
            // the leader too, in case it moved itself out of its group: it
            // is not reaped yet, so its pid is still its own.
            signal_group(pid, Sig::Kill);
            signal_pid(pid, Sig::Kill);
            let child = rx.recv().ok().map(|(_, c)| c);
            let [_, stderr] = collect(streams);
            if let Some(mut c) = child { let _ = c.wait(); }
            Err(BoundedErr::Timeout(stderr))
        }
    }
}

/// Block until `child` has exited, without reaping it.
#[cfg(unix)]
fn exited(child: &mut std::process::Child) -> std::io::Result<()> {
    loop {
        // SAFETY: a zeroed siginfo_t is a valid out-param; WNOWAIT leaves
        // the child waitable, so `Child::wait` still reaps it later.
        let mut info: libc::siginfo_t = unsafe { std::mem::zeroed() };
        let r = unsafe { libc::waitid(libc::P_PID, child.id() as libc::id_t, &mut info, libc::WEXITED | libc::WNOWAIT) };
        if r == 0 { return Ok(()); }
        let e = std::io::Error::last_os_error();
        if e.kind() != std::io::ErrorKind::Interrupted { return Err(e); }
    }
}

/// Windows: waiting does not free the pid while `Child` holds its handle.
#[cfg(not(unix))]
fn exited(child: &mut std::process::Child) -> std::io::Result<()> {
    child.wait().map(drop)
}

#[cfg(all(test, unix))]
mod bounded_tests {
    use super::*;
    use std::time::{Duration, Instant};

    fn sh(script: &str) -> std::process::Command {
        let mut c = std::process::Command::new("/bin/sh");
        c.args(["-c", script]);
        c
    }

    #[test]
    fn reports_output_exit_and_null_stdin() {
        let b = run_bounded(sh("printf v; echo oops >&2; cat; exit 3"), Duration::from_secs(5), 64).unwrap();
        assert_eq!(b.status.code(), Some(3));
        assert_eq!(b.stdout, b"v");
        assert_eq!(String::from_utf8_lossy(&b.stderr).trim(), "oops");
        assert!(matches!(run_bounded(std::process::Command::new("/nonexistent/x"), Duration::from_secs(1), 64),
            Err(BoundedErr::Io(e)) if e.kind() == std::io::ErrorKind::NotFound));
    }

    #[test]
    fn deadline_kills_the_group() {
        let t = Instant::now();
        let r = run_bounded(sh("echo started >&2; sleep 30 & wait"), Duration::from_millis(300), 64);
        assert!(matches!(r, Err(BoundedErr::Timeout(e)) if e.starts_with(b"started")));
        assert!(t.elapsed() < Duration::from_secs(8));
    }

    #[test]
    fn exit_not_eof_ends_the_run_and_output_is_capped() {
        // the leader exits while a background child still holds its pipes.
        let t = Instant::now();
        let b = run_bounded(sh("head -c 5000 /dev/zero; sleep 30 & exit 0"), Duration::from_secs(20), 100).unwrap();
        assert!(b.status.success());
        assert_eq!(b.stdout.len(), 100);
        assert!(t.elapsed() < Duration::from_secs(10), "waited on the straggler's EOF");
    }

    #[test]
    fn output_survives_a_straggler_the_group_kill_cannot_reach() {
        // the straggler leaves the group (setsid) and holds stdout open past
        // both graces: the run still ends, with what the leader said.
        let t = Instant::now();
        let script = "echo said; perl -MPOSIX -e 'POSIX::setsid(); sleep 8' & exit 0";
        let b = run_bounded(sh(script), Duration::from_secs(20), 64).unwrap();
        assert!(b.status.success());
        assert_eq!(b.stdout, b"said\n");
        // both graces ran (the straggler really held the pipe), and no more.
        let took = t.elapsed();
        assert!(took >= Duration::from_secs(3) && took < Duration::from_secs(7), "{took:?}");
    }
}
