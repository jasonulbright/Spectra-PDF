# Sign unsigned native dependencies in the Windows resource tree before Tauri
# assembles the installer. Existing valid vendor signatures are preserved by
# sign-windows.ps1. Run only while the release job's Trusted Signing token is
# available; local developer builds remain unsigned and do not need credentials.
param(
    [string]$Root = (Join-Path $PSScriptRoot "..\resources")
)

$ErrorActionPreference = "Stop"
if ($env:GITHUB_ACTIONS -cne "true" -or $env:SPECTRAPDF_SIGN -cne "1") {
    Write-Host "sign-native-resources: skipped outside the release signing job"
    return
}

if (-not (Test-Path -LiteralPath $Root -PathType Container)) {
    throw "sign-native-resources: resource root not found: $Root"
}

# The vendor bundle gates compare the original upstream bytes. Run them before
# Authenticode adds a certificate table, then prove the packaged copies match
# these signed resource files after Tauri bundles them.
foreach ($bundle in @(
    @{ Name = "ghostscript"; Script = "bundle-ghostscript.ps1" },
    @{ Name = "ghostxps"; Script = "bundle-ghostxps.ps1" }
)) {
    $bundleRoot = Join-Path $Root $bundle.Name
    if (Test-Path -LiteralPath $bundleRoot -PathType Container) {
        $gate = Join-Path $PSScriptRoot $bundle.Script
        & powershell.exe -NoProfile -ExecutionPolicy Bypass -File $gate -GateOnly -DestDir $bundleRoot
        if ($LASTEXITCODE -ne 0) {
            throw "sign-native-resources: pinned $($bundle.Name) check failed before signing (exit $LASTEXITCODE)"
        }
    }
}

$signer = Join-Path $PSScriptRoot "sign-windows.ps1"
. (Join-Path $PSScriptRoot "windows-signing.ps1")
$nativeFiles = @(Get-PortableExecutableFiles -Root $Root | Sort-Object FullName)
if ($nativeFiles.Count -eq 0) {
    throw "sign-native-resources: no PE native payloads found under $Root"
}

Write-Host "sign-native-resources: checking $($nativeFiles.Count) native payloads"
foreach ($file in $nativeFiles) {
    & powershell.exe -NoProfile -ExecutionPolicy Bypass -File $signer $file.FullName
    if ($LASTEXITCODE -ne 0) {
        throw "sign-native-resources: signing failed for $($file.FullName) (exit $LASTEXITCODE)"
    }
}
Write-Host "sign-native-resources: completed native resource signing"
