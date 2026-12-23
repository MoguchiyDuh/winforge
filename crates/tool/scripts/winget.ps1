param([switch]$Force)
$ErrorActionPreference = 'Stop'
$ProgressPreference = 'SilentlyContinue'
[Net.ServicePointManager]::SecurityProtocol = [Net.ServicePointManager]::SecurityProtocol -bor [Net.SecurityProtocolType]::Tls12

$family = 'Microsoft.DesktopAppInstaller_8wekyb3d8bbwe'
$identity = [Security.Principal.WindowsIdentity]::GetCurrent()
$isSystem = $identity.User.Value -eq 'S-1-5-18'
$principal = New-Object Security.Principal.WindowsPrincipal($identity)
$isAdmin = $principal.IsInRole([Security.Principal.WindowsBuiltInRole]::Administrator)
$allUsers = $isAdmin -and -not $isSystem

function Find-Winget {
    $alias = Join-Path $env:LOCALAPPDATA 'Microsoft\WindowsApps\winget.exe'
    if (-not $isSystem -and (Test-Path -LiteralPath $alias)) { return $alias }
    $pkg = Get-AppxPackage -Name 'Microsoft.DesktopAppInstaller' -ErrorAction SilentlyContinue |
        Sort-Object Version -Descending | Select-Object -First 1
    if ($pkg) {
        $exe = Join-Path $pkg.InstallLocation 'winget.exe'
        if (Test-Path -LiteralPath $exe) { return $exe }
    }
    return $null
}

function Invoke-Winget {
    param([string]$Exe, [string[]]$Arguments)
    $previous = $ErrorActionPreference
    $ErrorActionPreference = 'Continue'
    try {
        $output = & $Exe @Arguments 2>&1
        $code = $LASTEXITCODE
    } finally {
        $ErrorActionPreference = $previous
    }
    return [pscustomobject]@{ Output = $output; Code = $code }
}

function Test-Winget {
    $exe = Find-Winget
    if (-not $exe) { return $false }
    try {
        $result = Invoke-Winget -Exe $exe -Arguments @('--version')
        return $result.Code -eq 0
    } catch {
        return $false
    }
}

function Repair-ViaModule {
    Write-Output 'installing NuGet provider and Microsoft.WinGet.Client'
    Install-PackageProvider -Name NuGet -MinimumVersion 2.8.5.201 -Force -ForceBootstrap -Scope AllUsers | Out-Null
    if ((Get-PSRepository -Name PSGallery).InstallationPolicy -ne 'Trusted') {
        Set-PSRepository -Name PSGallery -InstallationPolicy Trusted
    }
    Install-Module -Name Microsoft.WinGet.Client -Repository PSGallery -Scope AllUsers -Force -AllowClobber
    Import-Module -Name Microsoft.WinGet.Client -Force
    if ($allUsers) {
        Write-Output 'running Repair-WinGetPackageManager -AllUsers -Force -Latest'
        Repair-WinGetPackageManager -AllUsers -Force -Latest
    } else {
        Write-Output 'running Repair-WinGetPackageManager -Force -Latest'
        Repair-WinGetPackageManager -Force -Latest
    }
}

function Register-Newest {
    $pkg = Get-AppxPackage -AllUsers:$isAdmin -Name 'Microsoft.DesktopAppInstaller' |
        Sort-Object { [version]$_.Version } -Descending | Select-Object -First 1
    if (-not $pkg) { return }
    Write-Output "registering App Installer $($pkg.Version)"
    Add-AppxPackage -DisableDevelopmentMode -Register (Join-Path $pkg.InstallLocation 'AppxManifest.xml') -ForceApplicationShutdown -ErrorAction Stop
}

