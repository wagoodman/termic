//! 1Password stores, read through the desktop app's CLI integration (`op`,
//! approved in the app with Touch ID). Reference-only: Termic reads items
//! and never writes them.
//!
//! Every call is a child `op` with stdin null, the system PATH, and every
//! `OP_*` var removed, so a stray `OP_SERVICE_ACCOUNT_TOKEN` or
//! `OP_SESSION_*` in Termic's own env cannot switch it off the app
//! integration. A read can sit on the app's prompt, so it runs under a
//! timeout and is killed past it.
//!
//! op exits 1 for nearly every failure, so `classify` reads stderr. Its
//! fixtures are synthetic shapes, never pasted op output (CLAUDE.md
//! "Fixtures"). The shapes are op 2.x's as documented, not yet re-measured
//! from a GUI child (sandbox.md "Not measured yet").
//!
//! The e2e build swaps the runner for an in-memory fake (`fake`), driven by
//! the e2e-only `e2e_onepassword_set` command.

use super::store::StoreStatus;
use super::SecretStatus;
use crate::secrets::{SecretDef, StoreDef};
use serde::{Deserialize, Serialize};
use std::time::Duration;

/// How long a read may wait on the app's approval prompt: the agent's
/// request is held that long. Past it the child is killed and the request
/// gets a 503.
const READ_TIMEOUT: Duration = Duration::from_secs(60);
/// The non-prompting calls (version, whoami, account list).
const QUICK_TIMEOUT: Duration = Duration::from_secs(10);

/// One account the app offers the CLI. No secrets: `op account list` only.
#[derive(Clone, Debug, Serialize, PartialEq, Eq)]
pub struct Account {
    /// What `--account` takes: the account's uuid.
    pub id: String,
    pub url: String,
    pub email: String,
}

#[derive(Debug, PartialEq, Eq)]
enum RunErr {
    NotInstalled,
    Timeout,
    Failed(String),
}

/// What a finished op run said.
struct Out {
    ok: bool,
    stdout: Vec<u8>,
    stderr: String,
}

/// The item's bytes as op printed them; `store::read_with` checks them.
pub(crate) fn read_value(s: &SecretDef, store: &StoreDef) -> Result<Vec<u8>, SecretStatus> {
    if !crate::secrets::op_ref_ok(&s.reference) { return Err(SecretStatus::Missing); }
    if !crate::secrets::op_account_ok(&store.account) { return Err(SecretStatus::Error("the store's account is not valid".into())); }
    let out = run(&["read", "--account", &store.account, "--no-newline", &s.reference], READ_TIMEOUT).map_err(|e| match e {
        RunErr::NotInstalled => SecretStatus::Error("the 1Password CLI (op) is not installed".into()),
        // the prompt sat unanswered: as good as a no.
        RunErr::Timeout => SecretStatus::Denied,
        RunErr::Failed(d) => SecretStatus::Error(d),
    })?;
    if out.ok { Ok(out.stdout) } else { Err(classify(&out.stderr)) }
}

/// Whether reads would work right now, without raising a prompt.
pub(crate) fn status(store: &StoreDef) -> StoreStatus {
    if let Some(st) = account_problem(store).or_else(version_problem) { return st; }
    match run(&["whoami", "--account", &store.account, "--format", "json"], QUICK_TIMEOUT) {
        Ok(Out { ok: true, .. }) => StoreStatus::Ready,
        Ok(out) => classify_store(&out.stderr),
        Err(e) => run_err_status(e),
    }
}

/// Raise the app's approval prompt for the account, then report the status.
pub(crate) fn unlock(store: &StoreDef) -> StoreStatus {
    if let Some(st) = account_problem(store).or_else(version_problem) { return st; }
    match run(&["signin", "--account", &store.account], READ_TIMEOUT) {
        Ok(Out { ok: true, .. }) => status(store),
        Ok(out) => classify_store(&out.stderr),
        Err(e) => run_err_status(e),
    }
}

