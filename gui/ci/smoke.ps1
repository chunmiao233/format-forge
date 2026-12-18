#requires -Version 5.1
[CmdletBinding()]
param(
    [Parameter(Mandatory = $true)]
    [string]$Target,

    [string]$PackageDirectory = "",

    [string]$EnginePath = "",

    [string]$ArtifactDirectory = ""
)

Set-StrictMode -Version Latest
$ErrorActionPreference = "Stop"
try {
    $PSNativeCommandUseErrorActionPreference = $true
}
catch {
}

$script:ScriptDir = $PSScriptRoot
$script:GuiDir = [System.IO.Path]::GetFullPath((Split-Path -Parent $script:ScriptDir))
$script:RepoRoot = [System.IO.Path]::GetFullPath((Split-Path -Parent $script:GuiDir))
$script:RunId = [Guid]::NewGuid().ToString("N").Substring(0, 12)
$script:Target = $Target

$script:OriginalLocalAppData = [Environment]::GetEnvironmentVariable("LOCALAPPDATA", "Process")
$script:OriginalAppData = [Environment]::GetEnvironmentVariable("APPDATA", "Process")
$script:UserProfile = [Environment]::GetEnvironmentVariable("USERPROFILE", "Process")

$script:TempRoot = $null
$script:ArtifactDir = $null
$script:InstallDir = $null
$script:InstallExtraBase = $null
$script:InstallAttempted = $false
$script:InstallCompleted = $false
$script:AppPaths = @()
$script:Steps = @()
$script:EnginePath = $null
$script:CurrentStep = "initialization"

$script:CnWork = -join @([char]0x5DE5, [char]0x4F5C)
$script:CnDir = -join @([char]0x76EE, [char]0x5F55)
$script:CnTemp = -join @([char]0x4E34, [char]0x65F6)
$script:CnData = -join @([char]0x6570, [char]0x636E)
$script:CnShot = -join @([char]0x622A, [char]0x56FE)
$script:CnUser = -join @([char]0x7528, [char]0x6237)
$script:CnProg = -join @([char]0x7A0B, [char]0x5E8F)

function Resolve-FullPath {
    param(
        [Parameter(Mandatory = $true)]
        [string]$Path,
        [string]$BaseDirectory = ""
    )

    if ([System.IO.Path]::IsPathRooted($Path)) {
        return [System.IO.Path]::GetFullPath($Path)
    }

    if ([string]::IsNullOrWhiteSpace($BaseDirectory)) {
        $BaseDirectory = (Get-Location).Path
    }

    return [System.IO.Path]::GetFullPath((Join-Path $BaseDirectory $Path))
}

function Assert-RegularFile {
    param(
        [Parameter(Mandatory = $true)]
        [string]$Path,
        [string]$Label = "file"
    )

    if ([string]::IsNullOrWhiteSpace($Path)) {
        throw "$Label path is empty."
    }

    $item = Get-Item -LiteralPath $Path -Force -ErrorAction Stop
    if ($item.PSIsContainer) {
        throw "$Label is a directory: $Path"
    }
    if ($item.Length -le 0) {
        throw "$Label is empty: $Path"
    }
    return $item
}

function Ensure-Directory {
    param(
        [Parameter(Mandatory = $true)]
        [string]$Path
    )

    if (Test-Path -LiteralPath $Path) {
        if (-not (Test-Path -LiteralPath $Path -PathType Container)) {
            throw "Path is not a directory: $Path"
        }
        return
    }

    New-Item -ItemType Directory -Path $Path -Force | Out-Null
}

function Ensure-EmptyDirectory {
    param(
        [Parameter(Mandatory = $true)]
        [string]$Path
    )

    if (-not (Test-Path -LiteralPath $Path)) {
        Ensure-Directory $Path
        return
    }

    if (-not (Test-Path -LiteralPath $Path -PathType Container)) {
        throw "Path is not a directory: $Path"
    }

    $children = @(Get-ChildItem -LiteralPath $Path -Force -ErrorAction Stop)
    if ($children.Count -ne 0) {
        throw "Directory is not empty: $Path"
    }
}

function Write-Utf8NoBom {
    param(
        [Parameter(Mandatory = $true)]
        [string]$Path,
        [Parameter(Mandatory = $true)]
        [string]$Content
    )

    $encoding = New-Object System.Text.UTF8Encoding($false)
    [System.IO.File]::WriteAllText($Path, $Content, $encoding)
}

function Get-FileSha256 {
    param(
        [Parameter(Mandatory = $true)]
        [string]$Path
    )

    $sha = [System.Security.Cryptography.SHA256]::Create()
    try {
        $stream = [System.IO.File]::Open(
            $Path,
            [System.IO.FileMode]::Open,
            [System.IO.FileAccess]::Read,
            [System.IO.FileShare]::Read
        )
        try {
            $bytes = $sha.ComputeHash($stream)
        }
        finally {
            $stream.Dispose()
        }
    }
    finally {
        $sha.Dispose()
    }

    return ([BitConverter]::ToString($bytes) -replace "-", "").ToLowerInvariant()
}

function Replace-LiteralIgnoreCase {
    param(
        [string]$Text,
        [string]$From,
        [string]$To
    )

    if ([string]::IsNullOrEmpty($Text) -or [string]::IsNullOrEmpty($From)) {
        return $Text
    }

    return [regex]::Replace(
        $Text,
        [regex]::Escape($From),
        $To,
        [System.Text.RegularExpressions.RegexOptions]::IgnoreCase
    )
}

