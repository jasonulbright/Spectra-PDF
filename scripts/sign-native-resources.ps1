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

$signer = Join-Path $PSScriptRoot "sign-windows.ps1"
$nativeFiles = @(Get-ChildItem -LiteralPath $Root -Recurse -File -Force |
    Where-Object { $_.Extension -in @(".pyd", ".dll", ".exe") } |
    Sort-Object FullName)
if ($nativeFiles.Count -eq 0) {
    throw "sign-native-resources: no .pyd, .dll, or .exe files found under $Root"
}

Write-Host "sign-native-resources: checking $($nativeFiles.Count) native payloads"
foreach ($file in $nativeFiles) {
    & powershell.exe -NoProfile -ExecutionPolicy Bypass -File $signer $file.FullName
    if ($LASTEXITCODE -ne 0) {
        throw "sign-native-resources: signing failed for $($file.FullName) (exit $LASTEXITCODE)"
    }
}
Write-Host "sign-native-resources: completed native resource signing"
