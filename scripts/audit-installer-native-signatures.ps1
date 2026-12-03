# Audit native images in the completed NSIS installer archive. The NSIS build
# directory contains unused plugin DLLs, so it is not an accurate shipped set.
param(
    [Parameter(Mandatory = $true)][string]$Installer,
    [switch]$PluginsOnly
)

$ErrorActionPreference = "Stop"
. (Join-Path $PSScriptRoot "windows-signing.ps1")
if (-not (Test-Path -LiteralPath $Installer -PathType Leaf)) {
    throw "audit-installer-native-signatures: installer not found: $Installer"
}

$sevenZip = Get-Command 7z.exe -ErrorAction SilentlyContinue
if ($sevenZip) { $sevenZip = $sevenZip.Source }
else {
    $candidate = Join-Path $env:ProgramFiles "7-Zip\7z.exe"
    if (Test-Path -LiteralPath $candidate -PathType Leaf) { $sevenZip = $candidate }
}
if (-not $sevenZip) { throw "audit-installer-native-signatures: 7z.exe is required to inspect the NSIS archive" }

$listing = & $sevenZip l -slt -tNsis $Installer 2>&1
if ($LASTEXITCODE -ne 0) { throw "audit-installer-native-signatures: cannot list NSIS installer (exit $LASTEXITCODE): $($listing -join "`n")" }
$members = @()
$current = @{}
$insideMembers = $false
foreach ($line in $listing) {
    if ([string]$line -match '^-{10,}$') {
        $insideMembers = $true
        continue
    }
    if (-not $insideMembers) { continue }
    if ([string]$line -match '^Path = (.+)$') {
        if ($current.Path) { $members += [pscustomobject]$current }
        $current = @{ Path = $Matches[1] }
    } elseif ([string]$line -match '^Folder = (.+)$') { $current.Folder = $Matches[1] }
}
if ($current.Path) { $members += [pscustomobject]$current }

$archiveFiles = @($members | Where-Object {
    $_.Folder -cne "+" -and $_.Path -cne $Installer -and
    (-not $PluginsOnly -or $_.Path -match '(?i)(^|[\\/])\$PLUGINSDIR([\\/]|$)')
} | Sort-Object Path -Unique)
if ($archiveFiles.Count -eq 0) {
    throw "audit-installer-native-signatures: no archive files found in $Installer"
}

$temp = Join-Path ([System.IO.Path]::GetTempPath()) ("spectrapdf-installer-audit-" + [guid]::NewGuid().ToString('N'))
$null = New-Item -ItemType Directory -Path $temp
try {
    $memberPaths = @($archiveFiles | ForEach-Object { [string]$_.Path })
    & $sevenZip x -y "-o$temp" $Installer @memberPaths | Out-Null
    if ($LASTEXITCODE -ne 0) { throw "audit-installer-native-signatures: extraction failed (exit $LASTEXITCODE)" }

    $bad = [System.Collections.Generic.List[string]]::new()
    $signtool = Get-SignToolPath
    $nativeCount = 0
    foreach ($member in $archiveFiles) {
        $relative = ([string]$member.Path) -replace '^[A-Za-z]:', '' -replace '^[\\/]+', ''
        $path = Join-Path $temp ($relative -replace '/', '\\')
        if (-not (Test-Path -LiteralPath $path -PathType Leaf)) {
            $bad.Add("could not extract archive member: $($member.Path)")
            continue
        }
        if (-not (Test-PortableExecutable -Path $path)) { continue }
        $nativeCount++
        $verify = Start-Process -FilePath $signtool -ArgumentList "verify /pa /q `"$path`"" -Wait -PassThru -WindowStyle Hidden
        if ($verify.ExitCode -ne 0) { $bad.Add("signature missing or invalid (signtool exit $($verify.ExitCode)): $($member.Path)") }
    }
    if ($nativeCount -eq 0) { throw "audit-installer-native-signatures: no PE images found in the installer members" }
    if ($bad.Count) { throw "audit-installer-native-signatures: $($bad.Count) native components failed:`n  $($bad -join "`n  ")" }
    Write-Host "audit-installer-native-signatures: $nativeCount native installer members have valid Authenticode signatures"
} finally {
    Remove-Item -LiteralPath $temp -Recurse -Force -ErrorAction SilentlyContinue
}
