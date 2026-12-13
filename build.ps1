$ErrorActionPreference = "Stop"
$Root = Split-Path -Parent $MyInvocation.MyCommand.Path
$Source = Join-Path $Root "frame-house-src"
$Package = Join-Path $Root "frame-house"
$ExportSource = Join-Path $Root "frame-export-src"
$ExportPackage = Join-Path $Root "frame-export"
$Dist = Join-Path $Root "dist"

if (-not (Get-Command cargo -ErrorAction SilentlyContinue)) { throw "Не найден Rust/Cargo." }
if (-not (Get-Command wasm-tools -ErrorAction SilentlyContinue)) { throw "Не найден wasm-tools. Установите: cargo install wasm-tools" }
if (-not (Get-Command solidcraft-cli -ErrorAction SilentlyContinue)) { throw "Не найден solidcraft-cli. Установите CLI из комплекта SolidCraft." }

New-Item -ItemType Directory -Force -Path $Dist | Out-Null

Push-Location $Source
try {
    cargo build --release --target wasm32-unknown-unknown
    $Module = Join-Path $Source "target/wasm32-unknown-unknown/release/frame_house_src.wasm"
    wasm-tools component new $Module -o (Join-Path $Package "solidcraft-frame.wasm")
} finally {
    Pop-Location
}

Push-Location $ExportSource
try {
    cargo build --release --target wasm32-unknown-unknown
    $Module = Join-Path $ExportSource "target/wasm32-unknown-unknown/release/frame_export_src.wasm"
    wasm-tools component new $Module -o (Join-Path $ExportPackage "solidcraft-frame-export.wasm")
} finally {
    Pop-Location
}

solidcraft-cli plugin check $Package
solidcraft-cli plugin check $ExportPackage

$Zip = Join-Path $Dist "solidcraft-frame.zip"
$ExportZip = Join-Path $Dist "solidcraft-frame-export.zip"
if (Test-Path $Zip) { Remove-Item $Zip -Force }
if (Test-Path $ExportZip) { Remove-Item $ExportZip -Force }
Compress-Archive -Path (Join-Path $Package "plugin.json"),(Join-Path $Package "solidcraft-frame.wasm") -DestinationPath $Zip
Compress-Archive -Path (Join-Path $ExportPackage "plugin.json"),(Join-Path $ExportPackage "solidcraft-frame-export.wasm") -DestinationPath $ExportZip

$Hashes = Join-Path $Dist "SHA256SUMS.txt"
Get-FileHash $Zip,$ExportZip -Algorithm SHA256 | ForEach-Object {
    "$($_.Hash.ToLower())  $([System.IO.Path]::GetFileName($_.Path))"
} | Set-Content -Encoding ascii $Hashes

Write-Host "Готовый архив проектирования: $Zip"
Write-Host "Готовый архив CSV-экспортёра: $ExportZip"
Write-Host "Контрольные суммы: $Hashes"
