//! Persistence. The ledger lives as a single human-readable JSON file: greppable,
//! diffable, git-friendly, and intelligible without this program. A record of
//! your own judgement should never be trapped in a format only one tool can read.

use std::fs::{self, File, OpenOptions};
use std::io::{self, ErrorKind, Write};
use std::path::{Path, PathBuf};

use crate::model::Ledger;
use crate::untrusted;

/// Create `dir` (and any missing parents) readable by its owner alone.
///
/// The ledger holds a person's claims and their reasoning, and used to be created with
/// the default mode, 0664 under a typical umask, in a 0775 directory. A directory that
/// already exists is left exactly as it was: `~` is not ours to change.
fn create_private_dir(dir: &Path) -> io::Result<()> {
    if dir.exists() {
        return Ok(());
    }
    #[cfg(unix)]
    {
        use std::os::unix::fs::DirBuilderExt;
        fs::DirBuilder::new()
            .recursive(true)
            .mode(0o700)
            .create(dir)
    }
    #[cfg(not(unix))]
    {
        fs::create_dir_all(dir)
    }
}

/// Open options for a file only its owner may read. A no-op off Unix, where files
/// inherit their folder's access list.
fn private_file() -> OpenOptions {
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        let mut o = OpenOptions::new();
        o.mode(0o600);
        o
    }
    #[cfg(not(unix))]
    {
        OpenOptions::new()
    }
}

/// Append one line to a private log file, creating it (and its directory) owner-only.
/// Not locked: a short line appended in one write does not interleave on Unix, and these
/// logs are evidence about behaviour, not records anything depends on.
pub fn append_private(path: &Path, line: &str) -> io::Result<()> {
    create_private_dir(parent_dir(path))?;
    let mut f = private_file().append(true).create(true).open(path)?;
    f.write_all(format!("{line}\n").as_bytes())
}

/// Make an existing file owner-only. The backup is a copy of the previous ledger, and
/// the first save after an upgrade copies one that was written with the old mode.
#[cfg(unix)]
fn make_private(path: &Path) {
    use std::os::unix::fs::PermissionsExt;
    let _ = fs::set_permissions(path, fs::Permissions::from_mode(0o600));
}
#[cfg(not(unix))]
fn make_private(_path: &Path) {}

fn invalid_data(e: impl std::fmt::Display) -> io::Error {
    io::Error::new(ErrorKind::InvalidData, e.to_string())
}

/// An exclusive advisory lock on a ledger, held for the whole read-modify-write
/// of a mutating command. Dropping it releases the lock.
///
/// Without this, two concurrent `ana add` calls both load the same ledger, each
/// appends its own claim, and the second `rename` silently discards the first
/// claim. Measured before this existed: 40 parallel adds left 11-19 claims.
#[derive(Debug)]
pub struct LedgerLock {
    _file: File,
}

/// `<path><suffix>` — appended to the *whole* file name, so `a.json` yields
/// `a.json.lock`, not `a.lock` (which `with_extension` would produce and which
/// would collide with a sibling ledger named `a.lock`).
fn sidecar(path: &Path, suffix: &str) -> PathBuf {
    let mut s = behind_links(path).into_os_string();
    s.push(suffix);
    PathBuf::from(s)
}

/// The file that `path` leads to where it is a link. A rename to the link itself would put a file in its
/// place, and leave the ledger behind it as it was. Its lock and its backup go with the file, so that two
/// ways to one ledger share them.
fn behind_links(path: &Path) -> PathBuf {
    let mut at = path.to_path_buf();
    // Linux follows 40 before it calls them a loop.
    for _ in 0..40 {
        match fs::read_link(&at) {
            Ok(to) => at = parent_dir(&at).join(to),
            Err(_) => break,
        }
    }
    at
}

fn parent_dir(path: &Path) -> &Path {
    path.parent()
        .filter(|p| !p.as_os_str().is_empty())
        .unwrap_or(Path::new("."))
}

/// Take an exclusive lock on `<ledger>.lock`, blocking until it is free.
///
/// The lock lives on a sidecar file that is never renamed or deleted, because
/// `save` replaces the ledger itself by rename — a lock held on the ledger inode
/// would be silently orphaned by the very write it is meant to guard.
///
/// `File::lock` is std since Rust 1.89 (`flock` on Unix, `LockFileEx` on
/// Windows), so this costs no dependency.
pub fn lock(path: &Path) -> io::Result<LedgerLock> {
    create_private_dir(parent_dir(&behind_links(path)))?;
    let file = private_file()
        .read(true)
        .write(true)
        .create(true)
        .truncate(false)
        .open(sidecar(path, ".lock"))?;
    file.lock()?;
    Ok(LedgerLock { _file: file })
}

