use super::production;
use anyhow::{Context, Result, bail, ensure};
use reel::preview::Preview;
use reel::{
    archive::{demo, locked},
    store::Store,
    valid_site,
};
use serde::Deserialize;
use serde_json::{Value, json};
use std::{
    collections::{BTreeMap, VecDeque},
    io::{Read, Write},
    path::Path,
    process::{Command, Stdio},
};
use tiny_http::{Header, Method, Request, Response, ResponseBox, Server};

fn header(key: &str, value: &str) -> Header {
    Header::from_bytes(key, value).expect("internal ASCII header")
}

fn field<'a>(req: &'a Request, key: &'static str) -> Option<&'a str> {
    req.headers()
        .iter()
        .find(|h| h.field.equiv(key))
        .map(|h| h.value.as_str())
}

fn json_response(status: u16, value: Value) -> ResponseBox {
    Response::from_data(value.to_string())
        .with_status_code(status)
        .with_header(header("Content-Type", "application/json; charset=utf-8"))
        .boxed()
}

fn asset(content: &'static str, mime: &str) -> ResponseBox {
    Response::from_string(content)
        .with_header(header("Content-Type", mime))
        .boxed()
}

pub fn diff(store: &mut Store, id: i64) -> Result<Value> {
    let state = store.state()?;
    let site = &state
        .releases
        .iter()
        .find(|r| r.id == id)
        .context("Unknown release")?
        .site;
    let live = state
        .releases
        .iter()
        .find(|r| r.live && r.site == *site)
        .context("Missing live release")?;
    let mut original: BTreeMap<_, _> = store
        .entries(live.id)?
        .into_iter()
        .map(|e| (e.path, e.hash))
        .collect();
    let known: std::collections::HashSet<_> = original.values().cloned().collect();
    let mut fresh = std::collections::HashSet::new();
    let mut new_bytes = 0;
    let mut added = vec![];
    let mut changed = vec![];
    for entry in store.entries(id)? {
        if !known.contains(&entry.hash) && fresh.insert(entry.hash.clone()) {
            new_bytes += entry.size;
        }
        match original.remove(&entry.path) {
            None => added.push(entry.path),
            Some(hash) if hash != entry.hash => changed.push(entry.path),
            _ => {}
        }
    }
    Ok(
        json!({"added":added, "changed":changed,"removed":original.into_keys().collect::<Vec<_>>(),"newBytes":new_bytes,"live":live.id,"selected":id}),
    )
}

struct View {
    id: i64,
    server: Preview,
    detached: bool,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Action {
    id: Option<i64>,
    value: Option<bool>,
    bytes: Option<u64>,
    expected: Option<i64>,
    cleanup: Option<bool>,
    nonce: Option<String>,
}

struct App<'a> {
    root: &'a Path,
    views: VecDeque<View>,
    host: String,
    port: u16,
    bearer: String,
    approval: Option<production::Approval>,
}

