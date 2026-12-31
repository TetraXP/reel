[CmdletBinding()]
param (
    [string]$Exe,
    [string]$Reel,
    [string]$Zig = 'zig.exe'
)
$ErrorActionPreference = 'Stop'
if (-not $Exe) { $Exe = Join-Path $PSScriptRoot 'Reel.exe' }
$Exe = (Resolve-Path $Exe).Path
$pe = [IO.File]::ReadAllBytes($Exe)
$header = [BitConverter]::ToInt32($pe,60)
if ([BitConverter]::ToUInt16($pe,$header+4) -ne 0x8664 -or
    [BitConverter]::ToUInt16($pe,$header+92) -ne 2) {
    throw 'Expected a Windows x64 GUI executable.'
}
$metadata = [Diagnostics.FileVersionInfo]::GetVersionInfo($Exe)
if ($metadata.ProductName -ne 'Reel' -or -not $metadata.FileVersion) {
    throw 'Reel version information is missing.'
}
if ($Reel) {
    $copy = Join-Path ([IO.Path]::GetTempPath()) ('reel-check-' + [Guid]::NewGuid().ToString('N') + '.exe')
    try {
        & "$PSScriptRoot\build.ps1" -Reel $Reel -Zig $Zig -Output $copy | Out-Null
        if ((Get-FileHash $copy).Hash -ne (Get-FileHash $Exe).Hash) {
            throw 'The two release builds differ.'
        }
    } finally {
        if (Test-Path $copy) { Remove-Item -LiteralPath $copy }
    }
    Write-Output 'Rebuild matched byte for byte.'
}
foreach ($case in @(@('--invalid', 2), @('--smoke', 0))) {
    $process = Start-Process -FilePath $Exe -ArgumentList $case[0] -PassThru
    if (-not $process.WaitForExit(110000)) {
        $process.Kill()
        throw 'Timed out waiting for the tray smoke test.'
    }
    $process.WaitForExit()
    if ($process.ExitCode -ne $case[1]) {
        throw "Unexpected exit code $($process.ExitCode) for $($case[0])."
    }
}
Write-Output 'Windows launcher, private WSL timeline and loopback authentication check passed.'