/// [`lock`], but giving up after `wait`.
///
/// Hooks run on Claude Code's clock, not ours: a command hook defaults to a 600-second
/// timeout (30 on UserPromptSubmit), so one waiting forever behind a writer stalls the
/// session. A hook that cannot get the ledger in a couple of seconds should say so and
/// move on.
pub fn lock_within(path: &Path, wait: std::time::Duration) -> io::Result<LedgerLock> {
    create_private_dir(parent_dir(&behind_links(path)))?;
    let file = private_file()
        .read(true)
        .write(true)
        .create(true)
        .truncate(false)
        .open(sidecar(path, ".lock"))?;
    let start = std::time::Instant::now();
    loop {
        match file.try_lock() {
            Ok(()) => return Ok(LedgerLock { _file: file }),
            Err(std::fs::TryLockError::WouldBlock) => {
                if start.elapsed() >= wait {
                    return Err(io::Error::new(
                        ErrorKind::TimedOut,
                        "the ledger is busy (another ana process holds its lock)",
                    ));
                }
                std::thread::sleep(std::time::Duration::from_millis(20));
            }
            Err(std::fs::TryLockError::Error(e)) => return Err(e),
        }
    }
}

/// Path of the backup `save` keeps of the last good ledger.
pub fn backup_path(path: &Path) -> PathBuf {
    sidecar(path, ".bak")
}

/// Path of the sidecar lock file.
pub fn lock_path(path: &Path) -> PathBuf {
    sidecar(path, ".lock")
}

/// Load a ledger. A missing file is treated as an empty ledger, so the very
/// first `add` just works without any `init` ceremony.
pub fn load(path: &Path) -> io::Result<Ledger> {
    let text = match fs::read_to_string(path) {
        Ok(text) => text,
        Err(e) if e.kind() == ErrorKind::NotFound => return Ok(Ledger::default()),
        Err(e) => return Err(e),
    };
    if text.trim().is_empty() {
        // An empty file holds no claims, so reading it as an empty ledger loses
        // nothing, and `touch ~/.anamnesis.json` should not greet a new user with
        // "EOF while parsing a value". Unless a backup sits beside it: then this
        // is more likely a ledger that was emptied than one never written, and the
        // next save would copy the empty file over the only good copy.
        if backup_path(path).exists() {
            return Err(io::Error::new(
                ErrorKind::InvalidData,
                "the ledger file is empty, but a backup of an earlier ledger sits beside it; refusing to start a new ledger over it",
            ));
        }
        return Ok(Ledger::default());
    }
    let ledger: Ledger = serde_json::from_str(&text).map_err(invalid_data)?;
    validate(&ledger).map_err(invalid_data)?;
    Ok(ledger)
}

/// An id is plain letters, digits, `.`, `_` and `-`, at most 64 characters. Every message
/// the tool prints names a claim by its id, and the MCP server, the hooks and the report
/// all echo it to a person or an agent, so it is checked once, here. Generated ids are six
/// hex digits; anything else came from a hand-edited or imported file.
fn valid_id(id: &str) -> bool {
    !id.is_empty()
        && id.len() <= 64
        && id
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || "._-".contains(c))
}

/// Refuse a ledger whose numbers cannot be scored, when it is read and before it is written.
///
/// A hand-edited file can hold them, and scoring them does not fail: it quietly returns a
/// Brier score and a confident verdict computed from a probability of 1.7. Measured before
/// this check, a ledger with two such forecasts was reported as `OVERCONFIDENT`. Written by
/// this program, they left a ledger that nobody could open again.
fn validate(ledger: &Ledger) -> Result<(), String> {
    for c in &ledger.claims {
        if !valid_id(&c.id) {
            return Err(format!(
                "a claim has an id that is not a plain identifier ({}); ids are letters, digits, '.', '_' and '-', at most 64 characters",
                untrusted::tag(&c.id)
            ));
        }
        for (i, f) in c.forecasts.iter().enumerate() {
            let n = i + 1;
            if let Some(p) = f.prob {
                if !(0.0..=1.0).contains(&p) {
                    return Err(format!(
                        "claim [{}] forecast {n}: probability {p} is outside 0..1",
                        c.id
                    ));
                }
            }
            if let Some(iv) = f.interval {
                iv.check()
                    .map_err(|e| format!("claim [{}] forecast {n}: {e}", c.id))?;
            }
        }
        // JSON has no word for these: it would keep `null`, and the answer would be lost.
        for (what, x) in [("value", c.value()), ("stake", Some(c.stake))] {
            if let Some(x) = x.filter(|x| !x.is_finite()) {
                return Err(format!(
                    "claim [{}]: its {what}, {x}, is not a number that can be scored",
                    c.id
                ));
            }
        }
    }
    Ok(())
}

