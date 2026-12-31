# Windows checks public markers. Ubuntu owns the archive and provider credentials.
[CmdletBinding()]
param([switch]$CheckOnly)

$ErrorActionPreference = 'Stop'
$config = Get-Content -LiteralPath (Join-Path $PSScriptRoot 'sites.json') -Raw | ConvertFrom-Json
$state = Join-Path $PSScriptRoot 'captured.json'
$previous = if (Test-Path -LiteralPath $state) { Get-Content -LiteralPath $state -Raw | ConvertFrom-Json }
$changed = @{}
$failed = $false

function Get-ReleaseKey([string]$Endpoint) {
    $uri = [uri]$Endpoint
    if ($uri.Scheme -ne 'https' -or $uri.UserInfo -or $uri.Query -or $uri.Fragment) {
        throw 'Expected a public HTTPS release marker'
    }
    $url = $Endpoint + '?reel=' + [DateTimeOffset]::UtcNow.ToUnixTimeMilliseconds()
    $result = Invoke-RestMethod -Uri $url -Method Get -TimeoutSec 10 -MaximumRedirection 0 -Headers @{'Cache-Control'='no-cache'}
    $release = $result.release
    if ($release.environment -cne 'production' -or $release.commit -cnotmatch '^[a-f0-9]{40}$' -or
        $release.buildId -cnotmatch '^[a-zA-Z0-9._-]{1,160}$' -or -not $release.deployedAt) {
        throw 'Invalid production marker'
    }
    $time = [DateTimeOffset]::Parse($release.deployedAt).ToUnixTimeMilliseconds()
    return "$($release.commit)/$($release.buildId)/$time"
}

foreach ($endpoint in $config.endpoints) {
    try {
        $key = Get-ReleaseKey $endpoint
        if ($key -cne $previous.$endpoint) { $changed[$endpoint] = $key }
    } catch {
        $failed = $true
        Write-Warning "Could not read $endpoint"
    }
}

if ($CheckOnly) {
    Write-Output "$($changed.Count) release markers await capture."
} elseif ($changed.Count) {
    $homeDir = "/home/$($config.user)"
    $binPath = "$homeDir/.local/bin:$homeDir/.local/share/node/current/bin:/usr/local/bin:/usr/bin:/bin"
    $report = & "$env:SystemRoot\System32\wsl.exe" --distribution $config.distro --user $config.user --exec /usr/bin/env "PATH=$binPath" "$homeDir/.local/bin/reel" sync --poll
    if ($LASTEXITCODE -ne 0) { throw 'Reel did not finish. The next check will retry.' }

    # Never acknowledge a marker that changed while Reel was taking the snapshot.
    $verified = @{}
    foreach ($endpoint in $config.endpoints) {
        if ($previous.$endpoint) { $verified[$endpoint] = $previous.$endpoint }
        if ($changed.ContainsKey($endpoint)) {
            if ((Get-ReleaseKey $endpoint) -cne $changed[$endpoint]) { throw 'Release changed during sync' }
            $verified[$endpoint] = $changed[$endpoint]
        }
    }
    $verified | ConvertTo-Json | Set-Content -LiteralPath "$state.new" -Encoding UTF8
    Move-Item -LiteralPath "$state.new" -Destination $state -Force
    Write-Output 'Reel capture complete.'

    $hosts = foreach ($endpoint in $changed.Keys) { ([uri]$endpoint).Host }
    $alerts = foreach ($line in $report) {
        if ($line -cmatch '^reel-issues ([a-z0-9.-]+) ([1-9][0-9]*)$' -and $hosts -contains $Matches[1]) {
            "$($Matches[1]) ($($Matches[2]))"
        }
    }
    if ($alerts) {
        $icon = $null
        try {
            Add-Type -AssemblyName System.Windows.Forms
            Add-Type -AssemblyName System.Drawing
            $icon = New-Object System.Windows.Forms.NotifyIcon
            $icon.Icon = [System.Drawing.SystemIcons]::Warning
            $icon.Visible = $true
            $icon.ShowBalloonTip(7000, 'Reel found release issues', ($alerts -join ', '), [System.Windows.Forms.ToolTipIcon]::Warning)
            Start-Sleep -Seconds 8
        } catch {
            Write-Warning 'Open Reel to review release issues.'
        } finally {
            if ($icon) { $icon.Dispose() }
        }
    }
} else {
    Write-Output 'No new releases. Ubuntu was not invoked.'
}
if ($failed) { exit 1 }
