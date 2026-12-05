# Release gate: every shipped native component and app package must have a
# valid Authenticode signature, and no zip-format file may carry a native
# image, which this audit cannot verify in place. This runs against the
# portable tree extracted from the finished installer, so it checks the exact
# bytes both Windows containers will ship.
param(
    [Parameter(Mandatory = $true)][string]$Root
)

$ErrorActionPreference = "Stop"
. (Join-Path $PSScriptRoot "windows-signing.ps1")
if (-not (Test-Path -LiteralPath $Root -PathType Container)) {
    throw "audit-native-signatures: tree not found: $Root"
}

$files = @(Get-PortableExecutableFiles -Root $Root | Sort-Object FullName)
if ($files.Count -eq 0) {
    throw "audit-native-signatures: no PE native payloads found under $Root"
}
$everyFile = @(Get-ChildItem -LiteralPath $Root -Recurse -File -Force -ErrorAction Stop |
    Where-Object { -not ($_.Attributes -band [System.IO.FileAttributes]::ReparsePoint) })
$packages = @($everyFile | Where-Object { $_.Extension -match '^\.(msix|appx|msixbundle|appxbundle)$' } |
    Sort-Object FullName)

$bad = [System.Collections.Generic.List[string]]::new()
$signtool = Get-SignToolPath
$rootPath = (Resolve-Path -LiteralPath $Root).Path.TrimEnd('\', '/')
foreach ($file in @($files) + @($packages)) {
    $arguments = "verify /pa /q `"$($file.FullName)`""
    $verification = Start-Process -FilePath $signtool -ArgumentList $arguments -Wait -PassThru -WindowStyle Hidden
    $verifyCode = $verification.ExitCode
    if ($verifyCode -ne 0) {
        $relative = $file.FullName.Substring($rootPath.Length).TrimStart('\', '/')
        $bad.Add("signature missing or invalid (signtool exit $verifyCode): $relative")
    }
}

# App packages are verified whole above: their signature covers their members.
foreach ($file in $everyFile) {
    if ($packages.FullName -contains $file.FullName) { continue }
    foreach ($member in @(Get-ArchivedPortableExecutables -Path $file.FullName)) {
        $relative = $file.FullName.Substring($rootPath.Length).TrimStart('\', '/')
        $bad.Add("native image inside an archive: ${relative}::$member")
    }
}

if ($bad.Count -gt 0) {
    $shown = @($bad | Select-Object -First 60)
    $suffix = if ($bad.Count -gt $shown.Count) { "`n  ... and $($bad.Count - $shown.Count) more" } else { "" }
    throw "audit-native-signatures: $($bad.Count) findings in $($files.Count) native components and $($packages.Count) app packages:`n  $($shown -join "`n  ")$suffix"
}

Write-Host "audit-native-signatures: $($files.Count) native components and $($packages.Count) app packages have valid Authenticode signatures; no archive carries a native image"
