use reel::{Entry, blob, preview::Preview};
use std::fs::{self, File};
use std::io::{Read, Write};
use std::net::TcpStream;
use std::path::Path;
use std::time::Duration;

fn site(root: &Path, home: &str) -> Preview {
    let files = [
        ("index.html", home),
        ("info.html", "About"),
        ("docs/index.html", "Guide"),
        ("404.html", "Lost"),
        ("first clip.mp4", "0123456789"),
        ("script.js", "alert(1)"),
        ("empty.txt", ""),
    ];
    let items = files
        .into_iter()
        .map(|(path, data)| {
            let hash = blake3::hash(data.as_bytes()).to_string();
            let dest = blob(root, &hash);
            fs::create_dir_all(dest.parent().unwrap()).unwrap();
            fs::write(dest, data).unwrap();
            Entry {
                path: path.into(),
                hash,
                size: data.len() as u64,
            }
        })
        .collect();
    let lease = File::create(root.join(home)).unwrap();
    lease.lock_shared().unwrap();
    Preview::start(root, items, lease).unwrap()
}

fn fetch(preview: &Preview, method_path: &str, headers: &str) -> (String, String) {
    let url = preview.url();
    let host = url.strip_prefix("http://").unwrap().trim_end_matches('/');
    let mut socket = TcpStream::connect(host).unwrap();
    socket
        .set_read_timeout(Some(Duration::from_secs(4)))
        .unwrap();
    write!(
        socket,
        "{method_path} HTTP/1.1\r\nHost: {host}\r\nConnection: close\r\n{headers}\r\n"
    )
    .unwrap();
    let mut reply = String::new();
    socket.read_to_string(&mut reply).unwrap();
    let (headers, body) = reply.split_once("\r\n\r\n").unwrap();
    (headers.into(), body.into())
}

#[test]
fn releases_have_separate_origins_and_own_their_leases() {
    let root = tempfile::tempdir().unwrap();
    let first = site(root.path(), "old");
    let second = site(root.path(), "new");
    assert_ne!(first.url(), second.url());
    assert_eq!(fetch(&first, "GET /", "").1, "old");
    assert_eq!(fetch(&second, "GET /", "").1, "new");
    let lock = File::open(root.path().join("old")).unwrap();
    assert!(lock.try_lock().is_err());
    drop(first);
    lock.try_lock().unwrap();
    assert_eq!(fetch(&second, "GET /", "").1, "new");
}

#[test]
fn clean_urls_query_strings_and_missing_documents() {
    let root = tempfile::tempdir().unwrap();
    let srv = site(root.path(), "hello");
    assert_eq!(fetch(&srv, "GET /info?ts=12", "").1, "About");
    let h = fetch(&srv, "GET /docs?q=1", "").0;
    assert!(h.contains(" 308 ") && h.contains("Location: /docs/?q=1"));
    assert_eq!(fetch(&srv, "GET /docs/", "").1, "Guide");
    let (h, b) = fetch(&srv, "GET /lost", "");
    assert!(h.contains(" 404 ") && h.contains("Content-Type: text/html"));
    assert_eq!(b, "Lost");
    let (h, b) = fetch(&srv, "HEAD /script.js", "");
    assert!(b.is_empty() && h.contains("Content-Length: 8") && h.contains("javascript"));
    let etag = h.split("ETag: ").nth(1).unwrap().lines().next().unwrap();
    let (h, b) = fetch(
        &srv,
        "GET /script.js",
        &format!("If-None-Match: W/{etag}\r\n"),
    );
    assert!(h.contains(" 304 ") && h.contains("Content-Length: 8") && b.is_empty());
}

