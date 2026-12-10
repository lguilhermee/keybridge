param(
    [int]$DelaySeconds = 0,
    [string]$ExePath = (Join-Path $PSScriptRoot '..\target\release\cursor-byok-desktop.exe'),
    [string]$LogPath = (Join-Path $env:TEMP 'cursor-byok-restart.log'),
    [switch]$NoElevate,
    [switch]$Elevated
)

$ErrorActionPreference = 'Stop'

function Write-Log {
    param([string]$Message)
    $line = "[{0}] {1}" -f (Get-Date -Format 'yyyy-MM-dd HH:mm:ss'), $Message
    Write-Host $line
    Add-Content -LiteralPath $LogPath -Value $line -Encoding UTF8
}

function Get-ByokProcesses {
    @(Get-Process -ErrorAction SilentlyContinue | Where-Object {
        $_.ProcessName -eq 'cursor-byok-desktop' -or
        $_.ProcessName -eq 'cursor_byok_desktop' -or
        $_.ProcessName -eq 'cursor-byok-desktop.running'
    })
}

function Test-IsAdmin {
    $identity = [Security.Principal.WindowsIdentity]::GetCurrent()
    $principal = New-Object Security.Principal.WindowsPrincipal($identity)
    return $principal.IsInRole([Security.Principal.WindowsBuiltInRole]::Administrator)
}

$resolvedExe = [System.IO.Path]::GetFullPath($ExePath)
$releaseDir = Split-Path -Parent $resolvedExe
$stagedOldFiles = @(
    (Join-Path $releaseDir 'cursor-byok-desktop.running.exe'),
    (Join-Path $releaseDir 'deps\cursor_byok_desktop.running.exe')
)

if (-not $Elevated) {
    Set-Content -LiteralPath $LogPath -Value '' -Encoding UTF8
}
Write-Log "Restart requested for $resolvedExe (delay=${DelaySeconds}s, admin=$(Test-IsAdmin))"

if ($DelaySeconds -gt 0) {
    Start-Sleep -Seconds $DelaySeconds
}

if (-not (Test-Path -LiteralPath $resolvedExe)) {
    Write-Log "ERROR: Target executable not found: $resolvedExe"
    exit 1
}

$running = Get-ByokProcesses
if ($running.Count -gt 0) {
    Write-Log ("Closing existing process(es): " + (($running | ForEach-Object { "$($_.ProcessName)#$($_.Id)" }) -join ', '))
    foreach ($proc in $running) {
        try {
            if ($proc.MainWindowHandle -ne [IntPtr]::Zero) {
                $null = $proc.CloseMainWindow()
            }
        } catch {}
    }

    $deadline = (Get-Date).AddSeconds(3)
    while ((Get-Date) -lt $deadline) {
        if ((Get-ByokProcesses).Count -eq 0) { break }
        Start-Sleep -Milliseconds 200
    }

    $accessDenied = $false
    foreach ($proc in (Get-ByokProcesses)) {
        Write-Log "Force stopping $($proc.ProcessName)#$($proc.Id)"
        try {
            Stop-Process -Id $proc.Id -Force -ErrorAction Stop
        } catch {
            Write-Log "WARNING: Stop-Process failed for $($proc.ProcessName)#$($proc.Id): $($_.Exception.Message)"
            if ($_.Exception.Message -match 'Access is denied') {
                $accessDenied = $true
            }
        }
    }

    if ($accessDenied -and -not $NoElevate -and -not $Elevated -and -not (Test-IsAdmin)) {
        Write-Log "Existing process requires elevation; relaunching restart script as Administrator..."
        $argList = @(
            '-NoProfile',
            '-ExecutionPolicy', 'Bypass',
            '-File', "`"$PSCommandPath`"",
            '-ExePath', "`"$resolvedExe`"",
            '-LogPath', "`"$LogPath`"",
            '-Elevated'
        )
        try {
            $elevatedProc = Start-Process -FilePath 'powershell.exe' -Verb RunAs -ArgumentList $argList -Wait -PassThru
            exit $elevatedProc.ExitCode
        } catch {
            Write-Log "ERROR: Elevation was cancelled or failed: $($_.Exception.Message)"
            exit 1
        }
    }

    $waitDeadline = (Get-Date).AddSeconds(5)
    while ((Get-Date) -lt $waitDeadline) {
        if ((Get-ByokProcesses).Count -eq 0) { break }
        Start-Sleep -Milliseconds 200
    }

    $remaining = Get-ByokProcesses
    if ($remaining.Count -gt 0) {
        $ids = ($remaining | ForEach-Object { "$($_.ProcessName)#$($_.Id)" }) -join ', '
        Write-Log "ERROR: Existing process(es) could not be stopped ($ids). Run from an elevated terminal or quit Keybridge from the tray first."
        exit 1
    }
}

foreach ($stagedOld in $stagedOldFiles) {
    if (Test-Path -LiteralPath $stagedOld) {
        $rmDeadline = (Get-Date).AddSeconds(5)
        while ((Test-Path -LiteralPath $stagedOld) -and (Get-Date) -lt $rmDeadline) {
            try {
                Remove-Item -LiteralPath $stagedOld -Force -ErrorAction Stop
                Write-Log "Removed superseded executable: $stagedOld"
                break
            } catch {
                Start-Sleep -Milliseconds 250
            }
        }
    }
}

Write-Log "Launching $resolvedExe"
$started = Start-Process -FilePath $resolvedExe -WorkingDirectory $releaseDir -PassThru
Write-Log "Started cursor-byok-desktop PID $($started.Id)"

$readyDeadline = (Get-Date).AddSeconds(15)
$listening = @()
while ((Get-Date) -lt $readyDeadline) {
    if ($started.HasExited) {
        Write-Log "ERROR: New process exited early with code $($started.ExitCode)"
        exit 1
    }
    $listening = @(Get-NetTCPConnection -OwningProcess $started.Id -State Listen -ErrorAction SilentlyContinue)
    if ($listening.Count -gt 0) {
        break
    }
    Start-Sleep -Milliseconds 250
}

if ($listening.Count -gt 0) {
    $ports = ($listening | ForEach-Object { "$($_.LocalAddress):$($_.LocalPort)" }) -join ', '
    Write-Log "Ready: PID $($started.Id) listening on $ports"
} else {
    Write-Log "WARNING: PID $($started.Id) is running but no listening port detected within 15s"
}