impl App<'_> {
    fn preview(&mut self, store: &mut Store, id: i64, detached: bool) -> Result<String> {
        // Separate origins keep absolute URLs and lazy requests on the original version.
        let view = if let Some(pos) = self.views.iter().position(|v| v.id == id) {
            let mut existing = self.views.remove(pos).unwrap();
            existing.detached |= detached;
            existing
        } else {
            if self.views.iter().filter(|v| !v.detached).count() >= 3 {
                let i = self.views.iter().position(|v| !v.detached).unwrap();
                self.views.remove(i);
            }
            ensure!(
                self.views.len() < 24,
                "Close and restart Reel to release old preview ports"
            );
            let server =
                Preview::for_timeline(self.root, store.entries(id)?, store.lease(id)?, self.port)?;
            View {
                id,
                server,
                detached,
            }
        };
        let url = view.server.url();
        self.views.push_back(view);
        Ok(url)
    }

    fn api(&mut self, req: &mut Request) -> Result<Value> {
        if req.method() == &Method::Get && req.url() == "/api/state" {
            return locked(self.root, |store| {
                production::state(self.root, store.state()?)
            });
        }
        ensure!(
            req.method() == &Method::Post
                && field(req, "Content-Type")
                    .is_some_and(|v| v.split(';').next() == Some("application/json")),
            "Expected a JSON POST"
        );
        ensure!(
            req.body_length().is_some_and(|n| n <= 2048),
            "Expected a small JSON request"
        );
        let mut bytes = Vec::new();
        req.as_reader().take(2049).read_to_end(&mut bytes)?;
        let action: Action = serde_json::from_slice(&bytes)?;
        let id = || action.id.context("Missing release id");
        if matches!(req.url(), "/api/prepare" | "/api/rollback") {
            ensure!(
                field(req, "Origin") == Some(format!("http://{}", self.host).as_str()),
                "Confirm from Reel on this machine"
            );
            if req.url() == "/api/prepare" {
                let approval = production::prepare(
                    self.root,
                    id()?,
                    action.expected.context("Missing current version")?,
                )?;
                let reply = json!({"nonce":approval.nonce});
                self.approval = Some(approval);
                return Ok(reply);
            }
            self.approval
                .take()
                .context("Request a fresh confirmation")?
                .execute(self.root, action.nonce.as_deref().unwrap_or_default())?;
            return locked(self.root, |store| {
                production::state(self.root, store.state()?)
            });
        }
        if req.url() == "/api/demo" {
            demo(self.root)?;
        }
        locked(self.root, |store| {
            match req.url() {
                "/api/preview" => return Ok(json!({"url":self.preview(store,id()?,false)?})),
                "/api/diff" => return diff(store, id()?),
                "/api/pin" => store.pin(id()?, action.value.context("Missing pin setting")?)?,
                "/api/restore" => {
                    let expected = action.expected.context("Missing current release")?;
                    let state = store.state()?;
                    let target = id()?;
                    let selected = state
                        .releases
                        .iter()
                        .find(|r| r.id == target)
                        .context("Unknown release")?;
                    ensure!(
                        state
                            .releases
                            .iter()
                            .any(|r| r.site == selected.site && r.live && r.id == expected),
                        "The live release changed. Close this dialog and try again."
                    );
                    ensure!(
                        !production::connected(self.root, &selected.site),
                        "Use the production confirmation for connected sites"
                    );
                    store.restore(selected.id)?;
                }
                "/api/budget" => {
                    let bytes = action.bytes.context("Missing storage budget")?;
                    super::check_budget(bytes)?;
                    ensure!(
                        action.cleanup == Some(true) || bytes >= store.state()?.stored,
                        "Storage changed. Reopen Storage to confirm cleanup."
                    );
                    // Retain the current iframe and any explicitly opened versions.
                    let last = action.id;
                    self.views.retain(|v| v.detached || Some(v.id) == last);
                    store.budget(bytes)?;
                }
                "/api/demo" => {}
                _ => bail!("Unknown operation"),
            }
            production::state(self.root, store.state()?)
        })
    }

    fn route(&mut self, req: &mut Request) -> Result<ResponseBox> {
        let mut hosts = req.headers().iter().filter(|h| h.field.equiv("Host"));
        if hosts.next().map(|h| h.value.as_str()) != Some(&self.host)
            || hosts.next().is_some()
            || field(req, "Origin").is_some_and(|s| s != format!("http://{}", self.host))
        {
            return Ok(json_response(
                403,
                json!({"error":"Open the local Reel address"}),
            ));
        }
        if req.url().starts_with("/api/") {
            if field(req, "Authorization") != Some(&self.bearer) {
                return Ok(json_response(
                    401,
                    json!({"error":"Open the link printed by Reel to reconnect."}),
                ));
            }
            return Ok(json_response(200, self.api(req)?));
        }
        if req.method() == &Method::Get {
            match req.url() {
                "/" => {
                    return Ok(asset(
                        include_str!("../web/index.html"),
                        "text/html; charset=utf-8",
                    ));
                }
                "/app.js" => {
                    return Ok(asset(
                        include_str!("../web/app.js"),
                        "text/javascript; charset=utf-8",
                    ));
                }
                "/gallery.js" => {
                    return Ok(asset(
                        include_str!("../demo/gallery.js"),
                        "text/javascript; charset=utf-8",
                    ));
                }
                "/style.css" => {
                    return Ok(asset(
                        include_str!("../web/style.css"),
                        "text/css; charset=utf-8",
                    ));
                }
                _ => {}
            }
            let path = req.url().trim_end_matches('/');
            if path.starts_with("/live/") || path.starts_with("/open/") {
                let url = locked(self.root, |store| {
                    let id = if let Some(site) =
                        path.strip_prefix("/live/").filter(|site| valid_site(site))
                    {
                        store
                            .state()?
                            .releases
                            .into_iter()
                            .find(|r| r.site == site && r.live)
                            .context("Unknown site")?
                            .id
                    } else {
                        path.strip_prefix("/open/")
                            .context("Invalid path")?
                            .parse()?
                    };
                    self.preview(store, id, true)
                })?;
                return Ok(Response::empty(302)
                    .with_header(header("Location", &url))
                    .boxed());
            }
        }
        Ok(json_response(404, json!({"error":"Not found"})))
    }
}

