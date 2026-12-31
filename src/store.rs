use crate::{Entry, Release, State, blob};
use anyhow::{Context, Result, ensure};
use rusqlite::{Connection, OptionalExtension, Row, Transaction, params};
use std::collections::HashSet;
use std::fs::{self, File, TryLockError};
use std::path::{Path, PathBuf};

// The caller holds write.lock across object installation, SQLite commit and collection.
pub struct Store {
    root: PathBuf,
    db: Connection,
}

const SCHEMA: &str = "
    BEGIN IMMEDIATE;
    CREATE TABLE settings (budget INTEGER NOT NULL);
    INSERT INTO settings VALUES (1073741824);
    CREATE TABLE releases (
        id INTEGER PRIMARY KEY AUTOINCREMENT, site TEXT NOT NULL, label TEXT NOT NULL,
        created INTEGER NOT NULL DEFAULT (unixepoch()), hash TEXT NOT NULL,
        files INTEGER NOT NULL, bytes INTEGER NOT NULL,
        pinned INTEGER NOT NULL DEFAULT 0, live INTEGER NOT NULL DEFAULT 1
    );
    CREATE UNIQUE INDEX live_site ON releases(site) WHERE live = 1;
    CREATE TABLE objects (id INTEGER PRIMARY KEY, hash TEXT UNIQUE NOT NULL, size INTEGER NOT NULL);
    CREATE TABLE files (
        release INTEGER REFERENCES releases ON DELETE CASCADE, path TEXT NOT NULL,
        object INTEGER NOT NULL REFERENCES objects, PRIMARY KEY(release, path)
    ) WITHOUT ROWID;
    CREATE INDEX by_object ON files(object);
    PRAGMA user_version = 1;
    COMMIT;
";

fn row(r: &Row<'_>) -> rusqlite::Result<Release> {
    Ok(Release {
        id: r.get("id")?,
        site: r.get("site")?,
        label: r.get("label")?,
        created: r.get("created")?,
        hash: r.get("hash")?,
        files: r.get("files")?,
        bytes: r.get("bytes")?,
        pinned: r.get("pinned")?,
        live: r.get("live")?,
    })
}

fn release(db: &Connection, id: i64) -> Result<Release> {
    db.query_row("SELECT * FROM releases WHERE id = ?", [id], row)
        .with_context(|| format!("Cannot read release #{id}"))
}

fn valid_hash(s: &str) -> bool {
    s.len() == 64 && s.bytes().all(|c| matches!(c, b'0'..=b'9' | b'a'..=b'f'))
}

// The length prefix keeps the manifest unambiguous even for paths containing newlines.
fn manifest<'a>(files: impl Iterator<Item = &'a Entry>) -> Result<(String, u64)> {
    let mut digest = blake3::Hasher::new();
    let mut bytes = 0u64;
    for file in files {
        ensure!(
            valid_hash(&file.hash),
            "Invalid object hash for {}",
            file.path
        );
        ensure!(
            !file.path.contains(['\\', '\0'])
                && file.path.split('/').all(|c| !matches!(c, "" | "." | "..")),
            "Invalid site path"
        );
        digest.update(&(file.path.len() as u64).to_le_bytes());
        digest.update(file.path.as_bytes());
        digest.update(file.hash.as_bytes());
        bytes = bytes
            .checked_add(file.size)
            .context("Release is too large")?;
    }
    Ok((digest.finalize().to_hex().to_string(), bytes))
}

fn read_entries(db: &Connection, version: &Release) -> Result<Vec<Entry>> {
    let mut stmt = db.prepare(
        "SELECT path, hash, size FROM files JOIN objects ON files.object = objects.id
         WHERE release = ? ORDER BY path",
    )?;
    let files = stmt
        .query_map([version.id], |r| {
            Ok(Entry {
                path: r.get(0)?,
                hash: r.get(1)?,
                size: r.get(2)?,
            })
        })?
        .collect::<rusqlite::Result<Vec<_>>>()?;
    let (hash, bytes) = manifest(files.iter())?;
    ensure!(
        version.files == files.len() as u64 && version.hash == hash && version.bytes == bytes,
        "Release #{} has a damaged manifest",
        version.id
    );
    Ok(files)
}

fn stored(db: &Connection) -> Result<u64> {
    Ok(
        db.query_row("SELECT coalesce(sum(size), 0) FROM objects", [], |r| {
            r.get(0)
        })?,
    )
}

