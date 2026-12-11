#Requires -Version 7.0
<#
.SYNOPSIS
Builds all Project Engage release artifacts into dist/.

.DESCRIPTION
1. Builds the workspace (UI, service, uninstaller) in release mode.
2. Builds the excluded installer crate in release mode. The installer embeds
   the workspace release binaries with include_bytes!, so it must build after
   them.
3. Asserts every engage crate version is 2.0.0.
4. Copies the four dist artifacts:
     dist\ProjectEngage.exe         (tray UI, from engage-ui.exe)
     dist\engage-service.exe        (Windows service)
     dist\Uninstall.exe             (uninstaller)
     dist\ProjectEngage-Setup.exe   (single-file installer)

A clean checkout can produce the release artifacts with this one script.
#>
$ErrorActionPreference = 'Stop'
Set-StrictMode -Version Latest

$root = $PSScriptRoot
Set-Location $root

$expectedVersion = '2.0.0'

function Test-ExitCode {
    param([int]$Code, [string]$What)
    if ($Code -ne 0) { throw "$What failed with exit code $Code" }
}

Write-Host '==> Building workspace release (UI, service, uninstaller)'
cargo build --release
Test-ExitCode $LASTEXITCODE 'cargo build --release (workspace)'

Write-Host '==> Building installer (excluded crate; embeds the release binaries)'
cargo build --release --manifest-path crates/engage-installer/Cargo.toml
Test-ExitCode $LASTEXITCODE 'cargo build --release (installer)'

Write-Host "==> Asserting all engage crate versions are $expectedVersion"
$workspace = cargo metadata --no-deps --format-version 1 | ConvertFrom-Json
$installer = cargo metadata --no-deps --format-version 1 --manifest-path crates/engage-installer/Cargo.toml | ConvertFrom-Json
$packages = @($workspace.packages) + @($installer.packages | Where-Object { $_.name -eq 'engage-installer' })
$engage = @($packages | Where-Object { $_.name -like 'engage-*' })
$wrong = @($engage | Where-Object { $_.version -ne $expectedVersion })
if ($wrong.Count -gt 0) {
    $wrong | ForEach-Object { Write-Host "  $($_.name) = $($_.version)" }
    throw "Version assertion failed: expected $expectedVersion for every engage crate."
}
Write-Host "  $($engage.Count) engage crates at $expectedVersion"

Write-Host '==> Copying dist artifacts'
$dist = Join-Path $root 'dist'
New-Item -ItemType Directory -Force -Path $dist | Out-Null
# The installer is an excluded crate: it builds into its own target dir
# (crates/engage-installer/target), not the workspace target dir.
$installerExe = @(
    (Join-Path $root 'crates/engage-installer/target/release/engage-installer.exe'),
    (Join-Path $root 'target/release/engage-installer.exe')
) | Where-Object { Test-Path -LiteralPath $_ -PathType Leaf } | Select-Object -First 1
$artifacts = [ordered]@{
    (Join-Path $root 'target/release/engage-ui.exe')          = 'ProjectEngage.exe'
    (Join-Path $root 'target/release/engage-service.exe')     = 'engage-service.exe'
    (Join-Path $root 'target/release/engage-uninstaller.exe') = 'Uninstall.exe'
    $installerExe                                              = 'ProjectEngage-Setup.exe'
}
foreach ($pair in $artifacts.GetEnumerator()) {
    $source = $pair.Key
    if ([string]::IsNullOrWhiteSpace($source) -or -not (Test-Path -LiteralPath $source -PathType Leaf)) {
        throw "Missing build output: $source"
    }
    Copy-Item -LiteralPath $source -Destination (Join-Path $dist $pair.Value) -Force
    $item = Get-Item -LiteralPath (Join-Path $dist $pair.Value)
    Write-Host ('  {0,-24} {1,8} bytes' -f $item.Name, $item.Length)
}
Write-Host 'dist/ ready.'
