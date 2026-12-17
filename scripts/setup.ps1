$ErrorActionPreference = "Stop"
$Root = (Resolve-Path (Join-Path $PSScriptRoot "..")).Path

Push-Location $Root
try {
    git config core.hooksPath .githooks
    if ($LASTEXITCODE -ne 0) { exit $LASTEXITCODE }
    git config commit.template .gitmessage
    if ($LASTEXITCODE -ne 0) { exit $LASTEXITCODE }
    Write-Host "Configured Git hooks (.githooks) and commit template (.gitmessage)."
}
finally {
    Pop-Location
}
