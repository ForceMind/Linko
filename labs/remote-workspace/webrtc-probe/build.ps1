$ErrorActionPreference = 'Stop'
$paired = Join-Path $env:GITHUB_WORKSPACE 'target/debug/examples/paired_media'
if ($IsWindows) { $paired += '.exe' }

$webrtcOrigin = 'https://webrtc.googlesource.com/src.git'
$webrtcRevision = '692e07f2cb2f3602af5a8083b695f4f3bc2c9a6f'
$depotOrigin = 'https://chromium.googlesource.com/chromium/tools/depot_tools.git'
$depotRevision = '1b0972d3d5e5b1e78055147cb3576361e274b9ed'

function Invoke-Checked([string] $Executable, [string[]] $Arguments) {
    & $Executable @Arguments
    if ($LASTEXITCODE -ne 0) {
        throw "$Executable failed with exit code $LASTEXITCODE."
    }
}

function Get-PinnedSource([string] $Path, [string] $Url, [string] $Revision) {
    $null = New-Item -ItemType Directory -Path $Path
    Invoke-Checked git @('-C', $Path, 'init', '--quiet')
    Invoke-Checked git @('-C', $Path, 'remote', 'add', 'origin', $Url)
    Invoke-Checked git @('-C', $Path, 'fetch', '--quiet', '--depth=1', 'origin', $Revision)
    Invoke-Checked git @('-C', $Path, 'checkout', '--quiet', '--detach', 'FETCH_HEAD')
    $head = Invoke-Checked git @('-C', $Path, 'rev-parse', 'HEAD')
    if ($head -cne $Revision) {
        throw "Unexpected checkout revision for $Url."
    }
}

$buildRoot = Join-Path $env:RUNNER_TEMP 'rw04-source'
$reports = Join-Path $env:RUNNER_TEMP 'rw04-report'
$null = New-Item -ItemType Directory -Path $buildRoot, $reports
$report = Join-Path $reports 'revisions.txt'
@("WebRTC $webrtcRevision", "depot_tools $depotRevision", "Runner $env:RUNNER_OS $env:RUNNER_ARCH", "Linko build $env:LINKO_VERSION") |
    Set-Content -LiteralPath $report -Encoding utf8

if ($IsWindows) {
    $sdk = Join-Path ${env:ProgramFiles(x86)} 'Windows Kits/10/Include/10.0.28000.0/um/windows.h'
    if (!(Test-Path -LiteralPath $sdk)) {
        throw 'The pinned Chromium toolchain requires Windows SDK 10.0.28000.0 on the runner.'
    }
}

$depot = Join-Path $buildRoot 'depot_tools'
$workspace = Join-Path $buildRoot 'workspace'
$null = New-Item -ItemType Directory -Path $workspace
$source = Join-Path $workspace 'src'

Get-PinnedSource $depot $depotOrigin $depotRevision
Get-PinnedSource $source $webrtcOrigin $webrtcRevision
$env:PATH = $depot + [IO.Path]::PathSeparator + $env:PATH
$env:DEPOT_TOOLS_UPDATE = '0'
if ($IsWindows) {
    $env:DEPOT_TOOLS_WIN_TOOLCHAIN = '0'
    Invoke-Checked (Join-Path $depot 'cipd_bin_setup.bat') @()
    Invoke-Checked (Join-Path $depot 'bootstrap/win_tools.bat') @()
} else {
    Invoke-Checked bash @((Join-Path $depot 'ensure_bootstrap'))
}
$suffix = if ($IsWindows) { '.bat' } else { '' }
Invoke-Checked (Join-Path $depot "python-bin/python3$suffix") @('--version')
$gclient = Join-Path $depot "gclient$suffix"
$gn = Join-Path $depot "gn$suffix"
$autoninja = Join-Path $depot "autoninja$suffix"

