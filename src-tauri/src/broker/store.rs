//! The one seam a secret's value is read through, whatever holds it. Picks
//! the provider from the secret's kind (the Keychain, or a 1Password store),
//! and owns the 60s value cache both share.
//!
//! Reads are single-flight per item: a cold read holds that item's slot, so
//! ten requests on a cold 1Password secret cost one `op read` and one Touch
//! ID prompt, and the nine that waited get the first one's answer, a failure
//! included (a dismissed prompt is not shown nine more times).
//!
//! A store's prompt is also gated per account (`gate`): one op call that can
//! prompt runs at a time, and the last failed answer from the account
//! (anything but a value or "no such item") is remembered for `DENIED_FOR`.
//! What is wrong with one item (missing, not text, control characters, too
//! long) is the item's own answer: it stays in the item's slot for `TTL` and
//! never reaches the gate, so one bad field cannot lock its whole account. Reads nobody asked
//! for in the UI (an agent's request, a prefetch) get that answer from
//! memory without running op, so an agent retrying on its 503 cannot keep
//! the sheet on screen, whatever words op used for the dismissal. Test
//! access and Unlock are the user asking: they always run, and their answer
//! replaces the memory. The store's status reports the memory while it
//! lasts, so the UI offers Unlock rather than saying Ready.
//!
//! The memory is per account, not per task: one dismissed prompt answers
//! every task reading that account, and so does one an agent raised while
//! nobody was there to answer it. That is the point (the user said no once),
//! and the store then reads Locked with Unlock offered.

use super::{keychain, onepassword, SecretStatus};
use crate::secrets::{ItemKind, Provider, SecretDef, StoreDef, KEYCHAIN_STORE};
use serde::Serialize;
use std::collections::HashMap;
use std::sync::{Arc, Mutex, OnceLock, TryLockError};
use std::time::{Duration, Instant};

/// A secret's value. Deliberately no `Debug` / `Display`, so it cannot be
/// formatted into a `dlog` line or an error by accident.
pub(crate) struct Secret(String);

impl Secret {
    #[cfg(test)]
    pub(crate) fn new(v: String) -> Self { Secret(v) }
    pub(crate) fn expose(&self) -> &str { &self.0 }
}

/// How long a read value is reused, one constant for every provider. A
/// lock in 1Password outlives it by at most this.
const TTL: Duration = Duration::from_secs(60);

/// How long a store's failed answer is reused for non-interactive reads.
const DENIED_FOR: Duration = Duration::from_secs(5 * 60);

/// Largest value any provider hands out. API keys and tokens are well under
/// this; it is also what `keychain::store` accepts.
pub(crate) const MAX_VALUE: usize = 16 * 1024;

/// Health of one store, for the Stores tab and the task popover. Never
/// carries a value.
#[derive(Clone, Debug, Serialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case", tag = "status", content = "detail")]
pub enum StoreStatus {
    Ready,
    /// Reachable, but the next read needs the user (Touch ID, the app's
    /// approval prompt).
    Locked,
    /// The account is not in the provider's app, or nobody is signed in.
    SignedOut,
    NotInstalled,
    Error(String),
}

// (kind, service, account, the store's account, reference): the same name
// in two places is two items, and a store re-pointed at another account
// must not reuse the old account's value.
type Key = (ItemKind, String, String, String, String);

/// The last answer for one item, when it was produced, and whether it is
/// the item's own (a value, or a failure about this item alone), reused for
/// `TTL` by reads nobody asked for.
type Slot = Arc<Mutex<Option<(Instant, Result<Arc<Secret>, SecretStatus>, bool)>>>;

// ponytail: one global map, one slot per secret ever read; a handful.
fn slots() -> &'static Mutex<HashMap<Key, Slot>> {
    static S: OnceLock<Mutex<HashMap<Key, Slot>>> = OnceLock::new();
    S.get_or_init(Default::default)
}