#[test]
fn safe_routes_only() {
    let root = tempfile::tempdir().unwrap();
    let srv = site(root.path(), "isolated");
    let h = fetch(&srv, "GET /", "").0;
    for policy in [
        "connect-src 'self'",
        "worker-src blob:",
        "Cross-Origin-Opener-Policy: same-origin",
        "X-Content-Type-Options: nosniff",
    ] {
        assert!(h.contains(policy));
    }
    assert!(!h.contains("Access-Control-Allow-Origin") && !h.contains("Set-Cookie"));
    for path in [
        "/../index.html",
        "/%2e./index.html",
        "//other.site",
        "/%5Cother",
        "/%ff",
        "/%00",
    ] {
        assert!(fetch(&srv, &format!("GET {path}"), "").0.contains(" 400 "));
    }
    assert!(
        fetch(&srv, "GET /", "Host: other.site\r\n")
            .0
            .contains(" 400 ")
    );
    assert!(
        fetch(&srv, "GET /script.js", "Service-Worker: script\r\n")
            .0
            .contains(" 403 ")
    );
    assert!(fetch(&srv, "POST /", "").0.contains(" 405 "));
}

#[test]
fn media_ranges_and_stale_validators() {
    let root = tempfile::tempdir().unwrap();
    let srv = site(root.path(), "media");
    let clip = "GET /first%20clip.mp4?test";
    let (h, b) = fetch(&srv, clip, "Range: bytes=1-3\r\n");
    assert!(h.contains(" 206 ") && h.contains("Content-Range: bytes 1-3/10"));
    assert!(h.contains("Content-Type: video/mp4") && h.contains("Content-Length: 3"));
    assert_eq!(b, "123");
    for range in ["-2", "8-", "8-999"] {
        assert_eq!(
            fetch(&srv, clip, &format!("Range: bytes={range}\r\n")).1,
            "89"
        );
    }
    for range in ["-0", "10-", "2-1", "0-1,3-4"] {
        let h = fetch(&srv, clip, &format!("Range: bytes={range}\r\n")).0;
        assert!(h.contains(" 416 ") && h.contains("Content-Range: bytes */10"));
    }
    assert!(
        fetch(&srv, "GET /empty.txt", "Range: bytes=0-\r\n")
            .0
            .contains(" 416 ")
    );
    assert_eq!(
        fetch(&srv, clip, "Range: bytes=8-\r\nIf-Range: \"old\"\r\n").1,
        "0123456789"
    );
}

#[test]
fn broken_objects_fail_closed() {
    let root = tempfile::tempdir().unwrap();
    let srv = site(root.path(), "missing");
    let dest = blob(root.path(), &blake3::hash(b"missing").to_string());
    fs::write(&dest, "truncated file").unwrap();
    assert!(fetch(&srv, "GET /", "").0.contains(" 500 "));
    fs::remove_file(dest).unwrap();
    assert!(fetch(&srv, "GET /", "").0.contains(" 500 "));
    let bad = Entry {
        path: "index.html".into(),
        hash: "../".into(),
        size: 0,
    };
    assert!(Preview::start(root.path(), vec![bad], tempfile::tempfile().unwrap()).is_err());
}

#[test]
fn stalled_download_does_not_block_eviction() {
    let root = tempfile::tempdir().unwrap();
    let entry = Entry {
        path: "clip.mp4".into(),
        hash: "a".repeat(64),
        size: 64 << 20,
    };
    let path = blob(root.path(), &entry.hash);
    fs::create_dir_all(path.parent().unwrap()).unwrap();
    File::create(path).unwrap().set_len(entry.size).unwrap();
    let lease = File::create(root.path().join("lease")).unwrap();
    lease.lock_shared().unwrap();
    let preview = Preview::start(root.path(), vec![entry], lease).unwrap();
    let url = preview.url();
    let host = url.strip_prefix("http://").unwrap().trim_end_matches('/');
    let mut socket = TcpStream::connect(host).unwrap();
    socket
        .set_read_timeout(Some(Duration::from_secs(3)))
        .unwrap();
    write!(
        socket,
        "GET /clip.mp4 HTTP/1.1\r\nHost: {host}\r\nConnection: close\r\n\r\n"
    )
    .unwrap();
    socket.read_exact(&mut [0; 512]).unwrap();
    let (tx, rx) = std::sync::mpsc::channel();
    let worker = std::thread::spawn(move || {
        drop(preview);
        let _ = tx.send(());
    });
    let result = rx.recv_timeout(Duration::from_secs(2));
    drop(socket);
    worker.join().unwrap();
    result.expect("a client stopped reading and stalled the timeline");
}
