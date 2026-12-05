# Shared Authenticode helpers for the release pipeline: locating the signing
# tools on a runner, and asserting that a produced file carries the signature
# the release is gated on.
#
# Tool locations are DISCOVERED, never pinned. signtool ships in every Windows
# SDK build directory and again with the Artifact Signing client tools, and the
# client tools' install root differs between the winget package and the NuGet
# payload; a hard-coded path goes stale on the next runner image. Both
# resolvers take an explicit override from the environment for the case where
# discovery is wrong.

function Get-NewestByVersionThenTime([object[]]$files) {
    # Windows SDK bin directories sort wrong as strings (10.0.22621 vs
    # 10.0.9). Version-sort the containing directory where it parses; fall
    # back to write time.
    return @($files | Sort-Object -Property @{ Expression = {
        $parsed = [version]"0.0"
        $name = Split-Path (Split-Path $_.FullName -Parent) -Leaf
        if ([version]::TryParse($name, [ref]$parsed)) { $parsed } else { [version]"0.0" }
    } }, LastWriteTime -Descending)
}

function Get-SignToolPath {
    if ($env:SPECTRAPDF_SIGNTOOL) {
        if (-not (Test-Path -LiteralPath $env:SPECTRAPDF_SIGNTOOL)) {
            throw "SPECTRAPDF_SIGNTOOL is set to '$env:SPECTRAPDF_SIGNTOOL', which does not exist"
        }
        return (Resolve-Path -LiteralPath $env:SPECTRAPDF_SIGNTOOL).Path
    }
    $roots = @(
        "${env:ProgramFiles(x86)}\Windows Kits\10\bin",
        "${env:ProgramFiles}\Windows Kits\10\bin",
        "${env:LOCALAPPDATA}\Microsoft\MicrosoftTrustedSigningClientTools",
        "${env:LOCALAPPDATA}\Microsoft\AzureArtifactSigningClientTools",
        "${env:ProgramFiles}\Microsoft\Azure Artifact Signing Client Tools"
    ) | Where-Object { $_ -and (Test-Path -LiteralPath $_) }
    foreach ($root in $roots) {
        $hits = @(Get-ChildItem -LiteralPath $root -Recurse -Filter "signtool.exe" -File -ErrorAction SilentlyContinue |
            Where-Object { $_.FullName -like "*\x64\*" })
        if ($hits.Count -gt 0) { return (Get-NewestByVersionThenTime $hits)[0].FullName }
    }
    $onPath = Get-Command signtool.exe -ErrorAction SilentlyContinue
    if ($onPath) { return $onPath.Source }
    throw "signtool.exe (x64) was not found. Searched: $($roots -join '; ')"
}

# Identify native images by their PE headers, not their suffix. Vendor files
# can use any extension, so an extension allow-list is not a complete audit.
function Test-PortableExecutable {
    param([Parameter(Mandatory = $true)][string]$Path)
    if (-not (Test-Path -LiteralPath $Path -PathType Leaf)) { return $false }
    $stream = $null
    $reader = $null
    try {
        $stream = [System.IO.File]::Open($Path, [System.IO.FileMode]::Open, [System.IO.FileAccess]::Read, [System.IO.FileShare]::ReadWrite)
        if ($stream.Length -lt 64) { return $false }
        $reader = [System.IO.BinaryReader]::new($stream)
        if ($reader.ReadUInt16() -ne 0x5A4D) { return $false } # MZ
        $stream.Position = 0x3C
        $peOffset = $reader.ReadInt32()
        if ($peOffset -lt 64 -or $peOffset -gt ($stream.Length - 4)) { return $false }
        $stream.Position = $peOffset
        return $reader.ReadUInt32() -eq 0x00004550 # PE\0\0
    } catch {
        throw "Cannot inspect PE header for '$Path': $($_.Exception.Message)"
    } finally {
        if ($reader) { $reader.Dispose() } elseif ($stream) { $stream.Dispose() }
    }
}