/// The app's accounts, for the Add store dialog. Fails with the store
/// status that explains why (`NotInstalled`, or `Error` with op's line).
pub(crate) fn accounts() -> Result<Vec<Account>, StoreStatus> {
    if let Some(st) = version_problem() { return Err(st); }
    let out = run(&["account", "list", "--format", "json"], QUICK_TIMEOUT).map_err(|e| match e {
        RunErr::Timeout => StoreStatus::Error("the 1Password CLI did not answer".into()),
        e => run_err_status(e),
    })?;
    if !out.ok { return Err(StoreStatus::Error(first_line(&out.stderr))); }
    parse_accounts(&out.stdout).map_err(StoreStatus::Error)
}

fn parse_accounts(json: &[u8]) -> Result<Vec<Account>, String> {
    #[derive(Deserialize)]
    struct Raw {
        #[serde(default)]
        url: String,
        #[serde(default)]
        email: String,
        #[serde(default)]
        account_uuid: String,
    }
    let raw: Vec<Raw> = serde_json::from_slice(json).map_err(|_| "could not read op's account list".to_string())?;
    // only ids a store could save (`op_account_ok`), so the picker never
    // offers one that save then refuses.
    Ok(raw.into_iter().filter(|r| crate::secrets::op_account_ok(&r.account_uuid))
        .map(|r| Account { id: r.account_uuid, url: r.url, email: r.email }).collect())
}

/// Checked at every call that passes `--account`, not only on save: a
/// hand-edited settings file reaches here too.
fn account_problem(store: &StoreDef) -> Option<StoreStatus> {
    (!crate::secrets::op_account_ok(&store.account)).then(|| StoreStatus::Error("the store's account is not valid".into()))
}

fn run_err_status(e: RunErr) -> StoreStatus {
    match e {
        RunErr::NotInstalled => StoreStatus::NotInstalled,
        RunErr::Timeout => StoreStatus::Locked,
        RunErr::Failed(d) => StoreStatus::Error(d),
    }
}

/// op 1.x has no app integration and other flags: refuse it by name rather
/// than misread its errors. A good version is remembered per op file, so a
/// status poll costs one op child, not two.
fn version_problem() -> Option<StoreStatus> {
    static GOOD: std::sync::Mutex<Option<OpId>> = std::sync::Mutex::new(None);
    let id = op_identity();
    if id.is_some() && *GOOD.lock().unwrap_or_else(|e| e.into_inner()) == id { return None; }
    let st = match run(&["--version"], QUICK_TIMEOUT) {
        Ok(out) if out.ok => {
            let v = String::from_utf8_lossy(&out.stdout);
            let v: String = v.trim().chars().take(40).collect();
            match v.split('.').next().and_then(|m| m.parse::<u32>().ok()) {
                Some(m) if m >= 2 => None,
                _ => Some(StoreStatus::Error(format!("1Password CLI 2 or later is needed, found {v}"))),
            }
        }
        Ok(out) => Some(StoreStatus::Error(first_line(&out.stderr))),
        Err(e) => Some(run_err_status(e)),
    };
    if st.is_none() { *GOOD.lock().unwrap_or_else(|e| e.into_inner()) = id; }
    st
}

/// The op file `run` would use and when it last changed: an upgrade is a new
/// identity. None in the e2e build, which has no file.
type OpId = (std::path::PathBuf, std::time::SystemTime);

#[cfg(not(feature = "e2e"))]
fn op_identity() -> Option<OpId> {
    let p = find_op().ok()?;
    let t = std::fs::metadata(&p).and_then(|m| m.modified()).ok()?;
    Some((p, t))
}

#[cfg(feature = "e2e")]
fn op_identity() -> Option<OpId> { None }

