# Build Lithium in release mode and launch it. Extra arguments go to the
# `lithium` binary, e.g. `.\start.ps1 --fly 0,0,-50 --exit-after 20 --bench`.
# Installs rustup if cargo is missing. Linux and macOS: start.sh.
$ErrorActionPreference = "Stop"
Set-Location $PSScriptRoot

$cargoBin = Join-Path $env:USERPROFILE ".cargo\bin"
if (Test-Path $cargoBin) { $env:PATH = "$cargoBin;$env:PATH" }

if (-not (Get-Command cargo -ErrorAction SilentlyContinue)) {
    Write-Host "cargo not found: installing the Rust toolchain with rustup..."
    $installer = Join-Path $env:TEMP "rustup-init.exe"
    Invoke-WebRequest -Uri "https://win.rustup.rs/x86_64" -OutFile $installer
    & $installer -y --profile minimal
    $env:PATH = "$cargoBin;$env:PATH"
}

cargo build --release
if ($LASTEXITCODE -ne 0) { exit $LASTEXITCODE }
cargo run --release -p lithium-app -- @args
exit $LASTEXITCODE
