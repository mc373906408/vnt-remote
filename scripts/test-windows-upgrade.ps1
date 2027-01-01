# Run on a fresh hosted runner or an explicitly disposable VM.
# The installer owns the machine-wide service and display driver.
param([string]$BaselineInstaller)

$ErrorActionPreference = 'Stop'
$serviceName = 'VntRemoteService'
$install = Join-Path $env:ProgramFiles 'vnt-remote'
$registry = 'HKLM:\SOFTWARE\VNT Remote'
$disposableVm = $env:VNT_RUNNER_ENVIRONMENT -eq 'disposable-vm'
if ($disposableVm) {
    $computer = Get-CimInstance Win32_ComputerSystem
    if (!$computer.HypervisorPresent -or
        $computer.Model -notmatch '^(Standard PC \(.*\)|Virtual Machine|VMware Virtual Platform|VirtualBox|KVM)$') {
        throw 'The disposable-vm test requires a virtual machine with a dedicated scratch disk.'
    }
}
if (($env:VNT_RUNNER_ENVIRONMENT -ne 'github-hosted' -and !$disposableVm) -or (Test-Path $install) -or
    (Test-Path $registry) -or (Get-Service $serviceName -ErrorAction SilentlyContinue)) {
    throw 'The upgrade test requires a clean hosted runner or explicitly disposable Windows VM.'
}

$driverKey = 'HKLM:\SOFTWARE\MikeTheTech\VirtualDisplayDriver'
function Get-VirtualDisplayDevices {
    Get-PnpDevice -Class Display | Where-Object {
        $_.HardwareID -contains 'Root\MttVDD' -or $_.HardwareID -contains 'MttVDD'
    }
}
if ((Get-VirtualDisplayDevices) -or (Get-ItemProperty $driverKey -ErrorAction SilentlyContinue).VDDPATH) {
    throw 'The upgrade test requires a runner without an existing Virtual Display Driver.'
}

$bundle = Resolve-Path 'target/release/bundle/inno'
$version = (Get-Content package.json -Raw | ConvertFrom-Json).version
$setup = Get-Item -LiteralPath "$bundle/vnt-remote-$version-windows-x64-setup.exe"
$baselineVersion = '0.2.1'
$baselineName = "vnt-remote-$baselineVersion-windows-x64-setup.exe"
if ($BaselineInstaller) {
    $baseline = (Resolve-Path -LiteralPath $BaselineInstaller).Path
} else {
    $baseline = Join-Path $env:RUNNER_TEMP $baselineName
    Invoke-WebRequest "https://github.com/vnt-dev/vnt-remote/releases/download/v$baselineVersion/$baselineName" -OutFile $baseline
}
if ((Get-FileHash -LiteralPath $baseline -Algorithm SHA256).Hash -ne 'da9bff059754a6363913503bc26c084e0a3ecb5bdb670369ef3913a37295097b') {
    throw "Unexpected v$baselineVersion installer digest."
}

function Install-Desktop([string]$File, [string]$ExpectedVersion, [switch]$Update) {
    $flags = @('/SP-', '/VERYSILENT', '/SUPPRESSMSGBOXES', '/NORESTART')
    $log = Join-Path $env:RUNNER_TEMP ("vnt-install-$ExpectedVersion-" + [DateTime]::UtcNow.ToString('yyyyMMddHHmmssfff') + '.log')
    $flags += '/LOG="' + $log + '"'
    if ($Update) { $flags += '/UPDATE' }
    $process = Start-Process -FilePath $File -ArgumentList $flags -WindowStyle Hidden -PassThru
    if (!$process.WaitForExit(120000) -or $process.ExitCode -ne 0) {
        throw "Installer $ExpectedVersion failed or timed out. Exit code $($process.ExitCode)"
    }
    if ((Get-ItemPropertyValue $registry InstallDir) -ne $install -or
        (Get-Item "$install/vnt-remote.exe").VersionInfo.ProductVersion -ne $ExpectedVersion) {
        throw "Expected the desktop at $install with version $ExpectedVersion."
    }
}

function Get-ServiceState([string]$State, [string]$Mode) {
    $service = Get-CimInstance Win32_Service -Filter "Name='$serviceName'"
    if ($service.State -ne $State -or $service.StartMode -ne $Mode -or
        $service.PathName -ne ('"' + $install + '\vnt-service.exe" --service')) {
        throw "Expected $serviceName to be $State with $Mode startup in $install."
    }
    if ($State -eq 'Running' -and (Get-Process -Id $service.ProcessId).Path -ne "$install\vnt-service.exe") {
        throw 'The active service process does not match the installed binary.'
    }
    return $service
}

