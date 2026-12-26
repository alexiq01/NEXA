# Build release binaries and package dist\nexa-v<version>-x86_64-pc-windows-msvc.zip
$ErrorActionPreference = "Stop"
Set-Location (Join-Path $PSScriptRoot "..")

$version = (Select-String -Path Cargo.toml -Pattern '^version = "([^"]+)"').Matches[0].Groups[1].Value
$target = "x86_64-pc-windows-msvc"
cargo build --release -p nexa-cli
if ($LASTEXITCODE -ne 0) { throw "cargo build failed" }

$stage = "dist\stage-$target"
if (Test-Path $stage) { Remove-Item -Recurse -Force $stage }
New-Item -ItemType Directory -Force -Path "$stage\examples" | Out-Null
Copy-Item target\release\nexac.exe, target\release\nexa.exe $stage
Copy-Item README.md, LICENSE $stage
Copy-Item examples\hello.nx "$stage\examples"

$asset = "nexa-v$version-$target.zip"
Compress-Archive -Path "$stage\*" -DestinationPath "dist\$asset" -Force
Remove-Item -Recurse -Force $stage
Write-Host "packaged dist\$asset"
