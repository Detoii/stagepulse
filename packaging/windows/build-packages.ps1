<#
.SYNOPSIS
    Builds Windows distribution artifacts for StagePulse into dist\windows\:
      - StagePulse-<version>-windows-x86_64.zip (portable)
      - StagePulse-<version>-windows-x86_64-setup.exe (Inno Setup, if ISCC.exe is found)
      - SHA256SUMS.txt
#>
[CmdletBinding()]
param(
    [string]$Version = "",
    [switch]$Build,
    [switch]$SkipInstaller,
    [string]$PluginDllPath = ""
)

Set-StrictMode -Version Latest
$ErrorActionPreference = "Stop"

$ScriptDir = Split-Path -Parent $MyInvocation.MyCommand.Path
$RepoRoot = (Resolve-Path (Join-Path $ScriptDir "..\..")).Path
$OutDir = Join-Path $RepoRoot "dist\windows"

if ([string]::IsNullOrWhiteSpace($Version)) {
    $CargoToml = Get-Content -Raw (Join-Path $RepoRoot "Cargo.toml")
    if ($CargoToml -match '(?m)^version\s*=\s*"([^"]+)"') {
        $Version = $Matches[1]
    } else {
        throw "Could not determine workspace version from Cargo.toml"
    }
}
$Version = $Version.TrimStart('v')

Write-Host "=== Packaging StagePulse v$Version for Windows (x86_64) ==="

$ExePath = Join-Path $RepoRoot "target\release\stagepulse.exe"
if ($Build -or -not (Test-Path $ExePath)) {
    Write-Host "Building release binary..."
    Push-Location $RepoRoot
    try {
        cargo build --locked --release --bin stagepulse
        if ($LASTEXITCODE -ne 0) { throw "cargo build failed" }
    } finally {
        Pop-Location
    }
}

$DefaultPluginDll = Join-Path $RepoRoot "plugins\rbr-stagepulse\dist\StagePulse Plugin.dll"
if ([string]::IsNullOrWhiteSpace($PluginDllPath)) {
    $PluginDllPath = $DefaultPluginDll
} elseif ($PluginDllPath -ne $DefaultPluginDll) {
    New-Item -ItemType Directory -Force (Split-Path -Parent $DefaultPluginDll) | Out-Null
    Copy-Item -Force $PluginDllPath $DefaultPluginDll
}

if (-not (Test-Path $DefaultPluginDll)) {
    $Zig = Get-Command zig -ErrorAction SilentlyContinue
    if ($null -ne $Zig) {
        Write-Host "Building 32-bit RBR FFB plugin DLL via zig cc..."
        $PluginSrcDir = Join-Path $RepoRoot "plugins\rbr-stagepulse"
        New-Item -ItemType Directory -Force (Join-Path $PluginSrcDir "dist") | Out-Null
        Push-Location $PluginSrcDir
        try {
            & zig cc -target x86-windows-gnu -shared -O2 -s -Wall -Wextra -o "dist\StagePulse Plugin.dll" stagepulse_rbr_plugin.c -lws2_32 -lwinmm
            if ($LASTEXITCODE -ne 0) { throw "zig cc failed" }
        } finally {
            Pop-Location
        }
    } else {
        throw "RBR plugin DLL not found at '$DefaultPluginDll' and 'zig' is not in PATH. Build it or pass -PluginDllPath."
    }
}

New-Item -ItemType Directory -Force $OutDir | Out-Null

python (Join-Path $RepoRoot "packaging\notices.py") windows
if ($LASTEXITCODE -ne 0) { throw "Third-party notice generation failed" }

# 1. Portable ZIP
$BundleName = "StagePulse-$Version-windows-x86_64"
$StageRoot = Join-Path ([System.IO.Path]::GetTempPath()) ("stagepulse-pkg-" + [guid]::NewGuid().ToString("N"))
$StageDir = Join-Path $StageRoot $BundleName
$ZipPath = Join-Path $OutDir "$BundleName.zip"

try {
    New-Item -ItemType Directory -Force (Join-Path $StageDir "rbr-plugin") | Out-Null
    Copy-Item -Force $ExePath (Join-Path $StageDir "stagepulse.exe")
    Copy-Item -Force $DefaultPluginDll (Join-Path $StageDir "rbr-plugin\StagePulse Plugin.dll")
    Copy-Item -Force (Join-Path $RepoRoot "LICENSE") (Join-Path $StageDir "LICENSE")
    Copy-Item -Force (Join-Path $RepoRoot "NOTICE") (Join-Path $StageDir "NOTICE")
    Copy-Item -Force (Join-Path $RepoRoot "target\windows\THIRD-PARTY-NOTICES.txt") $StageDir
    Copy-Item -Force (Join-Path $ScriptDir "README.txt") (Join-Path $StageDir "README.txt")

    if (Test-Path $ZipPath) { Remove-Item -Force $ZipPath }
    Compress-Archive -Path $StageDir -DestinationPath $ZipPath -CompressionLevel Optimal
    Write-Host "Built portable ZIP: $ZipPath"
} finally {
    if (Test-Path $StageRoot) { Remove-Item -Recurse -Force $StageRoot }
}

# 2. Inno Setup Installer (optional if ISCC.exe is installed)
if (-not $SkipInstaller) {
    $IsccCandidates = @(
        (Get-Command iscc -ErrorAction SilentlyContinue | ForEach-Object { $_.Source }),
        "${env:ProgramFiles(x86)}\Inno Setup 6\ISCC.exe",
        "${env:ProgramFiles}\Inno Setup 6\ISCC.exe"
    ) | Where-Object { -not [string]::IsNullOrWhiteSpace($_) -and (Test-Path $_) }

    $Iscc = $IsccCandidates | Select-Object -First 1
    if ($null -ne $Iscc) {
        Write-Host "Building Inno Setup installer via $Iscc..."
        & $Iscc "/DMyAppVersion=$Version" "/DRepoRoot=$RepoRoot" "/DOutDir=$OutDir" (Join-Path $ScriptDir "stagepulse.iss")
        if ($LASTEXITCODE -ne 0) { throw "ISCC.exe failed with exit code $LASTEXITCODE" }
    } else {
        Write-Warning "Inno Setup 6 (ISCC.exe) not found; skipping installer build."
    }
}

# 3. SHA256SUMS.txt
$SumsPath = Join-Path $OutDir "SHA256SUMS.txt"
if (Test-Path $SumsPath) { Remove-Item -Force $SumsPath }
$Files = Get-ChildItem -File $OutDir | Sort-Object Name
$Lines = foreach ($f in $Files) {
    $Hash = (Get-FileHash -Algorithm SHA256 -Path $f.FullName).Hash.ToLowerInvariant()
    "$Hash  $($f.Name)"
}
[System.IO.File]::WriteAllLines($SumsPath, $Lines, (New-Object System.Text.UTF8Encoding($false)))

Write-Host "=== Windows artifacts in $OutDir ==="
Get-ChildItem $OutDir | Format-Table Name, Length -AutoSize
