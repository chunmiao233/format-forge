[CmdletBinding()]
param(
    [Parameter(Mandatory = $true)]
    [ValidateSet("x86_64-pc-windows-msvc")]
    [string]$Target,

    [string]$OutDir
)

Set-StrictMode -Version Latest
$ErrorActionPreference = "Stop"

try {
    [Console]::OutputEncoding = New-Object -TypeName System.Text.UTF8Encoding -ArgumentList $false
} catch {
}
$OutputEncoding = New-Object -TypeName System.Text.UTF8Encoding -ArgumentList $false

function Write-PackageProgress {
    param([Parameter(Mandatory = $true)][string]$Message)

    # Progress is written to the host (information) stream only. Several
    # functions in this script use the success output stream as their
    # return channel, so progress text must never enter that stream.
    # Added after the round 6-8 stalls: the script previously produced
    # no output at all until it finished, which made a hang impossible
    # to localize from the CI log.
    $stamp = [DateTime]::UtcNow.ToString("yyyy-MM-ddTHH:mm:ssZ")
    Write-Host "[package][$stamp] $Message"
}

function Get-FullPathNormalized {
    param([Parameter(Mandatory = $true)][string]$Path)

    $full = [System.IO.Path]::GetFullPath($Path)
    if ($full.Length -gt 3) {
        $full = $full.TrimEnd([char[]]"\/")
    }
    return $full
}

function Get-Sha256 {
    param([Parameter(Mandatory = $true)][string]$Path)

    $hash = Get-FileHash -LiteralPath $Path -Algorithm SHA256 -ErrorAction Stop
    return $hash.Hash.ToLowerInvariant()
}

function Assert-RegularFile {
    param(
        [Parameter(Mandatory = $true)][string]$Path,
        [Parameter(Mandatory = $true)][string]$Label
    )

    if (-not (Test-Path -LiteralPath $Path -PathType Leaf)) {
        throw "$Label is missing: $Path"
    }
    $item = Get-Item -LiteralPath $Path -Force
    if (($item.Attributes -band [System.IO.FileAttributes]::ReparsePoint) -ne 0) {
        throw "$Label must not be a link or reparse point: $Path"
    }
}

function Assert-RegularDirectory {
    param(
        [Parameter(Mandatory = $true)][string]$Path,
        [Parameter(Mandatory = $true)][string]$Label
    )

    if (-not (Test-Path -LiteralPath $Path -PathType Container)) {
        throw "$Label is missing: $Path"
    }
    $item = Get-Item -LiteralPath $Path -Force
    if (($item.Attributes -band [System.IO.FileAttributes]::ReparsePoint) -ne 0) {
        throw "$Label must not be a link or reparse point: $Path"
    }
}

function Write-Utf8Lf {
    param(
        [Parameter(Mandatory = $true)][string]$Path,
        [Parameter(Mandatory = $true)][string]$Text
    )

    $normalized = $Text -replace "`r`n", "`n"
    $normalized = $normalized -replace "`r", "`n"
    if (-not $normalized.EndsWith("`n")) {
        $normalized += "`n"
    }
    $encoding = New-Object -TypeName System.Text.UTF8Encoding -ArgumentList $false
    [System.IO.File]::WriteAllText($Path, $normalized, $encoding)
}

function Get-OptionalProperty {
    param(
        [AllowNull()]$Object,
        [Parameter(Mandatory = $true)][string]$Name
    )

    if ($null -eq $Object) {
        return $null
    }
    $property = $Object.PSObject.Properties[$Name]
    if ($null -eq $property) {
        return $null
    }
    return $property.Value
}

function Invoke-NativeCapture {
    param(
        [Parameter(Mandatory = $true)][string]$FilePath,
        [string[]]$Arguments = @()
    )

    $stdoutPath = [System.IO.Path]::GetTempFileName()
    $stderrPath = [System.IO.Path]::GetTempFileName()
    $oldErrorActionPreference = $ErrorActionPreference
    $nativePreferenceVariable = Get-Variable -Name PSNativeCommandUseErrorActionPreference -ErrorAction SilentlyContinue
    $hadNativePreference = $null -ne $nativePreferenceVariable
    $oldNativePreference = $null

    try {
        $ErrorActionPreference = "Continue"
        if ($hadNativePreference) {
            $oldNativePreference = $nativePreferenceVariable.Value
            $PSNativeCommandUseErrorActionPreference = $false
        }

        $exitCode = 0
        try {
            # Feed the child an immediately-at-EOF stdin. In CI this
            # script's own stdin is an open runner pipe that never
            # reaches EOF; a child process that reads (or waits on)
            # stdin would otherwise block forever with no output. No
            # call site in this script needs interactive stdin.
            $null | & $FilePath @Arguments 1> $stdoutPath 2> $stderrPath
            $exitCode = $LASTEXITCODE
        } finally {
            if ($hadNativePreference) {
                $PSNativeCommandUseErrorActionPreference = $oldNativePreference
            }
            $ErrorActionPreference = $oldErrorActionPreference
        }

        $stdoutText = [System.IO.File]::ReadAllText($stdoutPath)
        $stderrText = [System.IO.File]::ReadAllText($stderrPath)
        return [pscustomobject]@{
            ExitCode = [int]$exitCode
            StandardOutput = [string]$stdoutText
            StandardError = [string]$stderrText
        }
    } finally {
        Remove-Item -LiteralPath $stdoutPath -Force -ErrorAction SilentlyContinue
        Remove-Item -LiteralPath $stderrPath -Force -ErrorAction SilentlyContinue
    }
}

function Invoke-NativeChecked {
    param(
        [Parameter(Mandatory = $true)][string]$FilePath,
        [string[]]$Arguments = @(),
        [Parameter(Mandatory = $true)][string]$Description
    )

    $result = Invoke-NativeCapture -FilePath $FilePath -Arguments $Arguments
    if ($result.ExitCode -ne 0) {
        $detail = $result.StandardError.Trim()
        if ([string]::IsNullOrWhiteSpace($detail)) {
            $detail = $result.StandardOutput.Trim()
        }
        if ($detail.Length -gt 2000) {
            $detail = $detail.Substring(0, 2000)
        }
        throw "$Description failed with exit code $($result.ExitCode). $detail"
    }
    return $result
}

function Get-RequiredCommand {
    param([Parameter(Mandatory = $true)][string]$Name)

    $command = Get-Command -Name $Name -CommandType Application -ErrorAction SilentlyContinue | Select-Object -First 1
    if ($null -eq $command) {
        throw "Required command was not found: $Name"
    }
    return [string]$command.Source
}

function Get-SevenZipExe {
    # The FFmpeg source license extraction (phase 5) uses 7-Zip instead of
    # bsdtar: the System32 bsdtar list call on ffmpeg-8.1.2.tar.xz never
    # returns on the windows-2022 runner image (rounds 8 and 9 both stalled
    # on exactly that call). There is deliberately no bsdtar fallback for
    # the compressed source archives: if 7-Zip is missing, fail loudly.
    $candidates = @()
    if (-not [string]::IsNullOrWhiteSpace($env:ProgramFiles)) {
        $candidates += (Join-Path $env:ProgramFiles "7-Zip\7z.exe")
    }
    $programFilesX86 = [Environment]::GetEnvironmentVariable("ProgramFiles(x86)")
    if (-not [string]::IsNullOrWhiteSpace($programFilesX86)) {
        $candidates += (Join-Path $programFilesX86 "7-Zip\7z.exe")
    }
    foreach ($candidate in $candidates) {
        if (Test-Path -LiteralPath $candidate -PathType Leaf) {
            return [string]$candidate
        }
    }
    foreach ($name in @("7z.exe", "7z")) {
        $command = Get-Command -Name $name -CommandType Application -ErrorAction SilentlyContinue | Select-Object -First 1
        if ($null -ne $command) {
            return [string]$command.Source
        }
    }
    throw "7-Zip (7z.exe) was not found in the standard Program Files locations or on PATH. The FFmpeg source license extraction requires 7-Zip and does not fall back to bsdtar."
}