/// One store account's prompt gate. `turn` is held across every op call
/// that can prompt; `memory` is the last failed answer and when, read
/// without waiting for a turn (a status poll must not sit behind a prompt).
#[derive(Default)]
struct GateState {
    turn: Mutex<()>,
    memory: Mutex<Option<(Instant, SecretStatus)>>,
}

type Gate = Arc<GateState>;

impl GateState {
    fn remembered(&self) -> Option<SecretStatus> {
        let m = self.memory.lock().unwrap_or_else(|e| e.into_inner());
        m.as_ref().filter(|(at, _)| at.elapsed() < DENIED_FOR).map(|(_, st)| st.clone())
    }

    /// Keep a failure, forget on a value or "no such item" (the account
    /// answered, so nothing stands between the next read and op).
    fn answered(&self, r: Option<SecretStatus>) {
        *self.memory.lock().unwrap_or_else(|e| e.into_inner()) =
            r.filter(|st| *st != SecretStatus::Missing).map(|st| (Instant::now(), st));
    }
}

fn gates() -> &'static Mutex<HashMap<String, Gate>> {
    static G: OnceLock<Mutex<HashMap<String, Gate>>> = OnceLock::new();
    G.get_or_init(Default::default)
}

fn gate(st: &StoreDef) -> Gate {
    gates().lock().unwrap_or_else(|e| e.into_inner()).entry(st.account.clone()).or_default().clone()
}

fn key(s: &SecretDef, store: Option<&StoreDef>) -> Key {
    let acct = store.map(|st| st.account.clone()).unwrap_or_default();
    (s.kind, s.service.clone(), s.account.clone(), acct, s.reference.clone())
}

/// The item's slot, dropping every expired value on the way: a deleted
/// secret's token must not sit in memory until the app exits. A slot busy
/// with a read is skipped; it is fresh by definition.
fn slot(k: Key) -> Slot {
    let mut m = slots().lock().unwrap_or_else(|e| e.into_inner());
    for v in m.values() {
        let mut g = match v.try_lock() {
            Ok(g) => g,
            // a reader panicked: its value still has to go.
            Err(TryLockError::Poisoned(p)) => p.into_inner(),
            Err(TryLockError::WouldBlock) => continue,
        };
        if g.as_ref().is_some_and(|(at, _, _)| at.elapsed() >= TTL) { *g = None; }
    }
    m.entry(k).or_default().clone()
}

/// The value, from the cache or a fresh read. `store` is the secret's store
/// (`resolve`), None for the Keychain. Fails closed with the status the UI
/// shows.
pub(crate) fn read(s: &SecretDef, store: Option<&StoreDef>) -> Result<Arc<Secret>, SecretStatus> {
    read_with(s, store, false, &|s, st| raw_read(s, st))
}

/// Bypasses a cached value (Test access) and refreshes it on success. Still
/// single-flight, so a probe during a request's prompt waits for that one.
pub(crate) fn read_fresh(s: &SecretDef, store: Option<&StoreDef>) -> Result<Arc<Secret>, SecretStatus> {
    read_with(s, store, true, &|s, st| raw_read(s, st))
}

// the provider's bytes, unchecked: `checked` runs after the gate has heard
// the account's answer, so an item's own fault never reaches the gate.
type RawRead<'a> = &'a dyn Fn(&SecretDef, Option<&StoreDef>) -> Result<Vec<u8>, SecretStatus>;