# Names the members of a zip-format file that are native images. A file without
# the zip signature yields nothing; a zip that cannot be read is an error.
function Get-ArchivedPortableExecutables {
    param([Parameter(Mandatory = $true)][string]$Path)
    $stream = [System.IO.File]::Open($Path, [System.IO.FileMode]::Open, [System.IO.FileAccess]::Read, [System.IO.FileShare]::ReadWrite)
    try {
        $magic = New-Object byte[] 4
        if ($stream.Read($magic, 0, 4) -ne 4) { return }
        if (-not ($magic[0] -eq 0x50 -and $magic[1] -eq 0x4B -and $magic[2] -eq 3 -and $magic[3] -eq 4)) { return }
    } finally {
        $stream.Dispose()
    }
    Add-Type -AssemblyName System.IO.Compression.FileSystem
    try {
        $archive = [System.IO.Compression.ZipFile]::OpenRead($Path)
    } catch {
        throw "Cannot read the archive '$Path': $($_.Exception.Message)"
    }
    try {
        foreach ($entry in $archive.Entries) {
            if ($entry.Length -lt 68) { continue }
            $content = $entry.Open()
            try {
                $head = New-Object byte[] 4096
                $length = 0
                while ($length -lt $head.Length) {
                    $read = $content.Read($head, $length, $head.Length - $length)
                    if ($read -le 0) { break }
                    $length += $read
                }
            } finally {
                $content.Dispose()
            }
            if ($length -lt 68 -or $head[0] -ne 0x4D -or $head[1] -ne 0x5A) { continue }
            $offset = [System.BitConverter]::ToInt32($head, 0x3C)
            if ($offset -lt 64 -or $offset -gt ($length - 4)) { continue }
            if ([System.BitConverter]::ToUInt32($head, $offset) -eq 0x00004550) { $entry.FullName }
        }
    } finally {
        $archive.Dispose()
    }
}

function Get-PortableExecutableFiles {
    param([Parameter(Mandatory = $true)][string]$Root)
    if (-not (Test-Path -LiteralPath $Root -PathType Container)) {
        throw "PE inventory root not found: $Root"
    }
    $images = [System.Collections.Generic.List[System.IO.FileInfo]]::new()
    $files = Get-ChildItem -LiteralPath $Root -Recurse -File -Force -ErrorAction Stop
    foreach ($file in $files) {
        if ($file.Attributes -band [System.IO.FileAttributes]::ReparsePoint) { continue }
        if (Test-PortableExecutable -Path $file.FullName) { $images.Add($file) }
    }
    return $images.ToArray()
}

# MakeAppx packs the File Explorer command packages. Same discovery as
# signtool: the newest Windows SDK build directory, x64 host tools.
function Get-MakeAppxPath {
    if ($env:SPECTRAPDF_MAKEAPPX) {
        if (-not (Test-Path -LiteralPath $env:SPECTRAPDF_MAKEAPPX)) {
            throw "SPECTRAPDF_MAKEAPPX is set to '$env:SPECTRAPDF_MAKEAPPX', which does not exist"
        }
        return (Resolve-Path -LiteralPath $env:SPECTRAPDF_MAKEAPPX).Path
    }
    $roots = @(
        "${env:ProgramFiles(x86)}\Windows Kits\10\bin",
        "${env:ProgramFiles}\Windows Kits\10\bin"
    ) | Where-Object { $_ -and (Test-Path -LiteralPath $_) }
    foreach ($root in $roots) {
        $hits = @(Get-ChildItem -LiteralPath $root -Recurse -Filter "makeappx.exe" -File -ErrorAction SilentlyContinue |
            Where-Object { $_.FullName -like "*\x64\*" })
        if ($hits.Count -gt 0) { return (Get-NewestByVersionThenTime $hits)[0].FullName }
    }
    $onPath = Get-Command makeappx.exe -ErrorAction SilentlyContinue
    if ($onPath) { return $onPath.Source }
    throw "makeappx.exe (x64) was not found; install the Windows SDK. Searched: $($roots -join '; ')"
}

