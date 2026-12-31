# Reel

Save a static site after each build. Drag across two versions to see what changed, inspect the files, then restore an earlier release without rebuilding.

[Windows x64](https://github.com/TetraXP/reel/releases/latest/download/Reel.exe) · [Linux x64](https://github.com/TetraXP/reel/releases/latest/download/reel-linux-x86_64.tar.gz)

![The comparison slider between the First light and Nightfall demo releases](docs/compare.jpg)

## Start

**Windows** requires WSL 2 with Ubuntu-24.04 initialized. Double-click [Reel.exe](windows/README.md), choose **Explore the demo** and press **V**. Drag the divider or pick another release on either side. The tray app bundles the Linux engine. Choose **Stop timeline** to let Ubuntu go idle.

**Linux** users on x86-64 with glibc 2.39 or newer can extract the archive and run `./reel`. The binary includes SQLite, the browser interface and three demo releases. To build from source, install stable Rust and a C compiler, then run the following from this directory.

```sh
cargo install --locked --path .
reel
```

Choose **Explore the demo**, or run these commands in your project after a build finishes.

```sh
reel save dist --site studio --label "First edition"
# After the next build
reel save dist --site studio --label "New cover"
reel list
```

The timeline follows new saves while you are viewing the live release. Drag the ruler or use the arrow keys to step back. Press **V** to compare two versions, **Esc** to exit comparison, **C** to see changed files, **P** to pin, **R** to confirm a restore and **?** for help.

Each save becomes live locally. Opening `http://127.0.0.1:4783/live/studio/` takes you to the current release. Existing tabs keep their own version until Reel stops. Restore verifies the selected files and atomically switches the local link. Your working tree and production site stay untouched.

## Connected production sites

The optional [Cloudflare adapter](integrations/README.md) watches deployments on a configured Linux workstation. Select a domain to see its production timeline. **Open live** visits the public address. The preview shows the saved homepage and its initial assets. Local builds and demos keep their own local controls.

Open the issue count on a release to review missing assets, JavaScript errors, desktop and mobile layout problems, or performance changes. Compare the preview with a previous version before deciding what to do.

On Windows, the [scheduled check](integrations/README.md#windows-scheduling-with-ubuntu-on-demand) can wake Ubuntu only when a release changes.

The first capture establishes a baseline. After another deployment, choose the older capture and open **Roll back**. Review the domain and versions. **Roll back production** switches the entire Worker, including its code and static assets. Database contents and other connected resources stay in place. Confirm data compatibility before proceeding. Reel checks the active deployment, public build marker and captured scripts and styles after the switch.

Use `reel sync` to check immediately. If verification fails, inspect production before trying again. A write can have succeeded even when its verification failed.

## Use saved files

Use IDs from `reel list`. Export creates a new folder you can inspect or pass to your usual deploy command.

```sh
reel diff 1
reel verify 1
reel restore 1
reel export 1 ./restored
```

`reel list --json` reports releases and storage. `reel diff` returns JSON with added, changed and removed paths and unique bytes missing from the live release. If the build includes a `release.json` with `release.buildId`, `reel verify 1 --rollcheck` also checks the served ID against the saved marker using a locally installed Rollcheck.

## Storage

Reel stores identical files once across all sites. A SQLite index maps each release to its BLAKE3 hashes. The default location is `~/.local/share/reel` on Linux. Set `REEL_HOME` to choose a dedicated folder outside the build.

The default 1 GiB budget counts unique file contents. Index and filesystem overhead are extra. Saving, reducing the budget or running `reel prune` can permanently remove the oldest eligible releases. Live, pinned and open versions can keep usage above budget. Pin important releases before reducing the limit.

```sh
reel pin 1
reel budget 512MiB
reel prune
```

## Preview limits

Use trusted, public build output containing `index.html`. Reel rejects symlinks and common private filenames. Check the contents yourself before saving. Preview URLs are readable by other processes on the same computer.

Reel serves static files on loopback. Remote subresources and service workers are blocked. Server functions and provider rewrites do not run. Each release gets a separate preview origin. The timeline reuses up to three recent previews. Standalone tabs reserve their origins until shutdown, with a total limit of 24 origins per session.

Use `reel --no-open` to print the private timeline link, `reel --port 0` to choose a free port and Ctrl+C to stop.

## Measurements

One local Ubuntu 24.04 x86-64 run saved a 32 MiB fixture with 512 binary files and a three-byte index. Over 20 more releases only the index changed. The 21 releases referenced 672 MiB of content and stored 32 MiB of unique file data. The first save took 1.11 s. Median incremental save time was 37 ms and median local restore time was 29 ms, including process startup. These timings depend on storage and filesystem caching.

```sh
cargo test --release --locked --test benchmark -- --ignored --nocapture
```

In a separate Cloudflare staging drill, a broken release kept returning HTTP 200 at the homepage. Reel flagged a missing stylesheet, a JavaScript exception and overflow at both viewport sizes. After confirmation, it restored the original Worker version and verified the public marker and assets. The temporary Worker was deleted.

## Development

```sh
cargo fmt --check
cargo clippy --locked --all-targets -- -D warnings
cargo test --locked
node --test integrations/cloudflare.test.mjs
```

See the [adapter tests](integrations/README.md#operation) for browser prerequisites and the [Windows build](windows/README.md#build-and-test) for native smoke tests.

[MIT](LICENSE) · [Third-party notices](THIRD_PARTY.txt)
