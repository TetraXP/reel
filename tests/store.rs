use anyhow::Result;
use reel::{Entry, blob, store::Store};
use std::{fs, path::Path};
use tempfile::tempdir;

fn put(root: &Path, name: &str, bytes: &[u8]) -> Entry {
    let hash = blake3::hash(bytes).to_hex().to_string();
    let target = blob(root, &hash);
    fs::create_dir_all(target.parent().unwrap()).unwrap();
    fs::write(target, bytes).unwrap();
    Entry {
        path: name.to_string(),
        hash,
        size: bytes.len() as u64,
    }
}

#[test]
fn identical_files_share_storage_but_labels_are_preserved() -> Result<()> {
    let temp = tempdir()?;
    let root = temp.path();
    let mut store = Store::open(root)?;
    let html = put(root, "index.html", b"same");
    let css = put(root, "app.css", b"same");
    let first = store.save("alpha", "first", &[html.clone(), css.clone()])?;
    let repeat = store.save("alpha", "first", &[css.clone(), html.clone()])?;
    assert_eq!(first.id, repeat.id);
    let tagged = store.save("alpha", "second", &[css.clone(), html.clone()])?;
    assert_ne!(tagged.id, first.id);
    assert_eq!(first.hash, tagged.hash);
    let other = store.save("beta", "first", std::slice::from_ref(&html))?;
    assert_ne!(other.hash, first.hash);
    drop(store);
    let mut store = Store::open(root)?;
    let state = store.state()?;
    assert_eq!(
        (state.logical, state.stored, state.budget),
        (20, 4, 1 << 30)
    );
    assert_eq!(
        state
            .releases
            .iter()
            .map(|r| (r.id, r.live))
            .collect::<Vec<_>>(),
        [(other.id, true), (tagged.id, true), (first.id, false)]
    );
    assert_eq!(store.entries(tagged.id)?, [css, html]);
    store.restore(first.id)?;
    let state = store.state()?;
    assert!(state.releases[0].live && state.releases[2].live && !state.releases[1].live);
    Ok(())
}

#[test]
fn failed_saves_and_corrupt_restores_preserve_live_pointer() -> Result<()> {
    let temp = tempdir()?;
    let root = temp.path();
    let mut store = Store::open(root)?;
    let old = put(root, "index.html", b"old");
    let release = store.save("a", "old", std::slice::from_ref(&old))?;
    let current = store.save("a", "new", &[put(root, "index.html", b"new")])?;
    assert!(
        store
            .save("a", "duplicate", &[old.clone(), old.clone()])
            .is_err()
    );
    fs::write(blob(root, &old.hash), b"bad")?;
    assert!(store.restore(release.id).is_err());
    fs::remove_file(blob(root, &old.hash))?;
    assert!(store.restore(release.id).is_err());
    assert!(store.save("a", "missing", &[old]).is_err());
    assert!(store.restore(-1).is_err());
    assert!(store.pin(77, true).is_err());
    assert!(store.entries(77).is_err());
    let state = store.state()?;
    assert_eq!(state.releases.len(), 2);
    assert_eq!(state.releases[0].id, current.id);
    assert!(state.releases[0].live);
    Ok(())
}

#[test]
fn budget_protects_live_pins_leases_and_shared_objects_across_sites() -> Result<()> {
    let temp = tempdir()?;
    let root = temp.path();
    let mut store = Store::open(root)?;
    let shared = put(root, "logo.svg", b"abc");
    let old = store.save(
        "a",
        "01",
        &[shared.clone(), put(root, "index.html", b"old")],
    )?;
    let pinned = store.save("a", "02", &[put(root, "index.html", b"pin")])?;
    store.pin(pinned.id, true)?;
    let lease = store.lease(old.id)?;
    let second = store.lease(old.id)?;
    drop(store);
    let mut store = Store::open(root)?;
    store.save(
        "b",
        "03",
        &[shared.clone(), put(root, "index.html", b"two")],
    )?;
    store.save("a", "04", &[put(root, "index.html", b"one")])?;
    store.budget(1)?;
    assert_eq!(store.state()?.releases.len(), 4);
    drop(lease);
    assert_eq!(store.prune()?, 0);
    drop(second);
    assert_eq!(store.prune()?, 3);
    assert!(store.lease(old.id).is_err());
    assert_eq!(fs::read(blob(root, &shared.hash))?, b"abc");
    store.pin(pinned.id, false)?;
    assert_eq!(store.prune()?, 3);
    let state = store.state()?;
    assert_eq!(
        (state.releases.len(), state.stored, state.budget),
        (2, 9, 1)
    );
    assert!(state.releases.iter().all(|r| r.live));
    Ok(())
}

