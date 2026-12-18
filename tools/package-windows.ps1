[CmdletBinding()]
param([switch]$SkipBuild)
$ErrorActionPreference = 'Stop'
$root = Split-Path $PSScriptRoot -Parent
Push-Location $root
try {
    $env:PATH = "$env:USERPROFILE\.cargo\bin;$env:PATH"
    $version = (& python -c "import tomllib; print(tomllib.load(open('Cargo.toml','rb'))['workspace']['package']['version'])").Trim()
    if ($LASTEXITCODE -ne 0 -or $version -notmatch '^(0|[1-9]\d*)\.(0|[1-9]\d*)\.(0|[1-9]\d*)(-beta\.[1-9]\d*)?$') { throw 'Installer needs a MAJOR.MINOR.PATCH[-beta.N] workspace version.' }
    if ($env:VERSION -and $env:VERSION -ne $version) { throw 'Release VERSION differs from Cargo.toml.' }
    if (!$SkipBuild) {
        & "$PSScriptRoot/build-windows.ps1" -Release
    }
    $exe = Join-Path $root 'target/release/iptv-app.exe'
    & python "$PSScriptRoot/ci/check-windows-icon.py" $exe
    if ($LASTEXITCODE -ne 0) { throw 'Executable icon verification failed.' }
    $compiler = & "$PSScriptRoot/ci/setup-inno.ps1"
    $stage = Join-Path $root "target/windows-package/$([guid]::NewGuid())/Patina"
    New-Item -ItemType Directory -Force $stage | Out-Null
    [IO.File]::WriteAllText((Join-Path $stage 'patina-package'), 'exe')
    Copy-Item -LiteralPath $exe -Destination (Join-Path $stage 'Patina.exe')
    Copy-Item -LiteralPath (Join-Path $root 'target/mpv/libmpv-2.dll') -Destination $stage
    foreach ($angleDll in @('libEGL.dll', 'libGLESv2.dll')) {
        $src = Join-Path $root "target/mpv/$angleDll"
        if (Test-Path $src) {
            Copy-Item -LiteralPath $src -Destination $stage
        }
    }
    Copy-Item -LiteralPath (Join-Path $root 'crates/iptv-app/icon.ico') -Destination $stage
    # Windows releases include the opt-in VPN engine (off by default). It is its
    # own DLL, loaded by full path beside Patina.exe, so its BoringSSL never
    # joins SQLCipher's OpenSSL image in the app.
    if (!$env:PATINA_VPN) { $env:PATINA_VPN = '1' }
    if ($env:PATINA_VPN -eq '1') {
        if (Test-Path 'C:/Strawberry/perl/bin/perl.exe') {
            $env:PATH = "C:\Strawberry\perl\bin;C:\Strawberry\c\bin;$env:PATH"
        }
        $env:CARGO_PROFILE_RELEASE_OPT_LEVEL = 's'
        $env:CARGO_PROFILE_RELEASE_STRIP = 'symbols'
        $env:CARGO_PROFILE_RELEASE_LTO = 'false'
        # BoringSSL builds with CMake. The cmake crate asks vswhere for the newest Visual
        # Studio ("Visual Studio 18 2026" on the runner), a generator the runner's CMake
        # does not have. Ninja needs no generator name; it runs in the MSVC environment
        # the cc crate finds.
        $ninja = Get-Command ninja -ErrorAction SilentlyContinue
        if (!$ninja) { throw 'Ninja is required to build the VPN engine (BoringSSL).' }
        $hadGenerator = Test-Path Env:CMAKE_GENERATOR
        $generator = $env:CMAKE_GENERATOR
        $env:CMAKE_GENERATOR = 'Ninja'
        try {
            & cargo build --locked --release -p iptv-tunnel
            if ($LASTEXITCODE -ne 0) { throw 'VPN engine build failed.' }
        } finally {
            Remove-Item Env:CARGO_PROFILE_RELEASE_OPT_LEVEL, Env:CARGO_PROFILE_RELEASE_STRIP, Env:CARGO_PROFILE_RELEASE_LTO -ErrorAction SilentlyContinue
            if ($hadGenerator) { $env:CMAKE_GENERATOR = $generator } else { Remove-Item Env:CMAKE_GENERATOR -ErrorAction SilentlyContinue }
        }
        $targetDir = if ($env:CARGO_TARGET_DIR) { $env:CARGO_TARGET_DIR } else { Join-Path $root 'target' }
        Copy-Item -LiteralPath (Join-Path $targetDir 'release/iptv_tunnel.dll') -Destination $stage
    }
    # App-local VC runtime: installation must not require Visual Studio or elevation.
    $vswhere = "${env:ProgramFiles(x86)}\Microsoft Visual Studio\Installer\vswhere.exe"
    $vs = & $vswhere -latest -products '*' -requires Microsoft.VisualStudio.Component.VC.Tools.x86.x64 -property installationPath
    $runtime = Get-ChildItem -Path "$vs/VC/Redist/MSVC/*/x64/Microsoft.VC143.CRT" -Directory |
        Sort-Object FullName -Descending | Select-Object -First 1
    if (!$runtime) { throw 'Visual C++ x64 redistributable runtime is missing.' }
    foreach ($name in @('vcruntime140.dll', 'vcruntime140_1.dll')) {
        Copy-Item -LiteralPath (Join-Path $runtime.FullName $name) -Destination $stage
    }
    & python "$PSScriptRoot/ci/windows-notices.py" $stage
    if ($LASTEXITCODE -ne 0) { throw 'Windows package notices failed.' }
    $out = Join-Path $root 'dist'
    New-Item -ItemType Directory -Force $out | Out-Null
    & $compiler "/DAppVersion=$version" "/DStageDir=$stage" "/DOutputDir=$out" "$PSScriptRoot/ci/windows-installer.iss"
    if ($LASTEXITCODE -ne 0) { throw 'Windows installer compilation failed.' }
    Write-Host "Installer: $out/Patina-$version-windows-x86_64-setup.exe"
} finally { Pop-Location }
