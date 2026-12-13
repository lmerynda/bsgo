$ErrorActionPreference = 'Stop'
$errorLog = $null
try {
    $workspacePath = (Resolve-Path (Join-Path $PSScriptRoot '../..')).Path
    $exePath = Join-Path $workspacePath 'dashboard/target/release/bsgo-dashboard.exe'
    $logDirectory = Join-Path $workspacePath 'logs/mining/dashboard-launcher'
    New-Item -ItemType Directory -Path $logDirectory -Force | Out-Null
    $launchId = [Guid]::NewGuid().ToString('N')
    $errorLog = Join-Path $logDirectory "$launchId.stderr.log"
    if (-not (Test-Path -LiteralPath $exePath)) {
        throw "The dashboard app is not built: $exePath. Build it with: cd dashboard; cargo build --release"
    }
    $helperProcess = Start-Process -FilePath $exePath -WorkingDirectory $workspacePath -WindowStyle Hidden -RedirectStandardOutput (Join-Path $logDirectory "$launchId.stdout.log") -RedirectStandardError $errorLog -PassThru
    # Without a cached handle ExitCode reads empty once the process is gone, so a
    # repeat launch (it reopens the panel and exits 0 at once) looked like a failure.
    $null = $helperProcess.Handle
    if ($helperProcess.WaitForExit(5000) -and $helperProcess.ExitCode -ne 0) {
        throw "The dashboard process exited with code $($helperProcess.ExitCode). Retry once; if it still fails, open the project in Codex."
    }
} catch {
    $startupError = $_.Exception.Message
    if ($errorLog) {
        try { Add-Content -LiteralPath $errorLog -Value $startupError } catch { }
    }
    $details = if ($errorLog) { "`nDetails: $errorLog" } else { "`nOpen this project in Codex to inspect the startup failure." }
    Add-Type -AssemblyName PresentationFramework
    [System.Windows.MessageBox]::Show("$startupError$details", 'Mining dashboard startup') | Out-Null
    exit 1
}
