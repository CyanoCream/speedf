# Builds Speedf and its Windows setup program:
#   powershell -ExecutionPolicy Bypass -File installer\build.ps1
# Result: dist\Speedf-Setup-<version>.exe
$ErrorActionPreference = 'Stop'
$root = Split-Path $PSScriptRoot -Parent
$env:PATH = "$env:USERPROFILE\.cargo\bin;$env:PATH"

Push-Location $root
try {
    cargo build --release
    if ($LASTEXITCODE) { throw 'app build failed' }
    Push-Location installer
    try {
        cargo build --release
        if ($LASTEXITCODE) { throw 'setup build failed' }
    } finally { Pop-Location }

    $version = (Select-String -Path Cargo.toml -Pattern '^version = "(.+)"').Matches[0].Groups[1].Value
    New-Item -ItemType Directory -Force dist | Out-Null
    $out = "dist\Speedf-Setup-$version.exe"
    Copy-Item installer\target\release\speedf-setup.exe $out -Force
    Write-Host "Built $(Resolve-Path $out) ($([math]::Round((Get-Item $out).Length / 1MB, 1)) MB)"
} finally { Pop-Location }