fn read_with(s: &SecretDef, store: Option<&StoreDef>, fresh: bool, raw: RawRead) -> Result<Arc<Secret>, SecretStatus> {
    let asked = Instant::now();
    let slot = slot(key(s, store));
    let mut g = slot.lock().unwrap_or_else(|e| e.into_inner());
    if let Some((at, r, own)) = g.as_ref() {
        // whatever another caller read while this one waited is the answer.
        if *at >= asked { return r.clone(); }
        // a value, or this item's own failure: an agent retrying a mistyped
        // reference costs one op read per TTL, not one per request.
        if !fresh && *own && at.elapsed() < TTL { return r.clone(); }
    }
    let r = match store {
        Some(st) => {
            let gate = gate(st);
            let _turn = gate.turn.lock().unwrap_or_else(|e| e.into_inner());
            // answered from memory, and not recorded in the slot: a Test
            // access waiting on it must still get to ask.
            if !fresh {
                if let Some(st) = gate.remembered() { return Err(st); }
            }
            let r = raw(s, store);
            gate.answered(r.as_ref().err().cloned());
            r
        }
        None => raw(s, store),
    };
    // the item's own answer: a value, "no such item", or a value `checked`
    // refused. Only store reads keep a failure: a locked Keychain is not
    // the item's fault, and is cheap to ask again.
    let own = match &r {
        Ok(_) => true,
        Err(e) => store.is_some() && *e == SecretStatus::Missing,
    };
    let (r, own) = match r.and_then(checked) {
        Ok(v) => (Ok(Arc::new(Secret(v))), true),
        Err(e) => (Err(e), own && store.is_some()),
    };
    *g = Some((Instant::now(), r.clone(), own));
    r
}

fn raw_read(s: &SecretDef, store: Option<&StoreDef>) -> Result<Vec<u8>, SecretStatus> {
    match s.kind {
        // ponytail: checked here and again in read_with; it is idempotent.
        ItemKind::Generic | ItemKind::Internet | ItemKind::Protected => keychain::read_value(s).map(String::into_bytes),
        ItemKind::Onepassword => match store {
            Some(st) if st.provider == Provider::Onepassword => onepassword::read_value(s, st),
            _ => Err(SecretStatus::Error(format!("store \"{}\" does not exist", s.store))),
        },
        ItemKind::Unknown => Err(SecretStatus::Error("saved by a newer Termic".into())),
    }
}

/// The store a secret reads through, from a settings snapshot. None for
/// Keychain kinds and for a store that is gone (the read then fails).
pub(crate) fn resolve<'a>(s: &SecretDef, stores: &'a [StoreDef]) -> Option<&'a StoreDef> {
    if s.kind.is_keychain() { return None; }
    stores.iter().find(|st| st.id == s.store)
}

/// Forget every cached value of the Keychain item `service` (Termic just
/// replaced or deleted it).
pub(crate) fn uncache_service(service: &str) {
    slots().lock().unwrap_or_else(|e| e.into_inner()).retain(|k, _| !(k.0.is_keychain() && k.1 == service));
}

/// The checks every value passes on its way into a header, whichever
/// provider read it: text, trimmed, not empty, no control characters (a CR
/// or LF would let the item inject more), at most `MAX_VALUE`.
pub(crate) fn checked(raw: Vec<u8>) -> Result<String, SecretStatus> {
    let s = String::from_utf8(raw).map_err(|_| SecretStatus::Error("item is not text".into()))?;
    let s = s.trim().to_string();
    if s.is_empty() { return Err(SecretStatus::Missing); }
    if s.chars().any(char::is_control) { return Err(SecretStatus::Error("item holds control characters".into())); }
    if s.len() > MAX_VALUE { return Err(SecretStatus::Error("item is too long".into())); }
    Ok(s)
}

/// Health of the store `id`: `keychain` is always ready (its locks show per
/// secret, on Test access), anything else asks its provider, unless reads
/// are being answered from a remembered failure: then Locked, so the UI
/// offers Unlock (which clears it) rather than saying Ready while every
/// read is refused.
pub(crate) fn status(id: &str, stores: &[StoreDef]) -> StoreStatus {
    status_with(id, stores, &onepassword::status)
}

type Provide<'a> = &'a dyn Fn(&StoreDef) -> StoreStatus;

