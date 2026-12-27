param(
    [switch]$Purge,
    [switch]$Force
)

$ErrorActionPreference = "Stop"

function Test-Truthy([string]$Value) {
    return $Value -match '^(1|true|yes)$'
}

function Write-Log([string]$Message) {
    Write-Host "[agent-box-uninstall] $Message"
}

function Fail([string]$Message) {
    Write-Error "[agent-box-uninstall] ERROR: $Message"
    exit 1
}

$ShouldPurge = $Purge.IsPresent -or (Test-Truthy $env:AGENT_BOX_PURGE)
$ShouldForce = $Force.IsPresent -or (Test-Truthy $env:AGENT_BOX_FORCE)

$BaseLocalDir = if ($env:AGENT_BOX_LOCAL_DIR) { $env:AGENT_BOX_LOCAL_DIR } else { Join-Path $env:LOCALAPPDATA "agent-box" }
$InstallDir = if ($env:AGENT_BOX_INSTALL_DIR) { $env:AGENT_BOX_INSTALL_DIR } else { Join-Path $BaseLocalDir "bin" }
$RuntimeDir = if ($env:AGENT_BOX_RUNTIME_DIR) { $env:AGENT_BOX_RUNTIME_DIR } else { Join-Path $BaseLocalDir "run" }
$ConfigDir = if ($env:AGENT_BOX_CONFIG_DIR) { $env:AGENT_BOX_CONFIG_DIR } else { Join-Path $env:APPDATA "agent-box" }

$BinPath = Join-Path $InstallDir "agent-box.exe"
$OldBinPath = "$BinPath.old"

# Safety check for active sessions
$ActiveFound = $false
if (Test-Path $BinPath) {
    try {
        $StatusRaw = & $BinPath status --json 2>$null
        if ($StatusRaw) {
            $StatusObj = $StatusRaw | ConvertFrom-Json
            if ($StatusObj.sessions -and $StatusObj.sessions.Count -gt 0) {
                $ActiveFound = $true
            }
        }
    } catch {
        # Fallback to checking runtime metadata directory below.
    }
}
if (-not $ActiveFound -and (Test-Path $RuntimeDir)) {
    $MetaFiles = Get-ChildItem -Path $RuntimeDir -Filter "*.json" -File -ErrorAction SilentlyContinue
    if ($MetaFiles -and $MetaFiles.Count -gt 0) {
        $ActiveFound = $true
    }
}

if ($ActiveFound -and -not $ShouldForce) {
    Fail "Active agent-box session(s) detected. Stop them with 'agent-box kill <name>' or re-run with -Force."
}

if (Test-Path $BinPath) {
    Remove-Item -Path $BinPath -Force
    Write-Log "Removed binary: $BinPath"
} else {
    Write-Log "Binary not found (already removed?): $BinPath"
}

if (Test-Path $OldBinPath) {
    Remove-Item -Path $OldBinPath -Force -ErrorAction SilentlyContinue
    Write-Log "Removed backup binary: $OldBinPath"
}

if ((Test-Path $InstallDir) -and -not (Get-ChildItem -Path $InstallDir -Force -ErrorAction SilentlyContinue)) {
    Remove-Item -Path $InstallDir -Force
}

if (Test-Path $RuntimeDir) {
    Remove-Item -Path $RuntimeDir -Recurse -Force
    Write-Log "Removed runtime directory: $RuntimeDir"
}

if ((Test-Path $BaseLocalDir) -and -not (Get-ChildItem -Path $BaseLocalDir -Force -ErrorAction SilentlyContinue)) {
    Remove-Item -Path $BaseLocalDir -Force
}

# Remove InstallDir from User PATH cleanly
if (-not $env:AGENT_BOX_SKIP_PATH_EDIT) {
    $UserPath = [Environment]::GetEnvironmentVariable("Path", "User")
    if ($UserPath) {
        $NormInstall = $InstallDir.TrimEnd("\").ToLowerInvariant()
        $Entries = $UserPath.Split(";") | Where-Object { $_ -ne "" }
        $Filtered = @($Entries | Where-Object { $_.TrimEnd("\").ToLowerInvariant() -ne $NormInstall })
        if ($Filtered.Count -lt $Entries.Count) {
            [Environment]::SetEnvironmentVariable("Path", ($Filtered -join ";"), "User")
            Write-Log "Removed $InstallDir from your User PATH."
        }
    }
}

if ($ShouldPurge) {
    if (Test-Path $ConfigDir) {
        Remove-Item -Path $ConfigDir -Recurse -Force
        Write-Log "Removed configuration directory: $ConfigDir"
    } else {
        Write-Log "Configuration directory not found: $ConfigDir"
    }
} else {
    if (Test-Path $ConfigDir) {
        Write-Log "Kept configuration directory: $ConfigDir (pass -Purge to remove)"
    }
}

Write-Log "Uninstall complete. Remember to remove any aliases/functions from your PowerShell `$PROFILE if added."