function Get-SanitizedText {
    param(
        [string]$Text
    )

    $value = [string]$Text
    $value = Replace-LiteralIgnoreCase -Text $value -From $script:TempRoot -To "<TEMP>"
    $value = Replace-LiteralIgnoreCase -Text $value -From $script:InstallDir -To "<INSTALL>"
    $value = Replace-LiteralIgnoreCase -Text $value -From $script:InstallExtraBase -To "<INSTALL_BASE>"
    $value = Replace-LiteralIgnoreCase -Text $value -From $script:OriginalLocalAppData -To "<LOCALAPPDATA>"
    $value = Replace-LiteralIgnoreCase -Text $value -From $script:OriginalAppData -To "<APPDATA>"
    $value = Replace-LiteralIgnoreCase -Text $value -From $script:UserProfile -To "<USERPROFILE>"
    $value = Replace-LiteralIgnoreCase -Text $value -From $script:RepoRoot -To "<REPO>"
    $value = Replace-LiteralIgnoreCase -Text $value -From $script:GuiDir -To "<GUI>"
    return $value
}

function Invoke-WithEnvironment {
    param(
        [Parameter(Mandatory = $true)]
        [hashtable]$Variables,
        [Parameter(Mandatory = $true)]
        [scriptblock]$Action
    )

    $saved = @{}
    foreach ($name in $Variables.Keys) {
        $saved[$name] = [Environment]::GetEnvironmentVariable($name, "Process")
    }

    try {
        foreach ($name in $Variables.Keys) {
            $value = $Variables[$name]
            if ($null -eq $value) {
                [Environment]::SetEnvironmentVariable($name, $null, "Process")
            }
            else {
                [Environment]::SetEnvironmentVariable($name, [string]$value, "Process")
            }
        }

        & $Action
    }
    finally {
        foreach ($name in $saved.Keys) {
            [Environment]::SetEnvironmentVariable($name, $saved[$name], "Process")
        }
    }
}

function Invoke-External {
    param(
        [Parameter(Mandatory = $true)]
        [string]$FilePath,
        [string[]]$Arguments = @(),
        [Parameter(Mandatory = $true)]
        [string]$Description,
        [string]$WorkingDirectory = ""
    )

    $pushed = $false
    try {
        if (-not [string]::IsNullOrWhiteSpace($WorkingDirectory)) {
            Push-Location -LiteralPath $WorkingDirectory
            $pushed = $true
        }

        & $FilePath @Arguments
        $code = $LASTEXITCODE
        if ($code -ne 0) {
            throw "$Description failed with exit code $code."
        }
    }
    finally {
        if ($pushed) {
            Pop-Location
        }
    }
}