#[test]
fn pruning_is_oldest_first_and_recovers_interrupted_installs() -> Result<()> {
    let temp = tempdir()?;
    let root = temp.path();
    let mut store = Store::open(root)?;
    store.budget(6)?;
    for label in ["one", "two", "tri"] {
        let f = put(root, "index.html", label.as_bytes());
        store.save("a", label, &[f])?;
    }
    let state = store.state()?;
    assert_eq!(state.releases.len(), 2);
    assert_eq!(state.releases[1].label, "two");
    let loose = put(root, "index.html", b"loose");
    let hash = &store.entries(state.releases[0].id)?[0].hash;
    let part = blob(root, hash).with_file_name(format!(".{hash}.part"));
    let keep = part.with_file_name("note.txt");
    fs::write(&part, b"partial")?;
    fs::write(&keep, b"keep")?;
    assert_eq!(store.prune()?, 12);
    assert!(!part.exists() && !blob(root, &loose.hash).exists());
    assert!(keep.exists() && blob(root, hash).exists());
    assert_eq!(store.prune()?, 0);
    Ok(())
}

#[test]
fn malformed_input_and_tampered_manifest_are_rejected() -> Result<()> {
    let temp = tempdir()?;
    let root = temp.path();
    let mut store = Store::open(root)?;
    let mut entry = put(root, "index.html", b"wow");
    let version = store.save("a", "first", std::slice::from_ref(&entry))?;
    entry.path = "../x".to_string();
    assert!(
        store
            .save("a", "path", std::slice::from_ref(&entry))
            .is_err()
    );
    entry.path = "valid.js".to_string();
    entry.hash = "x".to_string();
    assert!(store.save("a", "hash", &[entry]).is_err());
    assert!(store.budget(u64::MAX).is_err());
    let conn = rusqlite::Connection::open(root.join("index.sqlite3"))?;
    conn.execute("UPDATE files SET path='renamed.html'", [])?;
    assert!(store.restore(version.id).is_err());
    assert!(store.entries(version.id).is_err());
    assert!(
        store
            .save("a", "first", &[put(root, "index.html", b"wow")])
            .is_err()
    );
    Ok(())
}

#[test]
fn failure_during_eviction_rolls_back_the_release_and_keeps_old_bytes() -> Result<()> {
    let temp = tempdir()?;
    let root = temp.path();
    let mut store = Store::open(root)?;
    store.budget(4)?;
    let old = put(root, "index.html", b"live");
    let first = store.save("a", "old", std::slice::from_ref(&old))?;
    let conn = rusqlite::Connection::open(root.join("index.sqlite3"))?;
    conn.execute_batch(
        "CREATE TRIGGER deny_delete BEFORE DELETE ON releases
        BEGIN SELECT raise(ABORT,'simulated eviction failure'); END;",
    )?;
    assert!(
        store
            .save("a", "new", &[put(root, "index.html", b"new")])
            .is_err()
    );
    let state = store.state()?;
    assert_eq!(state.releases.len(), 1);
    assert_eq!(state.releases[0].id, first.id);
    assert!(state.releases[0].live);
    assert_eq!(fs::read(blob(root, &old.hash))?, b"live");
    assert_eq!(store.prune()?, 3);
    Ok(())
}
