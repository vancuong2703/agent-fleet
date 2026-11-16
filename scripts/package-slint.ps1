param([switch]$SkipBuild)
$ErrorActionPreference = 'Stop'
$repo = [IO.Path]::GetFullPath((Join-Path $PSScriptRoot '..'))
if (!$SkipBuild) {
    & (Join-Path $PSScriptRoot 'slint-preview.ps1') -Action build -Release
}
$manifest = Join-Path $repo 'native-slint\Cargo.toml'
$targetRoot = if ($env:CARGO_TARGET_DIR) {
    if ([IO.Path]::IsPathRooted($env:CARGO_TARGET_DIR)) { $env:CARGO_TARGET_DIR } else { Join-Path $repo $env:CARGO_TARGET_DIR }
} else {
    Join-Path $repo 'native-slint\target'
}
$binary = Join-Path $targetRoot 'release\agent-fleet-slint.exe'
$coreBinary = Join-Path $targetRoot 'release\agent-fleet-core.exe'
if (!(Test-Path -LiteralPath $binary)) { throw "Build the Slint release first ($binary missing)" }
if (!(Test-Path -LiteralPath $coreBinary)) { throw "Build agent-fleet-core release first ($coreBinary missing)" }
$oldPath = $env:PATH
$oldCargo = $env:CARGO_HOME
try {
    $portableBin = Join-Path $repo '.tmp\rust-portable\toolchain\bin'
    if (Test-Path -LiteralPath (Join-Path $portableBin 'cargo.exe')) { $env:PATH = "$portableBin;$env:PATH" }
    $env:CARGO_HOME = Join-Path $repo '.tmp\rust-portable\cargo-home'
    $metadataText = & cargo metadata --manifest-path $manifest --format-version 1 --filter-platform x86_64-pc-windows-msvc --locked --offline
    if ($LASTEXITCODE -ne 0) { throw 'Cargo metadata failed' }
    $metadata = $metadataText | ConvertFrom-Json
    $package = $metadata.packages | Where-Object name -eq 'agent-fleet-slint' | Select-Object -First 1
    $output = Join-Path $repo "dist\AgentFleetSlint-$($package.version)"
    New-Item -ItemType Directory -Force -Path $output | Out-Null
    Copy-Item -LiteralPath $binary -Destination (Join-Path $output 'AgentFleetSlint.exe') -Force
    Copy-Item -LiteralPath $coreBinary -Destination (Join-Path $output 'agent-fleet-core.exe') -Force
    Copy-Item -LiteralPath (Join-Path $repo 'native-slint\README.md') -Destination $output -Force
    Set-Content -LiteralPath (Join-Path $output 'Demo.cmd') -Encoding Ascii -Value '@echo off', '"%~dp0AgentFleetSlint.exe" --demo'
    $tree = & cargo tree --manifest-path $manifest --locked --offline --target x86_64-pc-windows-msvc --edges normal --prefix none --format '{p}'
    if ($LASTEXITCODE -ne 0) { throw 'Cargo dependency tree failed' }
    $used = @{}
    foreach ($entry in $tree) {
        if ($entry -match '^(\S+) v(\S+)') { $used["$($Matches[1])@$($Matches[2])"] = $true }
    }
    $inventory = @()
    foreach ($dependency in $metadata.packages) {
        if (!$used.ContainsKey("$($dependency.name)@$($dependency.version)")) { continue }
        $source = Split-Path $dependency.manifest_path
        $notices = Get-ChildItem -LiteralPath $source -Force | Where-Object { $_.Name -match '^(LICENSE|LICENCE|COPYING|NOTICE|AUTHORS)' }
        $destination = Join-Path $output "licenses\$($dependency.name)-$($dependency.version)"
        New-Item -ItemType Directory -Force -Path $destination | Out-Null
        foreach ($notice in $notices) { Copy-Item -LiteralPath $notice.FullName -Destination $destination -Recurse -Force }
        $inventory += [PSCustomObject]@{ name = $dependency.name; version = $dependency.version; license = $dependency.license; repository = $dependency.repository }
    }
    $inventory | ConvertTo-Json -Depth 5 | Set-Content -LiteralPath (Join-Path $output 'dependencies.json') -Encoding UTF8
    # Registry archives can use Unix epoch timestamps, outside ZIP's 1980+ range.
    Get-ChildItem -LiteralPath $output -Recurse -File | Where-Object { $_.LastWriteTime.Year -lt 1980 } |
        ForEach-Object { $_.LastWriteTime = [datetime]'1980-01-01' }
    $zip = "$output-win-x64.zip"
    Compress-Archive -LiteralPath $output -DestinationPath $zip -Force
    Get-Item -LiteralPath (Join-Path $output 'AgentFleetSlint.exe'), (Join-Path $output 'agent-fleet-core.exe'), $zip | Select-Object FullName, Length
} finally {
    $env:PATH = $oldPath
    $env:CARGO_HOME = $oldCargo
}