function Get-SanitizedPath {
    param(
        [string]$RawPath,
        [Parameter(Mandatory = $true)]
        [string]$EngineFilePath
    )

    $engineDirectory = [System.IO.Path]::GetDirectoryName(
        [System.IO.Path]::GetFullPath($EngineFilePath)
    )

    $entries = @()
    foreach ($entry in ($RawPath -split ";")) {
        if ([string]::IsNullOrWhiteSpace($entry)) {
            continue
        }

        $cleaned = $entry.Trim().Trim('"')
        if ([string]::IsNullOrWhiteSpace($cleaned)) {
            continue
        }

        $resolved = $cleaned
        try {
            $resolved = [System.IO.Path]::GetFullPath($cleaned)
        }
        catch {
            $resolved = $cleaned
        }

        try {
            if (
                [string]::Equals(
                    $resolved.TrimEnd('\'),
                    $engineDirectory.TrimEnd('\'),
                    [System.StringComparison]::OrdinalIgnoreCase
                )
            ) {
                continue
            }
        }
        catch {
        }

        $containsExternalTool = $false
        foreach ($toolName in @("ffmpeg.exe", "ffprobe.exe", "format-forge.exe")) {
            try {
                $candidate = Join-Path $resolved $toolName
                if (Test-Path -LiteralPath $candidate -PathType Leaf) {
                    $containsExternalTool = $true
                    break
                }
            }
            catch {
            }
        }

        if ($containsExternalTool) {
            continue
        }

        $entries += $cleaned
    }

    return ($entries -join ";")
}

function Import-SmokeArtifacts {
    param(
        [string]$SourceDirectory
    )

    if ([string]::IsNullOrWhiteSpace($script:ArtifactDir)) {
        return
    }
    if (-not (Test-Path -LiteralPath $SourceDirectory -PathType Container)) {
        return
    }

    Ensure-Directory $script:ArtifactDir
    foreach ($file in @(Get-ChildItem -LiteralPath $SourceDirectory -File -ErrorAction SilentlyContinue)) {
        Copy-Item -LiteralPath $file.FullName -Destination (Join-Path $script:ArtifactDir $file.Name) -Force
    }
}

function Add-Step {
    param(
        [Parameter(Mandatory = $true)]
        [string]$Name
    )

    $script:Steps += [ordered]@{
        name = $Name
        status = "passed"
        timestamp = [DateTime]::UtcNow.ToString("o")
    }
    Write-Host "[smoke] PASS $Name"
}

function Assert-NoEngineDirs {
    param(
        [string]$TempDirectory
    )

    if ([string]::IsNullOrWhiteSpace($TempDirectory)) {
        return
    }
    if (-not (Test-Path -LiteralPath $TempDirectory -PathType Container)) {
        return
    }

    $dirs = @(Get-ChildItem -LiteralPath $TempDirectory -Directory -Filter "format-forge-ffmpeg-*" -ErrorAction Stop)
    if ($dirs.Count -ne 0) {
        throw "Unexpected media engine temporary directory in $TempDirectory"
    }
}

function Stop-TestProcesses {
    param(
        [string[]]$ExecutablePaths = @()
    )

    foreach ($path in @($ExecutablePaths)) {
        if ([string]::IsNullOrWhiteSpace($path)) {
            continue
        }

        $fullPath = [System.IO.Path]::GetFullPath($path)
        $processes = @(
            Get-Process -ErrorAction SilentlyContinue | Where-Object {
                try {
                    $candidate = $_.Path
                    if ([string]::IsNullOrEmpty($candidate)) {
                        $false
                    }
                    else {
                        [string]::Equals(
                            $candidate,
                            $fullPath,
                            [System.StringComparison]::OrdinalIgnoreCase
                        )
                    }
                }
                catch {
                    $false
                }
            }
        )

        foreach ($proc in $processes) {
            try {
                if ($proc.HasExited) {
                    continue
                }
                [void]$proc.CloseMainWindow()
                if (-not $proc.WaitForExit(5000)) {
                    try {
                        $proc.Kill()
                    }
                    catch {
                    }
                    [void]$proc.WaitForExit(5000)
                }
            }
            catch {
            }
        }
    }
}

function Stop-ProcessesUnderDirectory {
    param(
        [string]$Directory
    )

    if ([string]::IsNullOrWhiteSpace($Directory)) {
        return
    }

    $prefix = [System.IO.Path]::GetFullPath($Directory).TrimEnd('\') + "\"
    $processes = @(
        Get-Process -ErrorAction SilentlyContinue | Where-Object {
            try {
                $candidate = $_.Path
                if ([string]::IsNullOrEmpty($candidate)) {
                    $false
                }
                else {
                    $candidate.StartsWith(
                        $prefix,
                        [System.StringComparison]::OrdinalIgnoreCase
                    )
                }
            }
            catch {
                $false
            }
        }
    )

    foreach ($proc in $processes) {
        try {
            if ($proc.HasExited) {
                continue
            }
            [void]$proc.CloseMainWindow()
            if (-not $proc.WaitForExit(2000)) {
                try {
                    $proc.Kill()
                }
                catch {
                }
                [void]$proc.WaitForExit(3000)
            }
        }
        catch {
        }
    }
}

function Remove-DirectoryWithRetry {
    param(
        [string]$Path,
        [int]$Attempts = 24,
        [int]$DelayMs = 500
    )

    if ([string]::IsNullOrWhiteSpace($Path)) {
        return $true
    }

    for ($attempt = 0; $attempt -lt $Attempts; $attempt += 1) {
        if (-not (Test-Path -LiteralPath $Path)) {
            return $true
        }

        try {
            Remove-Item -LiteralPath $Path -Recurse -Force -ErrorAction Stop
        }
        catch {
        }

        if (-not (Test-Path -LiteralPath $Path)) {
            return $true
        }

        Start-Sleep -Milliseconds $DelayMs
    }

    return (-not (Test-Path -LiteralPath $Path))
}

function Get-GuiVersion {
    $cargoPath = Join-Path $script:GuiDir "src-tauri\Cargo.toml"
    $null = Assert-RegularFile -Path $cargoPath -Label "GUI Cargo.toml"
    $cargoText = [System.IO.File]::ReadAllText($cargoPath)
    $cargoMatch = [regex]::Match($cargoText, '(?m)^\s*version\s*=\s*"([^"]+)"')
    if (-not $cargoMatch.Success) {
        throw "Could not read the GUI package version from Cargo.toml."
    }
    $cargoVersion = $cargoMatch.Groups[1].Value

    $packagePath = Join-Path $script:GuiDir "package.json"
    $null = Assert-RegularFile -Path $packagePath -Label "GUI package.json"
    $package = ([System.IO.File]::ReadAllText($packagePath)) | ConvertFrom-Json
    $packageVersion = [string]$package.version
    if ($packageVersion -ne $cargoVersion) {
        throw "GUI package.json version does not match Cargo.toml."
    }

    $tauriPath = Join-Path $script:GuiDir "src-tauri\tauri.conf.json"
    $null = Assert-RegularFile -Path $tauriPath -Label "Tauri configuration"
    $tauriText = [System.IO.File]::ReadAllText($tauriPath)
    $tauriMatch = [regex]::Match($tauriText, '"version"\s*:\s*"([^"]+)"')
    if ($tauriMatch.Success) {
        $tauriVersion = $tauriMatch.Groups[1].Value
        if (-not $tauriVersion.StartsWith(".") -and $tauriVersion -ne $cargoVersion) {
            throw "GUI tauri.conf.json version does not match Cargo.toml."
        }
    }

    return $cargoVersion
}

function Assert-SuppliedAssetHashes {
    $manifestPath = Join-Path $script:RepoRoot "binary-assets\manifest.sha256"
    $null = Assert-RegularFile -Path $manifestPath -Label "binary asset manifest"

    $entries = @()
    foreach ($line in [System.IO.File]::ReadAllLines($manifestPath)) {
        if ($line -match '^\s*([0-9A-Fa-f]{64})\s+[*]?(.+?)\s*$') {
            $entries += [pscustomobject]@{
                Hash = $Matches[1].ToLowerInvariant()
                Path = $Matches[2].Trim().Trim('"')
            }
        }
    }

    $required = @(
        [pscustomobject]@{
            Relative = "gui/src-tauri/icons/icon.ico"
            Full = (Join-Path $script:GuiDir "src-tauri\icons\icon.ico")
        },
        [pscustomobject]@{
            Relative = "gui/tests/fixtures/photo.png"
            Full = (Join-Path $script:GuiDir "tests\fixtures\photo.png")
        },
        [pscustomobject]@{
            Relative = "gui/tests/fixtures/book.pdf"
            Full = (Join-Path $script:GuiDir "tests\fixtures\book.pdf")
        }
    )

    foreach ($item in $required) {
        $null = Assert-RegularFile -Path $item.Full -Label $item.Relative

        $normalizedRelative = $item.Relative.Replace('\', '/')
        $tail = $normalizedRelative
        if ($tail.StartsWith("gui/")) {
            $tail = $tail.Substring(4)
        }

        $matched = $null
        foreach ($entry in $entries) {
            $candidate = $entry.Path.Replace('\', '/')
            while ($candidate.StartsWith("./")) {
                $candidate = $candidate.Substring(2)
            }

            if (
                $candidate -ieq $normalizedRelative -or
                $candidate.EndsWith("/$normalizedRelative", [System.StringComparison]::OrdinalIgnoreCase) -or
                $candidate -ieq $tail -or
                $candidate.EndsWith("/$tail", [System.StringComparison]::OrdinalIgnoreCase)
            ) {
                $matched = $entry
                break
            }
        }

        if ($null -eq $matched) {
            throw "Manifest has no hash entry for $($item.Relative)."
        }

        $actual = Get-FileSha256 -Path $item.Full
        if ($actual -ne $matched.Hash) {
            throw "Hash mismatch for $($item.Relative)."
        }
    }
}

function Find-PackagedFile {
    param(
        [Parameter(Mandatory = $true)]
        [string]$FileName,
        [string[]]$Directories = @()
    )

    $seen = @{}
    foreach ($directory in @($Directories)) {
        if ([string]::IsNullOrWhiteSpace($directory)) {
            continue
        }

        $fullDirectory = [System.IO.Path]::GetFullPath($directory)
        if ($seen.ContainsKey($fullDirectory)) {
            continue
        }
        $seen[$fullDirectory] = $true

        if (-not (Test-Path -LiteralPath $fullDirectory -PathType Container)) {
            continue
        }

        $candidate = Join-Path $fullDirectory $FileName
        if (Test-Path -LiteralPath $candidate -PathType Leaf) {
            return [System.IO.Path]::GetFullPath($candidate)
        }
    }

    $rootCandidate = Join-Path $script:RepoRoot $FileName
    if (Test-Path -LiteralPath $rootCandidate -PathType Leaf) {
        return [System.IO.Path]::GetFullPath($rootCandidate)
    }

    foreach ($directory in @(Get-ChildItem -LiteralPath $script:RepoRoot -Directory -ErrorAction SilentlyContinue)) {
        $candidate = Join-Path $directory.FullName $FileName
        if (Test-Path -LiteralPath $candidate -PathType Leaf) {
            return [System.IO.Path]::GetFullPath($candidate)
        }
    }

    $recursive = Get-ChildItem -LiteralPath $script:GuiDir -Filter $FileName -File -Recurse -ErrorAction SilentlyContinue |
        Where-Object {
            $_.FullName -notmatch '\\node_modules\\' -and $_.FullName -notmatch '\\.git\\'
        } |
        Select-Object -First 1

    if ($null -ne $recursive) {
        return $recursive.FullName
    }

    return $null
}

function Invoke-NormalLaunchCheck {
    param(
        [Parameter(Mandatory = $true)]
        [string]$Round,
        [Parameter(Mandatory = $true)]
        [string]$AppExe,
        [Parameter(Mandatory = $true)]
        [string]$SanitizedPath
    )

    $script:CurrentStep = "$Round normal launch"

    $normalBase = Join-Path $script:TempRoot "$Round normal $($script:CnWork)"
    Ensure-EmptyDirectory $normalBase

    $workingDirectory = Join-Path $normalBase "cwd"
    Ensure-EmptyDirectory $workingDirectory

    $tempDirectory = Join-Path $normalBase "temp"
    Ensure-EmptyDirectory $tempDirectory

    $webViewDirectory = Join-Path $normalBase "webview"
    Ensure-EmptyDirectory $webViewDirectory

    $localAppData = Join-Path $normalBase "profile\LocalAppData"
    Ensure-Directory $localAppData

    $appData = Join-Path $normalBase "profile\AppData"
    Ensure-Directory $appData

    $environment = @{
        LOCALAPPDATA = $localAppData
        APPDATA = $appData
        TEMP = $tempDirectory
        TMP = $tempDirectory
        TMPDIR = $tempDirectory
        WEBVIEW2_USER_DATA_FOLDER = $webViewDirectory
        WEBVIEW2_ADDITIONAL_BROWSER_ARGUMENTS = $null
        Path = $SanitizedPath
    }

    Invoke-WithEnvironment -Variables $environment -Action {
        $process = $null
        try {
            $process = Start-Process -FilePath $AppExe -WorkingDirectory $workingDirectory -PassThru

            $deadline = (Get-Date).AddSeconds(30)
            $windowReady = $false
            while ((Get-Date) -lt $deadline) {
                $process.Refresh()
                if ($process.HasExited) {
                    $earlyCode = "unknown"
                    try {
                        $earlyCode = [string]$process.ExitCode
                    }
                    catch {
                    }
                    throw "Application exited before its main window appeared (exit code $earlyCode)."
                }

                if ($process.MainWindowHandle -ne 0 -and $process.MainWindowTitle -eq "format-forge") {
                    $windowReady = $true
                    break
                }

                Start-Sleep -Milliseconds 250
            }

            if (-not $windowReady) {
                throw "The format-forge main window did not appear within 30 seconds."
            }

            Start-Sleep -Seconds 5

            $process.Refresh()
            if ($process.HasExited) {
                $earlyCode = "unknown"
                try {
                    $earlyCode = [string]$process.ExitCode
                }
                catch {
                }
                throw "Application exited during the 5-second stability check (exit code $earlyCode)."
            }
            if ($process.MainWindowHandle -eq 0) {
                throw "The main window disappeared during the stability check."
            }

            $closeSent = $process.CloseMainWindow()
            if (-not $closeSent) {
                throw "Could not request normal close of the main window."
            }
            if (-not $process.WaitForExit(15000)) {
                throw "Application did not exit within 15 seconds after normal close."
            }
            if ($process.ExitCode -ne 0) {
                throw "Application exited with code $($process.ExitCode) after normal close."
            }
        }
        finally {
            if ($null -ne $process -and -not $process.HasExited) {
                try {
                    [void]$process.CloseMainWindow()
                    if (-not $process.WaitForExit(3000)) {
                        $process.Kill()
                        [void]$process.WaitForExit(3000)
                    }
                }
                catch {
                    try {
                        $process.Kill()
                    }
                    catch {
                    }
                }
            }
        }
    }

    Assert-NoEngineDirs -TempDirectory $tempDirectory
    Add-Step "$Round normal launch"
}

function Invoke-SmokeRound {
    param(
        [Parameter(Mandatory = $true)]
        [string]$Round,
        [Parameter(Mandatory = $true)]
        [string]$AppExe,
        [Parameter(Mandatory = $true)]
        [string]$SanitizedPath,
        [Parameter(Mandatory = $true)]
        [string]$NodePath,
        [Parameter(Mandatory = $true)]
        [string]$CargoPath
    )

    $script:CurrentStep = "$Round smoke.mjs round"

    $workDirectory = Join-Path $script:TempRoot "$Round $($script:CnWork) $($script:CnDir)"
    Ensure-EmptyDirectory $workDirectory

    $tempDirectory = Join-Path $script:TempRoot "$Round $($script:CnTemp) $($script:CnDir)"
    Ensure-EmptyDirectory $tempDirectory

    $webViewDirectory = Join-Path $script:TempRoot "$Round WebView $($script:CnData)"
    Ensure-EmptyDirectory $webViewDirectory

    $screenshotDirectory = Join-Path $script:TempRoot "$Round $($script:CnShot)"
    Ensure-EmptyDirectory $screenshotDirectory

    $appWorkingDirectory = Join-Path $script:TempRoot "$Round app-cwd"
    Ensure-EmptyDirectory $appWorkingDirectory

    $profileRoot = Join-Path $script:TempRoot "$Round $($script:CnUser) $($script:CnData)"
    $localAppData = Join-Path $profileRoot "LocalAppData"
    $appData = Join-Path $profileRoot "AppData"
    Ensure-Directory $localAppData
    Ensure-Directory $appData

    $settingsPath = Join-Path $localAppData "format-forge\settings.json"
    if (Test-Path -LiteralPath $settingsPath) {
        throw "The isolated test settings file already exists: $settingsPath"
    }

    $smokeScript = Join-Path $script:ScriptDir "smoke.mjs"
    $null = Assert-RegularFile -Path $smokeScript -Label "smoke.mjs"

    $smokeArguments = @(
        $smokeScript,
        "--root", $workDirectory,
        "--engine", $script:EnginePath,
        "--app", $AppExe,
        "--round", $Round,
        "--temp", $tempDirectory,
        "--webview-data", $webViewDirectory,
        "--screenshots", $screenshotDirectory,
        "--app-cwd", $appWorkingDirectory
    )

    $environment = @{
        LOCALAPPDATA = $localAppData
        APPDATA = $appData
        TEMP = $tempDirectory
        TMP = $tempDirectory
        TMPDIR = $tempDirectory
        WEBVIEW2_USER_DATA_FOLDER = $webViewDirectory
        WEBVIEW2_ADDITIONAL_BROWSER_ARGUMENTS = $null
        Path = $SanitizedPath
    }

    try {
        Invoke-WithEnvironment -Variables $environment -Action {
            Invoke-External -FilePath $NodePath -Arguments $smokeArguments -Description "GUI smoke for $Round" -WorkingDirectory $script:GuiDir
        }
    }
    finally {
        Import-SmokeArtifacts -SourceDirectory $screenshotDirectory
    }

    Assert-NoEngineDirs -TempDirectory $tempDirectory

    $reportPath = Join-Path $screenshotDirectory "smoke-report-$Round.json"
    $null = Assert-RegularFile -Path $reportPath -Label "smoke report"
    $reportPassed = $false
    try {
        $report = ([System.IO.File]::ReadAllText($reportPath)) | ConvertFrom-Json
        $reportPassed = [bool]$report.passed
    }
    catch {
        throw "The smoke report for $Round is not valid JSON."
    }
    if (-not $reportPassed) {
        throw "The smoke report for $Round did not report success."
    }

    Add-Step "$Round desktop smoke"

    $script:CurrentStep = "$Round reopen integration test"
    $cargoArguments = @(
        "test",
        "--manifest-path", "src-tauri\Cargo.toml",
        "--locked",
        "--target", $Target,
        "--test", "reopen",
        "--",
        "--ignored"
    )

    Invoke-WithEnvironment -Variables @{ FORGE_SMOKE_ROOT = $workDirectory } -Action {
        Invoke-External -FilePath $CargoPath -Arguments $cargoArguments -Description "reopen integration test for $Round" -WorkingDirectory $script:GuiDir
    }

    Add-Step "$Round reopen integration test"
}

function Write-RunReport {
    param(
        [bool]$Passed,
        [int]$ExitStatus,
        [string]$FailureText = "",
        [string]$FailureStep = "",
        [string[]]$CleanupErrors = @()
    )

    if ([string]::IsNullOrWhiteSpace($script:ArtifactDir)) {
        return
    }

    Ensure-Directory $script:ArtifactDir

    $cleanErrors = @()
    foreach ($item in @($CleanupErrors)) {
        if (-not [string]::IsNullOrWhiteSpace($item)) {
            $cleanErrors += Get-SanitizedText -Text $item
        }
    }

    $failedStepValue = $null
    if (-not [string]::IsNullOrWhiteSpace($FailureStep)) {
        $failedStepValue = $FailureStep
    }

    $errorValue = $null
    if (-not [string]::IsNullOrWhiteSpace($FailureText)) {
        $errorValue = Get-SanitizedText -Text $FailureText
    }

    $report = [ordered]@{
        runId = $script:RunId
        target = $script:Target
        timestamp = [DateTime]::UtcNow.ToString("o")
        passed = $Passed
        exitStatus = $ExitStatus
        failedStep = $failedStepValue
        error = $errorValue
        cleanupErrors = @($cleanErrors)
        steps = @($script:Steps)
    }

    $json = $report | ConvertTo-Json -Depth 8
    $reportPath = Join-Path $script:ArtifactDir "smoke-ps-report.json"
    Write-Utf8NoBom -Path $reportPath -Content ($json + [Environment]::NewLine)
    Write-Host "[smoke] report $reportPath"
}

$failureMessage = $null
$failureStep = $null
$exitCode = 0
$cleanupErrors = @()

try {
    $script:CurrentStep = "resolve artifact directory"
    if ([string]::IsNullOrWhiteSpace($ArtifactDirectory)) {
        $script:ArtifactDir = Join-Path $script:GuiDir "smoke-artifacts\$($script:RunId)"
    }
    else {
        $script:ArtifactDir = Resolve-FullPath -Path $ArtifactDirectory -BaseDirectory $script:GuiDir
    }
    Ensure-Directory $script:ArtifactDir
    Write-Host "[smoke] artifacts: $($script:ArtifactDir)"

    $script:CurrentStep = "validate environment and inputs"
    if ([Environment]::OSVersion.Platform -ne [PlatformID]::Win32NT) {
        throw "This smoke gate must run on Windows."
    }
    if ($Target -ne "x86_64-pc-windows-msvc") {
        throw "Unsupported GUI target: $Target"
    }

    $nodeCommand = Get-Command node -CommandType Application -ErrorAction Stop | Select-Object -First 1
    $nodePath = [string]$nodeCommand.Source
    if ([string]::IsNullOrWhiteSpace($nodePath)) {
        $nodePath = [string]$nodeCommand.Definition
    }
    $null = Assert-RegularFile -Path $nodePath -Label "Node.js"

    $cargoCommand = Get-Command cargo -CommandType Application -ErrorAction Stop
    $cargoPath = [string]$cargoCommand.Source
    if ([string]::IsNullOrWhiteSpace($cargoPath)) {
        $cargoPath = [string]$cargoCommand.Definition
    }
    $null = Assert-RegularFile -Path $cargoPath -Label "Cargo"

    if ([string]::IsNullOrWhiteSpace($EnginePath)) {
        $engineFull = Join-Path $script:RepoRoot "engine\$Target\ffmpeg.exe"
    }
    else {
        $engineFull = Resolve-FullPath -Path $EnginePath -BaseDirectory $script:GuiDir
    }
    $engineFull = [System.IO.Path]::GetFullPath($engineFull)
    $null = Assert-RegularFile -Path $engineFull -Label "media engine"
    $script:EnginePath = $engineFull

    Assert-SuppliedAssetHashes

    $version = Get-GuiVersion
    $setupName = "format-forge-gui-$version-$Target-setup.exe"
    $portableName = "format-forge-gui-$version-$Target-portable.exe"

    $packageDirectoryFull = $null
    if (-not [string]::IsNullOrWhiteSpace($PackageDirectory)) {
        $packageDirectoryFull = Resolve-FullPath -Path $PackageDirectory -BaseDirectory $script:GuiDir
        if (-not (Test-Path -LiteralPath $packageDirectoryFull -PathType Container)) {
            throw "Package directory does not exist: $packageDirectoryFull"
        }
    }

    $knownDirectories = @(
        (Join-Path $script:GuiDir "dist"),
        (Join-Path $script:GuiDir "artifacts"),
        (Join-Path $script:GuiDir "out"),
        (Join-Path $script:GuiDir "release"),
        (Join-Path $script:GuiDir "ci\dist"),
        (Join-Path $script:GuiDir "ci\out"),
        (Join-Path $script:RepoRoot "dist"),
        (Join-Path $script:RepoRoot "artifacts"),
        (Join-Path $script:RepoRoot "release"),
        (Join-Path $script:RepoRoot "gui-release"),
        (Join-Path $script:RepoRoot "release-artifacts"),
        (Join-Path $script:GuiDir "src-tauri\target\$Target\release"),
        (Join-Path $script:GuiDir "src-tauri\target\$Target\release\bundle\nsis")
    )
    if ($null -ne $packageDirectoryFull) {
        $knownDirectories = @($packageDirectoryFull) + $knownDirectories
    }

    $setupFile = Find-PackagedFile -FileName $setupName -Directories $knownDirectories
    if ($null -eq $setupFile) {
        throw "Could not locate the packaged NSIS installer: $setupName"
    }
    $null = Assert-RegularFile -Path $setupFile -Label "NSIS installer"

    $portableFile = Find-PackagedFile -FileName $portableName -Directories $knownDirectories
    if ($null -eq $portableFile) {
        throw "Could not locate the packaged portable executable: $portableName"
    }
    $null = Assert-RegularFile -Path $portableFile -Label "portable executable"

    $rawPath = [Environment]::GetEnvironmentVariable("PATH", "Process")
    $sanitizedPath = Get-SanitizedPath -RawPath $rawPath -EngineFilePath $engineFull
    if ([string]::IsNullOrWhiteSpace($sanitizedPath)) {
        throw "The sanitized application PATH is empty."
    }

    Add-Step "package and fixture validation"

    $script:CurrentStep = "create isolated smoke directories"
    $systemTemp = [System.IO.Path]::GetTempPath()
    $tempRoot = [System.IO.Path]::GetFullPath(
        (Join-Path $systemTemp "format-forge-gui-smoke-$($script:RunId)")
    )
    if (Test-Path -LiteralPath $tempRoot) {
        throw "Temporary smoke root already exists: $tempRoot"
    }
    New-Item -ItemType Directory -Path $tempRoot -Force | Out-Null
    $script:TempRoot = $tempRoot

    $candidateInstallDirectory = [System.IO.Path]::GetFullPath(
        (Join-Path $tempRoot "install")
    )

    if ($candidateInstallDirectory -match '\s') {
        $programData = [Environment]::GetFolderPath("CommonApplicationData")
        if ([string]::IsNullOrWhiteSpace($programData) -or $programData -match '\s') {
            $programData = "$($env:SystemDrive)\ProgramData"
        }

        $installBase = [System.IO.Path]::GetFullPath(
            (Join-Path $programData "format-forge-gui-smoke-$($script:RunId)")
        )
        if (Test-Path -LiteralPath $installBase) {
            throw "Installation base already exists: $installBase"
        }

        Ensure-Directory $installBase
        $script:InstallExtraBase = $installBase
        $script:InstallDir = [System.IO.Path]::GetFullPath(
            (Join-Path $installBase "install")
        )
    }
    else {
        $script:InstallDir = $candidateInstallDirectory
    }

    if ($script:InstallDir -match '\s') {
        throw "NSIS installation directory must not contain spaces: $($script:InstallDir)"
    }
    if (Test-Path -LiteralPath $script:InstallDir) {
        throw "Installation directory already exists: $($script:InstallDir)"
    }

    Add-Step "isolated directories created"

    $script:CurrentStep = "install NSIS package"
    $script:InstallAttempted = $true
    $installerArguments = @(
        "/S",
        "/D=$($script:InstallDir)"
    )
    $installerProcess = Start-Process -FilePath $setupFile -ArgumentList $installerArguments -PassThru
    if (-not $installerProcess.WaitForExit(180000)) {
        try {
            $installerProcess.Kill()
        }
        catch {
        }
        throw "The NSIS installer did not finish within 180 seconds."
    }
    if ($installerProcess.ExitCode -ne 0) {
        throw "The NSIS installer exited with code $($installerProcess.ExitCode)."
    }
    if (-not (Test-Path -LiteralPath $script:InstallDir -PathType Container)) {
        throw "The NSIS installer did not create the installation directory."
    }

    $installedFiles = @(
        Get-ChildItem -LiteralPath $script:InstallDir -Recurse -File -Filter "format-forge-gui.exe" -ErrorAction Stop
    )
    if ($installedFiles.Count -ne 1) {
        throw "Expected exactly one installed format-forge-gui.exe, found $($installedFiles.Count)."
    }

    $installedExe = [System.IO.Path]::GetFullPath($installedFiles[0].FullName)
    $null = Assert-RegularFile -Path $installedExe -Label "installed application"
    $script:InstallCompleted = $true
    $script:AppPaths += $installedExe

    Add-Step "NSIS silent installation"

    $script:CurrentStep = "stage portable executable"
    $portableAppDirectory = Join-Path $tempRoot "portable $($script:CnProg) $($script:CnDir)"
    Ensure-EmptyDirectory $portableAppDirectory

    $portableExe = Join-Path $portableAppDirectory "format-forge-gui.exe"
    Copy-Item -LiteralPath $portableFile -Destination $portableExe -Force
    $null = Assert-RegularFile -Path $portableExe -Label "portable application"

    $portableEntries = @(Get-ChildItem -LiteralPath $portableAppDirectory -Force -ErrorAction Stop)
    if ($portableEntries.Count -ne 1 -or $portableEntries[0].Name -ne "format-forge-gui.exe") {
        throw "Portable staging directory does not contain exactly one renamed executable."
    }

    $portableExeAbs = [System.IO.Path]::GetFullPath($portableExe)
    $script:AppPaths += $portableExeAbs

    Add-Step "portable executable staging"

    Invoke-NormalLaunchCheck -Round "installed" -AppExe $installedExe -SanitizedPath $sanitizedPath
    Invoke-SmokeRound -Round "installed" -AppExe $installedExe -SanitizedPath $sanitizedPath -NodePath $nodePath -CargoPath $cargoPath

    Invoke-NormalLaunchCheck -Round "portable" -AppExe $portableExeAbs -SanitizedPath $sanitizedPath
    Invoke-SmokeRound -Round "portable" -AppExe $portableExeAbs -SanitizedPath $sanitizedPath -NodePath $nodePath -CargoPath $cargoPath

    Add-Step "all GUI smoke gates completed"
}
catch {
    $failureMessage = $_.Exception.Message
    $failureStep = $script:CurrentStep
    $exitCode = 1
    [Console]::Error.WriteLine(
        "[smoke] FAIL at $($script:CurrentStep): $(Get-SanitizedText -Text $failureMessage)"
    )
}
finally {
    $cleanupErrors = @()

    try {
        Stop-TestProcesses -ExecutablePaths @($script:AppPaths)
    }
    catch {
        $cleanupErrors += "Could not close application processes: $($_.Exception.Message)"
    }

    try {
        Stop-ProcessesUnderDirectory -Directory $script:TempRoot
    }
    catch {
        $cleanupErrors += "Could not close processes under the temporary root: $($_.Exception.Message)"
    }

    try {
        if (
            $script:InstallAttempted -and
            -not [string]::IsNullOrWhiteSpace($script:InstallDir) -and
            (Test-Path -LiteralPath $script:InstallDir -PathType Container)
        ) {
            $uninstallCandidates = @(
                Get-ChildItem -LiteralPath $script:InstallDir -Recurse -File -ErrorAction SilentlyContinue |
                    Where-Object { $_.Name -match '^uninstall.*\.exe$' }
            )

            $uninstaller = $uninstallCandidates |
                Where-Object { $_.Name -ieq "uninstall.exe" } |
                Select-Object -First 1
            if ($null -eq $uninstaller) {
                $uninstaller = $uninstallCandidates | Select-Object -First 1
            }

            if ($null -ne $uninstaller) {
                $uninstallArguments = @(
                    "/S",
                    "_?=$($script:InstallDir)"
                )
                $uninstallProcess = Start-Process -FilePath $uninstaller.FullName -ArgumentList $uninstallArguments -PassThru
                if (-not $uninstallProcess.WaitForExit(120000)) {
                    try {
                        $uninstallProcess.Kill()
                    }
                    catch {
                    }
                    $cleanupErrors += "The uninstaller did not finish within 120 seconds."
                }
                elseif ($uninstallProcess.ExitCode -ne 0) {
                    $cleanupErrors += "The uninstaller exited with code $($uninstallProcess.ExitCode)."
                }
            }
            elseif ($script:InstallCompleted) {
                $cleanupErrors += "The installed uninstaller was not found."
            }
        }
    }
    catch {
        $cleanupErrors += "Uninstallation failed: $($_.Exception.Message)"
    }

    if (
        -not [string]::IsNullOrWhiteSpace($script:InstallDir) -and
        (Test-Path -LiteralPath $script:InstallDir)
    ) {
        if (-not (Remove-DirectoryWithRetry -Path $script:InstallDir -Attempts 40 -DelayMs 500)) {
            $cleanupErrors += "Could not remove the installation directory: $($script:InstallDir)"
        }
    }

    if (
        -not [string]::IsNullOrWhiteSpace($script:InstallExtraBase) -and
        (Test-Path -LiteralPath $script:InstallExtraBase)
    ) {
        if (-not (Remove-DirectoryWithRetry -Path $script:InstallExtraBase -Attempts 24 -DelayMs 500)) {
            $cleanupErrors += "Could not remove the installation base: $($script:InstallExtraBase)"
        }
    }

    try {
        Stop-ProcessesUnderDirectory -Directory $script:TempRoot
    }
    catch {
        $cleanupErrors += "Could not close remaining processes under the temporary root: $($_.Exception.Message)"
    }

    if (
        -not [string]::IsNullOrWhiteSpace($script:TempRoot) -and
        (Test-Path -LiteralPath $script:TempRoot)
    ) {
        if (-not (Remove-DirectoryWithRetry -Path $script:TempRoot -Attempts 40 -DelayMs 500)) {
            $cleanupErrors += "Could not remove the temporary smoke root: $($script:TempRoot)"
        }
    }

    if ($cleanupErrors.Count -gt 0) {
        foreach ($cleanupError in $cleanupErrors) {
            [Console]::Error.WriteLine(
                "[smoke] cleanup: $(Get-SanitizedText -Text $cleanupError)"
            )
        }

        if ($exitCode -eq 0) {
            $exitCode = 1
            if ([string]::IsNullOrWhiteSpace($failureStep)) {
                $failureStep = "cleanup"
            }
        }
    }

    $passed = (
        $exitCode -eq 0 -and
        [string]::IsNullOrWhiteSpace($failureMessage) -and
        $cleanupErrors.Count -eq 0
    )

    try {
        Write-RunReport -Passed $passed -ExitStatus $exitCode -FailureText $failureMessage -FailureStep $failureStep -CleanupErrors $cleanupErrors
    }
    catch {
        [Console]::Error.WriteLine(
            "[smoke] FAIL could not write run report: $(Get-SanitizedText -Text $_.Exception.Message)"
        )
        $exitCode = 1
    }
}

exit $exitCode
