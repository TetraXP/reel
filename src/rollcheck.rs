use anyhow::{Context, Result, ensure};
use reel::{
    archive::{locked, verify},
    blob,
    preview::Preview,
};
use serde_json::{Value, json};
use std::{
    fs::{self, File},
    io::Write,
    path::Path,
    process::Command,
};

// Verify a private loopback preview against the marker stored in the saved build.
pub fn run(root: &Path, id: i64) -> Result<()> {
    let (preview, expected) = locked(root, |store| {
        let entries = store.entries(id)?;
        verify(root, &entries)?;
        let marker = entries
            .iter()
            .find(|e| e.path == "release.json")
            .context("Rollcheck needs release.buildId in release.json. Try plain verify.")?;
        ensure!(marker.size <= 1024 * 1024, "Release metadata exceeds 1 MiB");
        let doc: Value = serde_json::from_reader(File::open(blob(root, &marker.hash))?)?;
        let expected = doc["release"]["buildId"]
            .as_str()
            .filter(|s| !s.is_empty() && s.len() <= 256 && !s.chars().any(char::is_control))
            .context("Invalid release.buildId")?;
        Ok((
            Preview::start(root, entries, store.lease(id)?)?,
            expected.to_owned(),
        ))
    })?;
    let config = json!({
        "sites": [{
            "name": "reel",
            "origin": preview.url().trim_end_matches('/'),
            "paths": ["/release.json"],
            "content_type": "application/json",
            "build_field": "release.buildId"
        }]
    });
    let path = root.join(format!("probe-{}-{id}.json", std::process::id()));
    let mut file = File::create_new(&path)?;
    let result = (|| -> Result<()> {
        file.write_all(config.to_string().as_bytes())?;
        drop(file);
        let bin = std::env::var_os("ROLLCHECK_BIN").unwrap_or_else(|| "rollcheck".into());
        let status = Command::new(bin)
            .env_clear()
            .env("PATH", std::env::var_os("PATH").unwrap_or_default())
            .arg("-config")
            .arg(&path)
            .args([
                "-expect",
                &format!("reel={expected}"),
                "-timeout",
                "10s",
                "-json",
            ])
            .status()
            .context("Install Rollcheck on PATH or set ROLLCHECK_BIN")?;
        ensure!(status.success(), "Local Rollcheck verification failed");
        Ok(())
    })();
    fs::remove_file(path)?;
    result
}
