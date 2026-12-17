$ErrorActionPreference = "Stop"
$Root = (Resolve-Path (Join-Path $PSScriptRoot "..")).Path

function Invoke-Checked {
    param(
        [Parameter(Mandatory = $true)]
        [string]$Label,
        [Parameter(Mandatory = $true)]
        [scriptblock]$Command
    )
    Write-Host "==> $Label"
    & $Command
    if ($LASTEXITCODE -ne 0) {
        Write-Error "$Label failed with exit code $LASTEXITCODE"
        exit $LASTEXITCODE
    }
}

Push-Location $Root
try {
    Invoke-Checked "git diff --check" { git diff --check }
    Invoke-Checked "git diff --cached --check" { git diff --cached --check }
    Invoke-Checked "cargo fmt" { cargo fmt --all -- --check }
    Invoke-Checked "cargo clippy" { cargo clippy --locked --all-targets -- -D warnings }
    Invoke-Checked "cargo test" { cargo test --locked }
    Write-Host "All checks passed."
}
finally {
    Pop-Location
}
