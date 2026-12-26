# NEXA installer for Windows (PowerShell).
#
#   irm https://raw.githubusercontent.com/alexiq01/NEXA/main/install.ps1 | iex
#
# Environment overrides:
#   $env:NEXA_VERSION       release to install, e.g. v0.1.0 (default: latest)
#   $env:NEXA_INSTALL_DIR   where nexac.exe/nexa.exe go
#                           (default: $env:LOCALAPPDATA\NEXA\bin)
#   $env:NEXA_DOWNLOAD_BASE base URL containing the assets (mirrors/tests)
$ErrorActionPreference = "Stop"

$Repo = "alexiq01/NEXA"
$InstallDir = if ($env:NEXA_INSTALL_DIR) { $env:NEXA_INSTALL_DIR } else { Join-Path $env:LOCALAPPDATA "NEXA\bin" }
$Target = "x86_64-pc-windows-msvc"

$Version = $env:NEXA_VERSION
if (-not $Version -and -not $env:NEXA_DOWNLOAD_BASE) {
    $release = Invoke-RestMethod "https://api.github.com/repos/$Repo/releases/latest"
    $Version = $release.tag_name
}
if (-not $Version) { $Version = "v0.1.0" }
if (-not $Version.StartsWith("v")) { $Version = "v$Version" }

$Asset = "nexa-$Version-$Target.zip"
$Base = if ($env:NEXA_DOWNLOAD_BASE) { $env:NEXA_DOWNLOAD_BASE } else { "https://github.com/$Repo/releases/download/$Version" }

$Tmp = Join-Path ([System.IO.Path]::GetTempPath()) ([System.IO.Path]::GetRandomFileName())
New-Item -ItemType Directory -Path $Tmp | Out-Null
try {
    Write-Host "Downloading $Asset ..."
    $ZipPath = Join-Path $Tmp $Asset
    Invoke-WebRequest "$Base/$Asset" -OutFile $ZipPath

    # Verify checksum when SHA256SUMS is published alongside the asset.
    try {
        $SumsPath = Join-Path $Tmp "SHA256SUMS"
        Invoke-WebRequest "$Base/SHA256SUMS" -OutFile $SumsPath
        $line = Get-Content $SumsPath | Where-Object { $_ -match [regex]::Escape($Asset) } | Select-Object -First 1
        if ($line) {
            $expected = ($line -split '\s+')[0].ToLower()
            $actual = (Get-FileHash $ZipPath -Algorithm SHA256).Hash.ToLower()
            if ($actual -ne $expected) {
                throw "Checksum mismatch for $Asset (expected $expected, got $actual)"
            }
            Write-Host "Checksum verified."
        } else {
            Write-Warning "$Asset not listed in SHA256SUMS; skipping verification"
        }
    } catch [System.Net.WebException] {
        Write-Warning "No SHA256SUMS found; skipping checksum verification"
    }

    $Extract = Join-Path $Tmp "extract"
    Expand-Archive -Path $ZipPath -DestinationPath $Extract
    New-Item -ItemType Directory -Force -Path $InstallDir | Out-Null
    foreach ($bin in @("nexac.exe", "nexa.exe")) {
        $found = Get-ChildItem -Path $Extract -Recurse -Filter $bin | Select-Object -First 1
        if (-not $found) { throw "$bin not found in $Asset" }
        Copy-Item $found.FullName (Join-Path $InstallDir $bin) -Force
    }

    Write-Host "Installed NEXA $Version to $InstallDir"
    if (($env:PATH -split ';') -notcontains $InstallDir) {
        Write-Host ""
        Write-Host "Add it to your PATH for this session:"
        Write-Host "  `$env:PATH = `"$InstallDir;`$env:PATH`""
        Write-Host "Or permanently (current user):"
        Write-Host "  [Environment]::SetEnvironmentVariable('PATH', `"$InstallDir;`" + [Environment]::GetEnvironmentVariable('PATH','User'), 'User')"
    }
    Write-Host ""
    Write-Host "Verify:  nexac version"
    Write-Host "Try:     nexac init hello; cd hello; nexac run"
} finally {
    Remove-Item -Recurse -Force $Tmp -ErrorAction SilentlyContinue
}
