# Bridge test for the Windows installers: the v0.8.0 updater (the probe) must
# run the candidate NSIS or MSI installer over an installed v0.8.0.
#
# The probe binary replaces the installed v0.8.0 turnout-tauri.exe, so the
# updater sees the real install layout. Run with the candidate's latest.json
# served on 127.0.0.1:8787.
param(
    [Parameter(Mandatory)] [ValidateSet('nsis', 'msi')] [string] $Kind,
    [Parameter(Mandatory)] [string] $OldInstaller,
    [Parameter(Mandatory)] [string] $Probe,
    [Parameter(Mandatory)] [string] $Fixture,
    [Parameter(Mandatory)] [string] $Version,
    # The MSI ProductVersion, which WiX keeps numeric (1.0.0-rc.1 -> 1.0.0.1).
    [string] $MsiVersion = $Version
)
$ErrorActionPreference = 'Stop'

$UpgradeCode = '{A0755562-7DF5-5E4E-9133-CD1BB83E58B8}'
$NsisUninstallKey = 'HKCU:\Software\Microsoft\Windows\CurrentVersion\Uninstall\Turnout'
$ProbeTimeoutSeconds = 300
$InstallTimeoutSeconds = 600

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

function Get-MsiProducts {
    $installer = New-Object -ComObject WindowsInstaller.Installer
    return @($installer.RelatedProducts($UpgradeCode))
}

$UninstallRoots = @(
    'HKLM:\Software\Microsoft\Windows\CurrentVersion\Uninstall',
    'HKLM:\Software\WOW6432Node\Microsoft\Windows\CurrentVersion\Uninstall',
    'HKCU:\Software\Microsoft\Windows\CurrentVersion\Uninstall'
)

# Every Windows Installer uninstall entry named Turnout, in either registry view
# and either install scope.
function Get-MsiEntries {
    foreach ($root in $UninstallRoots) {
        Get-ChildItem -Path $root -ErrorAction SilentlyContinue |
            Get-ItemProperty -ErrorAction SilentlyContinue |
            Where-Object { $_.DisplayName -eq 'Turnout' -and $_.WindowsInstaller -eq 1 }
    }
}

# The DisplayVersion of an installed MSI product, or empty while it isn't
# registered.
function Get-MsiVersion([string] $ProductCode) {
    $entry = Get-MsiEntries | Where-Object { $_.PSChildName -eq $ProductCode } | Select-Object -First 1
    if ($null -eq $entry) { return '' }
    return [string] $entry.DisplayVersion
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
$settingsBefore = (Get-FileHash $settings).Hash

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

# Wait for the installer the probe started to replace the binary.
$deadline = (Get-Date).AddSeconds($InstallTimeoutSeconds)
$reported = ''
while ((Get-Date) -lt $deadline) {
    if (Test-Path $exe) {
        try { $reported = Invoke-App $exe @('--version') } catch { $reported = '' }
        if ($reported -eq $Version) { break }
    }
    Start-Sleep -Seconds 5
}
if ($reported -ne $Version) { Fail "--version printed '$reported', expected '$Version'" }
# Let the installer finish writing its registry entries after the files.
$installers = {
    Get-Process | Where-Object {
        ($_.ProcessName -like "Turnout-$Version-installer*") -or (($_.ProcessName -eq 'msiexec') -and ($_.SessionId -ne 0))
    }
}
while ((Get-Date) -lt $deadline -and (& $installers)) { Start-Sleep -Seconds 2 }

$bundle = Invoke-App $exe
if (-not $bundle.EndsWith("($Kind)")) { Fail "the installed binary reports '$bundle', expected bundle $Kind" }

if ($Kind -eq 'nsis') {
    $entry = Get-ItemProperty $NsisUninstallKey
    if ($entry.DisplayVersion -ne $Version) { Fail "the uninstall entry says $($entry.DisplayVersion)" }
    if ($entry.MainBinaryName -ne 'turnout-tauri.exe') { Fail "MainBinaryName is $($entry.MainBinaryName)" }
} else {
    # The Windows Installer service (session 0) can still be registering the
    # product after the files land, so poll until one product is at the version.
    $products = @()
    $installed = ''
    while ((Get-Date) -lt $deadline) {
        $products = Get-MsiProducts
        if ($products.Count -eq 1) {
            $installed = Get-MsiVersion $products[0]
            if ($installed -eq $MsiVersion) { break }
        }
        Start-Sleep -Seconds 2
    }
    if ($products.Count -ne 1) { Fail "$($products.Count) products share the UpgradeCode, expected 1" }
    if ($installed -ne $MsiVersion) {
        Write-Output "related products: $($products -join ', ')"
        Get-MsiEntries | ForEach-Object { Write-Output "entry $($_.PSPath): $($_.DisplayVersion)" }
        Fail "the MSI product is at '$installed', expected $MsiVersion"
    }
}

if ((Get-FileHash $settings).Hash -ne $settingsBefore) { Fail 'settings.json changed' }
Write-Output "$Kind bridge passed: v0.8.0 -> $Version at $exe, settings.json unchanged"
