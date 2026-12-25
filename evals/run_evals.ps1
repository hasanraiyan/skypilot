# SkyPilot Local Harness Eval Suite
# Runs deterministic Rust checks for safety, loop guards, browser bridge,
# recipe fast-paths, vision gating, and privacy masking.

$ErrorActionPreference = "Continue"
Write-Host "=== SkyPilot Harness Evals ===" -ForegroundColor Cyan

$sw = [System.Diagnostics.Stopwatch]::StartNew()
$output = cargo test --manifest-path "$PSScriptRoot\..\src-tauri\Cargo.toml" --lib -- --nocapture 2>&1 | ForEach-Object { "$_" }
$exitCode = $LASTEXITCODE
$sw.Stop()

$passed = ($output | Select-String -Pattern "test .* \.\.\. ok").Count
$failed = ($output | Select-String -Pattern "test .* \.\.\. FAILED").Count

Write-Host ""
Write-Host "Scorecard:" -ForegroundColor Green
Write-Host "  Passed   : $passed"
Write-Host "  Failed   : $failed"
Write-Host "  Duration : $([math]::Round($sw.Elapsed.TotalSeconds, 1))s"
Write-Host ""

if ($exitCode -ne 0 -or $failed -gt 0) {
    Write-Host "Eval suite FAILED!" -ForegroundColor Red
    $output | Select-String -Pattern "FAILED|error\[|panicked"
    exit 1
}

Write-Host "All harness evals PASSED." -ForegroundColor Green
