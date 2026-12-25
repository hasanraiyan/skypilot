# Starts local Docker-free Jaeger OTLP trace viewer for SkyPilot.
# UI:        http://127.0.0.1:16686
# OTLP/HTTP: http://127.0.0.1:4318/v1/traces

$ErrorActionPreference = "Stop"
$dir = Join-Path $env:LOCALAPPDATA "SkyPilot\jaeger"
$exe = Get-ChildItem -Path $dir -Recurse -Filter "jaeger*.exe" -ErrorAction SilentlyContinue |
    Where-Object { $_.Name -match "^jaeger(-all-in-one)?\.exe$" } |
    Select-Object -First 1

if (-not $exe) {
    Write-Host "Jaeger binary not found in $dir. Downloading latest release..." -ForegroundColor Yellow
    New-Item -ItemType Directory -Force -Path $dir | Out-Null
    $rel = Invoke-RestMethod -Uri "https://api.github.com/repos/jaegertracing/jaeger/releases/latest" -Headers @{ "User-Agent" = "SkyPilot" }
    $asset = $rel.assets | Where-Object { $_.name -match "^jaeger-[0-9].*windows[-_]amd64\.zip$" } | Select-Object -First 1
    if (-not $asset) { throw "Could not find windows_amd64.zip asset in latest Jaeger release." }
    $zip = Join-Path $dir $asset.name
    Invoke-WebRequest -Uri $asset.browser_download_url -OutFile $zip -UseBasicParsing
    Expand-Archive -Path $zip -DestinationPath $dir -Force
    Remove-Item $zip -Force
    $exe = Get-ChildItem -Path $dir -Recurse -Filter "jaeger*.exe" |
        Where-Object { $_.Name -match "^jaeger(-all-in-one)?\.exe$" } |
        Select-Object -First 1
}

if (-not $exe) { throw "Failed to locate Jaeger executable after extraction." }

Write-Host "Starting Jaeger (no Docker)..." -ForegroundColor Cyan
Write-Host "  UI:        http://127.0.0.1:16686" -ForegroundColor Green
Write-Host "  OTLP/HTTP: http://127.0.0.1:4318/v1/traces" -ForegroundColor Green
Start-Process "http://127.0.0.1:16686"
& $exe.FullName
