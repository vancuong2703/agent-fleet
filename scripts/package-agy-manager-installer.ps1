param(
  [string]$OutputDir = '',
  [string]$Version = '',
  [switch]$Install
)
$ErrorActionPreference = 'Stop'

$workspacePath = [System.IO.Path]::GetFullPath((Join-Path $PSScriptRoot '..'))
$packageJsonPath = Join-Path $workspacePath 'package.json'
if (!(Test-Path -LiteralPath $packageJsonPath)) {
  throw "Missing package.json: $packageJsonPath"
}

if ([string]::IsNullOrWhiteSpace($Version)) {
  $pkg = Get-Content -LiteralPath $packageJsonPath -Raw -Encoding UTF8 | ConvertFrom-Json
  $Version = [string]$pkg.version
}

if ($Version -notmatch '^(\d+\.\d+\.\d+)(?:-[0-9A-Za-z.-]+)?$') {
  throw "Invalid semver version: $Version"
}
$numericVer = "$($Matches[1]).0"

$targetDir = if ([string]::IsNullOrWhiteSpace($OutputDir)) {
  [System.IO.Path]::GetFullPath((Join-Path $workspacePath 'dist'))
} else {
  [System.IO.Path]::GetFullPath($OutputDir)
}

if (!$targetDir.StartsWith($workspacePath + [System.IO.Path]::DirectorySeparatorChar, [System.StringComparison]::OrdinalIgnoreCase)) {
  throw "Output directory outside workspace: $targetDir"
}

$cscExe = 'C:\Windows\Microsoft.NET\Framework64\v4.0.30319\csc.exe'
$bridgeProj = Join-Path $workspacePath 'tools\AgyBridge\AgyBridge.csproj'
$managerProj = Join-Path $workspacePath 'tools\AgyAccountManager\AgyAccountManager.csproj'
$icoPath = Join-Path $workspacePath 'tools\AgyAccountManager\assets\anti-cli-tool.ico'
$manifestPath = Join-Path $workspacePath 'tools\AgyAccountManagerSetup\app.manifest'
$installerCs = Join-Path $workspacePath 'tools\AgyAccountManagerSetup\InstallerProgram.cs'

foreach ($required in @($cscExe, $bridgeProj, $managerProj, $icoPath, $manifestPath, $installerCs)) {
  if (!(Test-Path -LiteralPath $required)) {
    throw "Missing required file: $required"
  }
}

$bridgeStage = Join-Path $workspacePath '.tmp\agy-installer-bridge'
$payloadStage = Join-Path $workspacePath '.tmp\agy-installer-payload'
$stageDir = Join-Path $workspacePath '.tmp\agy-installer-stage'

