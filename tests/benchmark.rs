//! Run explicitly with cargo test --release --locked --test benchmark -- --ignored --nocapture.
use serde_json::Value;
use std::fs;
use std::process::Command;
use std::time::{Duration, Instant};
use tempfile::tempdir;

#[test]
#[ignore = "writes a temporary 32 MiB site and measures the release CLI"]
fn capture_and_restore() {
    let root = tempdir().unwrap();
    let site = root.path().join("dist");
    fs::create_dir(&site).unwrap();
    let index = site.join("index.html");
    fs::write(&index, "001").unwrap();
    for n in 0..512_u32 {
        let mut payload = vec![0; 65536];
        payload[..4].copy_from_slice(&n.to_le_bytes());
        fs::write(site.join(format!("{n}.bin")), payload).unwrap();
    }
    let run = |args: &[&str]| {
        let start = Instant::now();
        let out = Command::new(env!("CARGO_BIN_EXE_reel"))
            .current_dir(root.path())
            .env("REEL_HOME", root.path().join("archive"))
            .args(args)
            .output()
            .unwrap();
        let elapsed = start.elapsed();
        assert!(
            out.status.success(),
            "{}",
            String::from_utf8_lossy(&out.stderr)
        );
        (elapsed, out.stdout)
    };
    let capture = || run(&["save", "dist", "--site", "benchmark"]).0;
    let first = capture();
    let mut saves = Vec::<Duration>::new();
    let mut restores = Vec::<Duration>::new();
    for n in 2..=21 {
        fs::write(&index, format!("{n:03}")).unwrap();
        saves.push(capture());
    }
    for n in (1..=20).rev() {
        restores.push(run(&["restore", &n.to_string()]).0);
    }
    saves.sort();
    restores.sort();
    let state: Value = serde_json::from_slice(&run(&["list", "--json"]).1).unwrap();
    assert_eq!(state["stored"], 512 * 65536 + 21 * 3);
    assert_eq!(state["logical"], (512 * 65536 + 3) * 21);
    println!(
        "First save {first:.2?}, median incremental save {:.2?}, median restore {:.2?}",
        (saves[9] + saves[10]) / 2,
        (restores[9] + restores[10]) / 2
    );
    println!(
        "{} logical bytes, {} stored bytes",
        state["logical"], state["stored"]
    );
}
