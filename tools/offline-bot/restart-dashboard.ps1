# Restart the Wingman dashboard after a code change: refuses while a routine owns
# game input, builds the dashboard app, closes the old dashboard and panel window,
# then starts like the desktop shortcut.
# Sends nothing to the game.
param([switch]$Force)
$ErrorActionPreference = 'Stop'
$workspacePath = (Resolve-Path (Join-Path $PSScriptRoot '../..')).Path
$dashboardPath = Join-Path $workspacePath 'dashboard'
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

# Build first: a failed build leaves the running dashboard alone. Windows cannot
# overwrite a running exe but can rename it, so the running one moves aside
# (a process keeps reporting the path it started from) and comes back on failure.
$dashboardExe = [System.IO.Path]::GetFullPath((Join-Path $dashboardPath 'target\release\bsgo-dashboard.exe'))
$asideExe = [System.IO.Path]::ChangeExtension($dashboardExe, '.old.exe')
Remove-Item -LiteralPath $asideExe -Force -ErrorAction SilentlyContinue
if (Test-Path -LiteralPath $dashboardExe) { Move-Item -LiteralPath $dashboardExe -Destination $asideExe -Force }
Remove-Item Env:\CARGO_TARGET_DIR -ErrorAction SilentlyContinue
Push-Location -LiteralPath $dashboardPath
try {
    & cargo build --release
    $built = $LASTEXITCODE
} finally {
    Pop-Location
}
if ($built -ne 0 -or -not (Test-Path -LiteralPath $dashboardExe)) {
    if ((Test-Path -LiteralPath $asideExe) -and -not (Test-Path -LiteralPath $dashboardExe)) {
        Move-Item -LiteralPath $asideExe -Destination $dashboardExe
    }
    Write-Output "Not restarting: cargo build --release failed (exit $built)."
    exit 3
}

$launchers = Get-CimInstance Win32_Process -Filter "Name='bsgo-dashboard.exe'" |
    Where-Object { $_.ExecutablePath -and [System.IO.Path]::GetFullPath($_.ExecutablePath) -eq $dashboardExe }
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
