# Assembles the portable distribution: spectrapdf-<version>-portable.zip.
#
# ONE STAGING AUTHORITY, TWO CONTAINERS. The zip's tree is not a second list of
# what to ship -- it is read out of `installer.nsi`, the file the Tauri bundler
# generates and NSIS then compiles into the installer. Every payload entry the
# installer lays down appears there as
#
#     File /a "/oname=<relative path>" "<absolute source>"
#
# plus the main executable. Tauri restores MAINBINARYSRCPATH to its UNSIGNED,
# unpatched bytes after bundling: the executable must be extracted from the
# completed installer, never copied from that restored build output. Resources
# still come from the manifest's staging paths. A resource added to
# `tauri.conf.json` therefore reaches both containers or neither; there is no
# hand-maintained inventory here to fall out of step, which is the whole reason
# the manifest is parsed rather than the resource tree walked.
#
# So the zip can only be built AFTER the bundle step has produced the .nsi. In
# the release workflow that is the job ordering; locally it means running a
# release build first.
#
# WHAT THE ZIP DOES NOT CARRY:
#   - install-record.json. The installer writes that in its post-install hook,
#     and its ABSENCE is how the application knows it is running portable (see
#     src-tauri/src/portable.rs). A zip that carried one would claim an
#     acceptance nobody gave.
#   - A WebView2 bootstrapper. A first-party Microsoft platform runtime is
#     never vendored; the app names the missing prerequisite instead.
#
# THE NOTICE GATE. Every shipped binary needs its notice row, and that applies
# to this container exactly as it applies to the installer -- the same bytes
# reach a user either way. The gate below refuses to write a zip whose tree is
# missing the notice inventory, the Rust notice file, or the colour profiles'
# end-user licence, and refuses when any vendored runtime present in the tree
# has no row in THIRD-PARTY-LICENSES.md. Refusal is exit 1 with the reasons
# named.
#
# Run:
#   powershell -ExecutionPolicy Bypass -File scripts\build-portable-zip.ps1
#
# -Verify compares paths and SHA-256 against a directory, then against the
# finished ZIP (entry names, both header copies of each name, decompressed
# bytes). It freshly extracts the installer's executable into temporary
# storage, never changes the tree or archive being checked, and writes no ZIP.
#
# The ZIP itself is written by scripts/portable-archive.ps1 with explicit
# forward-slash entry names: the installed archive module decides nothing.
# -WriteInstalledUpdateConfig provides the inventory resource paths before
# tauri-build runs. -StageInstalledInventory writes and signs their final
# bytes after shell assets are staged and before NSIS bundles them.
# -IncludeInstalledUpdateArtifacts checks the embedded files against the
# final installer map and copies the uninstaller as a separate versioned file.

param(
    [string]$ProjectRoot = "$PSScriptRoot\..",
    [string]$Manifest = "$ProjectRoot\src-tauri\target\release\nsis\x64\installer.nsi",
    [string]$OutputDirectory = "$ProjectRoot\src-tauri\target\release\bundle\portable",
    [string]$Notices = "$ProjectRoot\THIRD-PARTY-LICENSES.md",
    [string]$Installer = "",
    [switch]$ExpectSigned,
    [switch]$IncludeInstalledUpdateArtifacts,
    [switch]$WriteInstalledUpdateConfig,
    [switch]$StageInstalledInventory,
    [string]$Verify = "",
    [switch]$CheckMap,
    [string]$TauriConfig = "$ProjectRoot\src-tauri\tauri.conf.json",
    [string]$Archive = "",
    [string]$Python = "python"
)

$ErrorActionPreference = "Stop"
. "$PSScriptRoot\portable-archive.ps1"