/// op's stderr, as a read's status. Lowercased substring matches on the
/// message, never on the timestamped prefix.
pub(crate) fn classify(stderr: &str) -> SecretStatus {
    let m = message(stderr).to_ascii_lowercase();
    let has = |needles: &[&str]| needles.iter().any(|n| m.contains(n));
    if has(&["authorization prompt dismissed", "authorization denied", "authorization timeout", "user cancelled", "canceled by user"]) {
        SecretStatus::Denied
    } else if has(&["isn't a vault", "isn't an item", "isn't a field", "does not have a field", "no item found",
        "invalid secret reference", "could not parse secret reference", "more than one item matches"]) {
        SecretStatus::Missing
    } else if has(&["not currently signed in", "account is not signed in", "session expired", "is locked",
        "connecting to desktop app", "connection to the 1password app", "lost connection", "biometric unlock"]) {
        SecretStatus::Locked
    } else {
        SecretStatus::Error(first_line(stderr))
    }
}

/// op's stderr, as a store's status.
fn classify_store(stderr: &str) -> StoreStatus {
    let m = message(stderr).to_ascii_lowercase();
    if ["no accounts configured", "isn't a valid account", "no account found", "account not found"].iter().any(|n| m.contains(n)) {
        return StoreStatus::SignedOut;
    }
    match classify(stderr) {
        SecretStatus::Locked => StoreStatus::Locked,
        SecretStatus::Denied => StoreStatus::Locked,
        SecretStatus::Error(d) => StoreStatus::Error(d),
        SecretStatus::Missing | SecretStatus::Readable => StoreStatus::Error(first_line(stderr)),
    }
}

/// The first stderr line without op's `[ERROR] <date> <time> ` prefix.
fn message(stderr: &str) -> &str {
    let line = stderr.lines().map(str::trim).find(|l| !l.is_empty()).unwrap_or("");
    let Some(rest) = line.strip_prefix("[ERROR]") else { return line };
    // `[ERROR] 2026/01/02 03:04:05 message`: skip the date and time.
    let mut parts = rest.trim_start().splitn(3, ' ');
    match (parts.next(), parts.next(), parts.next()) {
        (Some(d), Some(t), Some(msg)) if d.contains('/') && t.contains(':') => msg.trim(),
        _ => rest.trim(),
    }
}

/// `message`, capped so a chatty failure cannot fill the UI.
fn first_line(stderr: &str) -> String {
    let m = message(stderr);
    let m = if m.is_empty() { "the 1Password CLI failed" } else { m };
    m.chars().take(200).collect()
}

// ─── the runner ──────────────────────────────────────────────────────

#[cfg(not(feature = "e2e"))]
fn run(args: &[&str], timeout: Duration) -> Result<Out, RunErr> {
    run_at(&find_op()?, args, timeout)
}

#[cfg(not(feature = "e2e"))]
fn run_at(op: &std::path::Path, args: &[&str], timeout: Duration) -> Result<Out, RunErr> {
    let mut cmd = crate::proc_ctl::command(op);
    // the system dirs only: the shell's PATH has dirs a cage can write
    // (`~/.local/bin`), and anything op ran from there would run uncaged.
    cmd.args(args).env("PATH", "/usr/bin:/bin:/usr/sbin:/sbin");
    // no op-side cache (and no cache daemon): values live in Termic's TTL
    // cache only. Unmeasured against a real op, see S1.
    cmd.arg("--cache=false");
    for (k, _) in std::env::vars_os() {
        if k.to_string_lossy().starts_with("OP_") { cmd.env_remove(&k); }
    }
    run_with_timeout(cmd, timeout)
}

/// The op to run: the first one on the shell's PATH (a GUI app's own PATH
/// is minimal), then where the installer and Homebrew put it, that passes
/// `trusted_copy`. Refusals are skipped, and named if they are all there is.
#[cfg(all(not(feature = "e2e"), target_os = "macos"))]
fn find_op() -> Result<std::path::PathBuf, RunErr> {
    use crate::shell_env::{path_dirs, resolved_path, which_in};
    let fixed = ["/opt/homebrew/bin", "/usr/local/bin"].map(std::path::PathBuf::from);
    let mut refused = None;
    for dir in path_dirs(&resolved_path()).into_iter().chain(fixed) {
        let Some(p) = which_in("op", &dir.to_string_lossy()) else { continue };
        let Ok(real) = std::fs::canonicalize(&p) else { continue };
        match trusted_copy(&real) {
            Ok(op) => return Ok(op),
            Err(why) => { refused.get_or_insert(format!("{} {why}, so Termic will not run it", real.display())); }
        }
    }
    Err(refused.map_or(RunErr::NotInstalled, RunErr::Failed))
}

