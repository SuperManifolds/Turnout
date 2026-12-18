# Bridge tests for the Windows installers.
#
# Backward bridge: the v0.8.0 updater (the probe) must run the candidate NSIS or
# MSI installer over an installed v0.8.0, which relaunches the candidate on a
# store seeded from the v0.8.0 fixture. The probe binary replaces the installed
# v0.8.0 turnout-tauri.exe, so the updater sees the real install layout.
# Forward bridge: the installed candidate, its exe swapped for its test-support
# build, must update to build N+1 through the GPUI updater, whose installer
# relaunches N+1.
#
# Run with the candidate's latest.json served on 127.0.0.1:8787 and N+1's on
# 127.0.0.1:8788.
param(
    [Parameter(Mandatory)] [ValidateSet('nsis', 'msi')] [string] $Kind,
    [Parameter(Mandatory)] [string] $OldInstaller,
    [Parameter(Mandatory)] [string] $Probe,
    [Parameter(Mandatory)] [string] $Fixture,
    [Parameter(Mandatory)] [string] $Version,
    # The MSI ProductVersion, which WiX keeps numeric (1.0.0-rc.1 -> 1.0.0.1).
    [string] $MsiVersion = $Version,
    # fixture_urls.py output: the tiles to fetch after each update.
    [Parameter(Mandatory)] [string] $TileUrls,
    # Windows CI records the Vulkan preflight instead of fetching an ORM tile.
    [switch] $SkipOrm,
    # The candidate's test-support build, marker patched for $Kind.
    [Parameter(Mandatory)] [string] $ForwardBin,
    [Parameter(Mandatory)] [string] $ForwardEndpoint,
    [Parameter(Mandatory)] [string] $ForwardPubkey,
    [Parameter(Mandatory)] [string] $NextVersion,
    [Parameter(Mandatory)] [string] $NextMsiVersion
)
$ErrorActionPreference = 'Stop'
if ($env:GITHUB_ACTIONS -ne 'true' -or $env:RUNNER_ENVIRONMENT -ne 'github-hosted') {
    throw 'Run the installer bridge only on a disposable GitHub-hosted Windows runner.'
}

$UpgradeCode = '{A0755562-7DF5-5E4E-9133-CD1BB83E58B8}'
$NsisUninstallKey = 'HKCU:\Software\Microsoft\Windows\CurrentVersion\Uninstall\Turnout'
$ProbeTimeoutSeconds = 300
$InstallTimeoutSeconds = 600
# From starting the app to its tile servers and instance port answering.
$StartTimeoutSeconds = 120
# From starting build N to build N+1 answering: the first check comes 10 s after
# startup, then download, the installer and its relaunch.
$UpdateTimeoutSeconds = 600
$TileTimeoutSeconds = 180
$TileAttempts = 3
# Turnout's single-instance port and greeting (crates/turnout-app/src/instance.rs).
$InstancePort = 17850
$InstanceGreeting = 'turnout-instance 1 '
$PngMagic = [byte[]](0x89, 0x50, 0x4E, 0x47, 0x0D, 0x0A, 0x1A, 0x0A)
$Markers = @{ nsis = '__TAURI_BUNDLE_TYPE_VAR_NSS'; msi = '__TAURI_BUNDLE_TYPE_VAR_MSI' }
$ScriptDir = Split-Path -Parent $MyInvocation.MyCommand.Path

function Fail([string] $Message) {
    Write-Output "::error::$Kind bridge: $Message"
    exit 1
}

# The app is a GUI-subsystem binary, so read its stdout through a redirect.
function Invoke-App([string] $Exe, [string[]] $Arguments = @()) {
    $out = New-TemporaryFile
    $startArgs = @{ FilePath = $Exe; Wait = $true; NoNewWindow = $true; RedirectStandardOutput = $out.FullName }
    if ($Arguments.Count -gt 0) { $startArgs.ArgumentList = $Arguments }
    Start-Process @startArgs
    $text = (Get-Content -Raw $out.FullName)
    Remove-Item $out.FullName
    if ($null -eq $text) { return '' }
    return $text.Trim()
}