function Confirm-VirtualDisplayDriver {
    $record = Get-ItemProperty -LiteralPath $registry
    if ($record.VddError) { throw "Driver installation failed: $($record.VddError)" }
    if ($record.VddInf -notmatch '^oem[0-9]+\.inf$' -or $record.VddBorrowed -or $record.VddScaleBefore) {
        throw 'Expected an owned driver package with no pending display recovery.'
    }
    foreach ($name in 'MttVDD.inf', 'MttVDD.cat', 'MttVDD.dll') {
        if ((Get-FileHash "$install/vdd/$name").Hash -ne (Get-FileHash "$bundle/stage/vdd/$name").Hash) {
            throw "Installed driver file differs from staging for $name"
        }
    }
    $inf = Join-Path $env:windir "INF/$($record.VddInf)"
    if ((Get-FileHash $inf).Hash -ne (Get-FileHash "$install/vdd/MttVDD.inf").Hash -or
        (Get-AuthenticodeSignature "$install/vdd/MttVDD.cat").Status -ne 'Valid') {
        throw 'The registered driver INF or signed catalog does not match the installer.'
    }
    $devices = @(Get-VirtualDisplayDevices)
    if ($devices.Count -ne 1 -or $devices[0].InstanceId -notlike 'ROOT\VNTREMOTEVDD\*' -or
        $devices[0].Problem -ne 'CM_PROB_DISABLED') {
        throw 'Expected a single VNT virtual display device disabled until its first session.'
    }
    $binding = Get-PnpDeviceProperty -InstanceId $devices[0].InstanceId -KeyName DEVPKEY_Device_DriverInfPath
    if ($binding.Data -ne $record.VddInf -or (Get-ItemPropertyValue $driverKey VDDPATH) -ne "$install\vdd") {
        throw 'The virtual display device is bound to the wrong driver or settings directory.'
    }
    Write-Host "Verified $($devices[0].InstanceId) with $($record.VddInf)."
    return $devices[0].InstanceId
}

function Confirm-Upgrade($StateFiles) {
    if (Test-Path "$install/private/upgrade.json") { throw 'Upgrade state was not consumed.' }
    foreach ($file in $StateFiles) {
        if ((Get-FileHash -LiteralPath $file.Path).Hash -ne $file.Hash) { throw "Changed state in $($file.Path)" }
    }
    $binaries = Get-ChildItem "$bundle/stage" -File | Where-Object Extension -in '.exe', '.dll'
    foreach ($file in $binaries) {
        if ((Get-FileHash $file.FullName).Hash -ne (Get-FileHash "$install/$($file.Name)").Hash) {
            throw "Installed binary differs from staging for $($file.Name)"
        }
    }
    Write-Host "Verified configuration, device ID, sharing preference and $($binaries.Count) binaries."
}

function Uninstall-Desktop {
    $inf = Get-ItemPropertyValue $registry VddInf
    $uninstaller = Get-Item -LiteralPath "$install/unins000.exe"
    $process = Start-Process -FilePath $uninstaller.FullName -ArgumentList '/VERYSILENT', '/SUPPRESSMSGBOXES', '/NORESTART' -WindowStyle Hidden -PassThru -Wait
    if ($process.ExitCode -ne 0) { throw "Uninstall failed with exit code $($process.ExitCode)" }
    if ((Get-Service $serviceName -ErrorAction SilentlyContinue) -or (Test-Path $registry) -or
        (Get-VirtualDisplayDevices) -or (Test-Path "$env:windir/INF/$inf") -or
        (Get-ItemProperty $driverKey -ErrorAction SilentlyContinue).VDDPATH -or (Test-Path "$install/vdd")) {
        throw 'Service, registration or virtual display driver remains after uninstall.'
    }
    Write-Host 'Verified service, driver and generated display settings removal.'
}

Install-Desktop $setup.FullName $version
Get-ServiceState Stopped Manual | Out-Null
Confirm-VirtualDisplayDriver | Out-Null
Write-Host "Verified clean installation of $version with an owned display driver."
Uninstall-Desktop
# Only these test-generated state files may outlive uninstall. Preserve them for
# inspection, then let the baseline installer create its own original state.
$freshState = Join-Path $env:RUNNER_TEMP 'fresh-install-state'
New-Item -ItemType Directory -Path $freshState | Out-Null
foreach ($name in 'config.json', 'device_id', 'private/host-enabled.json') {
    $file = Join-Path $install $name
    if (Test-Path -LiteralPath $file -PathType Leaf) {
        Copy-Item -LiteralPath $file -Destination (Join-Path $freshState ($name -replace '/', '-'))
        Remove-Item -LiteralPath $file -Force
    }
}

Install-Desktop $baseline $baselineVersion
Get-ServiceState Stopped Manual | Out-Null
Set-Service $serviceName -StartupType Automatic
Start-Service $serviceName
$before = Get-ServiceState Running Auto
$deadline = [DateTime]::UtcNow.AddSeconds(30)
while (!(Test-Path "$install/device_id")) {
    if ([DateTime]::UtcNow -ge $deadline) { throw 'The baseline service did not initialize its device ID.' }
    Start-Sleep -Milliseconds 200
}
$state = Get-FileHash -LiteralPath @("$install/config.json", "$install/device_id", "$install/private/host-enabled.json")
Install-Desktop $setup.FullName $version -Update
$after = Get-ServiceState Running Auto
if ($before.ProcessId -eq $after.ProcessId) { throw 'The service process did not restart.' }
Confirm-Upgrade $state
$device = Confirm-VirtualDisplayDriver
Write-Host "Verified running service migration from $baselineVersion to $version."

Stop-Service $serviceName
Set-Service $serviceName -StartupType Manual
Install-Desktop $setup.FullName $version -Update
Get-ServiceState Stopped Manual | Out-Null
Confirm-Upgrade $state
if ((Confirm-VirtualDisplayDriver) -ne $device) { throw 'Reinstall replaced the virtual display device.' }
Write-Host 'Verified stopped service and manual startup after reinstall.'

Uninstall-Desktop
