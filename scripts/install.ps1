param(
    [switch]$Force,
    [switch]$AddToPath
)

$ErrorActionPreference = "Stop"

function Test-Truthy([string]$Value) {
    return $Value -match '^(1|true|yes)$'
}

$Repo = if ($env:AGENT_BOX_REPO) { $env:AGENT_BOX_REPO } else { "Maribbit/agent-box" }
$Version = if ($env:AGENT_BOX_VERSION) { $env:AGENT_BOX_VERSION } else { "latest" }
$InstallDir = if ($env:AGENT_BOX_INSTALL_DIR) { $env:AGENT_BOX_INSTALL_DIR } else { Join-Path $env:LOCALAPPDATA "agent-box\bin" }
$ForceInstall = $Force.IsPresent -or (Test-Truthy $env:AGENT_BOX_FORCE)
$ShouldAddToPath = $AddToPath.IsPresent -or (Test-Truthy $env:AGENT_BOX_ADD_TO_PATH)
$CurrentVersion = if ($env:AGENT_BOX_CURRENT_VERSION) { $env:AGENT_BOX_CURRENT_VERSION } else { "" }

function Write-Log([string]$Message) {
    Write-Host "[agent-box-install] $Message"
}

function Fail([string]$Message) {
    Write-Error "[agent-box-install] ERROR: $Message"
    exit 1
}

$Arch = [System.Runtime.InteropServices.RuntimeInformation]::OSArchitecture
switch ($Arch) {
    "X64" { $Target = "x86_64-pc-windows-msvc" }
    default { Fail "Unsupported Windows CPU architecture: $Arch (supported: X64)" }
}

if ($Version -eq "latest") {
    $ApiUrl = "https://api.github.com/repos/$Repo/releases/latest"
    $Release = Invoke-RestMethod -Uri $ApiUrl -UseBasicParsing
    $Tag = $Release.tag_name
    if (-not $Tag) {
        Fail "Could not resolve latest release tag from $ApiUrl"
    }
} elseif ($Version.StartsWith("v") -or $Version.StartsWith("V")) {
    $Tag = "v" + $Version.Substring(1)
} else {
    $Tag = "v$Version"
}

$ExeDest = Join-Path $InstallDir "agent-box.exe"
$TagPlain = $Tag.TrimStart("v", "V")

if (-not $CurrentVersion -and (Test-Path $ExeDest)) {
    try {
        $RawVer = & $ExeDest --version 2>$null
        if ($RawVer) {
            $Parts = ($RawVer.ToString().Trim()) -split "\s+"
            if ($Parts.Length -ge 2) {
                $CurrentVersion = $Parts[1]
            }
        }
    } catch {
        # Ignore version probe failure and proceed with install.
    }
}
$CurrentPlain = $CurrentVersion.Trim().TrimStart("v", "V")

if (-not $ForceInstall -and $CurrentPlain -and ($CurrentPlain -eq $TagPlain)) {
    Write-Log "Already up to date ($Tag)."
    exit 0
}

$Archive = "agent-box-$Tag-$Target.zip"
$BaseUrl = "https://github.com/$Repo/releases/download/$Tag"
$TmpDir = Join-Path ([System.IO.Path]::GetTempPath()) ("agent-box-install-" + [Guid]::NewGuid().ToString("N"))
New-Item -ItemType Directory -Path $TmpDir -Force | Out-Null

try {
    $ArchivePath = Join-Path $TmpDir $Archive
    $SumsPath = Join-Path $TmpDir "SHA256SUMS"

    Write-Log "Downloading $Archive ($Tag)..."
    Invoke-WebRequest -Uri "$BaseUrl/$Archive" -OutFile $ArchivePath -UseBasicParsing
    Invoke-WebRequest -Uri "$BaseUrl/SHA256SUMS" -OutFile $SumsPath -UseBasicParsing

    Write-Log "Verifying SHA-256 checksum..."
    $Pattern = "\s$([regex]::Escape($Archive))$"
    $ExpectedLine = Get-Content $SumsPath | Where-Object { $_ -match $Pattern } | Select-Object -First 1
    if (-not $ExpectedLine) {
        Fail "Checksum entry for $Archive not found in SHA256SUMS"
    }
    $ExpectedHash = ($ExpectedLine -split "\s+")[0].ToLowerInvariant()
    $ActualHash = (Get-FileHash -Path $ArchivePath -Algorithm SHA256).Hash.ToLowerInvariant()
    if ($ActualHash -ne $ExpectedHash) {
        Fail "SHA-256 mismatch for $Archive (expected $ExpectedHash, got $ActualHash)"
    }

    Write-Log "Installing to $ExeDest..."
    New-Item -ItemType Directory -Path $InstallDir -Force | Out-Null
    Expand-Archive -Path $ArchivePath -DestinationPath $TmpDir -Force
    $ExeSource = Join-Path $TmpDir "agent-box.exe"
    if (-not (Test-Path $ExeSource)) {
        Fail "agent-box.exe not found inside $Archive"
    }

    try {
        Move-Item -Path $ExeSource -Destination $ExeDest -Force
    } catch {
        # Running executable on Windows cannot be overwritten directly; rename it to `.old` first.
        if (Test-Path $ExeDest) {
            $BackupPath = "$ExeDest.old"
            if (Test-Path $BackupPath) {
                Remove-Item -Path $BackupPath -Force -ErrorAction SilentlyContinue
            }
            Rename-Item -Path $ExeDest -NewName "agent-box.exe.old" -Force
        }
        Move-Item -Path $ExeSource -Destination $ExeDest -Force
    }

    $InstalledVersion = & $ExeDest --version
    Write-Log "Installed successfully: $InstalledVersion"

    $UserPath = [Environment]::GetEnvironmentVariable("Path", "User")
    $NormInstall = $InstallDir.TrimEnd("\").ToLowerInvariant()
    $PathEntries = if ($UserPath) { $UserPath.Split(";") | Where-Object { $_ -ne "" } } else { @() }
    $AlreadyInPath = $PathEntries | Where-Object { $_.TrimEnd("\").ToLowerInvariant() -eq $NormInstall }

    if (-not $AlreadyInPath) {
        if ($ShouldAddToPath) {
            $NewPath = (@($PathEntries) + $InstallDir) -join ";"
            [Environment]::SetEnvironmentVariable("Path", $NewPath, "User")
            Write-Log "Added $InstallDir to your User PATH (restart your terminal to apply)."
        } else {
            Write-Log "NOTE: $InstallDir is not in your User PATH. Re-run with -AddToPath or run:"
            Write-Host "  `$p = [Environment]::GetEnvironmentVariable('Path', 'User')"
            Write-Host "  [Environment]::SetEnvironmentVariable('Path', `"`$p;$InstallDir`", 'User')"
        }
    }

    Write-Log "Run 'agent-box doctor' to verify your Windows Job Object environment."
} finally {
    if (Test-Path $TmpDir) {
        Remove-Item -Path $TmpDir -Recurse -Force -ErrorAction SilentlyContinue
    }
}