# The client tools MSI writes its payload under a location that is not
# derivable from the package id, so the uninstall entry's InstallLocation is the
# only authoritative source; the fixed roots below are a fallback for payloads
# that register no location. Uninstall entries carry arbitrary value sets, so a
# missing DisplayName or InstallLocation is normal and reads as an empty string.
function Get-ArtifactSigningInstallHits {
    # Discovery only: any failure reading the registry yields no hits rather
    # than aborting a caller that has fixed roots to fall back on.
    try {
        $keys = @(
            "HKLM:\SOFTWARE\Microsoft\Windows\CurrentVersion\Uninstall\*",
            "HKLM:\SOFTWARE\WOW6432Node\Microsoft\Windows\CurrentVersion\Uninstall\*",
            "HKCU:\SOFTWARE\Microsoft\Windows\CurrentVersion\Uninstall\*"
        )
        $hits = @()
        foreach ($key in $keys) {
            $entries = @(Get-ItemProperty -Path $key -ErrorAction SilentlyContinue)
            foreach ($entry in $entries) {
                $name = [string]$entry.DisplayName
                if (-not $name) { continue }
                if ($name -notlike "*Artifact Signing*" -and $name -notlike "*Trusted Signing*") { continue }
                $location = [string]$entry.InstallLocation
                $hits += [pscustomobject]@{ DisplayName = $name; InstallLocation = $location }
            }
        }
        return @($hits)
    } catch {
        return @()
    }
}

function Get-ArtifactSigningDlibPath {
    if ($env:SPECTRAPDF_SIGN_DLIB) {
        if (-not (Test-Path -LiteralPath $env:SPECTRAPDF_SIGN_DLIB)) {
            throw "SPECTRAPDF_SIGN_DLIB is set to '$env:SPECTRAPDF_SIGN_DLIB', which does not exist"
        }
        return (Resolve-Path -LiteralPath $env:SPECTRAPDF_SIGN_DLIB).Path
    }
    # An optional prefix: registered locations are searched first where they
    # exist, and their absence leaves the fixed roots as the whole list.
    $registered = @(Get-ArtifactSigningInstallHits | ForEach-Object { [string]$_.InstallLocation })
    $roots = @(
        $registered +
        @(
            "${env:LOCALAPPDATA}\Microsoft\MicrosoftTrustedSigningClientTools",
            "${env:LOCALAPPDATA}\Microsoft\AzureArtifactSigningClientTools",
            "${env:ProgramFiles}\Microsoft\Azure Artifact Signing Client Tools",
            "${env:ProgramFiles}\Microsoft",
            "${env:ProgramFiles}\Microsoft SDKs",
            "${env:ProgramFiles(x86)}\Microsoft",
            "${env:LOCALAPPDATA}\Microsoft\WinGet\Packages"
        )
    ) | Where-Object { $_ -and (Test-Path -LiteralPath $_) }
    foreach ($root in $roots) {
        $hits = @(Get-ChildItem -LiteralPath $root -Recurse -Filter "Azure.CodeSigning.Dlib.dll" -File -ErrorAction SilentlyContinue)
        # The x64 payload is the one that pairs with the x64 signtool; a
        # bitness mismatch fails inside signtool with an opaque load error.
        $x64 = @($hits | Where-Object { $_.FullName -like "*\x64\*" })
        if ($x64.Count -gt 0) { return ($x64 | Sort-Object LastWriteTime -Descending)[0].FullName }
        if ($hits.Count -gt 0) { return ($hits | Sort-Object LastWriteTime -Descending)[0].FullName }
    }
    throw "Azure.CodeSigning.Dlib.dll was not found. Searched: $($roots -join '; ')"
}