function Install-FromGitHub {
    $headers = @{ 'User-Agent' = 'winforge' }
    $release = Invoke-RestMethod -Uri 'https://api.github.com/repos/microsoft/winget-cli/releases/latest' -Headers $headers -TimeoutSec 60
    $bundle = $null
    $license = $null
    $deps = $null
    foreach ($asset in $release.assets) {
        $name = $asset.name
        if ($name -like 'Microsoft.DesktopAppInstaller_*8wekyb3d8bbwe.msixbundle') { $bundle = $asset.browser_download_url }
        elseif ($name -like '*License*.xml') { $license = $asset.browser_download_url }
        elseif ($name -eq 'DesktopAppInstaller_Dependencies.zip') { $deps = $asset.browser_download_url }
    }
    if (-not $bundle -or -not $license -or -not $deps) {
        throw "required WinGet release assets not found in $($release.tag_name)"
    }
    $dir = Join-Path $env:TEMP ('winforge-winget-' + [Guid]::NewGuid().ToString('N'))
    New-Item -ItemType Directory -Path $dir -Force | Out-Null
    $bundlePath = Join-Path $dir 'Microsoft.DesktopAppInstaller.msixbundle'
    $licensePath = Join-Path $dir 'License1.xml'
    $depsPath = Join-Path $dir 'DesktopAppInstaller_Dependencies.zip'
    Write-Output "downloading WinGet $($release.tag_name)"
    Invoke-WebRequest -Uri $bundle -OutFile $bundlePath -UseBasicParsing -TimeoutSec 600
    Invoke-WebRequest -Uri $license -OutFile $licensePath -UseBasicParsing -TimeoutSec 120
    Invoke-WebRequest -Uri $deps -OutFile $depsPath -UseBasicParsing -TimeoutSec 300
    $depsDir = Join-Path $dir 'deps'
    Expand-Archive -Path $depsPath -DestinationPath $depsDir -Force
    $arch = switch ($env:PROCESSOR_ARCHITECTURE) {
        'ARM64' { 'arm64' }
        'x86' { 'x86' }
        default { 'x64' }
    }
    $archDir = Join-Path $depsDir $arch
    if (Test-Path -LiteralPath $archDir) {
        $dependencyFiles = Get-ChildItem -LiteralPath $archDir -Filter '*.appx' | Sort-Object Name
        foreach ($file in $dependencyFiles) {
            Write-Output "installing dependency $($file.Name)"
            Add-AppxPackage -Path $file.FullName -ForceApplicationShutdown -ErrorAction Stop
        }
    }
    if ($allUsers) {
        try {
            Add-AppxProvisionedPackage -Online -PackagePath $bundlePath -LicensePath $licensePath -ErrorAction Stop | Out-Null
            Register-Newest
        } catch {
            Write-Output "provisioning failed: $_"
            Add-AppxPackage -Path $bundlePath -ForceApplicationShutdown -ErrorAction Stop
        }
    } else {
        Add-AppxPackage -Path $bundlePath -ForceApplicationShutdown -ErrorAction Stop
    }
    Remove-Item -LiteralPath $dir -Recurse -Force -ErrorAction SilentlyContinue
}

if (-not $Force -and (Test-Winget)) {
    Write-Output 'winget already works'
    exit 0
}

$build = [Environment]::OSVersion.Version.Build
if ($build -lt 17763) {
    Write-Output "winget needs Windows 10 1809 (build 17763) or newer; this build is $build"
    exit 1
}
$installType = ''
try {
    $installType = [string](Get-ItemProperty -Path 'HKLM:\SOFTWARE\Microsoft\Windows NT\CurrentVersion' -Name InstallationType -ErrorAction Stop).InstallationType
} catch {
    $installType = ''
}
if ($installType -eq 'Server Core') {
    Write-Output 'winget does not run on Server Core'
    exit 1
}

try {
    Repair-ViaModule
} catch {
    Write-Output "module repair failed: $_"
}
if (-not $isSystem -and -not (Test-Winget)) {
    try {
        Register-Newest
    } catch {
        Write-Output "registering the newest App Installer failed: $_"
    }
}
if (-not (Test-Winget)) {
    Write-Output 'falling back to the direct Microsoft WinGet package'
    try {
        Install-FromGitHub
    } catch {
        Write-Output "direct package install failed: $_"
        if (-not (Test-Winget)) { exit 1 }
    }
}

if (-not $isSystem) {
    try {
        Add-AppxPackage -RegisterByFamilyName -MainPackage $family -ErrorAction Stop
    } catch {
        Write-Output "register for current user failed: $_"
    }
}

$exe = Find-Winget
if (-not $exe) {
    Write-Output 'winget.exe not found after repair'
    exit 1
}
if ($Force) {
    Write-Output 'resetting winget sources'
    $null = Invoke-Winget -Exe $exe -Arguments @('source', 'reset', '--force', '--disable-interactivity')
}
$null = Invoke-Winget -Exe $exe -Arguments @('source', 'update', '--disable-interactivity')
$version = Invoke-Winget -Exe $exe -Arguments @('--version')
if ($version.Code -ne 0) {
    Write-Output "winget still broken (exit $($version.Code))"
    exit 1
}
$text = (($version.Output | Out-String).Trim() -replace '\s+', ' ')
Write-Output "winget $text ready"
exit 0