# The pid the running Turnout announces on the instance port, or 0.
function Get-InstancePid {
    $client = New-Object System.Net.Sockets.TcpClient
    try {
        if (-not $client.ConnectAsync('127.0.0.1', $InstancePort).Wait(500)) { return 0 }
        $stream = $client.GetStream()
        $stream.ReadTimeout = 2000
        $line = (New-Object System.IO.StreamReader($stream)).ReadLine()
        if ($line -and $line.StartsWith($InstanceGreeting)) { return [int] $line.Substring($InstanceGreeting.Length) }
        return 0
    } catch {
        return 0
    } finally {
        $client.Dispose()
    }
}

# Waits for a Turnout instance whose pid isn't $Skip; returns its pid or 0.
function Wait-Instance([int] $TimeoutSeconds, [int] $Skip = 0) {
    $deadline = (Get-Date).AddSeconds($TimeoutSeconds)
    while ((Get-Date) -lt $deadline) {
        $found = Get-InstancePid
        if ($found -ne 0 -and $found -ne $Skip) { return $found }
        Start-Sleep -Seconds 1
    }
    return 0
}

function Stop-Instance([int] $InstanceId) {
    Stop-Process -Id $InstanceId -Force -ErrorAction SilentlyContinue
    $deadline = (Get-Date).AddSeconds(30)
    while ((Get-Date) -lt $deadline -and (Get-InstancePid) -ne 0) { Start-Sleep -Seconds 1 }
    Start-Sleep -Seconds 2
}

# Fails unless the instance $InstanceId runs $Expected.
function Assert-Exe([int] $InstanceId, [string] $Expected) {
    $path = (Get-Process -Id $InstanceId).Path
    if ($path -ne $Expected) { Fail "the running Turnout (pid $InstanceId) is $path, expected $Expected" }
}

function Assert-Marker([string] $Exe) {
    $text = [Text.Encoding]::ASCII.GetString([IO.File]::ReadAllBytes($Exe))
    $found = @([regex]::Matches($text, '__TAURI_BUNDLE_TYPE_VAR_[A-Z]{3}') | ForEach-Object Value | Sort-Object -Unique)
    if ($found.Count -ne 1 -or $found[0] -ne $Markers[$Kind]) { Fail "$Exe carries '$($found -join ', ')', expected $($Markers[$Kind])" }
}

function Assert-Png([string] $Name, [string] $Url) {
    $body = New-TemporaryFile
    $status = 0
    for ($attempt = 1; $attempt -le $TileAttempts; $attempt++) {
        try {
            $response = Invoke-WebRequest -Uri $Url -OutFile $body.FullName -PassThru -UseBasicParsing -TimeoutSec $TileTimeoutSeconds
            $status = [int] $response.StatusCode
        } catch {
            $status = 0
            Write-Output "attempt ${attempt}: $Url failed: $($_.Exception.Message)"
        }
        $bytes = [IO.File]::ReadAllBytes($body.FullName)
        if ($status -eq 200 -and $bytes.Length -ge 8 -and -not (Compare-Object $bytes[0..7] $PngMagic)) {
            Write-Output "$Name tile is a PNG ($($bytes.Length) bytes): $Url"
            Remove-Item $body.FullName
            return
        }
        Write-Output "attempt ${attempt}: $Url answered HTTP $status"
        Start-Sleep -Seconds 5
    }
    Fail "the $Name tile $Url is not a PNG (HTTP $status)"
}

function Assert-Tiles {
    foreach ($line in Get-Content $TileUrls) {
        if (-not $line) { continue }
        $name, $url = $line -split ' ', 2
        if ($name -eq 'orm' -and $SkipOrm) {
            Write-Output "::warning::$Kind bridge: skipped the ORM tile on Windows CI"
            continue
        }
        Assert-Png $name $url
    }
}

function Assert-StoreIntact([string] $Before) {
    python (Join-Path $ScriptDir 'store_intact.py') $Before $settings --launched
    if ($LASTEXITCODE -ne 0) { Fail 'settings.json lost something' }
}

# The product codes Windows Installer has for Turnout's UpgradeCode, as strings.
function Get-MsiProducts {
    $installer = New-Object -ComObject WindowsInstaller.Installer
    $codes = @()
    foreach ($code in $installer.RelatedProducts($UpgradeCode)) { $codes += [string] $code }
    return ,$codes
}

# The installed version of an MSI product, or empty while it isn't registered.
function Get-MsiVersion([string] $ProductCode) {
    $installer = New-Object -ComObject WindowsInstaller.Installer
    try { return [string] $installer.ProductInfo($ProductCode, 'VersionString') } catch { return '' }
}