# The publish gate. A file that reaches this and is not chain-valid, not signed
# by the expected subject, or not timestamped stops the release: an untimestamped
# signature stops verifying the day the daily-rotated certificate expires.
function Assert-AuthenticodeSigned {
    param(
        [Parameter(Mandatory = $true)][string]$Path,
        [Parameter(Mandatory = $true)][string]$ExpectedSubjectCommonName
    )
    if (-not (Test-Path -LiteralPath $Path)) { throw "cannot verify signature: no file at $Path" }
    $signtool = Get-SignToolPath
    $output = & $signtool verify /pa /v $Path 2>&1
    $code = $LASTEXITCODE
    if ($code -ne 0) {
        throw "signtool verify /pa failed for $Path (exit $code):`n$($output -join "`n")"
    }
    $signature = Get-AuthenticodeSignature -LiteralPath $Path
    if ([string]$signature.Status -cne "Valid") {
        throw "$Path is not validly signed (status $($signature.Status): $($signature.StatusMessage))"
    }
    if (-not $signature.SignerCertificate) { throw "$Path carries no signer certificate" }
    $subject = [string]$signature.SignerCertificate.Subject
    $cn = $signature.SignerCertificate.GetNameInfo([System.Security.Cryptography.X509Certificates.X509NameType]::SimpleName, $false)
    if ([string]$cn -cne $ExpectedSubjectCommonName) {
        throw "$Path is signed by '$cn', expected '$ExpectedSubjectCommonName' (subject: $subject)"
    }
    if (-not $signature.TimeStamperCertificate) {
        throw "$Path is signed but not timestamped; the signature dies with the signing certificate"
    }
    Write-Host "signature ok: $Path (CN=$cn, timestamped by $($signature.TimeStamperCertificate.Subject))"
}

# The signed set. The bundler runs the sign command for every binary it
# produces or stages -- NSIS plugin DLLs and every unsigned exe/dll among the
# vendored resources included -- and only these are ours to sign: the app
# executable, the installer, the uninstaller, and the File Explorer command
# handler and its packages, plus unsigned native resources and NSIS plugins
# (.pyd, .dll, .exe).

# Valid vendor signatures are preserved. Unsigned plugins receive our
# signature before packaging.
#
# The decision is path-based so it holds for a file that does not exist yet.
# Paths arrive with mixed separators and unresolved `..` segments, so they are
# normalized before matching. The uninstaller has no stable name: makensis
# generates it as a temp file and substitutes that path for `%1` at compile
# time, so it is matched by makensis's own temp-file shape.
function Test-SignedArtifact {
    param(
        [Parameter(Mandatory = $true, Position = 0)][string]$Path
    )
    $full = [System.IO.Path]::GetFullPath(($Path -replace '/', '\'))
    $leaf = [System.IO.Path]::GetFileName($full)
    $segments = @($full.Split('\') | Where-Object { $_ })
    $parents = @($segments | Select-Object -SkipLast 1)

    # Native resource payloads and NSIS plugins are signed when needed to
    # satisfy Smart App Control. Valid vendor signatures are preserved by
    # sign-windows.ps1.
    foreach ($segment in $parents) {
        if ($segment -ieq "Plugins" -or $segment -ieq "resources") {
            return Test-PortableExecutable -Path $full
        }
    }

    $parent = if ($segments.Count -ge 2) { $segments[-2] } else { "" }
    $grandparent = if ($segments.Count -ge 3) { $segments[-3] } else { "" }

    # The app executable, as cargo built it, before NSIS packs it.
    if ($leaf -ieq "spectrapdf.exe" -and ($parent -ieq "release" -or $parent -ieq "debug")) {
        return $true
    }
    # The installer, under the bundle output for either NSIS target.
    if ($leaf -like "*-setup.exe" -and $grandparent -ieq "bundle" -and
        ($parent -ieq "nsis" -or $parent -ieq "nsis-updater")) {
        return $true
    }
    # The uninstaller makensis hands to `!uninstfinalize`.
    if ($leaf -imatch '^ns[0-9A-Za-z]{1,10}\.tmp$') { return $true }
    # The File Explorer command handler, as cargo built it for one target.
    if ($leaf -ieq "spectrapdf_shell.dll" -and $parent -ieq "release") { return $true }
    # Its sparse packages, where build-shell-menu.ps1 packs them.
    if ($leaf -imatch '^SpectraPDF\.ExplorerCommands_(x64|arm64)\.msix$' -and $parent -ieq "shell-menu-stage") {
        return $true
    }

    return $false
}