if ($WriteInstalledUpdateConfig -or $StageInstalledInventory) {
    $config = Get-Content -LiteralPath $TauriConfig -Raw | ConvertFrom-Json
    $tauriRoot = (Resolve-Path -LiteralPath (Split-Path -Parent $TauriConfig)).Path
    $releaseVersion = [string]$config.version
    if ($releaseVersion -cnotmatch '^[0-9]+\.[0-9]+\.[0-9]+$') {
        throw "unsafe installed inventory version: $releaseVersion"
    }
    if ($config.bundle.resources -isnot [pscustomobject] -or $config.bundle.externalBin) {
        throw 'installed inventory requires the explicit Windows resources map and no external binaries'
    }
    $inventoryRelative = "target/installed-update/spectrapdf-$releaseVersion-payload-files.txt"
    $signedInventory = Join-Path $tauriRoot $inventoryRelative
    $inventoryDirectory = Split-Path -Parent $signedInventory
    New-Item -ItemType Directory -Path $inventoryDirectory -Force | Out-Null
    $utf8 = [Text.UTF8Encoding]::new($false, $true)
    if ($WriteInstalledUpdateConfig) {
        $beforeBundle = $config.build.beforeBundleCommand
        $allowedBeforeBundle = @(
            'npm run build:shell-menu',
            'npm run build:shell-menu && npm run check:build-flavor -- production'
        )
        if ($beforeBundle -cnotin $allowedBeforeBundle) {
            throw 'review installed inventory staging after the Tauri beforeBundleCommand change'
        }
        foreach ($file in @($signedInventory, "$signedInventory.sig")) {
            [IO.File]::WriteAllText($file, '', $utf8)
        }
        $overlay = @{
            build = @{
                beforeBundleCommand = "$beforeBundle && powershell -NoProfile -ExecutionPolicy Bypass -File scripts/build-portable-zip.ps1 -StageInstalledInventory"
            }
            bundle = @{
                resources = @{
                    $inventoryRelative = 'payload-files.txt'
                    "$inventoryRelative.sig" = 'payload-files.txt.sig'
                }
            }
        }
        [IO.File]::WriteAllText((Join-Path $inventoryDirectory 'tauri.conf.json'), ($overlay | ConvertTo-Json -Depth 5), $utf8)
    } else {
        if (-not $env:TAURI_SIGNING_PRIVATE_KEY) { throw 'the installed payload inventory requires the release updater signing key' }
        $names = @('spectrapdf.exe') + @(Get-InstalledInventoryResourceNames -TauriRoot $tauriRoot -Resources $config.bundle.resources)
        $text = Get-PortablePayloadInventory -Names $names
        [IO.File]::WriteAllText($signedInventory, $text, $utf8)
        $signaturePath = "$signedInventory.sig"
        if (Test-Path -LiteralPath $signaturePath) { Remove-Item -LiteralPath $signaturePath -Force }
        & npx tauri signer sign --password= $signedInventory
        if ($LASTEXITCODE -ne 0 -or -not (Test-Path -LiteralPath $signaturePath -PathType Leaf)) {
            throw 'the installed payload inventory signer failed'
        }
    }
    exit 0
}

# The notice map. It classifies every payload DIRECTORY: the value is the name
# that must appear in THIRD-PARTY-LICENSES.md for that component, and an empty
# value marks FIRST-PARTY code, which has no third-party notice obligation but
# still has to be listed so a new payload directory cannot arrive
# unclassified. Read by both gates below.
$runtimes = @{
    "engine"       = ""
    "python"       = "Python"
    "ghostscript"  = "## Ghostscript"
    "ghostxps"     = "## GhostXPS"
    "tesseract"    = "Tesseract"
    "libreoffice"  = "LibreOffice"
    "jbig2enc"     = "jbig2enc"
    "fonts"        = "Liberation"
    "dictionaries" = "Hunspell"
    "icc"          = "Adobe"
    "shell"        = ""
}

