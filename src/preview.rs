use crate::{Entry, blob};
use anyhow::{Result, ensure};
use percent_encoding::percent_decode_str;
use std::fs::File;
use std::io::{Read, Seek, SeekFrom};
use std::path::Path;
use std::sync::{Arc, mpsc};
use std::thread;
use std::time::Duration;
use tiny_http::{Header, Method, Request, Response, ResponseBox, Server, StatusCode};

const POLICY: &str = concat!(
    "default-src 'self'; script-src 'self' 'unsafe-inline'; style-src 'self' 'unsafe-inline'; ",
    "img-src 'self' data: blob:; media-src 'self' data: blob:; font-src 'self' data:; ",
    "frame-src 'self' blob:; connect-src 'self'; worker-src blob:; object-src 'none'; ",
    "base-uri 'self'; form-action 'self'; frame-ancestors http://127.0.0.1:*",
);

pub struct Preview {
    server: Arc<Server>,
    stopped: mpsc::Receiver<()>,
}

impl Preview {
    pub fn start(root: &Path, entries: Vec<Entry>, lease: File) -> Result<Self> {
        Self::listen(root, entries, lease, None)
    }

    pub fn for_timeline(root: &Path, entries: Vec<Entry>, lease: File, port: u16) -> Result<Self> {
        Self::listen(
            root,
            entries,
            lease,
            Some(format!("http://127.0.0.1:{port}")),
        )
    }

    fn listen(
        root: &Path,
        mut entries: Vec<Entry>,
        lease: File,
        timeline: Option<String>,
    ) -> Result<Self> {
        // The manifest is the only route table. Never join a URL to a filesystem path.
        for entry in &entries {
            ensure!(
                entry.hash.len() == 64 && entry.hash.bytes().all(|b| b.is_ascii_hexdigit()),
                "Invalid object hash"
            );
        }
        entries.sort_unstable_by(|a, b| a.path.cmp(&b.path));
        let server = Arc::new(Server::http("127.0.0.1:0").map_err(anyhow::Error::from_boxed)?);
        let host = server.server_addr().to_string();
        let listener = server.clone();
        let root = root.to_owned();
        let (done, stopped) = mpsc::channel();
        thread::Builder::new()
            .name("reel-preview".into())
            .spawn(move || {
                for request in listener.incoming_requests() {
                    let mut response = route(&request, &host, &root, &entries);
                    // Allow only the owning timeline to test the index without reading site data.
                    if request.method() == &Method::Head
                        && request.url() == "/?reel-ready"
                        && response.status_code().0 == 200
                        && let Some(origin) = timeline.as_deref()
                        && field(&request, "Origin") == Some(origin)
                    {
                        response.add_header(header("Access-Control-Allow-Origin", origin));
                    }
                    response.add_header(header("Content-Security-Policy", POLICY));
                    response.add_header(header("X-Content-Type-Options", "nosniff"));
                    response.add_header(header("X-DNS-Prefetch-Control", "off"));
                    response.add_header(header("Cross-Origin-Opener-Policy", "same-origin"));
                    response.add_header(header("Cross-Origin-Resource-Policy", "same-origin"));
                    response.add_header(header("Referrer-Policy", "no-referrer"));
                    // A port may be reused for a different release after the process exits.
                    let cache = match response.status_code().0 {
                        200 | 206 | 304 => "private, no-cache",
                        _ => "no-store",
                    };
                    response.add_header(header("Cache-Control", cache));
                    let _ = request.respond(response);
                }
                drop(lease);
                let _ = done.send(());
            })?;
        Ok(Self { server, stopped })
    }

    pub fn url(&self) -> String {
        format!("http://{}/", self.server.server_addr())
    }
}

impl Drop for Preview {
    fn drop(&mut self) {
        self.server.unblock();
        // A paused media download must not hold up the timeline or the store lock.
        // The worker keeps the lease until its last write finishes.
        let _ = self.stopped.recv_timeout(Duration::from_millis(100));
    }
}

fn header(key: &str, value: &str) -> Header {
    Header::from_bytes(key, value).expect("internal header must be ASCII")
}

fn field<'a>(req: &'a Request, key: &'static str) -> Option<&'a str> {
    req.headers()
        .iter()
        .find(|h| h.field.equiv(key))
        .map(|h| h.value.as_str())
}