/// Termic runs op uncaged, and a caged agent can write wherever its allow
/// paths say (`~/.local/bin`, a user-owned `/opt/homebrew`, anything a user
/// or agent allow adds), so no check on the file in place can be trusted at
/// exec time: a signed copy passes, then a script is renamed over it. The
/// file is copied into Termic's data dir instead, which every cage is
/// denied read and write, and the copy is what is checked and run. Only a
/// copy that passed is ever renamed into place.
///
/// Remembered per source file (path, inode, size, times), pass or refusal,
/// so a status poll costs a `stat`, and an agent's planted file costs one
/// copy, not one per call. A swap that keeps the times only gets the
/// remembered answer for a file that was itself checked. A refusal also
/// stands for `REFUSED_FOR` whatever the file does, so touching a planted
/// file cannot buy a fresh copy and hash on every call. A pass is reused
/// only while the copy is still the file that passed (inode, size, mtime).
#[cfg(target_os = "macos")]
#[cfg_attr(feature = "e2e", allow(dead_code))]
fn trusted_copy(src: &std::path::Path) -> Result<std::path::PathBuf, &'static str> {
    use std::collections::HashMap;
    use std::os::unix::fs::MetadataExt;
    use std::path::PathBuf;
    use std::sync::Mutex;
    use std::time::Instant;
    const REFUSED_FOR: Duration = Duration::from_secs(60);
    type Id = (u64, u64, u64, i64, i64, i64, i64);
    // the copy's own (inode, size, mtime), for a pass.
    type Copy = (u64, u64, i64, i64);
    type Seen = HashMap<PathBuf, (Id, Instant, Result<(PathBuf, Copy), &'static str>)>;
    static SEEN: Mutex<Option<Seen>> = Mutex::new(None);
    let copy_id = |p: &std::path::Path| std::fs::metadata(p).ok().map(|m| (m.ino(), m.size(), m.mtime(), m.mtime_nsec()));
    let m = std::fs::metadata(src).map_err(|_| "could not be read")?;
    let id: Id = (m.dev(), m.ino(), m.size(), m.mtime(), m.mtime_nsec(), m.ctime(), m.ctime_nsec());
    // held across the copy: one copy at a time, into one place.
    let mut seen = SEEN.lock().unwrap_or_else(|e| e.into_inner());
    let seen = seen.get_or_insert_with(HashMap::new);
    match seen.get(src) {
        Some((_, at, Err(why))) if at.elapsed() < REFUSED_FOR => return Err(why),
        Some((was, _, Err(why))) if *was == id => return Err(why),
        Some((was, _, Ok((p, c)))) if *was == id && copy_id(p) == Some(*c) => return Ok(p.clone()),
        _ => {}
    }
    let dir = crate::global_dir().map(|d| d.join("op-verified")).map_err(|_| "could not be copied");
    let r = dir.and_then(|d| copy_and_check(src, &d))
        .and_then(|p| copy_id(&p).map(|c| (p, c)).ok_or("could not be copied"));
    if let Err(why) = r { crate::dlog(&format!("[1password] skipping {}: {why}", src.display())); }
    seen.insert(src.to_path_buf(), (id, Instant::now(), r.clone()));
    r.map(|(p, _)| p)
}