fn limit(db: &Connection) -> Result<u64> {
    Ok(db.query_row("SELECT budget FROM settings", [], |r| r.get(0))?)
}

fn check_file(root: &Path, entry: &Entry) -> Result<PathBuf> {
    let path = blob(root, &entry.hash);
    let meta = fs::symlink_metadata(&path)
        .with_context(|| format!("Missing object for {}", entry.path))?;
    ensure!(
        meta.is_file() && meta.len() == entry.size,
        "Damaged object for {}",
        entry.path
    );
    Ok(path)
}

impl Store {
    pub fn open(root: &Path) -> Result<Self> {
        for subdir in ["objects", "leases"] {
            let path = root.join(subdir);
            fs::create_dir_all(&path)?;
            ensure!(
                fs::symlink_metadata(path)?.is_dir(),
                "Invalid storage directory"
            );
        }
        let db = Connection::open(root.join("index.sqlite3"))?;
        db.execute_batch("PRAGMA foreign_keys = ON; PRAGMA synchronous = FULL;")?;
        match db.query_row("PRAGMA user_version", [], |r| r.get::<_, i64>(0))? {
            0 => db.execute_batch(SCHEMA)?,
            1 => (),
            _ => anyhow::bail!("Unsupported Reel database version"),
        }
        Ok(Self {
            root: root.into(),
            db,
        })
    }

    pub fn state(&mut self) -> Result<State> {
        let tx = self.db.transaction()?;
        let releases = tx
            .prepare("SELECT * FROM releases ORDER BY id DESC")?
            .query_map([], row)?
            .collect::<rusqlite::Result<Vec<_>>>()?;
        let logical = releases
            .iter()
            .try_fold(0u64, |n, r| n.checked_add(r.bytes))
            .context("Size overflow")?;
        Ok(State {
            stored: stored(&tx)?,
            budget: limit(&tx)?,
            logical,
            releases,
        })
    }

    pub fn entries(&mut self, id: i64) -> Result<Vec<Entry>> {
        let tx = self.db.transaction()?;
        read_entries(&tx, &release(&tx, id)?)
    }

    pub fn save(&mut self, site: &str, label: &str, entries: &[Entry]) -> Result<Release> {
        ensure!(
            crate::valid_site(site) && !entries.is_empty(),
            "Invalid site or empty release"
        );
        let mut files: Vec<_> = entries.iter().collect();
        files.sort_unstable_by_key(|f| &f.path);
        let (hash, bytes) = manifest(files.iter().copied())?;
        for file in &files {
            check_file(&self.root, file)?;
        }
        let tx = self.db.transaction()?;
        let current = tx
            .query_row(
                "SELECT * FROM releases WHERE site = ? AND live = 1 AND hash = ? AND label = ?",
                params![site, hash, label],
                row,
            )
            .optional()?;
        let version = if let Some(current) = current {
            read_entries(&tx, &current)?;
            current
        } else {
            tx.execute(
                "UPDATE releases SET live = 0 WHERE site = ? AND live = 1",
                [site],
            )?;
            tx.execute(
                "INSERT INTO releases(site, label, hash, files, bytes) VALUES (?, ?, ?, ?, ?)",
                params![site, label, hash, files.len() as u64, bytes],
            )?;
            let id = tx.last_insert_rowid();
            let mut object = tx.prepare(
                "INSERT INTO objects(hash, size) VALUES (?, ?) ON CONFLICT(hash) DO NOTHING",
            )?;
            let mut link = tx.prepare(
                "INSERT INTO files(release, path, object)
                SELECT ?, ?, id FROM objects WHERE hash = ? AND size = ?",
            )?;
            for file in files {
                object.execute(params![file.hash, file.size])?;
                ensure!(
                    link.execute(params![id, file.path, file.hash, file.size])? == 1,
                    "Object size mismatch"
                );
            }
            release(&tx, id)?
        };
        collect(&self.root, tx, false)?;
        Ok(version)
    }

