//! The summary cache `--conflicts` and the agent hook share. It lives in the git common directory
//! (`<common>/waterline/cache`), so every worktree, session and agent of a repo reads the same entries. An entry's
//! name is a hash of everything its content depends on, so a changed input is a new name and an entry is never
//! stale; old entries are pruned by age. Writes go to a temporary file and are renamed, so a reader never sees half
//! an entry and a killed writer leaves nothing behind but a temporary file. A lock per entry keeps two processes
//! from building the same summary at once.

use std::hash::{Hash, Hasher};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::time::{Duration, SystemTime};

use anyhow::Result;
use serde::Serialize;
use serde::de::DeserializeOwned;

/// Bump when what an entry holds, or how it is made, changes.
const FORMAT: u32 = 1;
/// A lock not touched for this long belongs to a process that died: it is taken over.
pub const STALE: Duration = Duration::from_secs(30);
/// Entries not written for this long are removed.
const KEEP: Duration = Duration::from_secs(3 * 24 * 3600);

/// Counts for `WATERLINE_STATS=1`: git processes started, graphs built, `[system]` links made, entries read, entries made, waits on a lock.
pub static GIT: AtomicUsize = AtomicUsize::new(0);
pub static BUILDS: AtomicUsize = AtomicUsize::new(0);
pub static HITS: AtomicUsize = AtomicUsize::new(0);
pub static MISSES: AtomicUsize = AtomicUsize::new(0);
pub static WAITS: AtomicUsize = AtomicUsize::new(0);
/// Graphs whose `[system]` SQL was read and linked in, and the microseconds it took.
pub static LINKS: AtomicUsize = AtomicUsize::new(0);
pub static LINK_US: AtomicUsize = AtomicUsize::new(0);
/// Microseconds spent waiting on git processes, and reading entries, summed over threads.
pub static GIT_US: AtomicUsize = AtomicUsize::new(0);
pub static READ_US: AtomicUsize = AtomicUsize::new(0);

pub fn since(c: &AtomicUsize, t0: std::time::Instant) {
    c.fetch_add(t0.elapsed().as_micros() as usize, Ordering::Relaxed);
}

pub fn count(c: &AtomicUsize) {
    c.fetch_add(1, Ordering::Relaxed);
}

/// The counts, on stderr, when `WATERLINE_STATS` is set.
pub fn report_stats() {
    if std::env::var_os("WATERLINE_STATS").is_some() {
        let n = |c: &AtomicUsize| c.load(Ordering::Relaxed);
        eprintln!(
            "waterline stats: git {} ({} ms) | graph builds {} | system links {} ({} ms) | cache hits {} ({} ms reading) | cache misses {} | lock waits {}",
            n(&GIT),
            n(&GIT_US) / 1000,
            n(&BUILDS),
            n(&LINKS),
            n(&LINK_US) / 1000,
            n(&HITS),
            n(&READ_US) / 1000,
            n(&MISSES),
            n(&WAITS)
        );
    }
}

/// A 128-bit hash (two seeded std hashes) fed piece by piece. It also covers this waterline's version and build, and
/// the size and time of its binary (a build from uncommitted code has the same commit), so a new waterline never reads
/// an older one's entries.
static EXE: std::sync::LazyLock<String> = std::sync::LazyLock::new(|| {
    std::env::current_exe()
        .and_then(std::fs::metadata)
        .map(|m| format!("{} {:?}", m.len(), m.modified().ok()))
        .unwrap_or_default()
});

pub struct Digest([std::collections::hash_map::DefaultHasher; 2]);

impl Digest {
    pub fn new() -> Digest {
        let mut hs = [std::collections::hash_map::DefaultHasher::new(), std::collections::hash_map::DefaultHasher::new()];
        for (seed, h) in hs.iter_mut().enumerate() {
            (seed, FORMAT, crate::report::VERSION, crate::report::BUILD, &*EXE).hash(h);
        }
        Digest(hs)
    }

    pub fn update(&mut self, bytes: &[u8]) {
        for h in &mut self.0 {
            bytes.hash(h);
        }
    }

    pub fn hex(&self) -> String {
        format!("{:016x}{:016x}", self.0[0].finish(), self.0[1].finish())
    }
}

/// The hash of `parts`, as hex.
pub fn key(parts: &[&[u8]]) -> String {
    let mut d = Digest::new();
    for p in parts {
        d.update(p);
    }
    d.hex()
}

/// The cache directory of the repo whose git common directory is `common`, made owner-only (it holds code names).
pub fn dir(common: &Path) -> Result<PathBuf> {
    let d = common.join("waterline").join("cache");
    if !d.is_dir() {
        let mut make = std::fs::DirBuilder::new();
        make.recursive(true);
        #[cfg(unix)]
        std::os::unix::fs::DirBuilderExt::mode(&mut make, 0o700);
        make.create(&d)?;
    }
    Ok(d)
}

pub fn get<T: DeserializeOwned>(dir: &Path, key: &str) -> Option<T> {
    let t0 = std::time::Instant::now();
    let bytes = std::fs::read(dir.join(key)).ok()?;
    let v = serde_json::from_slice(&bytes).ok();
    since(&READ_US, t0);
    v
}