fn open_browser(url: &str) {
    let tools: &[(&str, &[&str])] = if std::env::var_os("WSL_DISTRO_NAME").is_some() {
        &[
            (
                "/mnt/c/Windows/System32/rundll32.exe",
                &["url.dll,FileProtocolHandler"],
            ),
            ("xdg-open", &[]),
        ]
    } else if cfg!(target_os = "macos") {
        &[("open", &[])]
    } else if cfg!(windows) {
        &[("rundll32.exe", &["url.dll,FileProtocolHandler"])]
    } else {
        &[("xdg-open", &[])]
    };
    for (cmd, args) in tools {
        if let Ok(mut child) = Command::new(cmd)
            .args(*args)
            .arg(url)
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .spawn()
        {
            std::thread::spawn(move || {
                let _ = child.wait();
            });
            return;
        }
    }
    eprintln!("Open the local link above in a browser.");
}

pub fn serve(root: &Path, port: u16, open: bool) -> Result<()> {
    locked(root, |_| Ok(()))?;
    let server = Server::http(("127.0.0.1", port))
        .map_err(anyhow::Error::from_boxed)
        .context("Could not start Reel. Try reel --port 0 for a free port")?;
    let host = server.server_addr().to_string();
    let mut bytes = [0u8; 24];
    getrandom::fill(&mut bytes).map_err(|e| anyhow::anyhow!("{e}"))?;
    let token: String = bytes.iter().map(|b| format!("{b:02x}")).collect();
    let url = format!("http://{host}/#{token}");
    let mut app = App {
        root,
        views: VecDeque::new(),
        host,
        port: server
            .server_addr()
            .to_ip()
            .context("Expected TCP listener")?
            .port(),
        bearer: format!("Bearer {token}"),
        approval: None,
    };
    println!("Reel   {url}\nLocal only. Press Ctrl+C to stop.");
    std::io::stdout().flush()?;
    if open {
        open_browser(&url);
    }
    for mut req in server.incoming_requests() {
        let mut response = app
            .route(&mut req)
            .unwrap_or_else(|e| json_response(400, json!({"error":e.to_string()})));
        for (k, v) in [
            ("Cache-Control", "no-store"),
            ("X-Content-Type-Options", "nosniff"),
            ("Referrer-Policy", "no-referrer"),
            ("Cross-Origin-Opener-Policy", "same-origin"),
            (
                "Content-Security-Policy",
                "default-src 'self'; connect-src 'self' http://127.0.0.1:*; frame-src http://127.0.0.1:*; frame-ancestors 'none'; base-uri 'none'; object-src 'none'; img-src 'self' data:; form-action 'none'",
            ),
        ] {
            response.add_header(header(k, v));
        }
        let _ = req.respond(response);
    }
    Ok(())
}
