mod production;
mod rollcheck;
mod server;

use anyhow::{Context, Result, bail, ensure};
use reel::{
    Release,
    archive::{self, locked},
    store::Store,
};
use std::{
    env,
    path::{Path, PathBuf},
    process::ExitCode,
};

const HELP: &str = "Reel  ·  Local release history for static sites

  reel                                      Open the timeline
  reel save dist [--site NAME] [--label TEXT]
  reel list [--json]                        Show release IDs and storage
  reel diff ID                              Compare with local live as JSON
  reel restore ID                           Switch the local live version
  reel export ID DIRECTORY                  Copy verified files into a new folder
  reel verify ID [--rollcheck]              Check stored bytes and optionally the served build ID
  reel pin ID | unpin ID                    Protect or unprotect a release
  reel budget SIZE                          Apply a limit, e.g. 512MiB or 2GiB
  reel prune                                Clean up unused files and enforce the limit
  reel sync                                 Check connected production sites now
  reel demo                                 Add three sample releases

Use --no-open to print the private link, --port 0 for a free port.
REEL_HOME sets a dedicated data directory. Cloud capture requires explicit local setup.";

fn home() -> Result<PathBuf> {
    if let Some(p) = env::var_os("REEL_HOME").filter(|p| !p.is_empty()) {
        return Ok(p.into());
    }
    let base = env::var_os("XDG_DATA_HOME")
        .map(PathBuf::from)
        .filter(|p| p.is_absolute())
        .or_else(|| env::var_os("HOME").map(|p| PathBuf::from(p).join(".local/share")))
        .or_else(|| env::var_os("LOCALAPPDATA").map(PathBuf::from))
        .context("Set REEL_HOME to a dedicated directory")?;
    Ok(base.join("reel"))
}

fn one(args: &[String]) -> Result<&str> {
    ensure!(args.len() == 1, "Expected one argument. See reel --help");
    Ok(&args[0])
}

fn id(s: &str) -> Result<i64> {
    s.trim_start_matches('#')
        .parse()
        .ok()
        .filter(|n| *n > 0)
        .context("Use a release ID from reel list")
}

fn default_site(path: &Path) -> Result<String> {
    let dir = path.canonicalize()?;
    let base = match dir.file_name().and_then(|s| s.to_str()) {
        Some("dist" | "public" | "out" | "build" | "_site") => dir.parent().unwrap_or(&dir),
        _ => &dir,
    };
    let name = base
        .file_name()
        .context("Choose a name with --site")?
        .to_string_lossy();
    Ok(name
        .chars()
        .map(|c| {
            if c.is_ascii_alphanumeric() || "._-".contains(c) {
                c
            } else {
                '-'
            }
        })
        .collect())
}

fn describe(r: &Release) {
    println!(
        "{}  #{}  {}  {} files  {}  {}",
        r.site,
        r.id,
        &r.hash[..12],
        r.files,
        size(r.bytes),
        r.label
    );
}

fn size(n: u64) -> String {
    for (unit, scale) in [("GiB", 1 << 30), ("MiB", 1 << 20), ("KiB", 1 << 10)] {
        if n >= scale {
            return format!("{:.1} {unit}", n as f64 / scale as f64);
        }
    }
    format!("{n} B")
}

fn check_budget(n: u64) -> Result<()> {
    ensure!(
        (1 << 20..=1 << 40).contains(&n),
        "Choose a budget from 1 MiB to 1 TiB"
    );
    Ok(())
}

fn budget(s: &str) -> Result<u64> {
    let lower = s.to_ascii_lowercase();
    let i = lower.find(|c: char| !c.is_ascii_digit()).unwrap_or(s.len());
    let scale = match lower[i..].trim() {
        "mib" | "mb" => 1 << 20,
        "gib" | "gb" => 1 << 30,
        "tib" | "tb" => 1 << 40,
        _ => bail!("Use a size like 512MiB or 2GiB"),
    };
    let n = lower[..i]
        .parse::<u64>()?
        .checked_mul(scale)
        .context("Budget too large")?;
    check_budget(n)?;
    Ok(n)
}

fn list(store: &mut Store, json: bool) -> Result<()> {
    let state = store.state()?;
    if json {
        println!("{}", serde_json::to_string(&state)?);
        return Ok(());
    }
    if state.releases.is_empty() {
        println!("No releases yet. Try reel demo or reel save dist.");
    }
    for r in &state.releases {
        print!(
            "{:4} {:3}  ",
            if r.live { "LIVE" } else { "" },
            if r.pinned { "PIN" } else { "" }
        );
        describe(r);
    }
    println!(
        "\n{} stored of {} budget   ·   {} shared",
        size(state.stored),
        size(state.budget),
        size(state.logical.saturating_sub(state.stored))
    );
    if state.stored > state.budget {
        println!("Live, pinned, or open versions keep storage above budget.");
    }
    Ok(())
}