/// Write whole, then rename: readers see the old entry or the new one, never part of one.
pub fn put<T: Serialize>(dir: &Path, key: &str, value: &T) -> Result<()> {
    let tmp = dir.join(format!("{key}.{}.{:?}.tmp", std::process::id(), std::thread::current().id()));
    std::fs::write(&tmp, serde_json::to_vec(value)?)?;
    std::fs::rename(&tmp, dir.join(key))?;
    Ok(())
}

/// Held while one process makes an entry; removed when dropped.
/// A held lock, removed when dropped. It holds no file when the cache cannot be written: the work goes on unlocked.
pub struct Lock(Option<PathBuf>);

impl Drop for Lock {
    fn drop(&mut self) {
        if let Some(p) = &self.0 {
            let _ = std::fs::remove_file(p);
        }
    }
}

fn age(p: &Path) -> Option<Duration> {
    let m = std::fs::metadata(p).and_then(|m| m.modified()).ok()?;
    Some(SystemTime::now().duration_since(m).unwrap_or_default())
}

/// The lock for `key`, or `None` while another live process holds it. A lock older than `STALE` is taken over.
pub fn lock(dir: &Path, key: &str) -> Option<Lock> {
    let p = dir.join(format!("{key}.lock"));
    for _ in 0..2 {
        match std::fs::OpenOptions::new().write(true).create_new(true).open(&p) {
            Ok(_) => return Some(Lock(Some(p))),
            Err(e) if e.kind() != std::io::ErrorKind::AlreadyExists => return Some(Lock(None)),
            Err(_) if age(&p).is_some_and(|a| a > STALE) => {
                let _ = std::fs::remove_file(&p);
            }
            Err(_) => return None,
        }
    }
    None
}

/// Wait while another process holds the lock for `key`: until it is gone, or stale (its holder died).
pub fn wait(dir: &Path, key: &str) {
    count(&WAITS);
    let p = dir.join(format!("{key}.lock"));
    while age(&p).is_some_and(|a| a <= STALE) {
        std::thread::sleep(Duration::from_millis(25));
    }
}

/// Remove entries, locks and temporary files older than `KEEP`, at most once a day (a marker file's age says when).
pub fn prune(dir: &Path) {
    let mark = dir.join("pruned");
    if age(&mark).is_some_and(|a| a < Duration::from_secs(24 * 3600)) {
        return;
    }
    let _ = std::fs::write(&mark, "");
    let Ok(rd) = std::fs::read_dir(dir) else { return };
    for e in rd.flatten() {
        let p = e.path();
        if p != mark && age(&p).is_some_and(|a| a > KEEP) {
            let _ = std::fs::remove_file(p);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn temp(tag: &str) -> PathBuf {
        let d = std::env::temp_dir().join(format!("waterline-cache-{tag}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&d);
        std::fs::create_dir_all(&d).unwrap();
        d
    }

    #[test]
    fn keys_differ_by_every_part() {
        assert_eq!(key(&[b"a", b"b"]), key(&[b"a", b"b"]));
        assert_ne!(key(&[b"a", b"b"]), key(&[b"ab"]));
        assert_ne!(key(&[b"a", b"b"]), key(&[b"b", b"a"]));
    }

    #[test]
    fn a_dead_holders_lock_is_taken_over() {
        let d = temp("lock");
        let held = lock(&d, "k").expect("free");
        assert!(lock(&d, "k").is_none(), "held by a live process");
        // A holder killed mid-build leaves its lock file: once it is older than STALE, it is taken over.
        std::mem::forget(held);
        let old = SystemTime::now() - STALE - Duration::from_secs(1);
        std::fs::File::options().write(true).open(d.join("k.lock")).unwrap().set_modified(old).unwrap();
        assert!(lock(&d, "k").is_some());
        let _ = std::fs::remove_dir_all(&d);
    }

    #[test]
    fn a_waiter_sees_the_entry_or_stops_at_a_stale_lock() {
        let d = temp("wait");
        let l = lock(&d, "k").unwrap();
        let d2 = d.clone();
        let t = std::thread::spawn(move || {
            wait(&d2, "k");
            get::<u32>(&d2, "k")
        });
        std::thread::sleep(Duration::from_millis(60));
        put(&d, "k", &7u32).unwrap();
        drop(l);
        assert_eq!(t.join().unwrap(), Some(7));
        // A writer killed before its rename leaves a stale lock and a temporary file, and no entry: no long wait.
        std::fs::write(d.join("j.123.tmp"), "{").unwrap();
        std::fs::write(d.join("j.lock"), "").unwrap();
        let old = SystemTime::now() - STALE - Duration::from_secs(1);
        std::fs::File::options().write(true).open(d.join("j.lock")).unwrap().set_modified(old).unwrap();
        let t0 = std::time::Instant::now();
        wait(&d, "j");
        assert!(t0.elapsed() < Duration::from_secs(1));
        assert_eq!(get::<u32>(&d, "j"), None);
        let _ = std::fs::remove_dir_all(&d);
    }
}
