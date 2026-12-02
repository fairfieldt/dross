# Over ssh as lab: install Git, Visual Studio 2022 Build Tools (C++ workload
# with its recommended Windows SDK) and rustup with the stable
# x86_64-pc-windows-msvc toolchain. Downloads go to C:\scrawl-vm\downloads
# and are deleted at the end. Safe to rerun; installed parts are skipped.
param([string]$a)
$ErrorActionPreference = 'Stop'
$ProgressPreference = 'SilentlyContinue'
[Net.ServicePointManager]::SecurityProtocol = [Net.SecurityProtocolType]::Tls12
$dl = 'C:\scrawl-vm\downloads'
New-Item -ItemType Directory $dl -Force | Out-Null
function Get-File($url, $name) {
    $path = Join-Path $dl $name
    Write-Host "downloading $url"
    Invoke-WebRequest -UseBasicParsing -Uri $url -OutFile $path
    $path
}
try {
    # Git for Windows.
    if (!(Test-Path 'C:\Program Files\Git\cmd\git.exe')) {
        $rel = Invoke-RestMethod -UseBasicParsing 'https://api.github.com/repos/git-for-windows/git/releases/latest'
        $asset = $rel.assets | Where-Object name -match '^Git-[\d.]+-64-bit\.exe$' | Select-Object -First 1
        $exe = Get-File $asset.browser_download_url $asset.name
        $p = Start-Process $exe -ArgumentList '/VERYSILENT','/NORESTART','/NOCANCEL','/SP-','/SUPPRESSMSGBOXES','/COMPONENTS=gitlfs,assoc,assoc_sh' -Wait -PassThru
        if ($p.ExitCode -ne 0) { throw "Git installer exit $($p.ExitCode)" }
    }
    Write-Host ("git: " + (& 'C:\Program Files\Git\cmd\git.exe' --version))

    # Visual Studio 2022 Build Tools: MSVC, Windows SDK.
    $vswhere = "${env:ProgramFiles(x86)}\Microsoft Visual Studio\Installer\vswhere.exe"
    $have = if (Test-Path $vswhere) { & $vswhere -products * -requires Microsoft.VisualStudio.Component.VC.Tools.x86.x64 -property installationPath } else { $null }
    if (!$have) {
        $exe = Get-File 'https://aka.ms/vs/17/release/vs_BuildTools.exe' 'vs_BuildTools.exe'
        # The workload's recommended set brings MSVC x64 and the current Windows 11 SDK.
        $vsArgs = @('--quiet','--wait','--norestart','--nocache',
                    '--add','Microsoft.VisualStudio.Workload.VCTools','--includeRecommended')
        Write-Host 'installing VS 2022 Build Tools (10-20 minutes)'
        $p = Start-Process $exe -ArgumentList $vsArgs -Wait -PassThru
        if ($p.ExitCode -notin 0, 3010) { throw "VS Build Tools installer exit $($p.ExitCode)" }
        $have = & $vswhere -products * -requires Microsoft.VisualStudio.Component.VC.Tools.x86.x64 -property installationPath
        if (!$have) { throw 'VS Build Tools installed but vswhere finds no MSVC' }
    }
    Write-Host "msvc: $have"
    $sdk = Get-ChildItem "${env:ProgramFiles(x86)}\Windows Kits\10\Lib" -Directory -ErrorAction SilentlyContinue | Select-Object -ExpandProperty Name
    Write-Host "windows sdk: $($sdk -join ' ')"

    # rustup, stable MSVC toolchain, for lab.
    $cargo = Join-Path $env:USERPROFILE '.cargo\bin'
    if (!(Test-Path "$cargo\rustup.exe")) {
        $exe = Get-File 'https://static.rust-lang.org/rustup/dist/x86_64-pc-windows-msvc/rustup-init.exe' 'rustup-init.exe'
        & $exe -y --default-host x86_64-pc-windows-msvc --default-toolchain stable --profile default
        if ($LASTEXITCODE -ne 0) { throw "rustup-init exit $LASTEXITCODE" }
    } else {
        & "$cargo\rustup.exe" toolchain install stable-x86_64-pc-windows-msvc
    }
    Write-Host (& "$cargo\rustc.exe" -V)
    Write-Host (& "$cargo\cargo.exe" -V)
    & "$cargo\rustup.exe" show active-toolchain
} finally {
    Remove-Item $dl -Recurse -Force -ErrorAction SilentlyContinue
}