Push-Location -LiteralPath $workspacePath
try {
  foreach ($dir in @($bridgeStage, $payloadStage, $stageDir)) {
    if (Test-Path -LiteralPath $dir) {
      Remove-Item -LiteralPath $dir -Recurse -Force
    }
    New-Item -ItemType Directory -Path $dir -Force | Out-Null
  }
  New-Item -ItemType Directory -Path $targetDir -Force | Out-Null

  & dotnet publish $bridgeProj -c Release -r win-x64 --self-contained false -p:PublishSingleFile=true -p:DebugType=None -p:DebugSymbols=false -o $bridgeStage
  if ($LASTEXITCODE -ne 0) { throw 'AgyBridge publish failed' }

  & dotnet publish $managerProj -c Release -r win-x64 --self-contained true -p:PublishSingleFile=false -p:PublishReadyToRun=true -p:DebugType=None -p:DebugSymbols=false -o $payloadStage
  if ($LASTEXITCODE -ne 0) { throw 'AgyAccountManager publish failed' }

  $bridgeExe = Join-Path $bridgeStage 'AgyBridge.exe'
  if (!(Test-Path -LiteralPath $bridgeExe)) {
    throw "Missing published AgyBridge.exe: $bridgeExe"
  }
  Copy-Item -LiteralPath $bridgeExe -Destination (Join-Path $payloadStage 'AgyBridge.exe') -Force

  Get-ChildItem -LiteralPath $payloadStage -Recurse -Filter '*.pdb' -File -ErrorAction SilentlyContinue | ForEach-Object {
    Remove-Item -LiteralPath $_.FullName -Force
  }

  $asmInfoCs = Join-Path $stageDir 'AssemblyInfo.g.cs'
  $asmInfoContent = @"
using System.Reflection;

[assembly: AssemblyTitle("ANTI CLI TOOL")]
[assembly: AssemblyProduct("ANTI CLI TOOL")]
[assembly: AssemblyCompany("Agent Fleet")]
[assembly: AssemblyVersion("$numericVer")]
[assembly: AssemblyFileVersion("$numericVer")]
[assembly: AssemblyInformationalVersion("$Version")]
"@
  [System.IO.File]::WriteAllText($asmInfoCs, $asmInfoContent, (New-Object System.Text.UTF8Encoding($false)))

  $uninstallExe = Join-Path $payloadStage 'Uninstall.exe'
  & $cscExe /nologo /optimize+ /target:winexe /platform:x64 /utf8output `
    /define:UNINSTALLER_ONLY `
    "/win32icon:$icoPath" `
    "/win32manifest:$manifestPath" `
    "/resource:$icoPath,AntiCliTool.app.ico" `
    /r:System.dll `
    /r:System.Core.dll `
    /r:System.Drawing.dll `
    /r:System.Windows.Forms.dll `
    /r:System.IO.Compression.dll `
    /r:System.IO.Compression.FileSystem.dll `
    "/out:$uninstallExe" `
    $installerCs $asmInfoCs
  if ($LASTEXITCODE -ne 0) { throw 'Uninstall.exe compilation failed' }

  $zipPath = Join-Path $stageDir 'payload.zip'
  if (Test-Path -LiteralPath $zipPath) {
    Remove-Item -LiteralPath $zipPath -Force
  }
  Add-Type -AssemblyName System.IO.Compression.FileSystem
  [System.IO.Compression.ZipFile]::CreateFromDirectory(
    $payloadStage,
    $zipPath,
    [System.IO.Compression.CompressionLevel]::Optimal,
    $false)

  $setupExe = Join-Path $targetDir "AntiCliTool-Setup-$Version.exe"
  & $cscExe /nologo /optimize+ /target:winexe /platform:x64 /utf8output `
    /define:INSTALLER_PACKAGE `
    "/win32icon:$icoPath" `
    "/win32manifest:$manifestPath" `
    "/resource:$zipPath,AntiCliTool.payload.zip" `
    "/resource:$icoPath,AntiCliTool.app.ico" `
    /r:System.dll `
    /r:System.Core.dll `
    /r:System.Drawing.dll `
    /r:System.Windows.Forms.dll `
    /r:System.IO.Compression.dll `
    /r:System.IO.Compression.FileSystem.dll `
    "/out:$setupExe" `
    $installerCs $asmInfoCs
  if ($LASTEXITCODE -ne 0) { throw 'Installer executable compilation failed' }

  $setupInfo = Get-Item -LiteralPath $setupExe
  $zipInfo = Get-Item -LiteralPath $zipPath
  $payloadFiles = Get-ChildItem -LiteralPath $payloadStage -Recurse -File

  $summary = [ordered]@{
    setupExe = $setupInfo.FullName
    setupBytes = $setupInfo.Length
    setupMiB = [Math]::Round($setupInfo.Length / 1MB, 2)
    payloadMiB = [Math]::Round($zipInfo.Length / 1MB, 2)
    fileCount = $payloadFiles.Count
  }
  $summary | ConvertTo-Json -Compress

  if ($Install) {
    & $setupExe /S --launch | Out-Null
    if ($LASTEXITCODE -ne 0) {
      throw "Silent install failed with exit code $LASTEXITCODE"
    }
  }
} finally {
  Pop-Location
}
