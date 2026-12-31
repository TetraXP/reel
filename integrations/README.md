# Production capture

Reel's optional Cloudflare integration uses the workstation's Wrangler login, Node 24, Rollcheck, Chromium, Playwright Core, flock and optional systemd user units. It adds no packages to a site or the Rust binary. The integration runs under your Linux account. Keep its configuration and binaries private.

## Workstation setup

Install Reel as `~/.local/bin/reel`. Put the adapter at `~/.local/lib/reel/cloudflare.mjs` and the three unit files in `~/.config/systemd/user/`. Edit the service PATH to find Node. For manual use, skip the units and run `reel sync` when needed.

Create `~/.config/reel/production.json` with mode 0600. Use absolute paths. Supply the account ID from the selected Wrangler profile. Never put an API token in this file. The adapter obtains credentials from Wrangler when it needs to contact Cloudflare.

```json
{
  "account": "YOUR_ACCOUNT_ID",
  "root": "/home/me/.local/share/reel",
  "reel": "/home/me/.local/bin/reel",
  "wrangler": "/home/me/project/node_modules/.bin/wrangler",
  "rollcheck": "/home/me/.local/bin/rollcheck",
  "chromium": "/usr/bin/chromium",
  "playwright": "/home/me/qa/node_modules/playwright-core/index.mjs",
  "sites": {
    "example.com": {
      "worker": "example",
      "marker": "/release.json",
      "lock": "example"
    }
  }
}
```

Use the public hostname as the site name. The marker must contain a production `release` with `commit`, `buildId` and `deployedAt`. Set `next` to true only if the home page includes the build ID as a dpl query parameter.

For immediate capture after a deploy, have the deploy command hold the same exclusive flock as Reel and set `PathChanged` in the path unit to that file. The example uses `~/.cache/reel/example.lock`. If your existing locks live elsewhere, set the top-level `lockDirectory` to their absolute directory before updating the adapter. Omit `lock` for standalone polling. Reel then creates a per-host lock under `root/locks` and the path unit is unnecessary.

```sh
mkdir -p ~/.cache/reel
touch ~/.cache/reel/example.lock
reel sync
systemctl --user daemon-reload
systemctl --user enable --now reel-sync.path reel-sync.timer
```

## Windows scheduling with Ubuntu on demand

When running Reel under WSL, you can replace the Linux timer with Windows Task Scheduler. The Windows task runs at sign-in and every three minutes while you are signed in and the PC is awake. Only a changed public release marker starts the Ubuntu sync. Reel's archive, provider credentials and browser capture stay in Ubuntu. Windows stores public release identifiers in `%LOCALAPPDATA%\Reel\captured.json`. A failed sync leaves those identifiers unchanged so the next check retries.

First complete the Linux setup and run `reel sync`. Create `%LOCALAPPDATA%\Reel\sites.json` on Windows with the same public endpoints as your provider configuration.

```json
{
  "distro": "Ubuntu-24.04",
  "user": "me",
  "endpoints": ["https://example.com/release.json"]
}
```

Copy both PowerShell scripts into a local Windows setup folder. From that folder run `./windows-install.ps1` as your normal user. The installer copies the checker into your local application directory and registers **Reel - Check releases**. The first run initializes the cache. Verify its last result is zero, then run `systemctl --user disable --now reel-sync.timer` in Ubuntu. Keep the path watcher for immediate checks after ship. To switch back, remove the Windows task and re-enable the Ubuntu timer.

The Windows check detects changes to commit, build ID or deployment timestamp. Deployments reusing all three values require a manual `reel sync`. Opening Reel itself still uses Ubuntu. If the Windows poll captures a release with findings, the checker requests a Windows notification. The full report stays in the timeline.

## Operation

Closing a watched ship lock triggers a check. A three-minute timer checks for other deployments. Unchanged markers skip Chromium and normally skip Wrangler. With the Linux timer, Reel also checks provider state every 30 minutes. A stopped workstation or multiple deployments between checks can leave gaps. Unobserved versions have no local preview or rollback control.

Capture checks the provider before and after loading the public homepage. It saves the initial same-origin assets and a normalized marker. It skips forms, APIs, video and third-party resources. Dynamic interactions, later navigation and backend behavior can differ from production. Reel checks for blank content, missing assets, uncaught script errors and horizontal overflow at 1440 and 390 pixels. It compares load time, transfer size and layout shift with the preceding measured capture. A single Chromium sample can vary with network conditions. Findings flag a release for review and never trigger a rollback.

A target needs at least one verified script or stylesheet and no error findings. Missing, empty, unfinished or conflicting scripts and styles block that target. If assets have changed since capture, a manual sync flags the live version while keeping recovery to a healthy version available. Run sync again after a repair.

A rollback requires a current authenticated browser session and an explicit confirmation valid for two minutes. Reel verifies the selected archive, checks that the domain, current deployment and public marker still match, and refuses split traffic. It submits one deployment request for an existing Worker version without forcing changed secrets. The local ship lock excludes participating workstation deploys. Avoid simultaneous dashboard changes because the provider read and write are separate requests. A local pin cannot extend Cloudflare's version retention.

Reel retries public marker reads during propagation. It sends the provider write only once. If the response is ambiguous, check the actual provider deployment before doing anything else. Run `reel sync` to reconcile state and recheck the release. Inspect scheduled runs with `journalctl --user -u reel-sync.service`. Stop automatic checks with `systemctl --user disable --now reel-sync.path reel-sync.timer`.

Run `node --test integrations/cloudflare.test.mjs` and `cargo test --locked` for offline tests. They never change production. To include the two browser fixtures, set `REEL_CHROMIUM` to the Chromium executable and `REEL_PLAYWRIGHT` to the absolute path of Playwright Core’s `index.mjs` before running the Node tests.