# ---------------------------------------------------------------------------
# -CheckMap: the buildless half of the gate, for a clean CI runner.
#
# The notice map below classifies every payload DIRECTORY. It can only refuse
# an unclassified directory once a build has produced a manifest to read, which
# a lint-and-build runner never does -- so the same drift would reach the
# release job unnoticed. This compares the map against the resource
# DECLARATIONS in tauri.conf.json, which is where a new payload directory is
# actually added, and refuses there instead.
# ---------------------------------------------------------------------------
if ($CheckMap) {
    if (-not (Test-Path $TauriConfig)) { throw "tauri config not found: $TauriConfig" }
    $conf = Get-Content $TauriConfig -Raw -Encoding UTF8 | ConvertFrom-Json
    $declared = @()
    foreach ($property in $conf.bundle.resources.PSObject.Properties) {
        # The VALUE is the destination in the payload tree: a bare file name
        # (a notice file) or a directory name.
        $destination = [string]$property.Value
        if ($destination -match '\.[A-Za-z0-9]+$') { continue }
        $declared += ($destination -split '[\\/]')[0]
    }
    $unclassified = @($declared | Sort-Object -Unique | Where-Object { -not $runtimes.ContainsKey($_) })
    if ($unclassified) {
        Write-Error ("payload directories with no entry in this script's notice map:`n  " +
            ($unclassified -join "`n  ") +
            "`nAdd each to `$runtimes in scripts/build-portable-zip.ps1 -- the name that must appear in THIRD-PARTY-LICENSES.md, or an empty string for first-party code.")
        exit 1
    }
    Write-Host "Notice map covers all $($declared.Count) declared payload directories."
    exit 0
}

if (-not (Test-Path $Manifest)) {
    throw "installer manifest not found: $Manifest`nRun a release bundle first -- the zip's tree is read from the installer's own manifest, never rebuilt from a second list."
}

# ---------------------------------------------------------------------------
# The manifest reader. `File /a "/oname=<rel>" "<src>"` for the resources, and
# the !define for the main binary. Both quoted forms are literal in the
# generated file, so the patterns are anchored on them rather than on any
# looser "a line with two quoted strings".
# ---------------------------------------------------------------------------
$manifestText = Get-Content $Manifest -Raw -Encoding UTF8

$entries = @()

$binaryMatch = [regex]::Match($manifestText, '(?m)^\s*!define\s+MAINBINARYSRCPATH\s+"([^"]+)"')
if (-not $binaryMatch.Success) { throw "the manifest names no MAINBINARYSRCPATH: $Manifest" }
$binaryNameMatch = [regex]::Match($manifestText, '(?m)^\s*!define\s+MAINBINARYNAME\s+"([^"]+)"')
if (-not $binaryNameMatch.Success) { throw "the manifest names no MAINBINARYNAME: $Manifest" }
$binaryName = "$($binaryNameMatch.Groups[1].Value).exe"
if ($binaryName -cne 'spectrapdf.exe') { throw "unexpected main executable: $binaryName" }
$entries += [pscustomobject]@{
    relative = $binaryName
    source   = $binaryMatch.Groups[1].Value
    name     = ''
    sha256   = ''
}

foreach ($m in [regex]::Matches($manifestText, '(?m)^\s*File /a "/oname=([^"]+)" "([^"]+)"')) {
    $entries += [pscustomobject]@{
        relative = $m.Groups[1].Value
        source   = $m.Groups[2].Value
        name     = ''
        sha256   = ''
    }
}

if ($entries.Count -lt 2) {
    throw "the manifest lists no resources: $Manifest"
}

$versionMatch = [regex]::Match($manifestText, '(?m)^\s*!define\s+VERSION\s+"([^"]+)"')
if (-not $versionMatch.Success) { throw "the manifest names no VERSION: $Manifest" }
$version = $versionMatch.Groups[1].Value
if ($version -cnotmatch '^[0-9]+\.[0-9]+\.[0-9]+(?:-[0-9A-Za-z.-]+)?(?:\+[0-9A-Za-z.-]+)?$') {
    throw "unsafe portable version: $version"
}

