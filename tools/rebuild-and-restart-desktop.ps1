param(
    [int]$DelaySeconds = 0,
    [string]$LogPath = (Join-Path $env:TEMP 'cursor-byok-rebuild-and-restart.log')
)

$ErrorActionPreference = 'Stop'

$repoRoot = [System.IO.Path]::GetFullPath((Join-Path $PSScriptRoot '..'))
$desktopDir = Join-Path $repoRoot 'apps\desktop'
$targetDir = Join-Path $repoRoot 'target'
$releaseDir = Join-Path $targetDir 'release'
$exePath = Join-Path $releaseDir 'cursor-byok-desktop.exe'
$stagedExePath = Join-Path $releaseDir 'cursor-byok-desktop.running.exe'
$depsExePath = Join-Path $releaseDir 'deps\cursor_byok_desktop.exe'
$stagedDepsExePath = Join-Path $releaseDir 'deps\cursor_byok_desktop.running.exe'
$restartScript = Join-Path $PSScriptRoot 'restart-desktop.ps1'

function Write-Log {
    param([string]$Message)
    $line = "[{0}] {1}" -f (Get-Date -Format 'yyyy-MM-dd HH:mm:ss'), $Message
    Write-Host $line
    Add-Content -LiteralPath $LogPath -Value $line -Encoding UTF8
}

function Stage-Binary {
    param(
        [string]$Source,
        [string]$Staged
    )
    if (-not (Test-Path -LiteralPath $Source)) {
        return $false
    }
    if (Test-Path -LiteralPath $Staged) {
        try {
            Remove-Item -LiteralPath $Staged -Force -ErrorAction Stop
        } catch {
            Write-Log "Existing staged binary is in use ($Staged); leaving $Source untouched."
            return $false
        }
    }
    Move-Item -LiteralPath $Source -Destination $Staged -Force
    Write-Log "Staged running binary: $Source -> $Staged"
    return $true
}

function Restore-Binary {
    param(
        [string]$Source,
        [string]$Staged,
        [bool]$WasStaged
    )
    if ($WasStaged -and (Test-Path -LiteralPath $Staged) -and -not (Test-Path -LiteralPath $Source)) {
        try {
            Move-Item -LiteralPath $Staged -Destination $Source -Force
            Write-Log "Restored original binary after failed build: $Staged -> $Source"
        } catch {
            Write-Log "WARNING: Could not restore $Staged -> $Source ($($_.Exception.Message))"
        }
    }
}

Set-Content -LiteralPath $LogPath -Value '' -Encoding UTF8
Write-Log "Starting release rebuild and restart (repo=$repoRoot)"

if (-not (Test-Path -LiteralPath $restartScript)) {
    Write-Log "ERROR: Restart helper not found: $restartScript"
    exit 1
}

$stagedMain = $false
$stagedDeps = $false
$previousCargoTargetDir = $env:CARGO_TARGET_DIR
$buildSucceeded = $false

try {
    $stagedMain = Stage-Binary -Source $exePath -Staged $stagedExePath
    $stagedDeps = Stage-Binary -Source $depsExePath -Staged $stagedDepsExePath

    $env:CARGO_TARGET_DIR = $targetDir
    Write-Log "Building release executable with CARGO_TARGET_DIR=$targetDir"

    Push-Location -LiteralPath $desktopDir
    try {
        $prevErrorAction = $ErrorActionPreference
        $ErrorActionPreference = 'Continue'
        try {
            & npm.cmd run tauri:build -- --no-bundle 2>&1 | ForEach-Object {
                $text = $_.ToString()
                Write-Host $text
                Add-Content -LiteralPath $LogPath -Value $text -Encoding UTF8
            }
            $buildExitCode = $LASTEXITCODE
        } finally {
            $ErrorActionPreference = $prevErrorAction
        }
    } finally {
        Pop-Location
    }

    if ($buildExitCode -ne 0) {
        Write-Log "ERROR: Build failed with exit code $buildExitCode; keeping current BYOK running."
        Restore-Binary -Source $exePath -Staged $stagedExePath -WasStaged $stagedMain
        Restore-Binary -Source $depsExePath -Staged $stagedDepsExePath -WasStaged $stagedDeps
        exit $buildExitCode
    }

    if (-not (Test-Path -LiteralPath $exePath)) {
        Write-Log "ERROR: Build completed without producing $exePath; keeping current BYOK running."
        Restore-Binary -Source $exePath -Staged $stagedExePath -WasStaged $stagedMain
        Restore-Binary -Source $depsExePath -Staged $stagedDepsExePath -WasStaged $stagedDeps
        exit 1
    }

    $newInfo = Get-Item -LiteralPath $exePath
    Write-Log "Build succeeded: $exePath ($($newInfo.Length) bytes, updated $($newInfo.LastWriteTime))"
    $buildSucceeded = $true
} finally {
    if ($null -eq $previousCargoTargetDir) {
        Remove-Item Env:CARGO_TARGET_DIR -ErrorAction SilentlyContinue
    } else {
        $env:CARGO_TARGET_DIR = $previousCargoTargetDir
    }
}

if ($buildSucceeded) {
    Write-Log "Closing running BYOK, cleaning up superseded binaries, and starting the new build..."
    & $restartScript -DelaySeconds $DelaySeconds -ExePath $exePath
    $restartExitCode = $LASTEXITCODE
    if ($restartExitCode -ne 0) {
        Write-Log "ERROR: Restart script failed with exit code $restartExitCode"
        exit $restartExitCode
    }
    Write-Log "Rebuild and restart completed successfully."
}
