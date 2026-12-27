$ErrorActionPreference = "Stop"

$Repo = if ($env:AGENT_BOX_REPO) { $env:AGENT_BOX_REPO } else { "Maribbit/agent-box" }
$Version = if ($env:AGENT_BOX_VERSION) { $env:AGENT_BOX_VERSION } else { "latest" }
$InstallDir = if ($env:AGENT_BOX_INSTALL_DIR) { $env:AGENT_BOX_INSTALL_DIR } else { Join-Path $env:LOCALAPPDATA "agent-box\bin" }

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
} elseif ($Version.StartsWith("v")) {
    $Tag = $Version
} else {
    $Tag = "v$Version"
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

    Write-Log "Installing to $InstallDir\agent-box.exe..."
    New-Item -ItemType Directory -Path $InstallDir -Force | Out-Null
    Expand-Archive -Path $ArchivePath -DestinationPath $TmpDir -Force
    $ExeSource = Join-Path $TmpDir "agent-box.exe"
    if (-not (Test-Path $ExeSource)) {
        Fail "agent-box.exe not found inside $Archive"
    }
    $ExeDest = Join-Path $InstallDir "agent-box.exe"
    Move-Item -Path $ExeSource -Destination $ExeDest -Force

    $InstalledVersion = & $ExeDest --version
    Write-Log "Installed successfully: $InstalledVersion"

    $UserPath = [Environment]::GetEnvironmentVariable("Path", "User")
    $PathEntries = if ($UserPath) { $UserPath.Split(";") } else { @() }
    if (-not ($PathEntries -contains $InstallDir)) {
        Write-Log "NOTE: $InstallDir is not in your User PATH. Add it with:"
        Write-Host "  `$p = [Environment]::GetEnvironmentVariable('Path', 'User')"
        Write-Host "  [Environment]::SetEnvironmentVariable('Path', `"`$p;$InstallDir`", 'User')"
    }

    Write-Log "Run 'agent-box doctor' to verify your Windows Job Object environment."
} finally {
    if (Test-Path $TmpDir) {
        Remove-Item -Path $TmpDir -Recurse -Force -ErrorAction SilentlyContinue
    }
}