# `name` is the archive entry name: forward slashes, no rooted, dot or
# stream-addressing segment (the throw names the destination). Two manifest
# destinations spelling one name would be two sources racing for one file, so
# the duplicate check runs on the canonical name, case-insensitively.
foreach ($e in $entries) {
    $e.name = ConvertTo-PortableEntryName $e.relative
}
$dupes = $entries | Group-Object name | Where-Object { $_.Count -gt 1 }
if ($dupes) {
    throw "the manifest maps one destination twice:`n  " + (($dupes | ForEach-Object { $_.Name }) -join "`n  ")
}

# ---------------------------------------------------------------------------
# The notice gate. Runs BEFORE anything is copied, so a tree missing a notice
# fails in a second rather than after a several-minute copy.
#
# `$runtimes` (defined at the top, because -CheckMap reads it too) maps a
# payload directory to the name that must appear in the notice inventory. A
# directory present in the tree with no row is a shipped binary with no notice,
# which is what the gate exists to stop.
# ---------------------------------------------------------------------------
$requiredFiles = @(
    "THIRD-PARTY-LICENSES.md",
    "THIRD-PARTY-LICENSES-RUST.html",
    "icc\Adobe-Color-Profile-License.txt"
)

$bad = @()
$relatives = $entries | ForEach-Object { $_.relative }
$relativeSet = [System.Collections.Generic.HashSet[string]]::new(
    [string[]]$relatives, [System.StringComparer]::OrdinalIgnoreCase)

foreach ($required in $requiredFiles) {
    if (-not $relativeSet.Contains($required)) {
        $bad += "the payload carries no $required"
    }
}

if (-not (Test-Path $Notices)) {
    $bad += "the notice inventory is missing: $Notices"
    $noticeBody = ""
} else {
    $noticeBody = Get-Content $Notices -Raw -Encoding UTF8
}

$topLevel = [System.Collections.Generic.HashSet[string]]::new([System.StringComparer]::OrdinalIgnoreCase)
foreach ($rel in $relatives) {
    $head = ($rel -split '[\\/]')[0]
    if ($rel -match '[\\/]') { [void]$topLevel.Add($head) }
}
foreach ($dir in $topLevel) {
    if (-not $runtimes.ContainsKey($dir)) {
        # A payload directory nobody has classified is a shipped component
        # whose notice obligation nobody has decided. Refuse rather than guess.
        $bad += "$dir\: a payload directory with no entry in this script's notice map"
        continue
    }
    if (-not $runtimes[$dir]) { continue }
    if ($noticeBody -and $noticeBody -notlike "*$($runtimes[$dir])*") {
        $bad += "$dir\: ships with no '$($runtimes[$dir])' row in THIRD-PARTY-LICENSES.md"
    }
}

# The colour profiles are named individually by their ICC description string,
# the condition bundle-icc.ps1 enforces for the installer. The zip ships the
# same bytes and inherits the same condition.
$iccManifest = Join-Path $ProjectRoot "scripts\icc-profiles.tsv"
if (Test-Path $iccManifest) {
    $seenHeader = $false
    foreach ($line in (Get-Content $iccManifest -Encoding UTF8)) {
        if (-not $seenHeader) {
            if ($line -match '^description\t') { $seenHeader = $true }
            continue
        }
        if (-not $line.Trim()) { continue }
        $description = ($line -split "`t")[0].Trim()
        if ($description -and $noticeBody -and $noticeBody -notlike "*$description*") {
            $bad += "$description : a shipped profile with no row in THIRD-PARTY-LICENSES.md"
        }
    }
} else {
    $bad += "the colour-profile manifest is missing: $iccManifest"
}

if ($bad) {
    Write-Error ("portable notice gate refused:`n  " + ($bad -join "`n  "))
    exit 1
}

