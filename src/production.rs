use anyhow::{Context, Result, ensure};
use reel::{State, archive::locked, valid_site};
use serde_json::{Value, json};
use std::{
    env, fs,
    path::{Path, PathBuf},
    process::Command,
    time::{Duration, Instant},
};

fn installation(root: &Path) -> Option<(PathBuf, Value)> {
    let base = PathBuf::from(env::var_os("HOME")?);
    let adapter = base.join(".local/lib/reel/cloudflare.mjs");
    let config: Value =
        serde_json::from_slice(&fs::read(base.join(".config/reel/production.json")).ok()?).ok()?;
    (adapter.is_file() && Path::new(config["root"].as_str()?) == root).then_some((adapter, config))
}

pub fn connected(root: &Path, site: &str) -> bool {
    installation(root).is_some_and(|(_, config)| config["sites"].get(site).is_some())
}

pub fn local_only(root: &Path, site: &str) -> Result<()> {
    ensure!(
        !connected(root, site) || env::var_os("REEL_CAPTURE").is_some_and(|v| v == "1"),
        "This site is managed by production sync. Use a separate name for local builds."
    );
    Ok(())
}

fn command(root: &Path) -> Result<Command> {
    let (adapter, _) =
        installation(root).context("Production capture is not configured for this library")?;
    let mut command = Command::new("node");
    command
        .arg(adapter)
        .current_dir(root)
        .env_clear()
        .env("HOME", env::var_os("HOME").unwrap_or_default())
        .env("PATH", env::var_os("PATH").unwrap_or_default())
        .env("REEL_HOME", root);
    Ok(command)
}

pub fn sync(root: &Path, poll: bool) -> Result<()> {
    let result = command(root)?
        .arg(if poll { "poll" } else { "sync" })
        .status()?;
    ensure!(result.success(), "Some deployments could not be verified");
    Ok(())
}

fn history(root: &Path, host: &str, worker: &Value) -> Option<Value> {
    if !valid_site(host) {
        return None;
    }
    let data: Value = serde_json::from_slice(
        &fs::read(root.join("cloudflare").join(format!("{host}.json"))).ok()?,
    )
    .ok()?;
    (data["host"] == host && worker.is_string() && &data["worker"] == worker).then_some(data)
}

fn diagnostics(entry: &Value) -> (Vec<Value>, Value, bool) {
    let mut metrics = serde_json::Map::new();
    for key in [
        "loadMs",
        "transferBytes",
        "layoutShift",
        "desktopOverflow",
        "mobileOverflow",
        "scriptErrors",
        "missingStyles",
        "missingScripts",
        "missingAssets",
        "styles",
        "blank",
    ] {
        if let value @ Value::Number(_) = &entry["metrics"][key] {
            metrics.insert(key.into(), value.clone());
        }
    }
    let items = entry["findings"]
        .as_array()
        .map_or(&[][..], |a| a.as_slice());
    let mut findings = Vec::new();
    let ready = items.iter().all(|item| item["severity"] == "warning")
        && entry["missing"].as_array().is_some_and(Vec::is_empty)
        && entry["critical"].as_object().is_some_and(|v| !v.is_empty());
    for item in items.iter().take(16) {
        if let (Some(code), Some(message)) = (item["code"].as_str(), item["message"].as_str())
            && code.len() <= 32
            && message.len() <= 240
            && !message.chars().any(char::is_control)
        {
            findings.push(json!({
                "code": code,
                "severity": item["severity"].as_str().unwrap_or("error"),
                "message": message
            }));
        }
    }
    (findings, Value::Object(metrics), ready)
}