fn run() -> Result<()> {
    let args: Vec<_> = env::args().skip(1).collect();
    let (cmd, rest) = args
        .split_first()
        .map_or(("serve", &[][..]), |(h, t)| (h.as_str(), t));
    if matches!(cmd, "--help" | "-h" | "help") {
        println!("{HELP}");
        return Ok(());
    }
    if matches!(cmd, "--version" | "-V") {
        println!("reel {}", env!("CARGO_PKG_VERSION"));
        return Ok(());
    }
    let root = home()?;
    match cmd {
        "serve" | "--port" | "--no-open" => {
            let mut options = if cmd == "serve" {
                rest.iter()
            } else {
                args.iter()
            };
            let mut port = 4783;
            let mut open = cmd != "serve" || args.is_empty();
            while let Some(flag) = options.next() {
                match flag.as_str() {
                    "--port" => port = options.next().context("Missing port")?.parse()?,
                    "--no-open" => open = false,
                    _ => bail!("Unknown option {flag}"),
                }
            }
            server::serve(&root, port, open)?;
        }
        "sync" if rest.is_empty() || rest == ["--poll"] => {
            locked(&root, |_| Ok(()))?;
            production::sync(&root, !rest.is_empty())?
        }
        "save" => {
            let (folder, flags) = rest.split_first().context("Use reel save dist")?;
            let dir = Path::new(folder);
            let mut site = default_site(dir).context("Cannot open the site directory")?;
            let mut label = String::new();
            for pair in flags.chunks(2) {
                ensure!(pair.len() == 2, "Missing option value");
                match pair[0].as_str() {
                    "--site" => site = pair[1].clone(),
                    "--label" => label = pair[1].trim().to_owned(),
                    other => bail!("Unknown option {other}"),
                }
            }
            production::local_only(&root, &site)?;
            let release = archive::save(&root, dir, &site, &label)?;
            print!("Live locally  ");
            describe(&release);
        }
        "list" if rest.is_empty() || rest == ["--json"] => {
            locked(&root, |s| list(s, !rest.is_empty()))?
        }
        "restore" => {
            let n = id(one(rest)?)?;
            let r = locked(&root, |s| {
                let state = s.state()?;
                let site = &state
                    .releases
                    .iter()
                    .find(|r| r.id == n)
                    .context("Unknown release")?
                    .site;
                production::local_only(&root, site)?;
                s.restore(n)
            })?;
            print!("Restored locally  ");
            describe(&r);
        }
        "pin" | "unpin" => {
            let n = id(one(rest)?)?;
            locked(&root, |s| s.pin(n, cmd == "pin"))?;
            println!("{} #{n}", if cmd == "pin" { "Pinned" } else { "Unpinned" });
        }
        "verify" if rest.len() == 2 && rest[1] == "--rollcheck" => {
            rollcheck::run(&root, id(&rest[0])?)?
        }
        "diff" => println!("{}", locked(&root, |s| server::diff(s, id(one(rest)?)?))?),
        "verify" => {
            let n = id(one(rest)?)?;
            locked(&root, |s| archive::verify(&root, &s.entries(n)?))?;
            println!("Verified #{n}");
        }
        "export" if rest.len() == 2 => {
            archive::export(&root, id(&rest[0])?, Path::new(&rest[1]))?;
            println!("Exported to {}", rest[1]);
        }
        "demo" if rest.is_empty() => {
            archive::demo(&root)?;
            println!("Saved three sample releases. Run reel to rewind them.");
        }
        "prune" if rest.is_empty() => locked(&root, |s| {
            println!("Freed {}", size(s.prune()?));
            list(s, false)
        })?,
        "budget" => {
            let bytes = budget(one(rest)?)?;
            locked(&root, |s| {
                s.budget(bytes)?;
                list(s, false)
            })?;
        }
        _ => bail!("Invalid command. See reel --help"),
    }
    Ok(())
}

fn main() -> ExitCode {
    match run() {
        Ok(()) => ExitCode::SUCCESS,
        Err(err) => {
            eprintln!("reel: {err:#}");
            ExitCode::FAILURE
        }
    }
}
