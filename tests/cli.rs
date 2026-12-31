use serde_json::Value;
use std::{
    fs,
    io::{BufRead, BufReader, Read, Write},
    net::TcpStream,
    path::Path,
    process::{Child, Command, Stdio},
};
use tempfile::tempdir;

fn command(root: &Path) -> Command {
    let mut c = Command::new(env!("CARGO_BIN_EXE_reel"));
    c.env("REEL_HOME", root.join("data")).current_dir(root);
    c
}
fn run(root: &Path, args: &[&str]) -> String {
    let out = command(root).args(args).output().unwrap();
    assert!(
        out.status.success(),
        "{args:?} {}",
        String::from_utf8_lossy(&out.stderr)
    );
    String::from_utf8(out.stdout).unwrap()
}
fn fails(root: &Path, args: &[&str]) {
    let out = command(root).args(args).output().unwrap();
    assert!(!out.status.success(), "{args:?}");
}
fn state(root: &Path) -> Value {
    serde_json::from_str(&run(root, &["list", "--json"])).unwrap()
}
fn site(root: &Path) {
    fs::create_dir_all(root.join("studio/dist")).unwrap();
    fs::write(root.join("studio/dist/index.html"), "one").unwrap();
}

#[test]
fn fifty_versions_reuse_payload_and_restore_without_touching_sources() {
    let tmp = tempdir().unwrap();
    let root = tmp.path();
    site(root);
    let dir = root.join("studio/dist");
    let payload = vec![128; 1024 * 128];
    fs::write(dir.join("shared.bin"), &payload).unwrap();
    for i in 0..50 {
        fs::write(dir.join("index.html"), format!("{i:02}")).unwrap();
        run(root, &["save", "studio/dist"]);
    }
    run(root, &["save", "studio/dist"]);
    let snapshot = state(root);
    assert_eq!(snapshot["releases"].as_array().unwrap().len(), 50);
    assert_eq!(snapshot["stored"], payload.len() + 100);
    assert_eq!(snapshot["logical"], 50 * (payload.len() + 2));
    assert_eq!(snapshot["releases"][0]["site"], "studio");
    run(root, &["restore", "1"]);
    run(root, &["verify", "1"]);
    run(root, &["export", "1", "restored"]);
    assert_eq!(fs::read(root.join("restored/shared.bin")).unwrap(), payload);
    assert_eq!(
        fs::read_to_string(root.join("restored/index.html")).unwrap(),
        "00"
    );
    assert_eq!(fs::read_to_string(dir.join("index.html")).unwrap(), "49");
    fails(root, &["export", "2", "restored"]);
    assert_eq!(
        fs::read_to_string(root.join("restored/index.html")).unwrap(),
        "00"
    );
}

#[test]
fn unsafe_inputs_never_replace_live() {
    let tmp = tempdir().unwrap();
    let root = tmp.path();
    site(root);
    run(root, &["save", "studio/dist"]);
    let before = state(root);
    fails(root, &["save", "studio/dist", "--site", "../bad"]);
    fails(root, &["restore", "99"]);
    fails(root, &["budget", "0MiB"]);
    let dir = root.join("studio/dist");
    for name in [
        ".env",
        ".git",
        "local.key",
        "package.json",
        "credentials.json",
    ] {
        fs::write(dir.join(name), "private").unwrap();
        fails(root, &["save", "studio/dist"]);
        fs::remove_file(dir.join(name)).unwrap();
    }
    #[cfg(unix)]
    {
        std::os::unix::fs::symlink("index.html", dir.join("alias")).unwrap();
        fails(root, &["save", "studio/dist"]);
    }
    assert_eq!(before, state(root));
}

#[test]
fn overlapping_saves_share_one_consistent_history() {
    let tmp = tempdir().unwrap();
    let root = tmp.path();
    site(root);
    let children: Vec<_> = (0..6)
        .map(|i| {
            command(root)
                .args(["save", "studio/dist", "--label", &i.to_string()])
                .stdout(Stdio::null())
                .spawn()
                .unwrap()
        })
        .collect();
    for mut child in children {
        assert!(child.wait().unwrap().success())
    }
    let snapshot = state(root);
    let versions = snapshot["releases"].as_array().unwrap();
    assert_eq!(versions.len(), 6);
    assert_eq!(versions.iter().filter(|v| v["live"] == true).count(), 1);
    assert_eq!(snapshot["stored"], 3);
}