$UninstallRoots = @(
    'HKLM:\Software\Microsoft\Windows\CurrentVersion\Uninstall',
    'HKLM:\Software\WOW6432Node\Microsoft\Windows\CurrentVersion\Uninstall',
    'HKCU:\Software\Microsoft\Windows\CurrentVersion\Uninstall'
)

# Every Windows Installer uninstall entry named Turnout, in either registry view
# and either install scope, for the failure message.
function Get-MsiEntries {
    foreach ($root in $UninstallRoots) {
        Get-ChildItem -Path $root -ErrorAction SilentlyContinue |
            Get-ItemProperty -ErrorAction SilentlyContinue |
            Where-Object { $_.DisplayName -eq 'Turnout' -and $_.WindowsInstaller -eq 1 }
    }
}

# The installers that may still run: the NSIS setup the updater downloaded, or
# msiexec outside session 0.
function Get-Installers {
    Get-Process | Where-Object {
        ($_.ProcessName -like 'Turnout*installer*') -or ($_.ProcessName -like 'Turnout*setup*') -or
        (($_.ProcessName -eq 'msiexec') -and ($_.SessionId -ne 0))
    }
}

# Waits for the installer to finish, then checks that the exe is $Expected and
# that the uninstall entry or the MSI product says so. The exe only runs once no
# installer does: a running copy makes the NSIS installer ask to close it.
function Assert-Installed([string] $Expected, [string] $ExpectedMsi) {
    $deadline = (Get-Date).AddSeconds($InstallTimeoutSeconds)
    while ((Get-Date) -lt $deadline -and (Get-Installers)) { Start-Sleep -Seconds 2 }
    if (Get-Installers) { Fail "the installer is still running after $InstallTimeoutSeconds s" }
    $reported = ''
    for ($attempt = 1; $attempt -le 3 -and $reported -ne $Expected; $attempt++) {
        try { $reported = Invoke-App $exe @('--version') } catch { $reported = '' }
        if ($reported -ne $Expected) { Start-Sleep -Seconds 5 }
    }
    if ($reported -ne $Expected) { Fail "--version printed '$reported', expected '$Expected'" }

    Assert-Marker $exe
    if ($Kind -eq 'nsis') {
        $entry = Get-ItemProperty $NsisUninstallKey
        if ($entry.DisplayVersion -ne $Expected) { Fail "the uninstall entry says $($entry.DisplayVersion)" }
        if ($entry.MainBinaryName -ne 'turnout-tauri.exe') { Fail "MainBinaryName is $($entry.MainBinaryName)" }
        return
    }
    # The Windows Installer service (session 0) can still be registering the
    # product after the files land, so poll until one product is at the version.
    $products = @()
    $installed = ''
    while ((Get-Date) -lt $deadline) {
        $products = Get-MsiProducts
        if ($products.Count -eq 1) {
            $installed = Get-MsiVersion $products[0]
            if ($installed -eq $ExpectedMsi) { break }
        }
        Start-Sleep -Seconds 2
    }
    if ($products.Count -ne 1) { Fail "$($products.Count) products share the UpgradeCode, expected 1" }
    if ($installed -ne $ExpectedMsi) {
        Write-Output "related products: $($products -join ', ')"
        Get-MsiEntries | ForEach-Object { Write-Output "entry $($_.PSPath): $($_.DisplayVersion)" }
        Fail "the MSI product is at '$installed', expected $ExpectedMsi"
    }
}