function Get-SevenZipInnerTarPath {
    param(
        [Parameter(Mandatory = $true)][string]$SevenZipExe,
        [Parameter(Mandatory = $true)][string]$ArchivePath,
        [Parameter(Mandatory = $true)][string]$ScratchDir
    )

    # The seven FFmpeg source archives pinned by ffmpeg.lock are compound
    # archives (.tar.xz / .tar.gz). bsdtar opens both layers in one call;
    # 7-Zip handles one layer at a time, so the inner .tar payload is
    # materialized in a scratch directory first and the caller then lists
    # and extracts from that .tar with 7-Zip as well.
    New-Item -ItemType Directory -Path $ScratchDir -Force | Out-Null
    $null = Invoke-NativeChecked -FilePath $SevenZipExe -Arguments @("x", "-y", "-o$ScratchDir", "--", $ArchivePath) -Description "7z unpack outer layer of $ArchivePath"
    $innerFiles = @(Get-ChildItem -LiteralPath $ScratchDir -File -Force)
    if ($innerFiles.Count -ne 1) {
        throw "Expected exactly one inner file when unpacking $ArchivePath with 7-Zip, found $($innerFiles.Count)."
    }
    $innerPath = [string]$innerFiles[0].FullName
    if (-not $innerPath.EndsWith(".tar", [System.StringComparison]::OrdinalIgnoreCase)) {
        throw "Inner payload of $ArchivePath is not a .tar file: $innerPath"
    }
    return $innerPath
}

function Read-JsonFile {
    param([Parameter(Mandatory = $true)][string]$Path)

    $text = [System.IO.File]::ReadAllText($Path)
    return ($text | ConvertFrom-Json)
}

function Get-PeInfo {
    param([Parameter(Mandatory = $true)][string]$Path)

    Assert-RegularFile -Path $Path -Label "PE file"
    $item = Get-Item -LiteralPath $Path -Force
    if ($item.Length -lt 0x40) {
        throw "PE file is too small: $Path"
    }

    $stream = [System.IO.File]::Open(
        $Path,
        [System.IO.FileMode]::Open,
        [System.IO.FileAccess]::Read,
        [System.IO.FileShare]::Read
    )
    $reader = New-Object -TypeName System.IO.BinaryReader -ArgumentList $stream
    try {
        $mz = $reader.ReadUInt16()
        if ($mz -ne 0x5A4D) {
            throw "File does not have an MZ header: $Path"
        }

        $stream.Position = 0x3C
        $peOffset = [int64]$reader.ReadUInt32()
        if ($peOffset -lt 0x40 -or ($peOffset + 24) -gt $stream.Length) {
            throw "Invalid PE header offset: $Path"
        }

        $stream.Position = $peOffset
        if ($reader.ReadUInt32() -ne 0x00004550) {
            throw "File does not have a PE signature: $Path"
        }

        $machine = [int]$reader.ReadUInt16()
        $sections = [int]$reader.ReadUInt16()
        $timestamp = [int64]$reader.ReadUInt32()
        $symbolTablePointer = [int64]$reader.ReadUInt32()
        $symbolCount = [int64]$reader.ReadUInt32()
        $optionalHeaderSize = [int]$reader.ReadUInt16()
        $characteristics = [int]$reader.ReadUInt16()

        if ($sections -le 0) {
            throw "PE file has no sections: $Path"
        }
        if ($optionalHeaderSize -lt 72) {
            throw "PE optional header is too small: $Path"
        }

        $optionalOffset = $peOffset + 24
        if (($optionalOffset + $optionalHeaderSize) -gt $stream.Length) {
            throw "PE optional header exceeds file length: $Path"
        }

        $stream.Position = $optionalOffset
        $magic = [int]$reader.ReadUInt16()
        $stream.Position = $optionalOffset + 68
        $subsystem = [int]$reader.ReadUInt16()
        $dllCharacteristics = [int]$reader.ReadUInt16()

        if (($characteristics -band 0x0002) -eq 0) {
            throw "PE file is not executable: $Path"
        }
        if ($machine -eq 0x8664 -and $magic -ne 0x20B) {
            throw "x64 PE file does not use the PE32+ optional header: $Path"
        }
        if ($machine -eq 0x14C -and $magic -ne 0x10B) {
            throw "x86 PE file does not use the PE32 optional header: $Path"
        }

        return [pscustomobject]@{
            Path = $Path
            Size = [int64]$item.Length
            Machine = $machine
            Magic = $magic
            Subsystem = $subsystem
            Characteristics = $characteristics
            DllCharacteristics = $dllCharacteristics
            Sections = $sections
            TimeDateStamp = $timestamp
            SymbolTablePointer = $symbolTablePointer
            SymbolCount = $symbolCount
        }
    } finally {
        $reader.Dispose()
    }
}

function Assert-GitClean {
    param(
        [Parameter(Mandatory = $true)][string]$GitExe,
        [Parameter(Mandatory = $true)][string]$RepoRoot
    )

    $diff = Invoke-NativeCapture -FilePath $GitExe -Arguments @("-C", $RepoRoot, "diff", "--quiet")
    if ($diff.ExitCode -ne 0) {
        throw "Tracked working-tree changes are present; refusing to package."
    }
    $cached = Invoke-NativeCapture -FilePath $GitExe -Arguments @("-C", $RepoRoot, "diff", "--cached", "--quiet")
    if ($cached.ExitCode -ne 0) {
        throw "Staged tracked changes are present; refusing to package."
    }
}