    pub fn restore(&mut self, id: i64) -> Result<Release> {
        let tx = self.db.transaction()?;
        let mut target = release(&tx, id)?;
        let mut seen = HashSet::new();
        let files = read_entries(&tx, &target)?;
        for entry in &files {
            if seen.insert(&entry.hash) {
                let mut file = File::open(check_file(&self.root, entry)?)?;
                let digest = blake3::Hasher::new().update_reader(&mut file)?.finalize();
                ensure!(
                    digest.to_hex().as_str() == entry.hash,
                    "Damaged object for {}",
                    entry.path
                );
            }
        }
        tx.execute(
            "UPDATE releases SET live = 0 WHERE site = ? AND live = 1",
            [&target.site],
        )?;
        tx.execute("UPDATE releases SET live = 1 WHERE id = ?", [id])?;
        tx.commit()?;
        target.live = true;
        Ok(target)
    }

    pub fn pin(&mut self, id: i64, value: bool) -> Result<()> {
        ensure!(
            self.db.execute(
                "UPDATE releases SET pinned = ? WHERE id = ?",
                params![value, id]
            )? == 1,
            "Unknown release #{id}"
        );
        Ok(())
    }

    pub fn lease(&mut self, id: i64) -> Result<File> {
        release(&self.db, id)?;
        let file = lease_file(&self.root, id)?;
        file.lock_shared()?;
        Ok(file)
    }

    pub fn budget(&mut self, bytes: u64) -> Result<()> {
        let tx = self.db.transaction()?;
        tx.execute("UPDATE settings SET budget = ?", [bytes])?;
        collect(&self.root, tx, true)?;
        Ok(())
    }

    pub fn prune(&mut self) -> Result<u64> {
        collect(&self.root, self.db.transaction()?, true)
    }
}

fn lease_file(root: &Path, id: i64) -> Result<File> {
    Ok(File::options()
        .read(true)
        .write(true)
        .create(true)
        .truncate(false)
        .open(root.join("leases").join(id.to_string()))?)
}

fn collect(root: &Path, tx: Transaction<'_>, sweep: bool) -> Result<u64> {
    let cap = limit(&tx)?;
    let mut removed = Vec::new();
    if stored(&tx)? > cap {
        let candidates = tx
            .prepare("SELECT id FROM releases WHERE pinned = 0 AND live = 0 ORDER BY id")?
            .query_map([], |r| r.get::<_, i64>(0))?
            .collect::<rusqlite::Result<Vec<_>>>()?;
        for id in candidates {
            let lock = lease_file(root, id)?;
            match lock.try_lock() {
                Err(TryLockError::WouldBlock) => continue,
                Err(TryLockError::Error(e)) => return Err(e.into()),
                Ok(()) => {}
            }
            tx.execute("DELETE FROM releases WHERE id = ?", [id])?;
            tx.execute(
                "DELETE FROM objects WHERE NOT EXISTS
                 (SELECT 1 FROM files WHERE files.object = objects.id)",
                [],
            )?;
            removed.push(id);
            if stored(&tx)? <= cap {
                break;
            }
        }
    }
    tx.commit()?;
    if !sweep && removed.is_empty() {
        return Ok(0);
    }
    for id in removed {
        let _ = fs::remove_file(root.join("leases").join(id.to_string()));
    }
    // Never unlink bytes before commit. A crash here leaves only recoverable orphans.
    sweep_objects(root)
        .context("Index committed, but cleanup was incomplete. Run reel prune to retry")
}

fn sweep_objects(root: &Path) -> Result<u64> {
    let db = Connection::open_with_flags(
        root.join("index.sqlite3"),
        rusqlite::OpenFlags::SQLITE_OPEN_READ_ONLY,
    )?;
    let tx = db.unchecked_transaction()?;
    let mut lookup = tx.prepare("SELECT 1 FROM objects WHERE hash=?")?;
    let mut freed = 0;
    for shard in fs::read_dir(root.join("objects"))? {
        let shard = shard?;
        if !shard.file_type()?.is_dir() || shard.file_name().len() != 2 {
            continue;
        }
        for item in fs::read_dir(shard.path())? {
            let item = item?;
            let name = item.file_name();
            let Some(name) = name.to_str() else { continue };
            let partial = name.strip_prefix('.').and_then(|s| s.strip_suffix(".part"));
            let hash = partial.unwrap_or(name);
            if valid_hash(hash)
                && shard.file_name() == hash[..2]
                && item.file_type()?.is_file()
                && (partial.is_some() || !lookup.exists([hash])?)
            {
                let size = item.metadata()?.len();
                fs::remove_file(item.path())?;
                freed += size;
            }
        }
    }
    Ok(freed)
}