/// Save a ledger durably: write to a *uniquely named* temp file in the same
/// directory, fsync it, keep a `.bak` copy of the last good ledger, then rename
/// over the target and fsync the directory.
///
/// Two details matter. The temp name carries pid and nanos, because a single
/// shared `<ledger>.json.tmp` means two concurrent writers scribble over one
/// another's half-written file before either renames. And `sync_all` before the
/// rename is what makes "a crash leaves the previous ledger intact" true on a
/// real filesystem rather than only in program order.
pub fn save(path: &Path, ledger: &Ledger) -> io::Result<()> {
    validate(ledger).map_err(invalid_data)?;
    let path = &behind_links(path);
    let dir = parent_dir(path).to_path_buf();
    create_private_dir(&dir)?;
    let json = serde_json::to_vec_pretty(ledger).map_err(invalid_data)?;
    let nanos = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_nanos())
        .unwrap_or(0);
    let name = path
        .file_name()
        .and_then(|n| n.to_str())
        .unwrap_or("ledger");
    let tmp = dir.join(format!(".{name}.{}.{nanos}.tmp", std::process::id()));
    {
        let mut f = private_file().write(true).create_new(true).open(&tmp)?;
        // Clean the temp file up if the write or fsync fails, rather than
        // leaving litter next to the ledger.
        if let Err(e) = f.write_all(&json).and_then(|()| f.sync_all()) {
            drop(f);
            let _ = fs::remove_file(&tmp);
            return Err(e);
        }
    }
    if path.exists() {
        let bak = backup_path(path);
        if fs::copy(path, &bak).is_ok() {
            make_private(&bak);
        }
    }
    if let Err(e) = fs::rename(&tmp, path) {
        let _ = fs::remove_file(&tmp);
        return Err(e);
    }
    // Durability of the rename itself. Unix only: Windows has no directory
    // handle to sync, and NTFS orders the metadata write for us.
    #[cfg(unix)]
    File::open(&dir)?.sync_all()?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::model::{Claim, ClaimKind, Forecast, Outcome, Resolution};
    use chrono::{TimeZone, Utc};

    #[cfg(unix)]
    #[test]
    fn a_ledger_is_written_private_and_an_existing_directory_is_left_alone() {
        use std::os::unix::fs::PermissionsExt;
        let mode = |p: &Path| fs::metadata(p).unwrap().permissions().mode() & 0o777;
        let root = std::env::temp_dir().join(format!("ana_private_{}", std::process::id()));
        let _ = fs::remove_dir_all(&root);
        fs::create_dir_all(&root).unwrap();
        fs::set_permissions(&root, fs::Permissions::from_mode(0o755)).unwrap();

        // A directory we create is private.
        let fresh = root.join("made-by-ana");
        let path = fresh.join("l.json");
        save(&path, &Ledger::default()).unwrap();
        save(&path, &Ledger::default()).unwrap(); // the second save makes a backup
        assert_eq!(mode(&fresh), 0o700);
        assert_eq!(mode(&path), 0o600);
        assert_eq!(mode(&backup_path(&path)), 0o600);
        drop(lock(&path).unwrap()); // `save` does not make the sidecar; `lock` does
        assert_eq!(mode(&lock_path(&path)), 0o600);

        // A directory that was already there (a home directory, say) is not ours to change.
        let existing = root.join("l2.json");
        save(&existing, &Ledger::default()).unwrap();
        assert_eq!(
            mode(&root),
            0o755,
            "an existing directory must be left as it was"
        );
        assert_eq!(mode(&existing), 0o600);

        // A ledger left world-readable by an older version is tightened on its next save.
        fs::set_permissions(&existing, fs::Permissions::from_mode(0o664)).unwrap();
        save(&existing, &Ledger::default()).unwrap();
        assert_eq!(mode(&existing), 0o600);
        assert_eq!(
            mode(&backup_path(&existing)),
            0o600,
            "the copy of the old file too"
        );
        let _ = fs::remove_dir_all(&root);
    }

    /// A ledger kept among somebody's synced files is reached through a link. Every save put a file in
    /// the place of the link, and the synced one was never written again.
    #[cfg(unix)]
    #[test]
    fn a_ledger_behind_a_link_is_written_where_it_is() {
        use std::os::unix::fs::symlink;
        let root = std::env::temp_dir().join(format!("ana_link_{}", std::process::id()));
        let _ = fs::remove_dir_all(&root);
        fs::create_dir_all(root.join("synced")).unwrap();
        fs::create_dir_all(root.join("home")).unwrap();
        let link = root.join("home/ledger.json");
        let file = root.join("synced/record.json");
        // Also where the file is not there yet, and through a second link.
        symlink("../synced/link.json", &link).unwrap();
        symlink(&file, root.join("synced/link.json")).unwrap();
        for saves in 1..=2 {
            save(&link, &Ledger::default()).unwrap();
            assert!(
                fs::symlink_metadata(&link).unwrap().is_symlink(),
                "save {saves}"
            );
            assert!(
                !fs::symlink_metadata(&file).unwrap().is_symlink(),
                "save {saves}"
            );
        }
        assert!(load(&link).unwrap().claims.is_empty());
        // The two ways to it are one ledger, so they share its lock and its backup.
        let held = lock(&link).unwrap();
        assert!(lock_within(&file, std::time::Duration::from_millis(100)).is_err());
        drop(held);
        assert_eq!(backup_path(&link), root.join("synced/record.json.bak"));
        assert!(backup_path(&link).exists());
        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    fn a_bounded_lock_gives_up_instead_of_waiting_forever() {
        let dir = std::env::temp_dir().join(format!("ana_lockwithin_{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();
        let path = dir.join("l.json");
        let held = lock(&path).unwrap();
        let t = std::time::Instant::now();
        let err = lock_within(&path, std::time::Duration::from_millis(150))
            .expect_err("the lock is held, so this must time out");
        assert_eq!(err.kind(), ErrorKind::TimedOut);
        assert!(
            t.elapsed() < std::time::Duration::from_secs(2),
            "{:?}",
            t.elapsed()
        );
        drop(held);
        assert!(lock_within(&path, std::time::Duration::from_millis(150)).is_ok());
        let _ = fs::remove_dir_all(&dir);
    }

    /// `load` refuses what cannot be scored, and `save` wrote it all the same. One MCP call that
    /// set a level of 0 left a ledger that no command could open again.
    #[test]
    fn nothing_is_written_that_could_not_be_read_again() {
        let dir = std::env::temp_dir().join(format!("ana_unreadable_{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        let path = dir.join("l.json");
        let good: Ledger = serde_json::from_str(
            r#"{"claims": [{
                "id": "a_1.2-b", "statement": "s", "created_at": "2025-01-01T00:00:00Z",
                "kind": "numeric", "stake": 2.0,
                "forecasts": [{"at": "2025-01-01T00:00:00Z", "interval": {"low": 4, "high": 5, "level": 0.8}}],
                "resolution": {"at": "2025-01-02T00:00:00Z", "value": 4.5}
            }]}"#,
        )
        .unwrap();
        save(&path, &good).unwrap();
        let before = fs::read(&path).unwrap();

        type Edit = fn(&mut Claim);
        fn interval(c: &mut Claim) -> &mut crate::model::NumericForecast {
            c.forecasts[0].interval.as_mut().unwrap()
        }
        let in_json: [(&str, Edit); 10] = [
            ("no id", |c| c.id.clear()),
            ("an id with a space", |c| c.id = "a 1".into()),
            ("an id of 65 characters", |c| c.id = "a".repeat(65)),
            ("a probability of 1.7", |c| c.forecasts[0].prob = Some(1.7)),
            ("a probability of -0.1", |c| {
                c.forecasts[0].prob = Some(-0.1)
            }),
            ("an interval upside down", |c| interval(c).high = 3.9),
            ("a level of 0", |c| interval(c).level = 0.0),
            ("a level of 1", |c| interval(c).level = 1.0),
            ("a level of -0.8", |c| interval(c).level = -0.8),
            ("a revision to a level of 0", |c| {
                let first = c.forecasts[0].clone();
                interval(c).level = 0.0;
                c.forecasts.insert(0, first);
            }),
        ];
        // JSON has no word for these. They would be written as `null`, which is a lost answer in
        // the best case and in the worst a file that does not load.
        let not_in_json: [(&str, Edit); 7] = [
            ("a probability that is no number", |c| {
                c.forecasts[0].prob = Some(f64::NAN)
            }),
            ("an interval from no number", |c| interval(c).low = f64::NAN),
            ("an interval without an end", |c| {
                interval(c).high = f64::INFINITY
            }),
            ("a level that is no number", |c| {
                interval(c).level = f64::NAN
            }),
            ("an answer that is no number", |c| {
                c.resolution.as_mut().unwrap().value = Some(f64::NAN)
            }),
            ("an endless answer", |c| {
                c.resolution.as_mut().unwrap().value = Some(f64::NEG_INFINITY)
            }),
            ("an endless stake", |c| c.stake = f64::INFINITY),
        ];
        for (n, (name, edit)) in in_json.iter().chain(&not_in_json).enumerate() {
            let mut bad = good.clone();
            edit(&mut bad.claims[0]);
            assert!(save(&path, &bad).is_err(), "{name} was written");
            assert_eq!(
                fs::read(&path).unwrap(),
                before,
                "{name}: the file has changed"
            );
            if n < in_json.len() {
                let by_hand = dir.join("by-hand.json");
                fs::write(&by_hand, serde_json::to_vec(&bad).unwrap()).unwrap();
                assert!(load(&by_hand).is_err(), "{name} was read");
            }
        }
        // The longest id there may be, and every sign one may hold.
        let mut longest = good.clone();
        longest.claims[0].id = "A.b_c-9".repeat(10)[..64].into();
        save(&path, &longest).unwrap();
        assert_eq!(
            load(&path).unwrap().claims[0].id,
            longest.claims[0].id,
            "a plain id is left alone"
        );
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn missing_file_is_empty_ledger() {
        let p = std::env::temp_dir().join("anamnesis_does_not_exist_xyz.json");
        let _ = fs::remove_file(&p);
        let l = load(&p).unwrap();
        assert!(l.claims.is_empty());
    }

    #[test]
    fn round_trip_preserves_everything() {
        let dir = std::env::temp_dir().join(format!("anamnesis_test_{}", std::process::id()));
        fs::create_dir_all(&dir).unwrap();
        let path = dir.join("ledger.json");

        let now = Utc.with_ymd_and_hms(2025, 4, 2, 9, 30, 0).unwrap();
        let ledger = Ledger {
            claims: vec![Claim {
                id: "abc123".into(),
                statement: "It will rain tomorrow".into(),
                created_at: now,
                horizon_days: None,
                resolve_by: Some(chrono::NaiveDate::from_ymd_opt(2025, 4, 3).unwrap()),
                tags: vec!["weather".into()],
                kind: ClaimKind::Binary,
                stake: 1.0,
                forecasts: vec![
                    Forecast {
                        at: now,
                        prob: Some(0.4),
                        interval: None,
                        because: Some("dry front".into()),
                    },
                    Forecast {
                        at: now,
                        prob: Some(0.7),
                        interval: None,
                        because: Some("front stalled".into()),
                    },
                ],
                resolution: Some(Resolution {
                    at: now,
                    outcome: Some(Outcome::True),
                    value: None,
                    note: Some("the front stalled, as feared".into()),
                    resolved_by: None,
                }),
                void: None,
                check: None,
                check_fails: None,
                failed_tests: None,
                extra: Default::default(),
                amendments: Vec::new(),
            }],
            ..Default::default()
        };

        save(&path, &ledger).unwrap();
        let back = load(&path).unwrap();
        assert_eq!(back.claims.len(), 1);
        let c = &back.claims[0];
        assert_eq!(c.id, "abc123");
        assert_eq!(c.forecasts.len(), 2);
        assert_eq!(c.current_prob(), Some(0.7));
        assert_eq!(c.outcome(), Some(Outcome::True));
        assert_eq!(c.tags, vec!["weather".to_string()]);

        let _ = fs::remove_dir_all(&dir);
    }
}
