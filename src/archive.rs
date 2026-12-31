use crate::{Entry, Release, blob, store::Store, valid_site};
use anyhow::{Context, Result, bail, ensure};
use std::{
    fs::{self, File, OpenOptions},
    io::{Read, Write},
    path::{Path, PathBuf},
    sync::Mutex,
    thread,
    time::SystemTime,
};

/// Serialize ingestion with collection, including across separate CLI invocations.
pub fn locked<T>(root: &Path, op: impl FnOnce(&mut Store) -> Result<T>) -> Result<T> {
    if !root.exists() {
        let mut dirs = fs::DirBuilder::new();
        #[cfg(unix)]
        {
            use std::os::unix::fs::DirBuilderExt;
            dirs.mode(0o700);
        }
        dirs.recursive(true).create(root)?;
    }
    let guard = OpenOptions::new()
        .read(true)
        .create(true)
        .append(true)
        .open(root.join("write.lock"))?;
    guard.lock()?;
    ensure!(
        root.join("index.sqlite3").exists() || !root.join("objects").exists(),
        "No Reel index found beside existing objects. Choose a dedicated REEL_HOME"
    );
    op(&mut Store::open(root)?)
}

#[derive(PartialEq)]
struct Source {
    path: String,
    size: u64,
    modified: SystemTime,
}

fn scan(root: &Path) -> Result<Vec<Source>> {
    let mut all = Vec::new();
    let mut pending = vec![PathBuf::new()];
    while let Some(parent) = pending.pop() {
        for item in fs::read_dir(root.join(&parent))? {
            let item = item?;
            let name = item
                .file_name()
                .into_string()
                .map_err(|_| anyhow::anyhow!("Non-UTF-8 file name"))?;
            let path = parent.join(&name);
            let display = path
                .to_string_lossy()
                .replace(std::path::MAIN_SEPARATOR, "/");
            let kind = item.file_type()?;
            ensure!(
                kind.is_dir() || kind.is_file(),
                "Refusing link or special file: {display}"
            );
            let lower = name.to_ascii_lowercase();
            ensure!(
                (!name.starts_with('.') || name == ".well-known")
                    && !matches!(
                        lower.as_str(),
                        "node_modules"
                            | "wrangler.toml"
                            | "wrangler.json"
                            | "wrangler.jsonc"
                            | "id_rsa"
                            | "id_ed25519"
                            | "credentials.json"
                            | "package-lock.json"
                            | "package.json"
                            | "cargo.toml"
                    )
                    && ![".pem", ".key", ".p12", ".sqlite", ".sqlite3"]
                        .iter()
                        .any(|s| lower.ends_with(s))
                    && !name.contains('\\')
                    && !name.chars().any(char::is_control),
                "Refusing {display}. Save a clean public build directory."
            );
            if kind.is_dir() {
                pending.push(path);
            } else {
                let info = item.metadata()?;
                all.push(Source {
                    path: display,
                    size: info.len(),
                    modified: info.modified()?,
                });
            }
        }
    }
    all.sort_unstable_by(|a, b| a.path.cmp(&b.path));
    ensure!(
        all.iter().any(|f| f.path == "index.html"),
        "Select a static build folder containing index.html"
    );
    Ok(all)
}

fn stream(mut from: impl Read, mut to: impl Write) -> Result<(String, u64)> {
    let mut digest = blake3::Hasher::new();
    let mut buf = [0; 64 * 1024];
    let mut length = 0u64;
    loop {
        let n = from.read(&mut buf)?;
        if n == 0 {
            break;
        }
        to.write_all(&buf[..n])?;
        digest.update(&buf[..n]);
        length += n as u64;
    }
    Ok((digest.finalize().to_hex().to_string(), length))
}

pub fn verify(root: &Path, entries: &[Entry]) -> Result<()> {
    for e in entries {
        let f = File::open(blob(root, &e.hash)).with_context(|| format!("Missing {}", e.path))?;
        ensure!(
            stream(f, std::io::sink())?.0 == e.hash,
            "Corrupt file: {}",
            e.path
        );
    }
    Ok(())
}

// Write only new objects. Large files stream from disk again on a cache miss.
fn install(root: &Path, path: String, mut input: impl Read + std::io::Seek) -> Result<Entry> {
    let (hash, size) = stream(&mut input, std::io::sink())?;
    // Captures use bounded parallel writes. Identical contents must share a staging file.
    static SHARDS: [Mutex<()>; 256] = [const { Mutex::new(()) }; 256];
    let _shard = SHARDS[usize::from_str_radix(&hash[..2], 16)?]
        .lock()
        .unwrap();
    let dest = blob(root, &hash);
    let dir = dest.parent().unwrap();
    fs::create_dir_all(dir)?;
    ensure!(dir.symlink_metadata()?.is_dir(), "Unsafe object directory");
    if let Ok(meta) = dest.symlink_metadata() {
        ensure!(meta.is_file(), "Unsafe object path");
    }
    if let Ok(f) = File::open(&dest)
        && f.metadata()?.len() == size
        && stream(f, std::io::sink())?.0 == hash
    {
        return Ok(Entry { path, hash, size });
    }
    let incoming = dir.join(format!(".{hash}.part"));
    if incoming.try_exists()? {
        fs::remove_file(&incoming)?;
    }
    let result = (|| -> Result<()> {
        let mut staging = File::create_new(&incoming)?;
        input.rewind()?;
        ensure!(
            stream(&mut input, &mut staging)?.0 == hash,
            "Changed while reading: {path}"
        );
        staging.sync_all()?;
        drop(staging);
        fs::rename(&incoming, &dest)?;
        Ok(())
    })();
    if result.is_err() {
        let _ = fs::remove_file(&incoming);
    }
    result?;
    Ok(Entry { path, hash, size })
}

