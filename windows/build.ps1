[CmdletBinding()]
param (
    [Parameter(Mandatory)][string]$Reel,
    [string]$Zig = 'zig.exe',
    [string]$Output
)
$ErrorActionPreference = 'Stop'
if (-not $Output) { $Output = Join-Path $PSScriptRoot 'Reel.exe' }
$compiler = (Get-Command $Zig -CommandType Application).Source
$payload = [IO.File]::ReadAllBytes((Resolve-Path $Reel).Path)
if ($payload.Length -lt 64 -or [BitConverter]::ToString($payload, 0, 6) -ne '7F-45-4C-46-02-01' -or
    [BitConverter]::ToUInt16($payload, 18) -ne 62) { throw 'Supply the x86_64 Linux Reel binary.' }
$destination = $ExecutionContext.SessionState.Path.GetUnresolvedProviderPathFromPSPath($Output)
$build = Join-Path ([IO.Path]::GetTempPath()) ('reel-build-' + [Guid]::NewGuid().ToString('N'))
New-Item -ItemType Directory -Path $build | Out-Null
Push-Location $build
try {
    Copy-Item -LiteralPath (Join-Path $PSScriptRoot 'reel.c'),(Join-Path $PSScriptRoot 'reel.rc') -Destination .
    $file = [IO.File]::Create((Join-Path $build 'engine.gz'))
    $gzip = [IO.Compression.GZipStream]::new($file, [IO.Compression.CompressionMode]::Compress)
    try { $gzip.Write($payload, 0, $payload.Length) } finally { $gzip.Dispose() }

    # Draw the three timeline ticks directly into the native icon sizes.
    Add-Type -AssemblyName System.Drawing
    $sizes = @(16, 20, 24, 32, 48, 64, 128, 256)
    $frames = [Collections.Generic.List[byte[]]]::new()
    foreach ($size in $sizes) {
        $bitmap = [Drawing.Bitmap]::new($size, $size)
        $canvas = [Drawing.Graphics]::FromImage($bitmap)
        $path = [Drawing.Drawing2D.GraphicsPath]::new()
        $stream = [IO.MemoryStream]::new()
        try {
            $canvas.SmoothingMode = 'AntiAlias'
            $canvas.ScaleTransform($size / 64.0, $size / 64.0)
            $path.AddArc(1, 1, 26, 26, 180, 90)
            $path.AddArc(37, 1, 26, 26, 270, 90)
            $path.AddArc(37, 37, 26, 26, 0, 90)
            $path.AddArc(1, 37, 26, 26, 90, 90)
            $path.CloseFigure()
            $canvas.FillPath([Drawing.Brushes]::White, $path)
            foreach ($x in 6, 21, 36) {
                $points = [Drawing.Point[]]@(
                    [Drawing.Point]::new($x, 50), [Drawing.Point]::new(($x + 14), 14),
                    [Drawing.Point]::new(($x + 22), 14), [Drawing.Point]::new(($x + 8), 50))
                $canvas.FillPolygon([Drawing.Brushes]::Black, $points)
            }
            $bitmap.Save($stream, [Drawing.Imaging.ImageFormat]::Png)
            $frames.Add($stream.ToArray())
        } finally {
            $stream.Dispose()
            $path.Dispose()
            $canvas.Dispose()
            $bitmap.Dispose()
        }
    }
    $ico = [IO.BinaryWriter]::new([IO.File]::Create((Join-Path $build 'reel.ico')))
    try {
        $ico.Write([byte[]]@(0,0,1,0,$sizes.Count,0))
        $offset = 6 + 16 * $sizes.Count
        for ($i = 0; $i -lt $frames.Count; $i++) {
            $dim = $sizes[$i] % 256
            $ico.Write([byte[]]@($dim,$dim,0,0,1,0,32,0))
            $ico.Write([int]$frames[$i].Length)
            $ico.Write([int]$offset)
            $offset += $frames[$i].Length
        }
        foreach ($frame in $frames) { $ico.Write($frame) }
    } finally { $ico.Dispose() }

    & $compiler build-exe -target x86_64-windows-gnu -municode --subsystem windows -O ReleaseSmall -fstrip -lc -lshell32 -luser32 -ladvapi32 -lwinhttp -cflags -Wall -Wextra -Werror -- reel.c reel.rc '-femit-bin=Reel.exe'
    if ($LASTEXITCODE -ne 0) { throw 'Failed to compile Reel.exe.' }
    Copy-Item -LiteralPath .\Reel.exe -Destination $destination -Force
    Get-Item -LiteralPath $destination | Select-Object FullName,Length
} finally {
    Pop-Location
    Remove-Item -LiteralPath $build -Recurse -Force
}
