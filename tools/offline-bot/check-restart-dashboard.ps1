# Check restart-dashboard.ps1 the way it used to fail: with this workspace's
# dashboard running (its exe locked) and the caller capturing stderr (2>&1).
# Passes when the restart exits 0, a new dashboard process from the freshly built
# exe answers at the listener's URL, and the exe on disk is the staged build.
# Restarts this workspace's dashboard; sends nothing to the game.
$ErrorActionPreference = 'Stop'
$workspacePath = (Resolve-Path (Join-Path $PSScriptRoot '../..')).Path
$listener = Join-Path $workspacePath 'logs/mining/dashboard-launcher/listener.json'
$dashboardExe = Join-Path $workspacePath 'dashboard\target\release\bsgo-dashboard.exe'
$stagedExe = Join-Path $workspacePath 'dashboard\target\staging\release\bsgo-dashboard.exe'

function Read-Listener { Get-Content -LiteralPath $listener -Raw | ConvertFrom-Json }
function Fail([string]$why) { Write-Output "FAIL: $why"; exit 1 }

if (-not (Test-Path -LiteralPath $listener)) { Fail "no dashboard has run in this workspace ($listener)" }
$before = Read-Listener
try { $null = Invoke-RestMethod -Uri ($before.url + 'api/startup') -TimeoutSec 3 } catch { Fail "the dashboard at $($before.url) is not running" }
Write-Output "Before: pid $($before.pid) at $($before.url)"

# A job captures the restart's output through a pipe, as a caller's 2>&1 does; a
# restart that hands that pipe to the dashboard it starts never returns.
$job = Start-Job -ArgumentList (Join-Path $PSScriptRoot 'restart-dashboard.ps1') -ScriptBlock {
    param($script)
    $lines = & powershell.exe -NoProfile -ExecutionPolicy Bypass -File $script 2>&1 | ForEach-Object { "$_" }
    @{ code = $LASTEXITCODE; lines = $lines }
}
if (-not (Wait-Job $job -Timeout 300)) {
    Stop-Job $job
    Fail 'restart-dashboard.ps1 did not return within 300 s while its output was captured'
}
$result = Receive-Job $job
Remove-Job $job
$code, $output = $result.code, $result.lines
$output | Select-Object -Last 4 | ForEach-Object { "  restart: $_" }
if ($code -ne 0) { Fail "restart-dashboard.ps1 exited $code" }
if (-not (Test-Path -LiteralPath $dashboardExe)) { Fail "no exe at $dashboardExe" }
if ((Get-FileHash $dashboardExe).Hash -ne (Get-FileHash $stagedExe).Hash) { Fail 'the installed exe is not the staged build' }
$after = Read-Listener
if ($after.pid -eq $before.pid) { Fail "the dashboard was not restarted (pid $($after.pid))" }
$process = Get-CimInstance Win32_Process -Filter "ProcessId=$($after.pid)"
if (-not $process -or [System.IO.Path]::GetFullPath($process.ExecutablePath) -ne [System.IO.Path]::GetFullPath($dashboardExe)) {
    Fail "pid $($after.pid) is not running $dashboardExe"
}
$startup = Invoke-RestMethod -Uri ($after.url + 'api/startup') -TimeoutSec 3
Write-Output "PASS: pid $($before.pid) -> $($after.pid), $($after.url) answers phase=$($startup.phase)"
exit 0