# MAINBINARYSRCPATH is no longer the file NSIS packed. Read that file from the
# installer itself, with no installation, registry writes, or extra signing.
# 7-Zip is supplied by the Windows runner image; discover it locally too.
if (-not $Installer) {
    $bundle = [IO.Path]::GetFullPath((Join-Path (Split-Path $Manifest -Parent) '..\..\bundle\nsis'))
    $installers = @(Get-ChildItem -LiteralPath $bundle -Filter '*-setup.exe' -File)
    if ($installers.Count -ne 1) { throw "expected one installer in $bundle, found $($installers.Count)" }
    $Installer = $installers[0].FullName
}
$Installer = (Resolve-Path -LiteralPath $Installer).Path
$sevenZipCommand = Get-Command 7z.exe -ErrorAction SilentlyContinue
$sevenZip = if ($sevenZipCommand) { $sevenZipCommand.Source } else { "$env:ProgramFiles\7-Zip\7z.exe" }
if (-not (Test-Path -LiteralPath $sevenZip -PathType Leaf)) { throw '7-Zip is required to read the installer payload (7z.exe not found)' }
if ($ExpectSigned) {
    . "$PSScriptRoot\windows-signing.ps1"
    Assert-AuthenticodeSigned -Path $Installer -ExpectedSubjectCommonName $env:SPECTRAPDF_SIGN_SUBJECT_CN
}
# Fresh directory on EVERY invocation, including -Verify: never trust an old
# extraction as evidence for a new installer. A script-managed temporary tree
# is removed in finally, including after a failed signature/hash gate.
$installerTree = Join-Path ([IO.Path]::GetTempPath()) ("portable-installer-" + [guid]::NewGuid().ToString('N'))
New-Item -ItemType Directory -Path $installerTree | Out-Null
try {
    $extractNames = @($binaryName, 'uninstall.exe')
    $inventoryNames = @('payload-files.txt', 'payload-files.txt.sig')
    if ($IncludeInstalledUpdateArtifacts) { $extractNames += $inventoryNames }
    $listing = & $sevenZip l -slt -tNsis $Installer @extractNames 2>&1
    if ($LASTEXITCODE -ne 0) { throw "cannot list installer payload: $($listing -join "`n")" }
    foreach ($name in $extractNames) {
        $hits = @($listing | Where-Object { $_ -ceq "Path = $name" })
        if ($hits.Count -ne 1) { throw "expected one $name in installer, found $($hits.Count)" }
    }
    $uninstallerSource = Join-Path $installerTree 'uninstall.exe'
    if ($IncludeInstalledUpdateArtifacts) {
        $uninstallerPath = Join-Path ([IO.Path]::GetFullPath($OutputDirectory)) "spectrapdf-$version-uninstall.exe"
    }
    $extraction = & $sevenZip x -y -bd -tNsis "-o$installerTree" $Installer @extractNames 2>&1
    if ($LASTEXITCODE -ne 0) { throw "cannot extract installer payload: $($extraction -join "`n")" }
    $entries[0].source = Join-Path $installerTree $binaryName
    foreach ($name in @($binaryName, 'uninstall.exe')) {
        $path = Join-Path $installerTree $name
        if (-not (Test-Path -LiteralPath $path -PathType Leaf)) { throw "installer extraction produced no $name" }
        if ($ExpectSigned) {
            Assert-AuthenticodeSigned -Path $path -ExpectedSubjectCommonName $env:SPECTRAPDF_SIGN_SUBJECT_CN
        }
    }
    if ($IncludeInstalledUpdateArtifacts) {
        foreach ($name in $inventoryNames) {
            $match = @($entries | Where-Object { $_.name -ceq $name })
            if ($match.Count -ne 1) { throw "expected one $name in the installer File map" }
            $match[0].source = Join-Path $installerTree $name
        }
        $inventory = Get-PortablePayloadInventory -Names @(
            $entries | Where-Object { $inventoryNames -cnotcontains $_.name } | ForEach-Object { $_.name }
        )
        $inventoryPath = Join-Path $installerTree 'payload-files.txt'
        $expectedBytes = [Text.UTF8Encoding]::new($false, $true).GetBytes($inventory)
        $actualBytes = [IO.File]::ReadAllBytes($inventoryPath)
        if ([Convert]::ToBase64String($actualBytes) -cne [Convert]::ToBase64String($expectedBytes)) {
            throw 'signed installed inventory differs from the installer File map'
        }
        $verifyArguments = @(
            '-I', "$PSScriptRoot\verify_minisign.py", '--public-key-from-conf', $TauriConfig,
            '--signature-file', "$inventoryPath.sig", '--file', $inventoryPath,
            '--expect-file', "spectrapdf-$version-payload-files.txt"
        )
        & $Python @verifyArguments
        if ($LASTEXITCODE -ne 0) { throw 'installed payload inventory signature does not verify' }
    }

    # The File Explorer command handler ships as two DLLs and two packages. A
    # manifest that carries the shell directory carries all four, each signed;
    # a tag built before the handler existed carries none.
    if (@($entries | Where-Object { $_.name -like 'shell/*' }).Count -gt 0) {
        foreach ($shellName in @(
            'shell/x64/spectrapdf_shell.dll', 'shell/arm64/spectrapdf_shell.dll',
            'shell/SpectraPDF.ExplorerCommands_x64.msix', 'shell/SpectraPDF.ExplorerCommands_arm64.msix'
        )) {
            $hit = @($entries | Where-Object { $_.name -ceq $shellName })
            if ($hit.Count -ne 1) { throw "the installer manifest carries a shell directory without $shellName" }
            if ($ExpectSigned) {
                Assert-AuthenticodeSigned -Path $hit[0].source -ExpectedSubjectCommonName $env:SPECTRAPDF_SIGN_SUBJECT_CN
            }
        }
    }

# ---------------------------------------------------------------------------
# -Verify: compare the manifest's tree against a directory, write nothing.
# ---------------------------------------------------------------------------
if ($Verify) {
    if (-not (Test-Path $Verify)) { throw "nothing to verify against: $Verify" }
    $root = (Resolve-Path $Verify).Path
    $actual = [System.Collections.Generic.HashSet[string]]::new([System.StringComparer]::OrdinalIgnoreCase)
    foreach ($f in (Get-ChildItem -LiteralPath $root -Recurse -File -Force)) {
        [void]$actual.Add($f.FullName.Substring($root.Length).TrimStart('\', '/'))
    }
    $treeNames = @($entries | ForEach-Object { $_.name.Replace('/', '\') })
    $treeNameSet = [System.Collections.Generic.HashSet[string]]::new(
        [string[]]$treeNames, [System.StringComparer]::OrdinalIgnoreCase)
    # install-record.json is the installer's own marker and is expected to be
    # absent from a portable tree; it is never in the manifest either.
    $missing = @($treeNames | Where-Object { -not $actual.Contains($_) })
    $extra = @($actual | Where-Object { -not $treeNameSet.Contains($_) })
    if ($missing -or $extra) {
        $report = @()
        if ($missing) { $report += "in the installer manifest but not in the tree:`n    " + ($missing -join "`n    ") }
        if ($extra) { $report += "in the tree but not in the installer manifest:`n    " + ($extra -join "`n    ") }
        Write-Error ("the portable tree does not match the installer's staging:`n  " + ($report -join "`n  "))
        exit 1
    }
    foreach ($e in $entries) {
        $dest = Join-Path $root $e.name.Replace('/', '\')
        $e.sha256 = (Get-FileHash -LiteralPath $e.source -Algorithm SHA256).Hash
        if ((Get-FileHash -LiteralPath $dest -Algorithm SHA256).Hash -cne $e.sha256) {
            throw "portable bytes differ from installer payload source: $($e.relative)"
        }
    }
    if ($IncludeInstalledUpdateArtifacts) {
        if (-not (Test-Path -LiteralPath $uninstallerPath -PathType Leaf)) {
            throw "no installed update uninstaller at $uninstallerPath"
        }
        if ((Get-FileHash -LiteralPath $uninstallerPath -Algorithm SHA256).Hash -cne
            (Get-FileHash -LiteralPath $uninstallerSource -Algorithm SHA256).Hash) {
            throw 'installed update uninstaller differs from the installer payload'
        }
    }
    Write-Host "Verified: $($relatives.Count) payload entries match by path and SHA-256; app bytes came from the installer."
    # The archive is what ships; the tree is only its source. A missing archive
    # is a refusal, never a pass by omission.
    if (-not $Archive) { $Archive = Join-Path ([IO.Path]::GetFullPath($OutputDirectory)) "spectrapdf-$version-portable.zip" }
    $problems = @(Test-PortableArchive -Path $Archive -Expected $entries)
    if ($problems.Count -gt 0) {
        Write-Error ("the portable archive does not match the installer's staging:`n  " + ($problems -join "`n  "))
        exit 1
    }
    Write-Host "Verified archive: $Archive; $($entries.Count) entries match by canonical name, both header copies and SHA-256."
    exit 0
}

# ---------------------------------------------------------------------------
# Every source must exist before anything is copied: a partial staging tree
# must not produce a partial zip, the bundle-icc.ps1 discipline.
# ---------------------------------------------------------------------------
$missingSources = @()
foreach ($e in $entries) {
    if (-not (Test-Path -LiteralPath $e.source -PathType Leaf)) {
        $missingSources += "$($e.relative) <- $($e.source)"
    }
}
if ($missingSources) {
    throw "payload sources missing:`n  " + ($missingSources -join "`n  ")
}

$OutputDirectory = [IO.Path]::GetFullPath($OutputDirectory)
$staging = Join-Path $OutputDirectory "tree.staging"
# Refuse redirected ancestors before either writing or recursively removing
# the exact generated child tree, including when that child does not yet exist.
$existing = $staging
while (-not (Test-Path -LiteralPath $existing)) { $existing = Split-Path $existing -Parent }
$ancestor = Get-Item -LiteralPath $existing -Force
while ($ancestor) {
    if ($ancestor.Attributes -band [IO.FileAttributes]::ReparsePoint) { throw "redirected portable staging path: $($ancestor.FullName)" }
    $ancestor = $ancestor.Parent
}
if (Test-Path -LiteralPath $staging) {
    Remove-Item -LiteralPath $staging -Recurse -Force
}
New-Item -ItemType Directory -Force -Path $staging | Out-Null

$archiveEntries = @()
foreach ($e in $entries) {
    $dest = Join-Path $staging $e.name.Replace('/', '\')
    $parent = Split-Path $dest -Parent
    if (-not (Test-Path $parent)) { New-Item -ItemType Directory -Force -Path $parent | Out-Null }
    Copy-Item -LiteralPath $e.source -Destination $dest -Force
    $e.sha256 = (Get-FileHash -LiteralPath $e.source -Algorithm SHA256).Hash
    if ((Get-FileHash -LiteralPath $dest -Algorithm SHA256).Hash -cne $e.sha256) {
        throw "portable copy differs from installer payload source: $($e.relative)"
    }
    $archiveEntries += [pscustomobject]@{ name = $e.name; source = $dest; sha256 = $e.sha256 }
}

$zipName = "spectrapdf-$version-portable.zip"
$zipPath = Join-Path $OutputDirectory $zipName

# Entries are named from the manifest, one per staged file, so the archive
# opens onto the executable with no wrapper directory and carries hidden files
# the archive module's wildcard walk would drop. The writer verifies the
# finished bytes under a name it alone owns and only then replaces any
# archive already at this path, so a refused build leaves the previous
# verified archive in place rather than nothing.
Write-PortableArchive -Path $zipPath -Entries $archiveEntries | Out-Null
if ($IncludeInstalledUpdateArtifacts) {
    Copy-Item -LiteralPath $uninstallerSource -Destination $uninstallerPath -Force
    Write-Host "Wrote $uninstallerPath"
}

# The staging tree stays: the CI gate verifies it against the installer's own,
# and deleting it would make that check re-extract a 12,000-file archive.
$sizeMB = [math]::Round(((Get-Item $zipPath).Length / 1MB), 1)
Write-Host "Wrote $zipPath ($($entries.Count) payload entries, ${sizeMB}MB)"
Write-Host "Tree staged at $staging"
} finally {
    Remove-Item -LiteralPath $installerTree -Recurse -Force
}