pub fn save(root: &Path, source: &Path, site: &str, label: &str) -> Result<Release> {
    ensure!(
        valid_site(site),
        "Use a site name like studio or example.com"
    );
    ensure!(
        label.len() <= 160 && !label.chars().any(char::is_control),
        "Use a short, single-line label"
    );
    ensure!(
        !source.symlink_metadata()?.file_type().is_symlink(),
        "Choose a directory, not a symlink"
    );
    let source = source.canonicalize()?;
    // Check before creating the index or lock, even for a new, nested REEL_HOME.
    let absolute = std::path::absolute(root)?;
    let mut parent = absolute.as_path();
    while !parent.try_exists()? {
        parent = parent
            .parent()
            .context("Cannot resolve Reel data directory")?;
    }
    ensure!(
        !parent.canonicalize()?.starts_with(&source)
            && !absolute
                .strip_prefix(parent)?
                .components()
                .any(|c| c == std::path::Component::ParentDir),
        "Keep Reel's data directory outside the site"
    );
    locked(root, |store| {
        let home = root.canonicalize()?;
        ensure!(
            !home.starts_with(&source) && !source.starts_with(&home),
            "Keep site files separate from Reel's data directory"
        );
        let files = scan(&source)?;
        let workers = thread::available_parallelism()
            .map_or(1, usize::from)
            .min(8);
        let entries = thread::scope(|group| -> Result<Vec<Entry>> {
            let mut handles = vec![];
            let source = &source;
            for batch in files.chunks(files.len().div_ceil(workers)) {
                handles.push(group.spawn(move || {
                    batch
                        .iter()
                        .map(|f| {
                            let file = File::open(source.join(&f.path))?;
                            install(root, f.path.clone(), file)
                                .with_context(|| format!("Capturing {}", f.path))
                        })
                        .collect::<Result<Vec<_>>>()
                }));
            }
            let mut entries = Vec::with_capacity(files.len());
            for worker in handles {
                entries.extend(
                    worker
                        .join()
                        .map_err(|_| anyhow::anyhow!("Capture interrupted"))??,
                );
            }
            Ok(entries)
        })?;
        ensure!(
            files == scan(&source)?,
            "The build changed during capture. Retry when the build finishes."
        );
        store.save(site, label, &entries)
    })
}

pub fn demo(root: &Path) -> Result<()> {
    locked(root, |store| {
        let site = "reel-demo";
        if store.state()?.releases.iter().any(|r| r.site == site) {
            bail!("The demo already exists. Choose reel-demo in the site menu.");
        }
        for (i, label) in ["First light", "Blue hour", "Nightfall"].iter().enumerate() {
            let html = include_str!("../demo/index.html")
                .replace("@@EDITION@@", &i.to_string())
                .replace("@@TITLE@@", label);
            let entries = [
                install(
                    root,
                    "gallery.js".into(),
                    std::io::Cursor::new(include_bytes!("../demo/gallery.js")),
                )?,
                install(
                    root,
                    "index.html".into(),
                    std::io::Cursor::new(html.as_bytes()),
                )?,
            ];
            store.save(site, label, &entries)?;
        }
        Ok(())
    })
}

pub fn export(root: &Path, id: i64, dest: &Path) -> Result<()> {
    locked(root, |store| {
        let entries = store.entries(id)?;
        ensure!(
            !dest.exists(),
            "Choose a new directory. Existing files will never be overwritten."
        );
        let out = std::path::absolute(dest)?;
        let parent = out
            .parent()
            .context("Choose a new directory")?
            .canonicalize()?;
        ensure!(
            !parent.starts_with(root.canonicalize()?),
            "Export outside Reel's data directory"
        );
        fs::create_dir(dest)?;
        let result = (|| -> Result<()> {
            for e in &entries {
                let relative = Path::new(&e.path);
                ensure!(
                    relative
                        .components()
                        .all(|c| matches!(c, std::path::Component::Normal(_))),
                    "Invalid path in manifest"
                );
                let path = dest.join(relative);
                fs::create_dir_all(path.parent().unwrap())?;
                let actual = stream(File::open(blob(root, &e.hash))?, File::create_new(&path)?)?;
                ensure!(actual.0 == e.hash, "Corrupt file: {}", e.path);
            }
            Ok(())
        })();
        if result.is_err() {
            let _ = fs::remove_dir_all(dest);
        }
        result
    })
}