fn route(req: &Request, host: &str, root: &Path, entries: &[Entry]) -> ResponseBox {
    let mut hosts = req.headers().iter().filter(|h| h.field.equiv("Host"));
    if hosts.next().map(|h| h.value.as_str()) != Some(host) || hosts.next().is_some() {
        return Response::empty(400).boxed();
    }
    if !matches!(req.method(), Method::Get | Method::Head) {
        return Response::empty(405)
            .with_header(header("Allow", "GET, HEAD"))
            .boxed();
    }
    if field(req, "Service-Worker").is_some()
        || field(req, "Sec-Fetch-Dest") == Some("serviceworker")
    {
        return Response::empty(403).boxed();
    }
    let uri = req.url();
    let raw = uri.split('?').next().unwrap_or_default();
    let Ok(path) = percent_decode_str(raw).decode_utf8() else {
        return Response::empty(400).boxed();
    };
    if !raw.starts_with('/')
        || path.contains("//")
        || path.contains('\\')
        || path.chars().any(char::is_control)
        || path.split('/').any(|p| matches!(p, "." | ".."))
    {
        return Response::empty(400).boxed();
    }
    let path = &path[1..];
    let lookup = |key: &str| {
        entries
            .binary_search_by(|entry| entry.path.as_str().cmp(key))
            .ok()
            .map(|i| &entries[i])
    };
    let entry = if raw.ends_with('/') {
        lookup(&format!("{path}index.html"))
    } else {
        lookup(path).or_else(|| lookup(&format!("{path}.html")))
    };
    if let Some(entry) = entry {
        return asset(req, root, entry, 200);
    }
    if !raw.ends_with('/') && lookup(&format!("{path}/index.html")).is_some() {
        let location = format!("{raw}/{}", &uri[raw.len()..]);
        if let Ok(h) = Header::from_bytes("Location", location) {
            return Response::empty(308).with_header(h).boxed();
        }
        return Response::empty(400).boxed();
    }
    match lookup("404.html") {
        Some(entry) => asset(req, root, entry, 404),
        None => Response::empty(404).boxed(),
    }
}

fn asset(req: &Request, root: &Path, entry: &Entry, mut status: u16) -> ResponseBox {
    let Ok(mut file) = File::open(blob(root, &entry.hash)) else {
        return Response::empty(500).boxed();
    };
    let size = entry.size;
    if !file
        .metadata()
        .is_ok_and(|m| m.is_file() && m.len() == size)
    {
        return Response::empty(500).boxed();
    }
    let etag = format!("\"{}\"", entry.hash);
    if status == 200
        && field(req, "If-None-Match").is_some_and(|tags| {
            tags.split(',')
                .map(str::trim)
                .any(|tag| tag == "*" || tag.strip_prefix("W/").unwrap_or(tag) == etag)
        })
    {
        // tiny_http suppresses the body on 304 and preserves the representation length.
        status = 304;
    }
    let mime = mime_guess::from_path(&entry.path).first_or_octet_stream();
    let mut headers = vec![
        header("Content-Type", mime.as_ref()),
        header("ETag", &etag),
        header("Accept-Ranges", "bytes"),
    ];
    let mut length = size;
    if status == 200
        && req.method() == &Method::Get
        && let Some(range) = field(req, "Range")
        && field(req, "If-Range").is_none_or(|value| value == etag)
    {
        let Some((start, end)) = byte_range(range, size) else {
            return Response::empty(416)
                .with_header(header("Content-Range", &format!("bytes */{size}")))
                .boxed();
        };
        if file.seek(SeekFrom::Start(start)).is_err() {
            return Response::empty(500).boxed();
        }
        headers.push(header(
            "Content-Range",
            &format!("bytes {start}-{end}/{size}"),
        ));
        status = 206;
        length = end - start + 1;
    }
    Response::new(
        StatusCode(status),
        headers,
        file.take(length),
        length.try_into().ok(),
        None,
    )
    .with_chunked_threshold(usize::MAX)
    .boxed()
}

fn byte_range(value: &str, size: u64) -> Option<(u64, u64)> {
    let (first, last) = value.strip_prefix("bytes=")?.split_once('-')?;
    let number = |s: &str| {
        s.bytes()
            .all(|b| b.is_ascii_digit())
            .then(|| s.parse::<u64>().ok())
            .flatten()
    };
    let max = size.checked_sub(1)?;
    let (start, end) = match (first, last) {
        ("", n) => (size.saturating_sub(number(n)?), max),
        (n, "") => (number(n)?, max),
        (a, b) => (number(a)?, max.min(number(b)?)),
    };
    (start <= end).then_some((start, end))
}
