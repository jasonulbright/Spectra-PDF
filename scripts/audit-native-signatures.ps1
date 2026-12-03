# Release gate: every shipped native component must have a valid Authenticode
# signature. This runs against the portable tree extracted from the finished
# installer, so it checks the exact bytes both Windows containers will ship.
param(
    [Parameter(Mandatory = $true)][string]$Root
)

$ErrorActionPreference = "Stop"
. (Join-Path $PSScriptRoot "windows-signing.ps1")
if (-not (Test-Path -LiteralPath $Root -PathType Container)) {
    throw "audit-native-signatures: tree not found: $Root"
}

$files = @(Get-ChildItem -LiteralPath $Root -Recurse -File -Force |
    Where-Object { $_.Extension -in @(".pyd", ".dll", ".exe") } |
    Sort-Object FullName)
if ($files.Count -eq 0) {
    throw "audit-native-signatures: no .pyd, .dll, or .exe files found under $Root"
}

$bad = [System.Collections.Generic.List[string]]::new()
$signtool = Get-SignToolPath
$rootPath = (Resolve-Path -LiteralPath $Root).Path.TrimEnd('\', '/')
foreach ($file in $files) {
    $arguments = "verify /pa /q `"$($file.FullName)`""
    $verification = Start-Process -FilePath $signtool -ArgumentList $arguments -Wait -PassThru -WindowStyle Hidden
    $verifyCode = $verification.ExitCode
    if ($verifyCode -ne 0) {
        $relative = $file.FullName.Substring($rootPath.Length).TrimStart('\', '/')
        $bad.Add("signature missing or invalid (signtool exit $verifyCode): $relative")
    }
}

if ($bad.Count -gt 0) {
    $shown = @($bad | Select-Object -First 60)
    $suffix = if ($bad.Count -gt $shown.Count) { "`n  ... and $($bad.Count - $shown.Count) more" } else { "" }
    throw "audit-native-signatures: $($bad.Count) of $($files.Count) native components lack a valid Authenticode signature:`n  $($shown -join "`n  ")$suffix"
}

Write-Host "audit-native-signatures: $($files.Count) native components have valid Authenticode signatures"