// Only project public information into the UI. Worker identifiers and account
// configuration never enter the browser or the exported preview.
pub fn state(root: &Path, state: State) -> Result<Value> {
    let mut view = serde_json::to_value(&state)?;
    let Some((_, config)) = installation(root) else {
        return Ok(view);
    };
    for (host, site) in config["sites"]
        .as_object()
        .context("Invalid production settings")?
    {
        let Some(data) = history(root, host, &site["worker"]) else {
            continue;
        };
        let Some(entries) = data["entries"].as_array() else {
            continue;
        };
        for (i, r) in state
            .releases
            .iter()
            .enumerate()
            .filter(|(_, r)| r.site == *host)
        {
            let Some(entry) = entries
                .iter()
                .find(|e| e["id"] == r.id && e["hash"] == r.hash)
            else {
                continue;
            };
            let (findings, metrics, ready) = diagnostics(entry);
            view["releases"][i]["production"] = json!({
                "current":data["live"]==r.id,
                "error":data["error"]==true || !state.releases.iter().any(|live| live.site==*host && live.live && data["live"]==live.id),
                "checked":data["checked"],
                "deployedAt":entry["release"]["deployedAt"],
                "commit":entry["release"]["commit"],
                "findings": findings,
                "metrics": metrics,
                "ready": ready
            });
        }
    }
    Ok(view)
}

pub struct Approval {
    pub nonce: String,
    issued: Instant,
    site: String,
    deployment: String,
    id: i64,
    expected: i64,
}

pub fn prepare(root: &Path, id: i64, expected: i64) -> Result<Approval> {
    let (_, config) = installation(root).context("Production is disabled")?;
    let view = locked(root, |store| state(root, store.state()?))?;
    let releases = view["releases"].as_array().context("No releases")?;
    let target = releases
        .iter()
        .find(|r| r["id"] == id)
        .context("Unknown release")?;
    let site = target["site"].as_str().context("Unknown site")?;
    ensure!(
        id != expected
            && target["production"]["ready"] == true
            && target["production"]["error"] == false
            && releases.iter().any(|r| r["id"] == expected
                && r["site"] == site
                && r["live"] == true
                && r["production"]["current"] == true),
        "Choose an earlier verified production capture. Run reel sync to refresh."
    );
    let data = history(root, site, &config["sites"][site]["worker"])
        .context("Missing production history")?;
    ensure!(data["live"] == expected, "Deployment changed");
    let deployment = data["deployment"]
        .as_str()
        .context("Unknown deployment")?
        .to_owned();
    let mut bytes = [0u8; 24];
    getrandom::fill(&mut bytes).map_err(|e| anyhow::anyhow!("{e}"))?;
    Ok(Approval {
        nonce: bytes.iter().map(|b| format!("{b:02x}")).collect(),
        issued: Instant::now(),
        site: site.into(),
        deployment,
        id,
        expected,
    })
}

impl Approval {
    pub fn execute(self, root: &Path, nonce: &str) -> Result<()> {
        ensure!(
            nonce == self.nonce && self.issued.elapsed() < Duration::from_secs(120),
            "Confirmation expired. Review this rollback again."
        );
        let _leases = locked(root, |store| {
            Ok((store.lease(self.id)?, store.lease(self.expected)?))
        })?;
        let output = command(root)?
            .args([
                "rollback",
                &self.site,
                &self.id.to_string(),
                &self.expected.to_string(),
                &self.deployment,
            ])
            .output()?;
        ensure!(
            output.status.success(),
            "Rollback unconfirmed. Check the public site and run reel sync before taking further action."
        );
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn diagnostics_do_not_expose_extra_fields_or_promote_broken_releases() {
        let mut entry = json!({"missing":[],"critical":{"/app.js":"hash"}});
        assert!(diagnostics(&entry).2);
        entry["metrics"] = json!({"loadMs":132,"url":"private","trace":42});
        entry["findings"] =
            json!([{"severity":"warning","code":"load","message":"Slower","raw":"secret"}]);
        let (items, metrics, ready) = diagnostics(&entry);
        assert!(ready);
        assert_eq!(metrics, json!({"loadMs":132}));
        assert!(items[0].get("raw").is_none());
        entry["findings"][0]["severity"] = json!("error");
        assert!(!diagnostics(&entry).2);
    }
}