Write-Output "::group::install v0.8.0"
if ($Kind -eq 'nsis') {
    Start-Process -FilePath $OldInstaller -ArgumentList '/S' -Wait
    $exe = Join-Path $env:LOCALAPPDATA 'Turnout\turnout-tauri.exe'
} else {
    $p = Start-Process -FilePath msiexec.exe -ArgumentList @('/i', "`"$OldInstaller`"", '/qn', '/norestart') -Wait -PassThru
    if ($p.ExitCode -ne 0) { Fail "msiexec exited $($p.ExitCode) installing v0.8.0" }
    $exe = Join-Path $env:ProgramFiles 'Turnout\turnout-tauri.exe'
}
if (-not (Test-Path $exe)) { Fail "v0.8.0 is not at $exe" }
Write-Output "v0.8.0 installed at $exe"
Write-Output '::endgroup::'

$dataDir = Join-Path $env:APPDATA 'io.sorlie.turnout'
New-Item -ItemType Directory -Force -Path $dataDir | Out-Null
$settings = Join-Path $dataDir 'settings.json'
Copy-Item $Fixture $settings

Copy-Item $Probe $exe -Force
$log = Join-Path $env:RUNNER_TEMP "probe-$Kind.log"
$env:PROBE_LOG = $log

Write-Output '::group::probe'
# The updater starts the installer and exits the probe.
$probeProcess = Start-Process -FilePath $exe -PassThru -NoNewWindow
if (-not $probeProcess.WaitForExit($ProbeTimeoutSeconds * 1000)) {
    $probeProcess.Kill()
    Fail 'the probe did not finish'
}
Get-Content $log
Write-Output '::endgroup::'
if (-not (Select-String -Path $log -SimpleMatch -Quiet "probe: installing $Version over 0.8.0")) {
    Fail "the probe did not start installing $Version"
}

Write-Output "::group::relaunched $Version"
# The installer relaunches the app once it has replaced its files.
$relaunched = Wait-Instance $InstallTimeoutSeconds
if ($relaunched -eq 0) { Fail 'the installer did not relaunch the candidate' }
Assert-Installed $Version $MsiVersion
Assert-Exe $relaunched $exe
Assert-Tiles
Assert-StoreIntact $Fixture
Write-Output '::endgroup::'
Write-Output "$Kind backward bridge passed: v0.8.0 -> $Version at $exe, relaunched as pid $relaunched"

Write-Output "::group::forward: $Version -> $NextVersion"
Stop-Instance $relaunched
$beforeForward = Join-Path $env:RUNNER_TEMP "store-before-forward-$Kind.json"
Copy-Item $settings $beforeForward
Copy-Item $ForwardBin $exe -Force
$env:TURNOUT_TEST_UPDATER_ENDPOINT = $ForwardEndpoint
$env:TURNOUT_TEST_UPDATER_PUBKEY = $ForwardPubkey
$env:TURNOUT_TEST_UPDATER_ACCEPT = '1'
$forwardLog = Join-Path $env:RUNNER_TEMP "forward-$Kind.log"
$startupLog = Join-Path $env:RUNNER_TEMP "startup-$Kind.log"
Start-Process -FilePath $exe -RedirectStandardError $forwardLog -RedirectStandardOutput $startupLog | Out-Null
$buildN = Wait-Instance $StartTimeoutSeconds
if ($buildN -eq 0) { Fail 'build N did not start' }
Write-Output "build N runs as pid $buildN"
$updated = Wait-Instance $UpdateTimeoutSeconds $buildN
Remove-Item Env:TURNOUT_TEST_UPDATER_ENDPOINT, Env:TURNOUT_TEST_UPDATER_PUBKEY, Env:TURNOUT_TEST_UPDATER_ACCEPT
Get-Content $forwardLog -ErrorAction SilentlyContinue
if ($updated -eq 0) { Fail 'no new Turnout answered after the update' }
Write-Output "after the update, pid $updated answers"
Assert-Installed $NextVersion $NextMsiVersion
Assert-Exe $updated $exe
Assert-Tiles
Assert-StoreIntact $beforeForward
Write-Output '::endgroup::'
if ($SkipOrm) {
    # Backend start_orm logs success only after wgpu creates a Vulkan device.
    Write-Output '::group::Vulkan preflight (build N)'
    $result = Select-String -Path $startupLog -SimpleMatch -Pattern 'ORM tile server started', 'ORM tiles failed:' |
        Select-Object -First 1
    if (-not $result) { Fail 'no ORM preflight result in the startup log' }
    Write-Output $result.Line
    if ($result.Line -match 'ORM tile server started') {
        Write-Output 'Vulkan device available. This runner can exercise the ORM tile.'
    } elseif ($result.Line -match 'Vulkan loader|no working Vulkan GPU') {
        Write-Output 'No usable Vulkan device for ORM.'
    } else {
        Fail 'ORM failed to start for a reason other than Vulkan'
    }
    Write-Output '::endgroup::'
}
Write-Output "$Kind forward bridge passed: $Version -> $NextVersion at $exe, running as pid $updated"