fn status_with(id: &str, stores: &[StoreDef], ask: Provide) -> StoreStatus {
    if id == KEYCHAIN_STORE { return StoreStatus::Ready; }
    match stores.iter().find(|s| s.id == id) {
        // a remembered dismissal reads Locked (Unlock clears it); any other
        // remembered failure says what it was, not a lock Unlock cannot fix.
        Some(st) if st.provider == Provider::Onepassword => match gate(st).remembered() {
            Some(SecretStatus::Error(d)) => StoreStatus::Error(d),
            Some(_) => StoreStatus::Locked,
            None => ask(st),
        },
        Some(_) => StoreStatus::Error("saved by a newer Termic".into()),
        None => StoreStatus::Error("no such store".into()),
    }
}

/// Raise the provider's approval prompt for `id`, then report its status.
/// Waits for a read's prompt already on screen rather than stacking a
/// second one, and its answer replaces the memory: Ready forgets a
/// failure, anything else is remembered like a dismissed read.
pub(crate) fn unlock(id: &str, stores: &[StoreDef]) -> StoreStatus {
    unlock_with(id, stores, &onepassword::unlock)
}

fn unlock_with(id: &str, stores: &[StoreDef], ask: Provide) -> StoreStatus {
    match stores.iter().find(|s| s.id == id) {
        Some(st) if st.provider == Provider::Onepassword => {
            let gate = gate(st);
            let _turn = gate.turn.lock().unwrap_or_else(|e| e.into_inner());
            let r = ask(st);
            gate.answered(match &r {
                // no op to prompt with: reads fail on their own, promptless.
                StoreStatus::Ready | StoreStatus::NotInstalled => None,
                StoreStatus::Error(d) => Some(SecretStatus::Error(d.clone())),
                StoreStatus::Locked | StoreStatus::SignedOut => Some(SecretStatus::Denied),
            });
            r
        }
        _ => status(id, stores),
    }
}

/// e2e only: forget every store value and dismissed prompt, so each case
/// starts from what the fake op says now.
#[cfg(feature = "e2e")]
pub(crate) fn forget_stores() {
    slots().lock().unwrap_or_else(|e| e.into_inner()).retain(|k, _| k.0.is_keychain());
    gates().lock().unwrap_or_else(|e| e.into_inner()).clear();
}

/// Warm the cache for every non-Keychain secret in `secrets` on a
/// background thread, so a store's prompt shows when the agent starts and
/// not in the middle of its first request. Failures only log, and only the
/// status (op's own text can name accounts and items, and the debug log is
/// readable from the cage): the request path still reports the real status.
/// A dismissed prompt stops the rest through the store's gate.
pub(crate) fn prefetch(task_id: &str, secrets: Vec<SecretDef>, stores: Vec<StoreDef>) {
    if secrets.iter().all(|s| s.kind.is_keychain()) { return; }
    let task_id = task_id.to_string();
    std::thread::spawn(move || warm(&task_id, &secrets, &stores, &|s, st| raw_read(s, st)));
}