function Assert-TrackedFile {
    param(
        [Parameter(Mandatory = $true)][string]$GitExe,
        [Parameter(Mandatory = $true)][string]$RepoRoot,
        [Parameter(Mandatory = $true)][string]$RelativePath
    )

    $fullPath = Join-Path $RepoRoot ($RelativePath.Replace("/", "\"))
    Assert-RegularFile -Path $fullPath -Label "Required tracked file"
    $gitPath = $RelativePath.Replace("\", "/")
    $result = Invoke-NativeCapture -FilePath $GitExe -Arguments @("-C", $RepoRoot, "ls-files", "--error-unmatch", "--", $gitPath)
    if ($result.ExitCode -ne 0) {
        throw "Required file is not tracked by Git: $RelativePath"
    }
}

function Get-FFmpegSources {
    param([Parameter(Mandatory = $true)][string]$RepoRoot)

    $cacheDir = Join-Path $RepoRoot ".cache\ffmpeg-sources"
    Assert-RegularDirectory -Path $cacheDir -Label "FFmpeg source cache"

    $entries = @(Get-ChildItem -LiteralPath $cacheDir -Force)
    if ($entries.Count -ne 7) {
        throw "Expected exactly seven FFmpeg source packages in $cacheDir, found $($entries.Count)."
    }

    foreach ($entry in $entries) {
        if ($entry.PSIsContainer) {
            throw "Unexpected directory in FFmpeg source cache: $($entry.FullName)"
        }
        if (($entry.Attributes -band [System.IO.FileAttributes]::ReparsePoint) -ne 0) {
            throw "FFmpeg source package must not be a link: $($entry.FullName)"
        }
        if ($entry.Length -le 0) {
            throw "FFmpeg source package is empty: $($entry.FullName)"
        }
    }

    $lockPath = Join-Path $RepoRoot "ffmpeg.lock"
    Assert-RegularFile -Path $lockPath -Label "ffmpeg.lock"
    $lockText = [System.IO.File]::ReadAllText($lockPath)
    $lockHashSet = @{}
    $hashMatches = [regex]::Matches($lockText, "(?i)(?<![0-9a-f])[0-9a-f]{64}(?![0-9a-f])")
    foreach ($match in $hashMatches) {
        $lockHashSet[$match.Value.ToLowerInvariant()] = $true
    }
    if ($lockHashSet.Count -lt 7) {
        throw "ffmpeg.lock does not contain seven SHA-256 source digests."
    }

    $result = @()
    foreach ($entry in ($entries | Sort-Object -Property Name)) {
        $digest = Get-Sha256 -Path $entry.FullName
        if (-not $lockHashSet.ContainsKey($digest)) {
            throw "FFmpeg source package does not match ffmpeg.lock: $($entry.Name) sha256=$digest"
        }
        $result += [pscustomobject]@{
            Name = [string]$entry.Name
            Path = [string]$entry.FullName
            Sha256 = [string]$digest
        }
    }

    return $result
}

function Get-EngineInfo {
    param([Parameter(Mandatory = $true)][string]$EnginePath)

    $result = Invoke-NativeCapture -FilePath $EnginePath -Arguments @("-version")
    if ($result.ExitCode -ne 0) {
        throw "Built FFmpeg engine failed while reporting its version."
    }

    $text = $result.StandardOutput
    if ([string]::IsNullOrWhiteSpace($text)) {
        $text = $result.StandardError
    }
    $lines = @($text -split "\r?\n" | Where-Object { -not [string]::IsNullOrWhiteSpace($_) })
    if ($lines.Count -eq 0) {
        throw "Built FFmpeg engine returned no version information."
    }

    $firstLine = $lines[0].TrimStart([char]0xFEFF).Trim()
    if ($firstLine -notmatch "^ffmpeg version 8\.1\.2(?:\s|$)") {
        throw "Built FFmpeg engine version is not 8.1.2: $firstLine"
    }
    if ($text -notmatch "(?:^|\s)--enable-gpl(?:\s|$)") {
        throw "Built FFmpeg engine is not configured with --enable-gpl."
    }
    if ($text -notmatch "(?:^|\s)--enable-libx264(?:\s|$)") {
        throw "Built FFmpeg engine is not configured with --enable-libx264."
    }
    if ($text -match "(?:^|\s)--enable-nonfree(?:\s|$)") {
        throw "Built FFmpeg engine enables --enable-nonfree, which is incompatible with this release."
    }

    $isVersion3 = $text -match "(?:^|\s)--enable-version3(?:\s|$)"
    if ($isVersion3) {
        $gplMode = "GPLv3 (--enable-gpl with --enable-version3)"
    } else {
        $gplMode = "GPLv2+ (--enable-gpl without --enable-version3)"
    }

    return [pscustomobject]@{
        Version = "8.1.2"
        GplMode = [string]$gplMode
        X264Enabled = $true
    }
}

function Get-RuntimeDependencyInfo {
    param(
        [Parameter(Mandatory = $true)][string]$CargoExe,
        [Parameter(Mandatory = $true)][string]$GuiCrateDir,
        [Parameter(Mandatory = $true)][string]$RepoRoot,
        [Parameter(Mandatory = $true)][string]$TargetTriple
    )

    $manifestPath = Join-Path $GuiCrateDir "Cargo.toml"
    $metadataResult = Invoke-NativeCapture -FilePath $CargoExe -Arguments @(
        "metadata",
        "--manifest-path", $manifestPath,
        "--format-version", "1",
        "--locked",
        "--offline",
        "--filter-platform", $TargetTriple
    )
    if ($metadataResult.ExitCode -ne 0) {
        $detail = $metadataResult.StandardError.Trim()
        if ($detail.Length -gt 2000) {
            $detail = $detail.Substring(0, 2000)
        }
        throw "cargo metadata failed with exit code $($metadataResult.ExitCode). $detail"
    }

    $metadataText = $metadataResult.StandardOutput
    if ([string]::IsNullOrWhiteSpace($metadataText)) {
        throw "cargo metadata returned no JSON."
    }
    $metadata = $metadataText | ConvertFrom-Json
    $resolve = Get-OptionalProperty $metadata "resolve"
    if ($null -eq $resolve) {
        throw "cargo metadata did not contain a resolve graph."
    }
    $rootId = [string](Get-OptionalProperty $resolve "root")
    if ([string]::IsNullOrWhiteSpace($rootId)) {
        throw "cargo metadata did not identify a root package."
    }

    $packagesById = @{}
    foreach ($package in @($metadata.packages)) {
        $packagesById[[string]$package.id] = $package
    }
    $nodesById = @{}
    foreach ($node in @($resolve.nodes)) {
        $nodesById[[string]$node.id] = $node
    }

    $queue = New-Object -TypeName System.Collections.Queue
    $queue.Enqueue($rootId)
    $visited = @{}
    while ($queue.Count -gt 0) {
        $packageId = [string]$queue.Dequeue()
        if ($visited.ContainsKey($packageId)) {
            continue
        }
        $visited[$packageId] = $true
        if (-not $nodesById.ContainsKey($packageId)) {
            throw "cargo metadata resolve node is missing: $packageId"
        }
        $node = $nodesById[$packageId]
        foreach ($dependency in @($node.deps)) {
            $includeDependency = $false
            $dependencyKinds = Get-OptionalProperty $dependency "dep_kinds"
            if ($null -eq $dependencyKinds) {
                $includeDependency = $true
            } else {
                $kindArray = @($dependencyKinds)
                if ($kindArray.Count -eq 0) {
                    $includeDependency = $true
                } else {
                    foreach ($kindInfo in $kindArray) {
                        $kindValue = Get-OptionalProperty $kindInfo "kind"
                        if ($null -eq $kindValue -or [string]::IsNullOrWhiteSpace([string]$kindValue)) {
                            $includeDependency = $true
                            break
                        }
                    }
                }
            }
            if ($includeDependency) {
                $dependencyId = [string](Get-OptionalProperty $dependency "pkg")
                if ([string]::IsNullOrWhiteSpace($dependencyId)) {
                    throw "cargo metadata dependency has no package id."
                }
                $queue.Enqueue($dependencyId)
            }
        }
    }

    $repoRootNormalized = [string]$RepoRoot
    $repoPrefix = $repoRootNormalized.TrimEnd([char[]]"\/") + "\"
    $runtimeRaw = @()
    foreach ($packageId in @($visited.Keys)) {
        if (-not $packagesById.ContainsKey($packageId)) {
            throw "cargo metadata package is missing: $packageId"
        }
        $package = $packagesById[$packageId]
        $manifest = [string](Get-OptionalProperty $package "manifest_path")
        if ([string]::IsNullOrWhiteSpace($manifest)) {
            throw "Resolved package has no manifest_path: $packageId"
        }
        $manifestFull = Get-FullPathNormalized -Path $manifest
        $sourceValue = Get-OptionalProperty $package "source"
        $sourceString = ""
        if ($null -ne $sourceValue) {
            $sourceString = [string]$sourceValue
        }
        $underRepo = $manifestFull.StartsWith($repoPrefix, [System.StringComparison]::OrdinalIgnoreCase)
        $runtimeRaw += [pscustomobject]@{
            Package = $package
            UnderRepo = [bool]$underRepo
            SourceString = [string]$sourceString
            SourceDirectory = [string](Split-Path -Parent $manifestFull)
        }
    }

    $sortedRaw = @($runtimeRaw | Sort-Object `
        @{ Expression = { [string]$_.Package.name } }, `
        @{ Expression = { [string]$_.Package.version } }, `
        @{ Expression = { [string]$_.Package.id } })

    $usedNames = @{}
    $runtimeEntries = @()
    $thirdPartyEntries = @()
    foreach ($raw in $sortedRaw) {
        $packageName = [string]$raw.Package.name
        $packageVersion = [string]$raw.Package.version
        $baseName = ("{0}-{1}" -f $packageName, $packageVersion) -replace "[^A-Za-z0-9._-]", "_"
        $candidate = $baseName
        $suffix = 2
        while ($usedNames.ContainsKey($candidate)) {
            $candidate = "$baseName-$suffix"
            $suffix++
        }
        $usedNames[$candidate] = $true

        $entry = [pscustomobject]@{
            Package = $raw.Package
            StagingName = [string]$candidate
            UnderRepo = [bool]$raw.UnderRepo
            SourceString = [string]$raw.SourceString
            SourceDirectory = [string]$raw.SourceDirectory
        }
        $runtimeEntries += $entry
        if ((-not $raw.UnderRepo) -or (-not [string]::IsNullOrWhiteSpace($raw.SourceString))) {
            $thirdPartyEntries += $entry
        }
    }

    return [pscustomobject]@{
        RuntimeEntries = @($runtimeEntries)
        ThirdPartyEntries = @($thirdPartyEntries)
    }
}

function Get-SafeLicenseMembers {
    param(
        [Parameter(Mandatory = $true)][string]$SevenZipExe,
        [Parameter(Mandatory = $true)][string]$InnerTarPath
    )

    $listing = Invoke-NativeChecked -FilePath $SevenZipExe -Arguments @("l", "-slt", "--", $InnerTarPath) -Description "7z list $InnerTarPath"

    # Parse the 7-Zip technical listing. Item blocks start after the line
    # of ten dashes that separates the archive header from the items; each
    # block carries a "Path = ..." line and, for directories, "Folder = +".
    # A tar listing marks directories with a trailing "/", but 7-Zip
    # reports them without it, so the Folder flag is what keeps directory
    # entries out of the member set here.
    $entries = @()
    $inItems = $false
    $currentPath = $null
    $currentFolder = $false
    foreach ($line in ($listing.StandardOutput -split "\r?\n")) {
        if (-not $inItems) {
            if ($line -eq "----------") {
                $inItems = $true
            }
            continue
        }
        if ([string]::IsNullOrWhiteSpace($line)) {
            if ($null -ne $currentPath) {
                $entries += [pscustomobject]@{ Path = [string]$currentPath; Folder = [bool]$currentFolder }
                $currentPath = $null
                $currentFolder = $false
            }
            continue
        }
        if ($line.StartsWith("Path = ")) {
            $currentPath = $line.Substring(7)
        } elseif ($line -eq "Folder = +") {
            $currentFolder = $true
        }
    }
    if ($null -ne $currentPath) {
        $entries += [pscustomobject]@{ Path = [string]$currentPath; Folder = [bool]$currentFolder }
    }
    if ((-not $inItems) -or $entries.Count -eq 0) {
        throw "7-Zip listing of $InnerTarPath produced no items."
    }

    $seen = @{}
    $members = @()

    foreach ($entry in $entries) {
        $member = [string]$entry.Path
        if ($entry.Folder -or $member.EndsWith("/") -or $member.EndsWith("\")) {
            continue
        }
        if ($member.StartsWith("/") -or $member.StartsWith("\") -or $member -match "^[A-Za-z]:") {
            throw "Unsafe absolute member in source archive: $InnerTarPath :: $member"
        }
        $segments = $member -split "[\\/]"
        if ($segments -contains "..") {
            throw "Unsafe parent member in source archive: $InnerTarPath :: $member"
        }
        if ($member -match "(?i)(^|[\\/])(LICEN[CS]E|COPYING|NOTICE|UNLICENSE|COPYRIGHT|PATENTS)([._-][^\\/]*)?$") {
            if (-not $seen.ContainsKey($member)) {
                $seen[$member] = $true
                $members += $member
            }
        }
    }

    return $members
}

function Copy-CrateLicenses {
    param(
        [Parameter(Mandatory = $true)][string]$SourceDir,
        [Parameter(Mandatory = $true)][string]$LicenseDest,
        [Parameter(Mandatory = $true)]$Entry
    )

    New-Item -ItemType Directory -Path $LicenseDest -Force | Out-Null
    $licenseNamePattern = "^(LICEN[CS]E|COPYING|NOTICE|UNLICENSE|COPYRIGHT|PATENTS)([._-].*)?$"
    $candidates = @{}

    foreach ($file in @(Get-ChildItem -LiteralPath $SourceDir -File -Force -ErrorAction SilentlyContinue)) {
        if ($file.Name -match $licenseNamePattern) {
            $candidates[$file.FullName] = $true
        }
    }

    $licenseFileValue = [string](Get-OptionalProperty $Entry.Package "license_file")
    if (-not [string]::IsNullOrWhiteSpace($licenseFileValue)) {
        $combined = [System.IO.Path]::Combine($SourceDir, $licenseFileValue)
        $licenseFull = Get-FullPathNormalized -Path $combined
        $sourcePrefix = ([string]$SourceDir).TrimEnd([char[]]"\/") + "\"
        if ($licenseFull.StartsWith($sourcePrefix, [System.StringComparison]::OrdinalIgnoreCase) -and
            (Test-Path -LiteralPath $licenseFull -PathType Leaf)) {
            $candidates[$licenseFull] = $true
        }
    }

    if ($candidates.Count -eq 0) {
        foreach ($directory in @(Get-ChildItem -LiteralPath $SourceDir -Directory -Force -ErrorAction SilentlyContinue)) {
            foreach ($file in @(Get-ChildItem -LiteralPath $directory.FullName -File -Force -ErrorAction SilentlyContinue)) {
                if ($file.Name -match $licenseNamePattern) {
                    $candidates[$file.FullName] = $true
                }
            }
        }
    }

    $sourcePrefixForCopy = ([string]$SourceDir).TrimEnd([char[]]"\/") + "\"
    foreach ($fullPath in @($candidates.Keys)) {
        if (-not $fullPath.StartsWith($sourcePrefixForCopy, [System.StringComparison]::OrdinalIgnoreCase)) {
            throw "License path escaped the crate directory: $fullPath"
        }
        $relative = $fullPath.Substring(([string]$SourceDir).Length)
        while ($relative.StartsWith("\") -or $relative.StartsWith("/")) {
            $relative = $relative.Substring(1)
        }
        if ($relative -match "(^|[\\/])\.\.([\\/]|$)") {
            throw "Unsafe license relative path: $relative"
        }
        $destination = Join-Path $LicenseDest $relative
        $destinationParent = Split-Path -Parent $destination
        if (-not (Test-Path -LiteralPath $destinationParent -PathType Container)) {
            New-Item -ItemType Directory -Path $destinationParent -Force | Out-Null
        }
        Copy-Item -LiteralPath $fullPath -Destination $destination -Force
    }

    $packageName = [string]$Entry.Package.name
    $packageVersion = [string]$Entry.Package.version
    $spdx = [string](Get-OptionalProperty $Entry.Package "license")
    if ([string]::IsNullOrWhiteSpace($spdx)) {
        $spdx = "(not provided in Cargo metadata)"
    }
    $repository = [string](Get-OptionalProperty $Entry.Package "repository")
    if ([string]::IsNullOrWhiteSpace($repository)) {
        $repository = "(not provided)"
    }
    $source = [string]$Entry.SourceString
    if ([string]::IsNullOrWhiteSpace($source)) {
        $source = "(path dependency)"
    }

    $metadata = New-Object -TypeName System.Text.StringBuilder
    [void]$metadata.AppendLine("Package: $packageName $packageVersion")
    [void]$metadata.AppendLine("SPDX license metadata: $spdx")
    [void]$metadata.AppendLine("license_file metadata: $licenseFileValue")
    [void]$metadata.AppendLine("Repository: $repository")
    [void]$metadata.AppendLine("Source: $source")
    Write-Utf8Lf -Path (Join-Path $LicenseDest "LICENSE-METADATA.txt") -Text $metadata.ToString()
}

function Find-GplFile {
    param([Parameter(Mandatory = $true)][string]$RepoRoot)

    $candidates = @(Get-ChildItem -LiteralPath $RepoRoot -File -Force |
        Where-Object { $_.Name -match "^(LICEN[CS]E|COPYING)" } |
        Sort-Object -Property Name)

    foreach ($candidate in $candidates) {
        $text = [System.IO.File]::ReadAllText($candidate.FullName)
        if ($text -match "(?i)GNU GENERAL PUBLIC LICENSE" -and $text -match "(?i)Version 2") {
            return [string]$candidate.FullName
        }
    }
    throw "A GPL version 2 license text was not found in the repository root."
}

function Get-SignatureSummary {
    param([Parameter(Mandatory = $true)][string]$Path)

    try {
        $signature = Get-AuthenticodeSignature -FilePath $Path -ErrorAction Stop
        $status = [string]$signature.Status
        $certificate = Get-OptionalProperty $signature "SignerCertificate"
        if ($status -eq "Valid" -and $null -ne $certificate) {
            return "$status; signer=$($certificate.Subject)"
        }
        return $status
    } catch {
        return "Unavailable"
    }
}

function Format-SingleLine {
    param([AllowNull()]$Value)

    if ($null -eq $Value) {
        return ""
    }
    $text = [string]$Value
    $text = $text -replace "\s+", " "
    return $text.Trim()
}

function New-ThirdPartyNoticesText {
    param(
        [Parameter(Mandatory = $true)][string]$Version,
        [Parameter(Mandatory = $true)][string]$TargetTriple,
        [Parameter(Mandatory = $true)][string]$Commit,
        [Parameter(Mandatory = $true)]$EngineInfo,
        [Parameter(Mandatory = $true)][object[]]$FfmpegSources,
        [Parameter(Mandatory = $true)][object[]]$ThirdPartyEntries,
        [Parameter(Mandatory = $true)][string]$SetupName,
        [Parameter(Mandatory = $true)][string]$SetupSha256,
        [Parameter(Mandatory = $true)][string]$PortableName,
        [Parameter(Mandatory = $true)][string]$PortableSha256,
        [Parameter(Mandatory = $true)][string]$LegalArchiveName,
        [Parameter(Mandatory = $true)][string]$InstallerSignature,
        [Parameter(Mandatory = $true)][string]$PortableSignature
    )

    $builder = New-Object -TypeName System.Text.StringBuilder
    [void]$builder.AppendLine("format-forge GUI $Version - Third-Party Notices and Source Availability")
    [void]$builder.AppendLine("")
    [void]$builder.AppendLine("Project: format-forge")
    [void]$builder.AppendLine("GUI version: $Version")
    [void]$builder.AppendLine("Target: $TargetTriple")
    [void]$builder.AppendLine("Source commit: $Commit")
    [void]$builder.AppendLine("Project license: GPL-2.0-or-later")
    [void]$builder.AppendLine("")
    [void]$builder.AppendLine("Code signing status")
    [void]$builder.AppendLine("  Installer: $(Format-SingleLine $InstallerSignature)")
    [void]$builder.AppendLine("  Portable executable: $(Format-SingleLine $PortableSignature)")
    [void]$builder.AppendLine("")
    [void]$builder.AppendLine("Media engine")
    [void]$builder.AppendLine("  FFmpeg version: $($EngineInfo.Version)")
    [void]$builder.AppendLine("  FFmpeg GPL mode: $($EngineInfo.GplMode)")
    [void]$builder.AppendLine("  x264: enabled through --enable-libx264; GPL-2.0-or-later")
    [void]$builder.AppendLine("")
    [void]$builder.AppendLine("Release binaries")
    [void]$builder.AppendLine("  ${SetupName} sha256=${SetupSha256}")
    [void]$builder.AppendLine("  ${PortableName} sha256=${PortableSha256}")
    [void]$builder.AppendLine("")
    [void]$builder.AppendLine("FFmpeg build source packages pinned by ffmpeg.lock")
    foreach ($source in @($FfmpegSources | Sort-Object -Property Name)) {
        [void]$builder.AppendLine("  - $($source.Name) sha256=$($source.Sha256)")
    }
    [void]$builder.AppendLine("")
    [void]$builder.AppendLine("Third-party Rust crates linked for the target")
    foreach ($entry in @($ThirdPartyEntries | Sort-Object `
        @{ Expression = { [string]$_.Package.name } }, `
        @{ Expression = { [string]$_.Package.version } }, `
        @{ Expression = { [string]$_.StagingName } })) {
        $package = $entry.Package
        $name = [string]$package.name
        $packageVersion = [string]$package.version
        $license = Format-SingleLine (Get-OptionalProperty $package "license")
        if ([string]::IsNullOrWhiteSpace($license)) {
            $license = "see included license files"
        }
        $repository = Format-SingleLine (Get-OptionalProperty $package "repository")
        if ([string]::IsNullOrWhiteSpace($repository)) {
            $repository = Format-SingleLine $entry.SourceString
        }
        if ([string]::IsNullOrWhiteSpace($repository)) {
            $repository = "see dependency source"
        }
        [void]$builder.AppendLine("  - $name $packageVersion | license: $license | source: $repository")
    }
    [void]$builder.AppendLine("")
    [void]$builder.AppendLine("Compliance archive")
    [void]$builder.AppendLine("  ${LegalArchiveName} contains the complete tracked repository source at the commit above,")
    [void]$builder.AppendLine("  both GUI lock files, build and verification scripts, all seven verified FFmpeg source")
    [void]$builder.AppendLine("  archives under source/.cache/ffmpeg-sources, third-party Rust dependency sources,")
    [void]$builder.AppendLine("  GPL text, extracted license files, and license metadata.")
    [void]$builder.AppendLine("  The compliance archive is supplied with the binary and is not a substitute build input.")
    [void]$builder.AppendLine("")
    [void]$builder.AppendLine("Runtime prerequisite / 运行前提")
    [void]$builder.AppendLine("  English: Microsoft Edge WebView2 Runtime must already be installed. Neither package downloads it.")
    [void]$builder.AppendLine("  If it is missing, an administrator must obtain the WebView2 Evergreen Standalone Installer")
    [void]$builder.AppendLine("  on another connected computer, copy it locally, and run it with administrator rights while offline.")
    [void]$builder.AppendLine("  中文：需已安装 Microsoft Edge WebView2 Runtime，两种包都不下载运行时。")
    [void]$builder.AppendLine("  若运行时缺失，请管理员在另一台可联网的电脑取得 WebView2 Evergreen Standalone Installer，")
    [void]$builder.AppendLine("  复制到本机后以管理员权限离线运行安装。")

    return $builder.ToString()
}

$scriptDirectory = $PSScriptRoot
if ([string]::IsNullOrWhiteSpace($scriptDirectory)) {
    throw "Package script path is unavailable."
}
$guiRoot = Get-FullPathNormalized -Path (Join-Path $scriptDirectory "..")
$repoRoot = Get-FullPathNormalized -Path (Join-Path $guiRoot "..")
$guiCrateDir = Join-Path $guiRoot "src-tauri"

$gitExe = Get-RequiredCommand -Name "git.exe"
$cargoExe = Get-RequiredCommand -Name "cargo.exe"
$robocopyExe = Get-RequiredCommand -Name "robocopy.exe"
$systemTar = Join-Path $env:SystemRoot "System32\tar.exe"
if (Test-Path -LiteralPath $systemTar -PathType Leaf) {
    $tarExe = [string]$systemTar
} else {
    $tarExe = Get-RequiredCommand -Name "tar.exe"
}
# bsdtar is still used for the uncompressed repository.tar and for
# creating the compliance archive, but the compressed FFmpeg source
# archives in phase 5 are listed and extracted with 7-Zip only (see
# Get-SevenZipExe). Resolve it during preflight so a missing 7-Zip
# fails the run immediately instead of an hour into packaging.
$sevenZipExe = Get-SevenZipExe
Write-PackageProgress "preflight tool: 7-Zip resolved at $sevenZipExe (FFmpeg source license extraction)"

Write-PackageProgress "phase 1/8: preflight (git cleanliness, tracked files, lock snapshots)"

Assert-GitClean -GitExe $gitExe -RepoRoot $repoRoot

$trackedFiles = @(
    "Cargo.toml",
    "Cargo.lock",
    "build.rs",
    "ffmpeg.lock",
    "scripts/build-ffmpeg.sh",
    "scripts/verify-ffmpeg.sh",
    "gui/package.json",
    "gui/package-lock.json",
    "gui/src-tauri/Cargo.toml",
    "gui/src-tauri/Cargo.lock",
    "gui/src-tauri/tauri.conf.json",
    ".github/workflows/gui-release.yml"
)
foreach ($relative in $trackedFiles) {
    Assert-TrackedFile -GitExe $gitExe -RepoRoot $repoRoot -RelativePath $relative
}

$headResult = Invoke-NativeChecked -FilePath $gitExe -Arguments @("-C", $repoRoot, "rev-parse", "--verify", "HEAD") -Description "git rev-parse HEAD"
$commit = $headResult.StandardOutput.Trim().ToLowerInvariant()
if ($commit -notmatch "^[0-9a-f]{40,64}$") {
    throw "Unexpected Git commit identifier: $commit"
}

$lockSnapshot = @{}
$snapshotPaths = @(
    "Cargo.lock",
    "gui/src-tauri/Cargo.lock",
    "gui/package-lock.json",
    "ffmpeg.lock"
)
foreach ($relative in $snapshotPaths) {
    $full = Join-Path $repoRoot ($relative.Replace("/", "\"))
    $lockSnapshot[$relative] = Get-Sha256 -Path $full
}

if ([string]::IsNullOrWhiteSpace($OutDir)) {
    $OutDir = Join-Path $guiRoot "dist"
}
$outFull = Get-FullPathNormalized -Path $OutDir
$repoPrefixForOutput = ([string]$repoRoot).TrimEnd([char[]]"\/") + "\"
$outPrefix = ([string]$outFull).TrimEnd([char[]]"\/") + "\"

$rootOfOutput = [System.IO.Path]::GetPathRoot($outFull)
if ($null -eq $rootOfOutput -or
    ([string]$outFull).TrimEnd([char[]]"\/") -eq ([string]$rootOfOutput).TrimEnd([char[]]"\/")) {
    throw "Refusing to use a filesystem root as the output directory."
}
if ($repoRoot.Equals($outFull, [System.StringComparison]::OrdinalIgnoreCase) -or
    $repoRoot.StartsWith($outPrefix, [System.StringComparison]::OrdinalIgnoreCase)) {
    throw "Refusing to use the repository root or an ancestor as the output directory."
}

$cargoTargetRoot = Get-FullPathNormalized -Path (Join-Path $guiCrateDir "target")
$cargoTargetPrefix = ([string]$cargoTargetRoot).TrimEnd([char[]]"\/") + "\"
if ($outFull.Equals($cargoTargetRoot, [System.StringComparison]::OrdinalIgnoreCase) -or
    $outFull.StartsWith($cargoTargetPrefix, [System.StringComparison]::OrdinalIgnoreCase)) {
    throw "The package output directory must be independent of the Cargo target directory."
}

if ($outFull.StartsWith($repoPrefixForOutput, [System.StringComparison]::OrdinalIgnoreCase)) {
    $relativeOut = $outFull.Substring(([string]$repoRoot).Length)
    while ($relativeOut.StartsWith("\") -or $relativeOut.StartsWith("/")) {
        $relativeOut = $relativeOut.Substring(1)
    }
    $relativeGit = $relativeOut.Replace("\", "/")
    $trackedUnderOutput = Invoke-NativeCapture -FilePath $gitExe -Arguments @("-C", $repoRoot, "ls-files", "--", $relativeGit)
    if ($trackedUnderOutput.ExitCode -ne 0) {
        throw "Could not inspect whether the output directory contains tracked files."
    }
    if (-not [string]::IsNullOrWhiteSpace($trackedUnderOutput.StandardOutput)) {
        throw "Refusing to replace an output directory that contains tracked repository files: $outFull"
    }
}

if (Test-Path -LiteralPath $outFull) {
    $existingOutput = Get-Item -LiteralPath $outFull -Force
    if (($existingOutput.Attributes -band [System.IO.FileAttributes]::ReparsePoint) -ne 0) {
        throw "Refusing to replace a link or reparse-point output directory: $outFull"
    }
    if (-not $existingOutput.PSIsContainer) {
        throw "Output path already exists as a file: $outFull"
    }
}

$packageJsonPath = Join-Path $guiRoot "package.json"
$cargoManifestPath = Join-Path $guiCrateDir "Cargo.toml"
$tauriConfigPath = Join-Path $guiCrateDir "tauri.conf.json"

$packageJson = Read-JsonFile -Path $packageJsonPath
$packageName = [string](Get-OptionalProperty $packageJson "name")
$packageVersion = [string](Get-OptionalProperty $packageJson "version")
if ($packageName -ne "format-forge-gui") {
    throw "gui/package.json name must be format-forge-gui."
}
if ($packageVersion -notmatch "^[0-9]+\.[0-9]+\.[0-9]+$") {
    throw "gui/package.json version must have exactly three numeric components."
}

$cargoManifestText = [System.IO.File]::ReadAllText($cargoManifestPath)
$packageSectionMatch = [regex]::Match($cargoManifestText, "(?ms)^\[package\]\s*(?<body>.*?)(?=^\[|\z)")
if (-not $packageSectionMatch.Success) {
    throw "Cargo.toml has no [package] section."
}
$packageSection = $packageSectionMatch.Groups["body"].Value
$cargoNameMatch = [regex]::Match($packageSection, "(?m)^\s*name\s*=\s*`"([^`"]+)`"")
$cargoVersionMatch = [regex]::Match($packageSection, "(?m)^\s*version\s*=\s*`"([^`"]+)`"")
if (-not $cargoNameMatch.Success -or -not $cargoVersionMatch.Success) {
    throw "GUI Cargo.toml package name or version could not be read."
}
$cargoName = [string]$cargoNameMatch.Groups[1].Value
$cargoVersion = [string]$cargoVersionMatch.Groups[1].Value
if ($cargoName -ne "format-forge-gui") {
    throw "GUI Cargo package name must be format-forge-gui."
}

$tauriConfig = Read-JsonFile -Path $tauriConfigPath
$tauriProductName = [string](Get-OptionalProperty $tauriConfig "productName")
$tauriIdentifier = [string](Get-OptionalProperty $tauriConfig "identifier")
$tauriVersion = [string](Get-OptionalProperty $tauriConfig "version")
if ($tauriProductName -ne "format-forge") {
    throw "tauri.conf.json productName must be format-forge."
}
if ($tauriIdentifier -ne "com.chunmiao233.format-forge") {
    throw "tauri.conf.json identifier must be com.chunmiao233.format-forge."
}
if ($tauriVersion -notmatch "^[0-9]+\.[0-9]+\.[0-9]+$") {
    throw "tauri.conf.json version must have exactly three numeric components."
}

if ($cargoVersion -ne $packageVersion -or $tauriVersion -ne $packageVersion) {
    throw "GUI Cargo, package.json and tauri.conf.json versions do not match."
}
$version = $packageVersion

$githubRef = $env:GITHUB_REF
if (-not [string]::IsNullOrWhiteSpace($githubRef) -and $githubRef.StartsWith("refs/tags/")) {
    $tagName = $githubRef.Substring("refs/tags/".Length)
    if ($tagName -ne "gui-v$version") {
        throw "Git tag $tagName does not match gui-v$version."
    }
}

$releaseDir = Join-Path $guiCrateDir "target\$Target\release"
$nsisDir = Join-Path $releaseDir "bundle\nsis"
$mainExeSource = Join-Path $releaseDir "format-forge-gui.exe"

Assert-RegularDirectory -Path $releaseDir -Label "Cargo release directory"
Assert-RegularFile -Path $mainExeSource -Label "GUI release executable"
Assert-RegularDirectory -Path $nsisDir -Label "NSIS bundle directory"

$installerCandidates = @(Get-ChildItem -LiteralPath $nsisDir -File -Filter "*.exe" -Force)
if ($installerCandidates.Count -ne 1) {
    throw "Expected exactly one NSIS installer .exe in $nsisDir, found $($installerCandidates.Count)."
}
$installerSource = [string]$installerCandidates[0].FullName
Assert-RegularFile -Path $installerSource -Label "NSIS installer"

$mainItem = Get-Item -LiteralPath $mainExeSource -Force
$installerItem = Get-Item -LiteralPath $installerSource -Force

$mainPe = Get-PeInfo -Path $mainExeSource
if ($mainPe.Machine -ne 0x8664 -or $mainPe.Magic -ne 0x20B) {
    throw "format-forge-gui.exe is not an x64 PE32+ executable."
}
if ($mainPe.Subsystem -ne 2) {
    throw "format-forge-gui.exe must use the Windows GUI subsystem."
}
if (($mainPe.Characteristics -band 0x2000) -ne 0) {
    throw "format-forge-gui.exe must be an executable, not a DLL."
}

$installerPe = Get-PeInfo -Path $installerSource
if ($installerPe.Machine -ne 0x14C -and $installerPe.Machine -ne 0x8664) {
    throw "NSIS installer must be a valid x86 or x64 Windows executable."
}
if (($installerPe.Characteristics -band 0x2000) -ne 0) {
    throw "NSIS installer must be an executable, not a DLL."
}

$enginePath = Join-Path $repoRoot "engine\$Target\ffmpeg.exe"
Assert-RegularFile -Path $enginePath -Label "Built FFmpeg engine"
$enginePe = Get-PeInfo -Path $enginePath
if ($enginePe.Machine -ne 0x8664 -or $enginePe.Magic -ne 0x20B) {
    throw "Built FFmpeg engine is not an x64 PE32+ executable."
}
$engineItem = Get-Item -LiteralPath $enginePath -Force
if ($mainItem.Length -le $engineItem.Length) {
    throw "GUI executable is too small to contain the embedded FFmpeg engine."
}
$engineInfo = Get-EngineInfo -EnginePath $enginePath
$ffmpegSources = @(Get-FFmpegSources -RepoRoot $repoRoot)
$dependencyInfo = Get-RuntimeDependencyInfo -CargoExe $cargoExe -GuiCrateDir $guiCrateDir -RepoRoot $repoRoot -TargetTriple $Target

Write-PackageProgress "preflight ok: commit=$commit version=$version runtime-mapped=$($dependencyInfo.RuntimeEntries.Count) third-party=$($dependencyInfo.ThirdPartyEntries.Count)"

$gplSourcePath = Find-GplFile -RepoRoot $repoRoot

$assetPrefix = "format-forge-gui-$version"
$setupName = "$assetPrefix-$Target-setup.exe"
$portableName = "$assetPrefix-$Target-portable.exe"
$noticesName = "$assetPrefix-THIRD_PARTY_NOTICES.txt"
$legalName = "$assetPrefix-legal-and-sources.tar.gz"
$deliverableNames = @($setupName, $portableName, $noticesName, $legalName)

$mainSha256 = Get-Sha256 -Path $mainExeSource
$installerSha256 = Get-Sha256 -Path $installerSource

$outputParent = Split-Path -Parent $outFull
if (-not (Test-Path -LiteralPath $outputParent -PathType Container)) {
    New-Item -ItemType Directory -Path $outputParent -Force | Out-Null
}

$token = [Guid]::NewGuid().ToString("N")
$stageOut = Join-Path $outputParent (".ffgui-stage-" + $token)
$workDir = Join-Path $outputParent (".ffgui-work-" + $token)

try {
    New-Item -ItemType Directory -Path $stageOut -Force | Out-Null
    New-Item -ItemType Directory -Path $workDir -Force | Out-Null

    Write-PackageProgress "phase 2/8: staging deliverable executables"

    $portablePath = Join-Path $stageOut $portableName
    $setupPath = Join-Path $stageOut $setupName
    Copy-Item -LiteralPath $mainExeSource -Destination $portablePath -Force
    Copy-Item -LiteralPath $installerSource -Destination $setupPath -Force

    if ((Get-Sha256 -Path $portablePath) -ne $mainSha256) {
        throw "Portable executable changed while copying."
    }
    if ((Get-Sha256 -Path $setupPath) -ne $installerSha256) {
        throw "NSIS installer changed while copying."
    }

    $installerSignature = Get-SignatureSummary -Path $installerSource
    $portableSignature = Get-SignatureSummary -Path $mainExeSource

    $noticesText = New-ThirdPartyNoticesText `
        -Version $version `
        -TargetTriple $Target `
        -Commit $commit `
        -EngineInfo $engineInfo `
        -FfmpegSources $ffmpegSources `
        -ThirdPartyEntries @($dependencyInfo.ThirdPartyEntries) `
        -SetupName $setupName `
        -SetupSha256 $installerSha256 `
        -PortableName $portableName `
        -PortableSha256 $mainSha256 `
        -LegalArchiveName $legalName `
        -InstallerSignature $installerSignature `
        -PortableSignature $portableSignature

    $noticesPath = Join-Path $stageOut $noticesName
    Write-Utf8Lf -Path $noticesPath -Text $noticesText

    Write-PackageProgress "phase 3/8: compliance tree (repository source archive)"

    $legalLeaf = "format-forge-gui-$version"
    $legalTop = Join-Path $workDir $legalLeaf
    New-Item -ItemType Directory -Path $legalTop -Force | Out-Null
    Copy-Item -LiteralPath $noticesPath -Destination (Join-Path $legalTop $noticesName) -Force

    $licensesRoot = Join-Path $legalTop "licenses"
    New-Item -ItemType Directory -Path $licensesRoot -Force | Out-Null
    Copy-Item -LiteralPath $gplSourcePath -Destination (Join-Path $licensesRoot "GPL-2.0.txt") -Force

    $sourceDir = Join-Path $legalTop "source"
    New-Item -ItemType Directory -Path $sourceDir -Force | Out-Null
    $repoTarPath = Join-Path $workDir "repository.tar"

    $null = Invoke-NativeChecked -FilePath $gitExe -Arguments @(
        "-C", $repoRoot,
        "archive",
        "--format=tar",
        "--output=$repoTarPath",
        $commit
    ) -Description "git archive"

    $null = Invoke-NativeChecked -FilePath $tarExe -Arguments @(
        "-xf", $repoTarPath,
        "-C", $sourceDir
    ) -Description "extract repository archive"
    Remove-Item -LiteralPath $repoTarPath -Force

    foreach ($requiredInArchive in @(
        "gui/src-tauri/Cargo.lock",
        "gui/package-lock.json",
        "ffmpeg.lock",
        "scripts/build-ffmpeg.sh",
        "scripts/verify-ffmpeg.sh",
        ".github/workflows/gui-release.yml"
    )) {
        $archiveFile = Join-Path $sourceDir ($requiredInArchive.Replace("/", "\"))
        Assert-RegularFile -Path $archiveFile -Label "Archived source file"
    }

    $ffmpegCacheInArchive = Join-Path $sourceDir ".cache\ffmpeg-sources"
    New-Item -ItemType Directory -Path $ffmpegCacheInArchive -Force | Out-Null
    foreach ($sourcePackage in @($ffmpegSources)) {
        $archivedPackage = Join-Path $ffmpegCacheInArchive $sourcePackage.Name
        Copy-Item -LiteralPath $sourcePackage.Path -Destination $archivedPackage -Force
        if ((Get-Sha256 -Path $archivedPackage) -ne $sourcePackage.Sha256) {
            throw "Archived FFmpeg source package changed while copying: $($sourcePackage.Name)"
        }
    }

    Write-PackageProgress "phase 4/8: dependency sources copy (robocopy per crate + crate licenses)"

    $dependencySourcesRoot = Join-Path $legalTop "dependency-sources"
    $rustSourcesRoot = Join-Path $dependencySourcesRoot "rust"
    New-Item -ItemType Directory -Path $rustSourcesRoot -Force | Out-Null
    $rustLicensesRoot = Join-Path $licensesRoot "rust"
    New-Item -ItemType Directory -Path $rustLicensesRoot -Force | Out-Null

    $crateTotal = @($dependencyInfo.ThirdPartyEntries).Count
    $crateIndex = 0
    foreach ($entry in @($dependencyInfo.ThirdPartyEntries)) {
        $crateIndex += 1
        Write-PackageProgress "crate $crateIndex/${crateTotal}: $($entry.Package.name) $($entry.Package.version)"
        Assert-RegularDirectory -Path $entry.SourceDirectory -Label "Crate source directory"
        $crateDestination = Join-Path $rustSourcesRoot $entry.StagingName
        $copyResult = Invoke-NativeCapture -FilePath $robocopyExe -Arguments @(
            $entry.SourceDirectory,
            $crateDestination,
            "/E",
            "/COPY:DT",
            "/DCOPY:T",
            "/R:2",
            "/W:1",
            "/NFL",
            "/NDL",
            "/NJH",
            "/NJS",
            "/NP",
            "/NC",
            "/NS"
        )
        if ($copyResult.ExitCode -ge 8) {
            throw "Could not copy crate source $($entry.Package.name) $($entry.Package.version): robocopy exit $($copyResult.ExitCode)"
        }
        Copy-CrateLicenses -SourceDir $entry.SourceDirectory -LicenseDest (Join-Path $rustLicensesRoot $entry.StagingName) -Entry $entry
    }

    Write-PackageProgress "phase 5/8: ffmpeg source license extraction via 7-Zip (7 archives)"

    $ffmpegLicenseRoot = Join-Path $licensesRoot "ffmpeg-sources"
    New-Item -ItemType Directory -Path $ffmpegLicenseRoot -Force | Out-Null
    # Scratch space for the inner .tar payloads. It lives under the
    # packaging work directory (cleaned up by the script's finally
    # block) but outside the compliance tree, so the decompressed
    # payloads never enter the compliance archive.
    $sevenZipScratchRoot = Join-Path $workDir "7z-inner-tar"
    New-Item -ItemType Directory -Path $sevenZipScratchRoot -Force | Out-Null
    foreach ($sourcePackage in @($ffmpegSources)) {
        $archiveLicenseDir = Join-Path $ffmpegLicenseRoot $sourcePackage.Name
        New-Item -ItemType Directory -Path $archiveLicenseDir -Force | Out-Null
        $archiveScratchDir = Join-Path $sevenZipScratchRoot $sourcePackage.Name
        Write-PackageProgress "ffmpeg license: $($sourcePackage.Name): unpacking outer layer with 7-Zip"
        $innerTarPath = Get-SevenZipInnerTarPath -SevenZipExe $sevenZipExe -ArchivePath $sourcePackage.Path -ScratchDir $archiveScratchDir
        Write-PackageProgress "ffmpeg license: $($sourcePackage.Name): listing members with 7-Zip"
        $licenseMembers = @(Get-SafeLicenseMembers -SevenZipExe $sevenZipExe -InnerTarPath $innerTarPath)
        Write-PackageProgress "ffmpeg license: $($sourcePackage.Name): $($licenseMembers.Count) member(s) matched"

        if ($licenseMembers.Count -gt 0) {
            # Extract every matched member in ONE 7-Zip invocation. The
            # original per-member loop re-decompressed the whole archive
            # once per member; a single pass produces the identical
            # extracted file set.
            Write-PackageProgress "ffmpeg license: $($sourcePackage.Name): extracting in one 7-Zip call"
            $extractArguments = @("x", "-y", "-o$archiveLicenseDir", "--", $innerTarPath) + $licenseMembers
            $null = Invoke-NativeChecked -FilePath $sevenZipExe -Arguments $extractArguments -Description "7z extract license members from $($sourcePackage.Name)"
            Write-PackageProgress "ffmpeg license: $($sourcePackage.Name): extraction done"
        }
        Remove-Item -LiteralPath $archiveScratchDir -Recurse -Force -ErrorAction SilentlyContinue

        $sourceInfo = New-Object -TypeName System.Text.StringBuilder
        [void]$sourceInfo.AppendLine("Archive: $($sourcePackage.Name)")
        [void]$sourceInfo.AppendLine("SHA-256: $($sourcePackage.Sha256)")
        [void]$sourceInfo.AppendLine("License-file extraction: $($licenseMembers.Count) member(s)")
        Write-Utf8Lf -Path (Join-Path $archiveLicenseDir "SOURCE-INFO.txt") -Text $sourceInfo.ToString()

        if ($licenseMembers.Count -eq 0) {
            $note = "No standalone license file was matched in this source archive. The complete archive is included under source/.cache/ffmpeg-sources."
            Write-Utf8Lf -Path (Join-Path $archiveLicenseDir "NO-STANDALONE-LICENSE-FILE.txt") -Text $note
        }
    }

    $readme = New-Object -TypeName System.Text.StringBuilder
    [void]$readme.AppendLine("format-forge GUI $version - Compliance Source and License Archive")
    [void]$readme.AppendLine("")
    [void]$readme.AppendLine("Source commit: $commit")
    [void]$readme.AppendLine("Target: $Target")
    [void]$readme.AppendLine("")
    [void]$readme.AppendLine("Layout:")
    [void]$readme.AppendLine("  source/ - complete tracked repository source at the commit above, plus")
    [void]$readme.AppendLine("             .cache/ffmpeg-sources with the seven source archives verified against ffmpeg.lock.")
    [void]$readme.AppendLine("  dependency-sources/rust/ - source trees for third-party Rust crates distributed in the GUI executable.")
    [void]$readme.AppendLine("  licenses/ - GPL text, extracted FFmpeg source-package license files, and Rust crate license files/metadata.")
    [void]$readme.AppendLine("  THIRD_PARTY_NOTICES.txt - release-component and license summary.")
    [void]$readme.AppendLine("")
    [void]$readme.AppendLine("The archive is supplied for source-availability and license compliance. It is not required to build")
    [void]$readme.AppendLine("the released binary and must not be used as a replacement build input.")
    Write-Utf8Lf -Path (Join-Path $legalTop "README-COMPLIANCE.txt") -Text $readme.ToString()

    Write-PackageProgress "phase 6/8: compliance archive creation (tar -czf)"

    $legalArchivePath = Join-Path $stageOut $legalName
    $null = Invoke-NativeChecked -FilePath $tarExe -Arguments @(
        "-czf", $legalArchivePath,
        "-C", $workDir,
        $legalLeaf
    ) -Description "create compliance source archive"
    Assert-RegularFile -Path $legalArchivePath -Label "Compliance source archive"
    Write-PackageProgress "compliance archive created: $((Get-Item -LiteralPath $legalArchivePath).Length) bytes"

    Write-PackageProgress "phase 7/8: checksums and final repository verification"

    foreach ($name in $deliverableNames) {
        $filePath = Join-Path $stageOut $name
        Assert-RegularFile -Path $filePath -Label "Release deliverable"
        $digest = Get-Sha256 -Path $filePath
        $sumPath = $filePath + ".sha256"
        $sumBytes = [System.Text.Encoding]::ASCII.GetBytes("$digest  $name`n")
        [System.IO.File]::WriteAllBytes($sumPath, $sumBytes)
    }

    foreach ($name in $deliverableNames) {
        $filePath = Join-Path $stageOut $name
        $sumPath = $filePath + ".sha256"
        $actualDigest = Get-Sha256 -Path $filePath
        $expectedText = "$actualDigest  $name`n"
        $actualText = [System.IO.File]::ReadAllText($sumPath, [System.Text.Encoding]::ASCII)
        if (-not [string]::Equals($expectedText, $actualText, [System.StringComparison]::Ordinal)) {
            throw "Checksum verification failed for $name."
        }
    }

    $stageEntries = @(Get-ChildItem -LiteralPath $stageOut -Force)
    if ($stageEntries.Count -ne 8) {
        throw "Expected eight packaged files (four deliverables and four checksum files), found $($stageEntries.Count)."
    }

    foreach ($snapshotRelative in @($lockSnapshot.Keys)) {
        $snapshotFull = Join-Path $repoRoot ($snapshotRelative.Replace("/", "\"))
        if ((Get-Sha256 -Path $snapshotFull) -ne $lockSnapshot[$snapshotRelative]) {
            throw "Lock file changed during packaging: $snapshotRelative"
        }
    }

    $headAfter = Invoke-NativeChecked -FilePath $gitExe -Arguments @("-C", $repoRoot, "rev-parse", "--verify", "HEAD") -Description "git rev-parse HEAD after packaging"
    if ($headAfter.StandardOutput.Trim().ToLowerInvariant() -ne $commit) {
        throw "Repository HEAD changed during packaging."
    }
    Assert-GitClean -GitExe $gitExe -RepoRoot $repoRoot

    Write-PackageProgress "phase 8/8: publishing staging output to dist"

    if (Test-Path -LiteralPath $outFull) {
        $existingOutput = Get-Item -LiteralPath $outFull -Force
        if (($existingOutput.Attributes -band [System.IO.FileAttributes]::ReparsePoint) -ne 0) {
            throw "Refusing to replace a link or reparse-point output directory: $outFull"
        }
        if (-not $existingOutput.PSIsContainer) {
            throw "Output path became a file during packaging: $outFull"
        }
        Remove-Item -LiteralPath $outFull -Recurse -Force
    }

    Move-Item -LiteralPath $stageOut -Destination $outFull
    $stageOut = $null

    $finalEntries = @(Get-ChildItem -LiteralPath $outFull -Force)
    if ($finalEntries.Count -ne 8) {
        throw "Final output directory does not contain exactly eight files: $outFull"
    }

    Write-PackageProgress "done: all phases complete"

    Write-Output "GUI package artifacts created in $outFull"
    foreach ($name in $deliverableNames) {
        Write-Output ("  " + $name)
        Write-Output ("  " + $name + ".sha256")
    }
} finally {
    if ($null -ne $stageOut -and (Test-Path -LiteralPath $stageOut)) {
        Remove-Item -LiteralPath $stageOut -Recurse -Force -ErrorAction SilentlyContinue
    }
    if ($null -ne $workDir -and (Test-Path -LiteralPath $workDir)) {
        Remove-Item -LiteralPath $workDir -Recurse -Force -ErrorAction SilentlyContinue
    }
}
