param(
    [Parameter(Mandatory = $true)][string]$SourceRoot,
    [Parameter(Mandatory = $true)][string]$BundledRoot
)

$ErrorActionPreference = "Stop"
foreach ($root in @($SourceRoot, $BundledRoot)) {
    if (-not (Test-Path -LiteralPath $root -PathType Container)) {
        throw "resource copy verification root is missing: $root"
    }
}

function Get-TreeHashes([string]$Root) {
    $base = (Resolve-Path -LiteralPath $Root).Path.TrimEnd('\') + '\'
    $result = @{}
    foreach ($file in Get-ChildItem -LiteralPath $base -Recurse -File -Force) {
        $relative = $file.FullName.Substring($base.Length).Replace('\', '/')
        $algorithm = [Security.Cryptography.SHA256]::Create()
        $stream = [IO.File]::OpenRead($file.FullName)
        try {
            $result[$relative] = [BitConverter]::ToString($algorithm.ComputeHash($stream)).Replace('-', '')
        }
        finally {
            $stream.Dispose()
            $algorithm.Dispose()
        }
    }
    return $result
}

$source = Get-TreeHashes $SourceRoot
$bundled = Get-TreeHashes $BundledRoot
$differences = @(
    @($source.Keys) + @($bundled.Keys) | Sort-Object -Unique | Where-Object {
        -not $source.ContainsKey($_) -or -not $bundled.ContainsKey($_) -or $source[$_] -cne $bundled[$_]
    }
)
if ($differences.Count -gt 0) {
    throw "bundled resource copy differs from signed source files: $($differences -join ', ')"
}
Write-Host "Verified $($source.Count) resource file copy hashes."
