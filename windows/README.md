# Reel for Windows

Download **Reel.exe** and double-click it. The timeline opens in your default browser. Click the tray icon to reopen it. A second launch reuses the tray and its running timeline.

Requires x64 Windows with WSL 2, an initialized **Ubuntu-24.04** distribution and localhost forwarding. The launcher includes the Linux engine. It starts a private copy on a free loopback port and removes the temporary executable on exit. It uses your default Ubuntu user's Reel library. Existing Linux executables and manually launched servers stay untouched.

Right-click the tray icon for these commands.

- **Sync now** checks [configured production sites](../integrations/README.md). This requires the separate workstation integration.
- **Stop timeline** closes the tray's server and leaves the tray idle. Use this to let WSL sleep when no other process needs it.
- **Start at sign-in** is optional. It starts just the tray without waking Ubuntu.
- **Quit Reel** stops the tray and its server. Saved releases remain available.

For local builds use the [Ubuntu CLI](../README.md). Automatic release detection is handled separately by the [Windows scheduled check](../integrations/README.md#windows-scheduling-with-ubuntu-on-demand).

## Build and test

Build the Linux engine in Ubuntu using `cargo build --release --locked`. Copy that binary to the Windows build folder as `reel` along with the files in this folder. Run Windows PowerShell 5.1 with Zig 0.15.2 on PATH.

```powershell
.\build.ps1 -Reel .\reel
.\test.ps1 -Reel .\reel
```

Use `-Zig C:\path\to\zig.exe` if needed. The build uses the Windows SDK declarations included with Zig. No package restore is required.

The test compares two builds, checks the PE target and launches the bundled engine with a disposable library. It checks the protected local API from Windows without sending the session key. It opens no browser, creates no tray icon, changes no registry setting and never invokes the production adapter.