struct Server(Child);
impl Drop for Server {
    fn drop(&mut self) {
        let _ = self.0.kill();
        let _ = self.0.wait();
    }
}
fn request(host: &str, method: &str, path: &str, headers: &str, body: &str) -> String {
    let mut stream = TcpStream::connect(host).unwrap();
    stream
        .set_read_timeout(Some(std::time::Duration::from_secs(3)))
        .unwrap();
    write!(stream,"{method} {path} HTTP/1.1\r\nHost: {host}\r\nConnection: close\r\n{headers}Content-Type: application/json\r\nContent-Length: {}\r\n\r\n{body}",body.len()).unwrap();
    let mut text = String::new();
    stream.read_to_string(&mut text).unwrap();
    text
}
fn location(response: &str) -> String {
    response
        .lines()
        .find_map(|s| s.strip_prefix("Location: http://"))
        .unwrap()
        .trim_end_matches('/')
        .into()
}

#[test]
fn admin_requires_token_and_live_tabs_stay_on_their_release() {
    let tmp = tempdir().unwrap();
    let root = tmp.path();
    site(root);
    run(root, &["save", "studio/dist"]);
    let mut server = Server(
        command(root)
            .args(["serve", "--port", "0"])
            .stdout(Stdio::piped())
            .spawn()
            .unwrap(),
    );
    let line = BufReader::new(server.0.stdout.take().unwrap())
        .lines()
        .next()
        .unwrap()
        .unwrap();
    let (host, token) = line
        .split_whitespace()
        .nth(1)
        .unwrap()
        .strip_prefix("http://")
        .unwrap()
        .split_once("/#")
        .unwrap();
    let auth = format!("Authorization: Bearer {token}\r\n");
    assert!(request(host, "GET", "/api/state", "", "").contains("401 Unauthorized"));
    assert!(
        request(
            host,
            "POST",
            "/api/pin",
            &format!("{auth}Origin: https://example.org\r\n"),
            r#"{"id":1,"value":true}"#
        )
        .contains("403 Forbidden")
    );
    let link = || location(&request(host, "GET", "/live/studio/", "", ""));
    let old = link();
    let origin = format!("Origin: http://{host}\r\n");
    let probe = request(&old, "HEAD", "/?reel-ready", &origin, "");
    assert!(probe.contains(&format!("Access-Control-Allow-Origin: http://{host}\r\n")));
    assert!(probe.ends_with("\r\n\r\n"));
    for (method, path, source) in [
        ("GET", "/?reel-ready", origin.as_str()),
        ("HEAD", "/", origin.as_str()),
        ("HEAD", "/?reel-ready", "Origin: http://127.0.0.1:1\r\n"),
        ("HEAD", "/?reel-ready", "Origin: https://example.org\r\n"),
    ] {
        assert!(!request(&old, method, path, source, "").contains("Access-Control-Allow-Origin"));
    }
    fs::write(root.join("studio/dist/index.html"), "two").unwrap();
    run(root, &["save", "studio/dist"]);
    let new = link();
    assert_ne!(old, new);
    let read = |host: &str| request(host, "GET", "/", "", "");
    assert!(read(&old).ends_with("one"));
    assert!(read(&new).ends_with("two"));
    assert!(
        request(host, "POST", "/api/diff", &auth, r#"{"id":1}"#)
            .contains(r#""changed":["index.html"]"#)
    );
    assert!(
        request(
            host,
            "POST",
            "/api/restore",
            &auth,
            r#"{"id":1,"expected":1}"#
        )
        .contains("400 Bad Request")
    );
    assert_eq!(link(), new);
    assert!(
        request(
            host,
            "POST",
            "/api/restore",
            &auth,
            r#"{"id":1,"expected":2}"#
        )
        .contains("200 OK")
    );
    assert_eq!(link(), old);
    assert!(read(&new).ends_with("two"));
}

#[test]
fn inputs_and_exports_never_overlap_the_store() {
    let tmp = tempdir().unwrap();
    let root = tmp.path();
    site(root);
    let dist = root.join("studio/dist");
    for data in [dist.clone(), dist.join("new/reel")] {
        let output = command(root)
            .env("REEL_HOME", data)
            .args(["save", "studio/dist"])
            .output()
            .unwrap();
        assert!(!output.status.success());
        assert_eq!(fs::read_dir(&dist).unwrap().count(), 1);
    }
    run(root, &["save", "studio/dist"]);
    fails(root, &["export", "1", "data/objects/test"]);
    assert!(!root.join("data/objects/test").exists());
}

#[cfg(unix)]
#[test]
fn production_requires_a_same_origin_one_use_confirmation_bound_to_the_release() {
    use std::os::unix::fs::PermissionsExt;
    let tmp = tempdir().unwrap();
    let root = tmp.path();
    site(root);
    for label in ["old", "new"] {
        run(
            root,
            &[
                "save",
                "studio/dist",
                "--site",
                "studio.example",
                "--label",
                label,
            ],
        );
    }
    let rows = state(root);
    let entries: Vec<_> = rows["releases"]
        .as_array()
        .unwrap()
        .iter()
        .map(|r| {
            serde_json::json!({
                "id":r["id"], "hash":r["hash"], "missing":[], "critical":{"/app.css":"digest"}
            })
        })
        .collect();
    for dir in [".config/reel", ".local/lib/reel", "data/cloudflare"] {
        fs::create_dir_all(root.join(dir)).unwrap();
    }
    fs::write(root.join(".config/reel/production.json"),serde_json::json!({
        "root": root.join("data"),"account":"private-account","sites":{"studio.example":{"worker":"private-worker"}}
    }).to_string()).unwrap();
    fs::write(root.join("data/cloudflare/studio.example.json"),serde_json::json!({
        "worker":"private-worker","host":"studio.example","live":2,"deployment":"trusted-id","entries":entries
    }).to_string()).unwrap();
    fs::write(root.join(".local/lib/reel/cloudflare.mjs"), "").unwrap();
    let helper = root.join("node");
    fs::write(
        &helper,
        "#!/bin/sh\nprintf '%s' \"$2 $3 $4 $5 $6\" >> calls\n",
    )
    .unwrap();
    fs::set_permissions(helper, fs::Permissions::from_mode(0o700)).unwrap();
    let mut server = Server(
        command(root)
            .env("HOME", root)
            .env("PATH", root)
            .args(["serve", "--port", "0"])
            .stdout(Stdio::piped())
            .spawn()
            .unwrap(),
    );
    let line = BufReader::new(server.0.stdout.take().unwrap())
        .lines()
        .next()
        .unwrap()
        .unwrap();
    let (host, token) = line
        .split_whitespace()
        .nth(1)
        .unwrap()
        .strip_prefix("http://")
        .unwrap()
        .split_once("/#")
        .unwrap();
    let auth = format!("Authorization: Bearer {token}\r\n");
    let headers = format!("{auth}Origin: http://{host}\r\n");
    let post = |path: &str, body: &str| request(host, "POST", path, &headers, body);
    let state = request(host, "GET", "/api/state", &auth, "");
    assert!(!state.contains("private-") && !state.contains("trusted-id"));
    let intent = r#"{"id":1,"expected":2}"#;
    assert!(request(host, "POST", "/api/prepare", &auth, intent).contains("400 Bad Request"));
    assert!(post("/api/restore", intent).contains("400 Bad Request"));
    assert!(post("/api/prepare", r#"{"id":1,"expected":1}"#).contains("400 Bad Request"));
    let prepare = || {
        post("/api/prepare", intent)
            .split_once("\r\n\r\n")
            .unwrap()
            .1
            .to_owned()
    };
    let expired = prepare();
    let valid = prepare();
    assert!(post("/api/rollback", &expired).contains("400 Bad Request"));
    assert!(post("/api/rollback", &valid).contains("400 Bad Request"));
    let calls = root.join("data/calls");
    assert!(!calls.exists());
    let nonce = prepare();
    assert!(post("/api/rollback", &nonce).contains("200 OK"));
    assert!(post("/api/rollback", &nonce).contains("400 Bad Request"));
    assert_eq!(
        fs::read_to_string(calls).unwrap(),
        "rollback studio.example 1 2 trusted-id"
    );
}