Set-Location -LiteralPath $workspace
Invoke-Checked $gclient @('config', '--name=src', $webrtcOrigin)
Invoke-Checked $gclient @('sync', '--no-history', '--nohooks', '--revision', "src@$webrtcRevision")
Invoke-Checked $gclient @('runhooks')

Set-Location -LiteralPath $source
$actual = Invoke-Checked git @('rev-parse', 'HEAD')
if ($actual -cne $webrtcRevision) {
    throw 'WebRTC checkout changed during dependency sync.'
}
foreach ($file in @('DEPS', 'LICENSE', 'PATENTS')) {
    $blob = Invoke-Checked git @('rev-parse', "HEAD:$file")
    Add-Content -LiteralPath $report -Value "$file git blob $blob" -Encoding utf8
}
$out = 'out/linko-rw04'
$null = New-Item -ItemType Directory -Path $out, linko_probe -Force
foreach ($file in @('BUILD.gn', 'frame_probe.cc', 'h264_probe.h', 'h264_probe_main.c', 'h264_probe.mm',
                    'local_transport.mm', 'local_transport_common.inc', 'local_transport_windows.cc',
                    'windows_h264_rtp.cc',
                    'windows_h264_peer.cc', 'windows_h264_factory.cc', 'windows_h264_factory.h',
                    'loopback_preview.h', 'vm_probe.cc', 'vm_probe.h')) {
    Copy-Item -LiteralPath (Join-Path $PSScriptRoot $file) -Destination linko_probe
}
if ($IsWindows) {
    # Keep C++/WinRT exceptions and the MSVC STL out of the WebRTC target.
    Invoke-Checked (Join-Path $PSScriptRoot 'build_wgc.cmd') @()
}
$buildArgs = Join-Path $out 'args.gn'
Copy-Item -LiteralPath (Join-Path $PSScriptRoot 'args.gn') -Destination $buildArgs
if ($IsMacOS) {
    $capture = Join-Path $PSScriptRoot 'macos_capture.m'
    Copy-Item -LiteralPath $capture -Destination 'linko_probe/macos_capture.m'
    Add-Content -LiteralPath $buildArgs -Value 'mac_deployment_target = "14.0"' -Encoding utf8
}
Copy-Item -LiteralPath $buildArgs -Destination $reports
# Concurrent GN evaluations can both write libyuv's gn_logs.txt on Windows.
# Serialize generation only. Ninja still compiles the targets in parallel.
$generation = @('gen', $out, '--fail-on-unused-args', '--root-target=//linko_probe:linko_rw04_all_probes')
if ($IsWindows) { $generation += '--threads=1' }
Invoke-Checked $gn $generation
$exe = if ($IsWindows) { 'linko_rw04_probe.exe' } else { 'linko_rw04_probe' }
$live = if ($IsWindows) { 'linko_window_live.exe' } else { 'linko_window_live' }
$targets = @('-C', $out, $exe, $live, $live.Replace('window_live', 'window_hd'))
if ($IsMacOS) {
    $targets += @('linko_rw04_macos_h264', 'linko_rw04_macos_window', 'linko_rw04_macos_loopback',
                  'linko_rw04_macos_window_loopback')
} elseif ($IsWindows) {
    $targets += @('linko_rw04_windows_loopback.exe', 'linko_rw04_windows_h264_rtp.exe',
                  'linko_rw04_windows_h264_peer.exe')
}
Invoke-Checked $autoninja $targets
$program = Join-Path (Join-Path $source $out) $exe
Invoke-Checked $program @()
Add-Content -LiteralPath $report -Value 'Synthetic I420 VideoFrame and RTP timestamp roundtrip passed.' -Encoding utf8
if ($IsWindows) {
    $loopback = Join-Path (Join-Path $source $out) 'linko_rw04_windows_loopback.exe'
    Invoke-Checked $loopback @() | Tee-Object -FilePath (Join-Path $reports 'windows-loopback.txt')
    $h264Rtp = Join-Path (Join-Path $source $out) 'linko_rw04_windows_h264_rtp.exe'
    Invoke-Checked $h264Rtp @() | Tee-Object -FilePath (Join-Path $reports 'windows-h264-rtp.txt')
    $h264Peer = Join-Path (Join-Path $source $out) 'linko_rw04_windows_h264_peer.exe'
    Invoke-Checked $h264Peer @() | Tee-Object -FilePath (Join-Path $reports 'windows-h264-peer.txt')
    Invoke-Checked $paired @($h264Peer)
}

