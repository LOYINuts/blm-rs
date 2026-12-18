param(
    [string]$Version = ""
)

$ErrorActionPreference = "Stop"
$Root = (Resolve-Path (Join-Path $PSScriptRoot "..\..")).Path
Push-Location $Root

try {
    $CargoVer = (Select-String -Path "Cargo.toml" -Pattern '^version\s*=\s*"([^"]+)"' | Select-Object -First 1).Matches.Groups[1].Value
    if (-not $CargoVer) {
        throw "Could not parse package version from Cargo.toml"
    }
    $VerClean = if ($Version) { $Version.TrimStart('v') } else { $CargoVer }
    if ($VerClean -ne $CargoVer) {
        throw "Requested version '$VerClean' does not match Cargo.toml version '$CargoVer'"
    }

    $extraPaths = @(
        [Environment]::GetEnvironmentVariable('Path', 'Machine'),
        [Environment]::GetEnvironmentVariable('Path', 'User')
    ) -join ';' -split ';' | Where-Object { $_ -and ($env:PATH -split ';' -notcontains $_) }
    if ($extraPaths) {
        $env:PATH = ($env:PATH.TrimEnd(';'), ($extraPaths -join ';')) -join ';'
    }

    $DistDir = Join-Path $Root "dist"
    New-Item -ItemType Directory -Force -Path $DistDir | Out-Null

    # 1. Build Official Windows NSIS Installer via cargo-packager (triggers release binary build once; installed builds use %LOCALAPPDATA%\blm-rs)
    Write-Host "==> [1/3] Packaging Official Windows NSIS Installer via cargo-packager ..."
    Get-ChildItem -Path "target\release" -Filter "*-setup.exe" -ErrorAction SilentlyContinue | Remove-Item -Force

    cargo packager --release --formats nsis
    if ($LASTEXITCODE -ne 0) {
        throw "cargo packager failed with exit code $LASTEXITCODE"
    }

    $NsisExe = Get-ChildItem -Path "target\release" -Filter "*-setup.exe" | Sort-Object LastWriteTime -Descending | Select-Object -First 1
    if (-not $NsisExe) {
        throw "cargo-packager did not produce an NSIS *-setup.exe in target\release"
    }
    $SetupExe = Join-Path $DistDir "blm-rs-v$VerClean-windows-x64-setup.exe"
    Copy-Item $NsisExe.FullName $SetupExe -Force

    # 2. Build Portable ZIP from the already-compiled release binary (ships `.portable` + `blm-data/`)
    Write-Host "==> [2/3] Packaging Windows Portable ZIP ..."
    $StageDir = Join-Path $Root "target\pkg-win-portable\blm-rs-v$VerClean-windows-x64-portable"
    if (Test-Path $StageDir) { Remove-Item $StageDir -Recurse -Force }
    New-Item -ItemType Directory -Force -Path (Join-Path $StageDir "blm-data") | Out-Null

    Copy-Item "target\release\blm-rs.exe" (Join-Path $StageDir "blm-rs.exe")
    Copy-Item "LICENSE" (Join-Path $StageDir "LICENSE")
    Copy-Item "README.md" (Join-Path $StageDir "README.md")
    Copy-Item "THIRD-PARTY-NOTICES.md" (Join-Path $StageDir "THIRD-PARTY-NOTICES.md")
    Copy-Item "licenses" (Join-Path $StageDir "licenses") -Recurse
    New-Item -ItemType File -Force -Path (Join-Path $StageDir ".portable") | Out-Null

    $PortableZip = Join-Path $DistDir "blm-rs-v$VerClean-windows-x64-portable.zip"
    if (Test-Path $PortableZip) { Remove-Item $PortableZip -Force }
    Compress-Archive -Path $StageDir -DestinationPath $PortableZip -CompressionLevel Optimal

    Write-Host "==> [3/3] Done! Generated release packages:"
    Get-Item $PortableZip, $SetupExe | Select-Object FullName, @{Name='SizeMB';Expression={[math]::Round($_.Length / 1MB, 2)}} | Format-Table -AutoSize
}
finally {
    Pop-Location
}