/// Off macOS there is no signature check to copy and run, and the Docker
/// cage can still write host dirs on PATH through a mount: an op found
/// there would run on the host uncaged. v1 is the macOS app integration
/// (Touch ID), so elsewhere op is not looked for at all.
#[cfg(all(not(feature = "e2e"), not(target_os = "macos")))]
fn find_op() -> Result<std::path::PathBuf, RunErr> {
    Err(RunErr::NotInstalled)
}

/// Copy `src` into `dir` (0700) and check the copy, renaming it to `op`
/// only once it passed.
#[cfg(target_os = "macos")]
#[cfg_attr(feature = "e2e", allow(dead_code))]
fn copy_and_check(src: &std::path::Path, dir: &std::path::Path) -> Result<std::path::PathBuf, &'static str> {
    use std::io::Read;
    use std::os::unix::fs::{OpenOptionsExt, PermissionsExt};
    // op is ~40 MB: anything far past it is not op, and copying it is a
    // cost an agent would choose. Capped on the read itself, so a file
    // that grows while it is copied is bounded too.
    const MAX: u64 = 256 << 20;
    let failed = "could not be copied";
    std::fs::create_dir_all(dir).map_err(|_| failed)?;
    std::fs::set_permissions(dir, std::fs::Permissions::from_mode(0o700)).map_err(|_| failed)?;
    let tmp = dir.join(format!("op.{}.tmp", std::process::id()));
    let _ = std::fs::remove_file(&tmp);
    let mut from = std::fs::File::open(src).map_err(|_| failed)?.take(MAX + 1);
    let mut to = std::fs::OpenOptions::new().write(true).create_new(true).mode(0o700).open(&tmp).map_err(|_| failed)?;
    let n = std::io::copy(&mut from, &mut to).map_err(|_| { let _ = std::fs::remove_file(&tmp); failed })?;
    drop(to);
    if n > MAX {
        let _ = std::fs::remove_file(&tmp);
        return Err("is too large to be op");
    }
    if !signed_by_1password(&tmp) {
        let _ = std::fs::remove_file(&tmp);
        return Err("is not signed by 1Password");
    }
    let dst = dir.join("op");
    std::fs::rename(&tmp, &dst).map_err(|_| failed)?;
    Ok(dst)
}

/// 1Password's own op: Apple-anchored, AgileBits' team, op's identifier,
/// every architecture slice. A script fails it, and so does any binary
/// re-signed by someone else. Hashes all of op (~40 MB): only ever run on
/// a fresh copy (`trusted_copy`).
#[cfg(target_os = "macos")]
#[cfg_attr(feature = "e2e", allow(dead_code))]
fn signed_by_1password(p: &std::path::Path) -> bool {
    use core_foundation_010::url::CFURL;
    use security_framework::os::macos::code_signing::{Flags, SecRequirement, SecStaticCode};
    const REQ: &str = r#"anchor apple generic and identifier "com.1password.op" and certificate leaf[subject.OU] = "2BUA8C4S2C""#;
    let Some(url) = CFURL::from_path(p, false) else { return false };
    let (Ok(code), Ok(req)) = (SecStaticCode::from_path(&url, Flags::empty()), REQ.parse::<SecRequirement>()) else { return false };
    code.check_validity(Flags::STRICT_VALIDATE | Flags::CHECK_ALL_ARCHITECTURES, &req).is_ok()
}

/// Largest output kept from one op run. A value is far smaller (`checked`
/// refuses past 16 KiB); this only stops an attachment field or a runaway
/// stderr from being buffered whole.
const MAX_OUT: u64 = 1 << 20;

/// `proc_ctl::run_bounded`, in op's terms.
#[cfg_attr(feature = "e2e", allow(dead_code))]
fn run_with_timeout(cmd: std::process::Command, timeout: Duration) -> Result<Out, RunErr> {
    use crate::proc_ctl::BoundedErr;
    match crate::proc_ctl::run_bounded(cmd, timeout, MAX_OUT) {
        Ok(b) => Ok(Out { ok: b.status.success(), stdout: b.stdout, stderr: String::from_utf8_lossy(&b.stderr).into_owned() }),
        Err(BoundedErr::Io(e)) if e.kind() == std::io::ErrorKind::NotFound => Err(RunErr::NotInstalled),
        Err(BoundedErr::Io(e)) => Err(RunErr::Failed(format!("could not run op: {e}"))),
        Err(BoundedErr::Timeout(_)) => Err(RunErr::Timeout),
    }
}