if ($IsMacOS) {
    Invoke-Checked (Join-Path (Join-Path $source $out) 'linko_rw04_macos_h264') @()
    Add-Content -LiteralPath $report -Value 'C ABI and native WebRTC VideoToolbox H.264 continuous stream passed.' -Encoding utf8
    Invoke-Checked (Join-Path (Join-Path $source $out) 'linko_rw04_macos_window') @()
    Add-Content -LiteralPath $report -Value 'Single-window ScreenCaptureKit H.264 encode/decode and rendered AppKit fixture passed.' -Encoding utf8
    Invoke-Checked (Join-Path (Join-Path $source $out) 'linko_rw04_macos_loopback') @()
    Invoke-Checked $paired @((Join-Path (Join-Path $source $out) 'linko_rw04_macos_loopback'))
    Add-Content -LiteralPath $report -Value 'Loopback UDP/DTLS H.264 video, close, and a fresh ICE connection passed.' -Encoding utf8
    $windowPreview = Join-Path (Join-Path $source $out) 'linko_rw04_macos_window_loopback'
    Invoke-Checked $windowPreview @() |
        Tee-Object -FilePath (Join-Path $reports 'macos-window-loopback.txt')
    Invoke-Checked $windowPreview @('--gpu-crop') |
        Tee-Object -FilePath (Join-Path $reports 'macos-window-loopback-gpu-crop.txt')
    Invoke-Checked $windowPreview @('--cpu-copy') |
        Tee-Object -FilePath (Join-Path $reports 'macos-window-loopback-cpu-copy.txt')
    $drainReport = Join-Path $reports 'macos-window-drain-only.txt'
    Invoke-Checked $windowPreview @('--drain-only') | Tee-Object -FilePath $drainReport
    $sampledSize = Select-String -LiteralPath $drainReport -Pattern '^Loopback sampled input size: ([0-9]+)x([0-9]+)\.$'
    if (@($sampledSize).Count -ne 1) {
        throw 'Expected one set of dimensions from the real window encoder input.'
    }
    $fixtureWidth = $sampledSize.Matches[0].Groups[1].Value
    $fixtureHeight = $sampledSize.Matches[0].Groups[2].Value
    Invoke-Checked $windowPreview @('--crop-only') |
        Tee-Object -FilePath (Join-Path $reports 'macos-window-crop-only.txt')
    Invoke-Checked $windowPreview @('--capture-only') |
        Tee-Object -FilePath (Join-Path $reports 'macos-window-capture-only.txt')
    Invoke-Checked $windowPreview @('--media-only') |
        Tee-Object -FilePath (Join-Path $reports 'macos-window-media-only.txt')
    Invoke-Checked $windowPreview @('--media-matched', $fixtureWidth, $fixtureHeight) |
        Tee-Object -FilePath (Join-Path $reports 'macos-media-matched.txt')
    Invoke-Checked $windowPreview @('--media-renewed', $fixtureWidth, $fixtureHeight) |
        Tee-Object -FilePath (Join-Path $reports 'macos-media-renewed.txt')
    Add-Content -LiteralPath $report -Value 'Real ScreenCaptureKit window traveled over loopback UDP/DTLS H.264 to AppKit; original receipt expiry, revocation, reopening and 100 native start/stop cycles passed.' -Encoding utf8
}