fn warm(task_id: &str, secrets: &[SecretDef], stores: &[StoreDef], raw: RawRead) {
    for s in secrets.iter().filter(|s| !s.kind.is_keychain()) {
        if let Err(st) = read_with(s, resolve(s, stores), false, raw) {
            crate::dlog(&format!("[broker/{task_id}] prefetch of secret {} failed: {}", s.name, st.code()));
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::atomic::{AtomicUsize, Ordering};

    fn sec(reference: &str) -> SecretDef {
        SecretDef { id: "k".into(), name: "k".into(), kind: ItemKind::Onepassword, store: "acme".into(),
            reference: reference.into(), ..Default::default() }
    }

    #[test]
    fn single_flight_shares_one_read_and_its_failure() {
        // a unique reference per test, since the cache is global.
        let s = sec("op://T/single-flight/x");
        let calls = Arc::new(AtomicUsize::new(0));
        let go = Arc::new(std::sync::Barrier::new(10));
        let hs: Vec<_> = (0..10).map(|_| {
            let (s, calls, go) = (s.clone(), calls.clone(), go.clone());
            std::thread::spawn(move || {
                go.wait();
                read_with(&s, None, false, &|_, _| {
                    calls.fetch_add(1, Ordering::SeqCst);
                    std::thread::sleep(Duration::from_millis(50)); // the prompt
                    Err(SecretStatus::Denied)
                })
            })
        }).collect();
        for h in hs { assert_eq!(h.join().unwrap().err(), Some(SecretStatus::Denied)); }
        assert_eq!(calls.load(Ordering::SeqCst), 1, "ten waiters, one prompt");
        // a failure is not cached past the callers that waited on it.
        let r = read_with(&s, None, false, &|_, _| Ok(b"v".to_vec()));
        assert_eq!(r.ok().map(|v| v.expose().to_string()).as_deref(), Some("v"));
    }

    #[test]
    fn a_dismissed_prompt_answers_later_reads_until_the_user_asks() {
        let st = StoreDef { id: "g".into(), provider: Provider::Onepassword, account: "GATE".into(), ..Default::default() };
        let (a, b) = (sec("op://T/gate-a/x"), sec("op://T/gate-b/x"));
        let calls = AtomicUsize::new(0);
        let deny = |_: &SecretDef, _: Option<&StoreDef>| { calls.fetch_add(1, Ordering::SeqCst); Err(SecretStatus::Denied) };
        let ok = |_: &SecretDef, _: Option<&StoreDef>| { calls.fetch_add(1, Ordering::SeqCst); Ok(b"v".to_vec()) };
        assert_eq!(read_with(&a, Some(&st), false, &deny).err(), Some(SecretStatus::Denied));
        // the agent's retry, and another item of the same account (a
        // prefetch's next secret): answered from memory, no new prompt.
        assert_eq!(read_with(&a, Some(&st), false, &ok).err(), Some(SecretStatus::Denied));
        assert_eq!(read_with(&b, Some(&st), false, &ok).err(), Some(SecretStatus::Denied));
        assert_eq!(calls.load(Ordering::SeqCst), 1, "one prompt");
        // control: another account was never asked.
        let other = StoreDef { account: "GATE2".into(), ..st.clone() };
        assert!(read_with(&a, Some(&other), false, &ok).is_ok());
        // Test access asks again, and its yes clears the memory.
        assert!(read_with(&b, Some(&st), true, &ok).is_ok());
        assert!(read_with(&a, Some(&st), false, &ok).is_ok());
        assert_eq!(calls.load(Ordering::SeqCst), 4);
    }

    #[test]
    fn account_failures_are_remembered_and_shown_as_the_store_status() {
        let st = StoreDef { id: "m".into(), provider: Provider::Onepassword, account: "MEMORY".into(), ..Default::default() };
        let stores = [st.clone()];
        let calls = AtomicUsize::new(0);
        let fails = |r: SecretStatus| move |_: &SecretDef, _: Option<&StoreDef>| -> Result<Vec<u8>, SecretStatus> { Err(r.clone()) };
        let ok = |_: &SecretDef, _: Option<&StoreDef>| { calls.fetch_add(1, Ordering::SeqCst); Ok(b"v".to_vec()) };
        let ready = |_: &StoreDef| StoreStatus::Ready;
        // a dismissal op worded as a lock is remembered like a "denied".
        assert_eq!(read_with(&sec("op://T/mem-a/x"), Some(&st), false, &fails(SecretStatus::Locked)).err(), Some(SecretStatus::Locked));
        assert_eq!(read_with(&sec("op://T/mem-b/x"), Some(&st), false, &ok).err(), Some(SecretStatus::Locked));
        assert_eq!(calls.load(Ordering::SeqCst), 0, "no op run while remembered");
        // the store reads Locked (so Unlock shows), not whoami's Ready.
        assert_eq!(status_with("m", &stores, &ready), StoreStatus::Locked);
        // a dismissed Unlock keeps it; an approved one clears it.
        assert_eq!(unlock_with("m", &stores, &|_| StoreStatus::Locked), StoreStatus::Locked);
        assert_eq!(status_with("m", &stores, &ready), StoreStatus::Locked);
        assert_eq!(unlock_with("m", &stores, &ready), StoreStatus::Ready);
        assert_eq!(status_with("m", &stores, &ready), StoreStatus::Ready);
        assert!(read_with(&sec("op://T/mem-b/x"), Some(&st), false, &ok).is_ok());
        // "no such item" is an answer from the account, never remembered.
        let _ = read_with(&sec("op://T/mem-c/x"), Some(&st), false, &fails(SecretStatus::Missing));
        assert!(read_with(&sec("op://T/mem-d/x"), Some(&st), false, &ok).is_ok());
    }

    #[test]
    fn an_items_own_fault_stays_with_the_item() {
        let st = StoreDef { id: "i".into(), provider: Provider::Onepassword, account: "ITEM".into(), ..Default::default() };
        let stores = [st.clone()];
        let calls = AtomicUsize::new(0);
        let pem = |_: &SecretDef, _: Option<&StoreDef>| { calls.fetch_add(1, Ordering::SeqCst); Ok(b"-----BEGIN\nKEY".to_vec()) };
        let ok = |_: &SecretDef, _: Option<&StoreDef>| { calls.fetch_add(1, Ordering::SeqCst); Ok(b"v".to_vec()) };
        let bad = sec("op://T/item-pem/x");
        assert!(matches!(read_with(&bad, Some(&st), false, &pem), Err(SecretStatus::Error(_))));
        // the rest of the account still reads, and the store is Ready.
        assert!(read_with(&sec("op://T/item-good/x"), Some(&st), false, &ok).is_ok());
        assert_eq!(status_with("i", &stores, &|_| StoreStatus::Ready), StoreStatus::Ready);
        // the bad item's retry is answered from its slot, not by op.
        assert!(matches!(read_with(&bad, Some(&st), false, &pem), Err(SecretStatus::Error(_))));
        assert_eq!(calls.load(Ordering::SeqCst), 2, "one read per item");
        // a missing item likewise, until Test access asks again.
        let gone = sec("op://T/item-gone/x");
        let missing = |_: &SecretDef, _: Option<&StoreDef>| { calls.fetch_add(1, Ordering::SeqCst); Err::<Vec<u8>, _>(SecretStatus::Missing) };
        assert_eq!(read_with(&gone, Some(&st), false, &missing).err(), Some(SecretStatus::Missing));
        assert_eq!(read_with(&gone, Some(&st), false, &missing).err(), Some(SecretStatus::Missing));
        assert_eq!(calls.load(Ordering::SeqCst), 3);
        assert!(read_with(&gone, Some(&st), true, &ok).is_ok());
        // control: a Keychain miss is not kept (no store).
        let kc = sec("op://T/item-kc/x");
        let _ = read_with(&kc, None, false, &missing);
        assert!(read_with(&kc, None, false, &ok).is_ok());
    }

    #[test]
    fn a_remembered_error_is_shown_as_itself() {
        let st = StoreDef { id: "e".into(), provider: Provider::Onepassword, account: "ERR".into(), ..Default::default() };
        let boom = |_: &SecretDef, _: Option<&StoreDef>| Err::<Vec<u8>, _>(SecretStatus::Error("op broke".into()));
        let _ = read_with(&sec("op://T/err/x"), Some(&st), false, &boom);
        assert_eq!(status_with("e", &[st], &|_| StoreStatus::Ready), StoreStatus::Error("op broke".into()));
    }

    #[test]
    fn prefetch_skips_the_keychain_and_stops_at_the_first_dismissal() {
        let st = StoreDef { id: "p".into(), provider: Provider::Onepassword, account: "PREFETCH".into(), ..Default::default() };
        let kc = SecretDef { id: "kc".into(), name: "kc".into(), service: "svc".into(), ..Default::default() };
        let op = |r: &str| SecretDef { store: "p".into(), ..sec(r) };
        let secrets = [kc, op("op://T/pre-a/x"), op("op://T/pre-b/x"), op("op://T/pre-c/x")];
        let seen = Mutex::new(Vec::new());
        warm("t", &secrets, &[st], &|s, _| { seen.lock().unwrap().push(s.reference.clone()); Err(SecretStatus::Denied) });
        assert_eq!(*seen.lock().unwrap(), ["op://T/pre-a/x"], "one prompt, no Keychain read");
    }

    #[test]
    fn values_are_reused_until_fresh_is_asked() {
        let s = sec("op://T/reuse/x");
        let n = AtomicUsize::new(0);
        let raw = |_: &SecretDef, _: Option<&StoreDef>| Ok(format!("v{}", n.fetch_add(1, Ordering::SeqCst)).into_bytes());
        let v = |r: Result<Arc<Secret>, SecretStatus>| r.ok().unwrap().expose().to_string();
        assert_eq!(v(read_with(&s, None, false, &raw)), "v0");
        assert_eq!(v(read_with(&s, None, false, &raw)), "v0", "cached");
        assert_eq!(v(read_with(&s, None, true, &raw)), "v1", "Test access reads again");
        assert_eq!(v(read_with(&s, None, false, &raw)), "v1");
        // another store account is another item.
        let other = StoreDef { id: "acme".into(), account: "OTHER".into(), ..Default::default() };
        assert_eq!(v(read_with(&s, Some(&other), false, &raw)), "v2");
    }

    #[test]
    fn expired_values_are_dropped_from_every_slot() {
        let s = sec("op://T/expiry/x");
        read_with(&s, None, false, &|_, _| Ok(b"v".to_vec())).ok().unwrap();
        let k = key(&s, None);
        let held = slots().lock().unwrap().get(&k).cloned().unwrap();
        // age it past the TTL, then touch an unrelated slot.
        if let Some((at, _, _)) = held.lock().unwrap().as_mut() { *at -= TTL; }
        let _ = slot(key(&sec("op://T/expiry-other/x"), None));
        assert!(held.lock().unwrap().is_none(), "an expired value must not stay in memory");
    }

    #[test]
    fn values_are_checked_whatever_read_them() {
        assert_eq!(checked(b" sk-1 \n".to_vec()).ok().as_deref(), Some("sk-1"));
        assert_eq!(checked(b"  ".to_vec()).err(), Some(SecretStatus::Missing));
        assert!(matches!(checked(b"sk-1\r\nX-Evil: 1".to_vec()), Err(SecretStatus::Error(_))));
        assert!(matches!(checked(vec![0xff, 0xfe]), Err(SecretStatus::Error(_))));
        assert!(matches!(checked(vec![b'a'; MAX_VALUE + 1]), Err(SecretStatus::Error(_))));
    }

    #[test]
    fn stores_resolve_by_id_and_keychain_never_does() {
        let stores = [StoreDef { id: "acme".into(), provider: Provider::Onepassword, account: "A".into(), ..Default::default() }];
        assert_eq!(resolve(&sec("op://a/b/c"), &stores).map(|s| s.account.as_str()), Some("A"));
        let kc = SecretDef { store: "acme".into(), ..Default::default() };
        assert!(resolve(&kc, &stores).is_none());
        assert_eq!(status(KEYCHAIN_STORE, &stores), StoreStatus::Ready);
        assert!(matches!(status("gone", &stores), StoreStatus::Error(_)));
        // a 1Password secret whose store is gone fails closed, never reads.
        assert!(matches!(raw_read(&sec("op://a/b/c"), None), Err(SecretStatus::Error(d)) if d.contains("does not exist")));
    }
}
