# Restart the Wingman dashboard after a code change: refuses while a routine owns
# game input, closes the old panel window, then starts like the desktop shortcut.
# Sends nothing to the game.
param([switch]$Force)
$ErrorActionPreference = 'Stop'
$workspacePath = (Resolve-Path (Join-Path $PSScriptRoot '../..')).Path
$listener = Join-Path $workspacePath 'logs/mining/dashboard-launcher/listener.json'

if (Test-Path -LiteralPath $listener) {
    $url = (Get-Content -LiteralPath $listener -Raw | ConvertFrom-Json).url
    try {
        $actions = Invoke-RestMethod -Uri ($url + 'api/manual-actions') -TimeoutSec 3
        $owner = $actions.ownership.owner
        if ($owner -and -not $Force) {
            Write-Output "Not restarting: routine '$owner' owns game input. Stop it (F8) or pass -Force."
            exit 2
        }
    } catch {
        Write-Output "Dashboard at $url did not answer; restarting anyway."
    }
}

$launchers = Get-CimInstance Win32_Process -Filter "Name='python.exe'" |
    Where-Object { $_.CommandLine -like '*bsgo_offline.easy_launcher*' }
$panelApp = (Resolve-Path (Join-Path $workspacePath 'wingman-app/desktop/build/compose/binaries/main/app/Wingman') -ErrorAction SilentlyContinue).Path
$panels = Get-CimInstance Win32_Process -Filter "Name='Wingman.exe'" |
    Where-Object { $panelApp -and $_.ExecutablePath -like "$panelApp*" }
foreach ($process in @($launchers) + @($panels)) {
    if ($process) { Stop-Process -Id $process.ProcessId -Force -ErrorAction SilentlyContinue }
}
Write-Output "Stopped $(@($launchers).Count) launcher and $(@($panels).Count) panel processes."

# The shortcut's script waits 5 s for an early exit and reports failures itself.
& powershell.exe -NoProfile -ExecutionPolicy Bypass -File (Join-Path $PSScriptRoot 'start-dashboard.ps1')
for ($i = 0; $i -lt 40; $i++) {
    Start-Sleep -Milliseconds 500
    try {
        $url = (Get-Content -LiteralPath $listener -Raw | ConvertFrom-Json).url
        $startup = Invoke-RestMethod -Uri ($url + 'api/startup') -TimeoutSec 2
        if ($startup.phase -ne 'connecting') {
            Write-Output "Dashboard $url phase=$($startup.phase): $($startup.reason)"
            exit 0
        }
    } catch { }
}
Write-Output 'Dashboard started but did not report a connected phase within 20 s.'
exit 1
