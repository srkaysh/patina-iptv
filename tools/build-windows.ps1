[CmdletBinding()]
param([switch]$Check, [switch]$Release, [switch]$Run,
      [ValidateSet("full", "native")][string]$Tier = "full",
      [ValidateSet("all", "core", "app")][string]$Part = "all")
$ErrorActionPreference = 'Stop'
if ($Part -ne 'all' -and (!$Check -or $Tier -ne 'native')) {
    throw 'A check part requires -Check -Tier native.'
}
if ($Part -eq 'core' -and $Run) {
    throw 'The core part does not build the app. Use -Part app with -Run.'
}
$root = Split-Path $PSScriptRoot -Parent
Push-Location $root
try {
    $env:PATH = "$env:USERPROFILE\.cargo\bin;$env:PATH"
    $vswhere = "${env:ProgramFiles(x86)}\Microsoft Visual Studio\Installer\vswhere.exe"
    if (!(Test-Path $vswhere)) { throw 'Install Visual Studio Build Tools with Desktop development with C++.' }
    $vs = & $vswhere -latest -products '*' -requires Microsoft.VisualStudio.Component.VC.Tools.x86.x64 -property installationPath
    if (!$vs) { throw 'The Visual Studio C++ workload is missing.' }
    # Cargo and cc discover the installed MSVC/SDK through Visual Studio's registry.
    # Keep the environment consistent with ordinary cargo commands to reuse native builds.
    if (Test-Path 'C:/Strawberry/perl/bin/perl.exe') {
        $env:PATH = "C:\Strawberry\perl\bin;C:\Strawberry\c\bin;$env:PATH"
    }
    if (!(Get-Command perl -ErrorAction SilentlyContinue)) {
        throw 'Install Strawberry Perl and put its perl/bin directory on PATH (SQLCipher builds OpenSSL).'
    }
    # BoringSSL (the VPN engine's TLS, built by iptv-tunnel) uses CMake. The cmake crate
    # otherwise asks vswhere for the newest Visual Studio and names its generator, which
    # the CMake on the runner may not know ("Visual Studio 18 2026"). Ninja has no such name.
    if (!$env:CMAKE_GENERATOR -and (Get-Command ninja -ErrorAction SilentlyContinue)) {
        $env:CMAKE_GENERATOR = 'Ninja'
    }
    & "$PSScriptRoot/fetch-mpv-windows.ps1"
    $env:PATH = "$(Join-Path $root 'target/mpv');$env:PATH"
    $profile = if ($Release) { 'release' } else { 'debug' }
    $output = Join-Path $root "target/$profile"
    $stageDirs = @($output)
    if ($Check) { $stageDirs += (Join-Path $output 'deps') }
    foreach ($dir in $stageDirs) {
        New-Item -ItemType Directory -Force -Path $dir | Out-Null
        foreach ($angleDll in @('libEGL.dll', 'libGLESv2.dll')) {
            $src = Join-Path $root "target/mpv/$angleDll"
            $dst = Join-Path $dir $angleDll
            if (Test-Path $src) {
                Copy-Item -LiteralPath $src -Destination $dst
            } elseif (Test-Path $dst) {
                Remove-Item -LiteralPath $dst -Force
            }
        }
    }
    if ($Check) {
        # The shared Rust plan selects the same features, ignored scenarios and
        # named libtest output as tools/check.sh. Platform extras stay here.
        & python "$PSScriptRoot/ci/pins.py" check-nsh
        if ($LASTEXITCODE -ne 0) { throw 'The NSH checkout is not at the commit in nsh.rev' }
        if ($Part -ne 'app') {
            & cargo test --locked --timings -p nsh-platform-windows --lib chrome::tests -- --format=pretty
            if ($LASTEXITCODE -ne 0) { throw 'Windows pointer regression failed' }
        }
        $checkArgs = @("$PSScriptRoot/ci/check-plan.py", 'run', '--tier', $Tier, '--host', 'windows')
        if ($Part -ne 'all') { $checkArgs += @('--part', $Part) }
        if ($Release) { $checkArgs += '--release' }
        & python @checkArgs
        if ($LASTEXITCODE -ne 0) { throw 'Shared Rust validation failed' }
        if ($Part -eq 'core') { return }
    }
    $buildArgs = @('build', '--locked', '--timings', '-p', 'iptv-app')
    if ($Release) { $buildArgs += '--release' }
    if (!$Check) {
        & cargo @buildArgs
        if ($LASTEXITCODE -ne 0) { throw 'Windows app build failed' }
    }
    Copy-Item -LiteralPath (Join-Path $root 'target/mpv/libmpv-2.dll') -Destination $output
    Write-Host "Built $output/iptv-app.exe"
    if ($Run) { & (Join-Path $output 'iptv-app.exe') }
} finally { Pop-Location }
