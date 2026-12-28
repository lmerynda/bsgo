# Restart the Wingman dashboard after a code change: refuses while a routine owns
# game input, builds the dashboard app, closes the old dashboard and panel window,
# then starts like the desktop shortcut.
# Sends nothing to the game.
param([switch]$Force)
$ErrorActionPreference = 'Stop'
$workspacePath = (Resolve-Path (Join-Path $PSScriptRoot '../..')).Path
$dashboardPath = Join-Path $workspacePath 'dashboard'
$listener = Join-Path $workspacePath 'logs/mining/dashboard-launcher/listener.json'

# Refuses (exit 2) while a routine owns game input, unless -Force.
function Assert-NoRoutineOwner {
    if (-not (Test-Path -LiteralPath $listener)) { return }
    $url = (Get-Content -LiteralPath $listener -Raw | ConvertFrom-Json).url
    try {
        $owner = (Invoke-RestMethod -Uri ($url + 'api/manual-actions') -TimeoutSec 3).ownership.owner
    } catch {
        Write-Output "Dashboard at $url did not answer; restarting anyway."
        return
    }
    if ($owner -and -not $Force) {
        Write-Output "Not restarting: routine '$owner' owns game input. Stop it (F8) or pass -Force."
        exit 2
    }
}

Assert-NoRoutineOwner

# Build into its own target folder: cargo links in place, and the running exe
# locks target\release (its deps\ hard link included), so building there fails
# while the dashboard runs. A failed build leaves the running dashboard alone.
# Cargo writes progress to stderr: under 'Stop' a caller's 2>&1 would turn each
# line into a terminating error, so cargo runs through cmd with 'Continue'.
$dashboardExe = [System.IO.Path]::GetFullPath((Join-Path $dashboardPath 'target\release\bsgo-dashboard.exe'))
$stagingTarget = Join-Path $dashboardPath 'target\staging'
$stagedExe = Join-Path $stagingTarget 'release\bsgo-dashboard.exe'
Push-Location -LiteralPath $dashboardPath
try {
    $ErrorActionPreference = 'Continue'
    & cmd.exe /d /c "cargo build --release --target-dir `"$stagingTarget`" 2>&1" | ForEach-Object { "$_" }
    $built = $LASTEXITCODE
} finally {
    $ErrorActionPreference = 'Stop'
    Pop-Location
}
if ($built -ne 0 -or -not (Test-Path -LiteralPath $stagedExe)) {
    Write-Output "Not restarting: cargo build --release failed (exit $built)."
    exit 3
}

# A routine may have started during the build.
Assert-NoRoutineOwner

# The wingman agent's MCP server (`wingman-mcp`) runs this exe too: it keeps the old build until the agent ends.
$launchers = @(Get-CimInstance Win32_Process -Filter "Name='bsgo-dashboard.exe'" |
    Where-Object { $_.ExecutablePath -and [System.IO.Path]::GetFullPath($_.ExecutablePath) -eq $dashboardExe -and
                   $_.CommandLine -notmatch 'wingman-mcp' })
$panelApp = (Resolve-Path (Join-Path $workspacePath 'wingman-app/desktop/build/compose/binaries/main/app/Wingman') -ErrorAction SilentlyContinue).Path
$panels = @(Get-CimInstance Win32_Process -Filter "Name='Wingman.exe'" |
    Where-Object { $panelApp -and $_.ExecutablePath -like "$panelApp*" })
foreach ($process in $launchers + $panels) {
    Stop-Process -Id $process.ProcessId -Force -ErrorAction SilentlyContinue
}
foreach ($process in $launchers) {
    # Live 2026-12-20: with builds holding every core the stopped dashboard took over 10 s to go; its
    # exe was still locked, the old build stayed and the start found it still owning the workspace.
    Wait-Process -Id $process.ProcessId -Timeout 60 -ErrorAction SilentlyContinue
}
Write-Output "Stopped $($launchers.Count) launcher and $($panels.Count) panel processes."

# The new exe goes in by copy then rename, so a failed copy leaves the old exe whole.
# The old one is moved aside first: Windows renames an exe something still holds but
# does not replace it. Live 2026-12-20, twice: the stopped dashboard was gone, yet
# Move-Item -Force over its exe failed and the previous build started again.
$incoming = "$dashboardExe.new"
$outgoing = "$dashboardExe.old-$([Guid]::NewGuid().ToString('N'))"
try {
    New-Item -ItemType Directory -Path (Split-Path -Parent $dashboardExe) -Force | Out-Null
    Copy-Item -LiteralPath $stagedExe -Destination $incoming -Force
    if (Test-Path -LiteralPath $dashboardExe) { Move-Item -LiteralPath $dashboardExe -Destination $outgoing }
    Move-Item -LiteralPath $incoming -Destination $dashboardExe
    Write-Output "Installed the new build at $dashboardExe."
} catch {
    Write-Output "Could not install the new build ($($_.Exception.Message)); starting the previous one."
    if ((Test-Path -LiteralPath $outgoing) -and -not (Test-Path -LiteralPath $dashboardExe)) {
        Move-Item -LiteralPath $outgoing -Destination $dashboardExe
    }
} finally {
    Remove-Item -LiteralPath $incoming -Force -ErrorAction SilentlyContinue
    # One still held stays until the next restart clears it.
    Get-ChildItem -Path "$dashboardExe.old-*" -File | Remove-Item -Force -ErrorAction SilentlyContinue
}

# The shortcut's script waits 5 s for an early exit and reports failures itself.
# Start-Process (shell execute) hands it no handles: run directly, the dashboard it
# starts inherited this script's output pipe, and a caller capturing that output
# waited until the dashboard exited. WaitForExit, not -Wait: -Wait also waits for
# the dashboard it leaves running.
$starter = Start-Process -FilePath powershell.exe -WindowStyle Hidden -PassThru `
    -ArgumentList @('-NoProfile', '-ExecutionPolicy', 'Bypass', '-File', "`"$(Join-Path $PSScriptRoot 'start-dashboard.ps1')`"")
$starter.WaitForExit()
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
