[CmdletBinding()]
param()

$ErrorActionPreference = 'Stop'
$folder = Join-Path $env:LOCALAPPDATA 'Reel'
$script = Join-Path $folder 'windows-check.ps1'
$task = 'Reel - Check releases'
if (Get-ScheduledTask -TaskName $task -ErrorAction SilentlyContinue) { throw 'This task is already installed.' }
if (-not (Test-Path -LiteralPath (Join-Path $folder 'sites.json'))) { throw 'Missing sites.json' }
Copy-Item -LiteralPath (Join-Path $PSScriptRoot 'windows-check.ps1') -Destination $script
$exe = "$env:SystemRoot\System32\WindowsPowerShell\v1.0\powershell.exe"
# PowerShell flashes a console before -WindowStyle Hidden applies. A headless console host never opens one.
$action = New-ScheduledTaskAction -Execute "$env:SystemRoot\System32\conhost.exe" -WorkingDirectory $folder -Argument ('--headless "' + $exe + '" -NoProfile -NonInteractive -WindowStyle Hidden -File "' + $script + '"')
$clock = New-ScheduledTaskTrigger -Once -At (Get-Date).AddMinutes(3) -RepetitionInterval (New-TimeSpan -Minutes 3)
$user = [System.Security.Principal.WindowsIdentity]::GetCurrent().Name
$login = New-ScheduledTaskTrigger -AtLogOn -User $user
$settings = New-ScheduledTaskSettingsSet -StartWhenAvailable -MultipleInstances IgnoreNew -AllowStartIfOnBatteries -DontStopIfGoingOnBatteries -ExecutionTimeLimit (New-TimeSpan -Minutes 8)
$principal = New-ScheduledTaskPrincipal -UserId $user -LogonType Interactive -RunLevel Limited
Register-ScheduledTask -TaskName $task -Action $action -Trigger @($login,$clock) -Settings $settings -Principal $principal -Description 'Check public release markers. Run Reel only on a new deployment.' | Out-Null
Start-ScheduledTask -TaskName $task