// ─── e2e fake ────────────────────────────────────────────────────────

/// What the fake op does. Accounts `E2EACME` and `E2EWORK` exist. A read of
/// `op://<vault>/<item>/<field>` returns `op-value-<item>`, except items
/// named `missing` (no such item) and `denied` (prompt dismissed).
#[cfg(feature = "e2e")]
pub(crate) mod fake {
    use std::sync::Mutex;

    #[derive(Clone, Copy, PartialEq, Eq)]
    pub(crate) enum State { Ready, Locked, NotInstalled }

    pub(crate) static STATE: Mutex<State> = Mutex::new(State::Ready);
    pub(crate) static READS: std::sync::atomic::AtomicUsize = std::sync::atomic::AtomicUsize::new(0);

    pub(crate) fn set(s: &str) -> Result<(), String> {
        *STATE.lock().unwrap_or_else(|e| e.into_inner()) = match s {
            "ready" => State::Ready,
            "locked" => State::Locked,
            "not_installed" => State::NotInstalled,
            _ => return Err(format!("unknown fake op state {s}")),
        };
        Ok(())
    }
}

#[cfg(feature = "e2e")]
fn run(args: &[&str], _timeout: Duration) -> Result<Out, RunErr> {
    use fake::State;
    let state = *fake::STATE.lock().unwrap_or_else(|e| e.into_inner());
    let ok = |s: &str| Ok(Out { ok: true, stdout: s.as_bytes().to_vec(), stderr: String::new() });
    let fail = |m: &str| Ok(Out { ok: false, stdout: Vec::new(), stderr: format!("[ERROR] 2026/01/02 03:04:05 {m}\n") });
    if state == State::NotInstalled { return Err(RunErr::NotInstalled); }
    let account = args.iter().position(|a| *a == "--account").and_then(|i| args.get(i + 1)).copied();
    let known = |a: Option<&str>| matches!(a, Some("E2EACME" | "E2EWORK"));
    match args.first().copied() {
        Some("--version") => ok("2.30.0\n"),
        Some("account") => ok(r#"[{"url":"acme.1password.com","email":"alice@acme.com","user_uuid":"U1","account_uuid":"E2EACME"},{"url":"work.1password.com","email":"alice@work.example.io","user_uuid":"U2","account_uuid":"E2EWORK"}]"#),
        _ if !known(account) => fail("no account found for filter"),
        Some("whoami") if state == State::Locked => fail("account is not signed in"),
        Some("whoami") => ok("{}"),
        Some("signin") => { *fake::STATE.lock().unwrap_or_else(|e| e.into_inner()) = State::Ready; ok("") }
        Some("read") if state == State::Locked => fail("authorization prompt dismissed, please try again"),
        Some("read") => {
            fake::READS.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
            let item = args.last().and_then(|r| r.strip_prefix("op://")).and_then(|r| r.split('/').nth(1)).unwrap_or("");
            match item {
                "missing" => fail(r#"could not read secret 'op://e2e/missing/x': "missing" isn't an item in the "e2e" vault"#),
                "denied" => fail("authorization prompt dismissed, please try again"),
                i => ok(&format!("op-value-{i}")),
            }
        }
        _ => fail("unknown command"),
    }
}

#[cfg(test)]
mod tests {
    // the op child gets the system PATH and no OP_* var, whatever the app
    // was started with: a stray service account token would skip the
    // app's prompt, and a cage-writable PATH dir would run uncaged.
    #[cfg(all(unix, not(feature = "e2e")))]
    #[test]
    fn op_runs_with_the_system_path_and_no_op_vars() {
        // SAFETY: test-only, and no other test reads these names.
        unsafe {
            std::env::set_var("OP_SESSION_termictest", "x");
            std::env::set_var("OP_SERVICE_ACCOUNT_TOKEN", "ops_x");
        }
        // `--cache=false` lands as sh's $0.
        let out = super::run_at(std::path::Path::new("/bin/sh"), &["-c", "env"], std::time::Duration::from_secs(10)).unwrap();
        let env = String::from_utf8(out.stdout).unwrap();
        assert!(!env.lines().any(|l| l.starts_with("OP_")), "an OP_ var reached op: {env}");
        assert!(env.lines().any(|l| l == "PATH=/usr/bin:/bin:/usr/sbin:/sbin"));
        // control: the parent really had them.
        assert!(std::env::var_os("OP_SESSION_termictest").is_some());
    }

    #[cfg(target_os = "macos")]
    #[test]
    fn only_1passwords_own_op_is_copied_into_place() {
        use std::os::unix::fs::PermissionsExt;
        let src = tempfile::tempdir().unwrap();
        let dir = tempfile::tempdir().unwrap();
        let into = dir.path().join("verified");
        let check = |p: &std::path::Path| super::copy_and_check(p, &into);
        let wrapper = src.path().join("op");
        std::fs::write(&wrapper, "#!/bin/sh\nexec /opt/homebrew/bin/op \"$@\"\n").unwrap();
        std::fs::set_permissions(&wrapper, std::fs::Permissions::from_mode(0o755)).unwrap();
        assert_eq!(check(&wrapper), Err("is not signed by 1Password"), "a wrapper script");
        assert_eq!(check(std::path::Path::new("/bin/ls")), Err("is not signed by 1Password"), "signed, but Apple's");
        assert!(!into.join("op").exists(), "a refusal never lands in place");
        assert_eq!(std::fs::read_dir(&into).unwrap().count(), 0, "nor leaves its copy behind");
        // control: the real op passes, where this Mac has one.
        let Some(real) = ["/opt/homebrew/bin/op", "/usr/local/bin/op"].map(std::path::Path::new).into_iter().find(|p| p.exists()) else { return };
        let real = std::fs::canonicalize(real).unwrap();
        assert_eq!(check(&real), Ok(into.join("op")));
        assert_eq!(std::fs::metadata(&into).unwrap().permissions().mode() & 0o777, 0o700);
        // swapping the source afterwards never touches what runs.
        std::fs::copy(&wrapper, src.path().join("swapped")).unwrap();
        assert!(check(&src.path().join("swapped")).is_err());
        assert!(super::signed_by_1password(&into.join("op")), "the verified copy is still op");
    }

    use super::*;

    // synthetic shapes of op 2.x stderr: a timestamped `[ERROR]` line, with
    // placeholder vault, item and account names.
    const DISMISSED: &str = "[ERROR] 2026/01/02 03:04:05 authorization prompt dismissed, please try again\n";
    const NO_ITEM: &str = "[ERROR] 2026/01/02 03:04:05 could not read secret 'op://Dev/OpenAI/credential': \"OpenAI\" isn't an item in the \"Dev\" vault. Specify the item with its UUID, name, or domain.\n";
    const NO_VAULT: &str = "[ERROR] 2026/01/02 03:04:05 could not read secret 'op://Nope/OpenAI/credential': \"Nope\" isn't a vault in this account. Specify the vault with its ID or name.\n";
    const NO_FIELD: &str = "[ERROR] 2026/01/02 03:04:05 could not read secret 'op://Dev/OpenAI/nope': item 'Dev/OpenAI' does not have a field 'nope'\n";
    const SIGNED_OUT: &str = "[ERROR] 2026/01/02 03:04:05 You are not currently signed in. Please run `op signin --help` for instructions\n";
    const NOT_SIGNED: &str = "[ERROR] 2026/01/02 03:04:05 account is not signed in\n";
    const APP: &str = "[ERROR] 2026/01/02 03:04:05 error initializing client: connecting to desktop app: read: connection reset, make sure 1Password CLI is installed correctly, then open the 1Password app, select 1Password > Settings > Developer and make sure the 'Integrate with 1Password CLI' setting is turned on.\n";
    const NO_ACCOUNT: &str = "[ERROR] 2026/01/02 03:04:05 no account found for filter acme.1password.com\n";
    const OTHER: &str = "[ERROR] 2026/01/02 03:04:05 something unexpected happened at acme.1password.com for alice@acme.com\nsecond line\n";

    #[test]
    fn classifier_maps_op_failures() {
        assert_eq!(classify(DISMISSED), SecretStatus::Denied);
        assert_eq!(classify(NO_ITEM), SecretStatus::Missing);
        assert_eq!(classify(NO_VAULT), SecretStatus::Missing);
        assert_eq!(classify(NO_FIELD), SecretStatus::Missing);
        assert_eq!(classify(SIGNED_OUT), SecretStatus::Locked);
        assert_eq!(classify(NOT_SIGNED), SecretStatus::Locked);
        assert_eq!(classify(APP), SecretStatus::Locked);
        match classify(OTHER) {
            SecretStatus::Error(d) => {
                assert!(d.starts_with("something unexpected"), "timestamp stripped: {d}");
                assert!(!d.contains("second line"), "first line only");
            }
            s => panic!("{s:?}"),
        }
        let long = format!("[ERROR] 2026/01/02 03:04:05 {}", "x".repeat(500));
        assert!(matches!(classify(&long), SecretStatus::Error(d) if d.chars().count() == 200));
        assert!(matches!(classify(""), SecretStatus::Error(d) if !d.is_empty()));
    }

    #[test]
    fn store_classifier_tells_signed_out_from_locked() {
        assert_eq!(classify_store(NO_ACCOUNT), StoreStatus::SignedOut);
        assert_eq!(classify_store(NOT_SIGNED), StoreStatus::Locked);
        assert_eq!(classify_store(APP), StoreStatus::Locked);
        assert_eq!(classify_store(DISMISSED), StoreStatus::Locked);
        assert!(matches!(classify_store(OTHER), StoreStatus::Error(_)));
    }

    #[test]
    fn message_keeps_lines_without_the_prefix() {
        assert_eq!(message("plain failure\n"), "plain failure");
        assert_eq!(message("\n  [ERROR] odd\n"), "odd");
    }

    #[test]
    fn accounts_parse_to_names_only() {
        let json = br#"[{"url":"acme.1password.com","email":"alice@acme.com","user_uuid":"UUSER","account_uuid":"AACCT"},{"url":"x","email":"y"}]"#;
        assert_eq!(parse_accounts(json).unwrap(), [Account { id: "AACCT".into(), url: "acme.1password.com".into(), email: "alice@acme.com".into() }]);
        assert!(parse_accounts(b"not json").is_err());
        // an id a store could not save is never offered.
        assert!(parse_accounts(br#"[{"account_uuid":"-rf"},{"account_uuid":"A B"}]"#).unwrap().is_empty());
    }

    #[cfg(unix)]
    #[test]
    fn runner_maps_a_missing_op_and_a_timeout() {
        // the run itself is `proc_ctl::run_bounded`'s, tested there.
        let missing = std::process::Command::new("/nonexistent/op");
        assert_eq!(run_with_timeout(missing, Duration::from_secs(1)).err(), Some(RunErr::NotInstalled));
        let mut slow = std::process::Command::new("/bin/sleep");
        slow.arg("30");
        assert_eq!(run_with_timeout(slow, Duration::from_millis(200)).err(), Some(RunErr::Timeout));
    }

    #[test]
    fn bad_references_never_reach_op() {
        let st = StoreDef { id: "acme".into(), account: "A".into(), ..Default::default() };
        let s = SecretDef { reference: "--help".into(), ..Default::default() };
        assert_eq!(read_value(&s, &st).err(), Some(SecretStatus::Missing));
    }
}
