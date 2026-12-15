[CmdletBinding()]
param(
    [switch]$SkipRustBuild,
    [switch]$SkipExtensionBuild
)

$ErrorActionPreference = "Stop"
$RepoRoot = Split-Path -Parent $PSScriptRoot

function Find-InnoSetupCompiler {
    $cmd = Get-Command "ISCC.exe" -ErrorAction SilentlyContinue
    if ($cmd) {
        return $cmd.Source
    }

    $candidates = @(
        "${env:ProgramFiles(x86)}\Inno Setup 6\ISCC.exe",
        "${env:ProgramFiles}\Inno Setup 6\ISCC.exe",
        "${env:LOCALAPPDATA}\Programs\Inno Setup 6\ISCC.exe"
    )
    foreach ($candidate in $candidates) {
        if ($candidate -and (Test-Path $candidate)) {
            return $candidate
        }
    }
    return $null
}

Push-Location $RepoRoot
try {
    if (-not $SkipRustBuild) {
        Write-Host "==> Building Rust workspace (release)..."
        & cargo build --workspace --release
        if ($LASTEXITCODE -ne 0) {
            throw "cargo build --workspace --release failed with exit code $LASTEXITCODE"
        }
    }

    $ReleaseDir = Join-Path $RepoRoot "target\release"
    $RequiredBinaries = @(
        "blocker-svc.exe",
        "blocker-ui.exe",
        "blocker-nmh.exe",
        "blocker-watchdog.exe",
        "blocker-ctl.exe"
    )
    foreach ($bin in $RequiredBinaries) {
        $binPath = Join-Path $ReleaseDir $bin
        if (-not (Test-Path $binPath)) {
            throw "Missing required release binary: $binPath"
        }
    }

    if (-not $SkipExtensionBuild) {
        $ExtensionDir = Join-Path $RepoRoot "extension"
        $NodeModulesDir = Join-Path $ExtensionDir "node_modules"
        if (-not (Test-Path $NodeModulesDir)) {
            Write-Host "==> Installing extension npm dependencies..."
            if (Test-Path (Join-Path $ExtensionDir "package-lock.json")) {
                & npm --prefix $ExtensionDir ci
            } else {
                & npm --prefix $ExtensionDir install
            }
            if ($LASTEXITCODE -ne 0) {
                throw "npm dependency installation failed with exit code $LASTEXITCODE"
            }
        }

        Write-Host "==> Building browser extension targets..."
        & node (Join-Path $ExtensionDir "build.mjs")
        if ($LASTEXITCODE -ne 0) {
            throw "node extension/build.mjs failed with exit code $LASTEXITCODE"
        }
    }

    $SignedDir = Join-Path $RepoRoot "extension\dist\signed"
    $SignedXpi = Join-Path $SignedDir "deadbolt.xpi"
    $GeckoDistDir = Join-Path $RepoRoot "extension\dist\gecko-mv2"

    if (-not (Test-Path $SignedXpi)) {
        if (-not [string]::IsNullOrWhiteSpace($env:AMO_JWT_ISSUER) -and -not [string]::IsNullOrWhiteSpace($env:AMO_JWT_SECRET)) {
            if (-not (Test-Path $GeckoDistDir)) {
                throw "Missing Gecko extension build directory for signing: $GeckoDistDir"
            }
            New-Item -ItemType Directory -Force -Path $SignedDir | Out-Null
            Write-Host "==> Signing Gecko extension via AMO (web-ext sign --channel unlisted)..."
            & npx web-ext sign --channel unlisted --source-dir $GeckoDistDir --artifacts-dir $SignedDir --api-key $env:AMO_JWT_ISSUER --api-secret $env:AMO_JWT_SECRET
            if ($LASTEXITCODE -ne 0) {
                throw "npx web-ext sign failed with exit code $LASTEXITCODE"
            }

            $producedXpi = Get-ChildItem -Path $SignedDir -Filter "*.xpi" |
                Sort-Object LastWriteTime -Descending |
                Select-Object -First 1
            if (-not $producedXpi) {
                throw "web-ext sign completed but no .xpi artifact was found in $SignedDir"
            }
            if ($producedXpi.FullName -ne $SignedXpi) {
                Copy-Item -Force $producedXpi.FullName $SignedXpi
            }
            Write-Host "==> Signed extension staged at: $SignedXpi"
        } else {
            Write-Warning "Signed Gecko extension not found at '$SignedXpi'."
            Write-Host "To produce the installer, either:"
            Write-Host "  1. Place your signed .xpi at: $SignedXpi"
            Write-Host "  2. Or set AMO_JWT_ISSUER and AMO_JWT_SECRET and re-run this script to sign via 'npx web-ext sign --channel unlisted'."
            return
        }
    }

    $IsccExe = Find-InnoSetupCompiler
    if (-not $IsccExe) {
        Write-Warning "Inno Setup 6 compiler (ISCC.exe) was not found in PATH or Program Files."
        Write-Host "To compile the single-executable installer:"
        Write-Host "  1. Install Inno Setup 6 (e.g. 'winget install JRSoftware.InnoSetup' or from https://jrsoftware.org/isinfo.php)"
        Write-Host "  2. Re-run: .\scripts\build-installer.ps1"
        Write-Host "     Or run: `"${env:ProgramFiles(x86)}\Inno Setup 6\ISCC.exe`" installer\deadbolt.iss"
        return
    }

    $DistDir = Join-Path $RepoRoot "dist"
    New-Item -ItemType Directory -Force -Path $DistDir | Out-Null

    $IssPath = Join-Path $RepoRoot "installer\deadbolt.iss"
    Write-Host "==> Compiling installer with ISCC.exe ($IsccExe)..."
    & $IsccExe $IssPath
    if ($LASTEXITCODE -ne 0) {
        throw "ISCC.exe failed with exit code $LASTEXITCODE"
    }

    $SetupExe = Join-Path $DistDir "Deadbolt-Setup.exe"
    if (-not (Test-Path $SetupExe)) {
        throw "Installer compilation completed, but expected output was not found: $SetupExe"
    }

    $SetupHash = (Get-FileHash $SetupExe -Algorithm SHA256).Hash.ToLowerInvariant()
    Write-Host "==> Installer built successfully: $SetupExe"
    Write-Host "==> SHA-256: $SetupHash"
} finally {
    Pop-Location
}
