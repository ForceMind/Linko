$ErrorActionPreference = 'Stop'
$PSNativeCommandUseErrorActionPreference = $true
$root = Join-Path $env:RUNNER_TEMP 'microphone-build'
New-Item -ItemType Directory -Path $root | Out-Null
Set-Location $root
$vs = & "${env:ProgramFiles(x86)}\Microsoft Visual Studio\Installer\vswhere.exe" -latest -products * -requires Microsoft.VisualStudio.Component.VC.Tools.x86.x64 -property installationPath
if (!$vs) { throw 'MSVC missing' }
Import-Module "$vs\Common7\Tools\Microsoft.VisualStudio.DevShell.dll"
Enter-VsDevShell -VsInstallPath $vs -SkipAutomaticLocation -DevCmdArguments '-arch=x64 -host_arch=x64'
# Download only the build headers and import libraries. Never install or load a driver.
$version = '10.0.26100.6584'
foreach ($package in 'microsoft.windows.wdk.x64','microsoft.windows.sdk.cpp') {
    $name = "$package.$version.nupkg"
    Invoke-WebRequest "https://api.nuget.org/v3-flatcontainer/$package/$version/$name" -OutFile $name
    $report = nuget verify -Signatures $name -Verbosity detailed -NonInteractive
    if ($LASTEXITCODE -ne 0 -or ($report -join "`n") -notmatch 'CN=Microsoft Corporation,') {
        throw "Invalid Microsoft package signature on $name"
    }
    [IO.Compression.ZipFile]::ExtractToDirectory((Join-Path $root $name), (Join-Path $root $package))
}
function Find-KitFile([string]$Name, [string]$Pattern) {
    $item = Get-ChildItem $root -Filter $Name -Recurse -File | Where-Object { $_.FullName -like $Pattern } | Select-Object -First 1
    if (!$item) { throw "Missing $Name" }
    $item.DirectoryName
}
$km = Find-KitFile 'ntddk.h' '*\km\*'
$shared = Find-KitFile 'ks.h' '*\shared\*'
$libs = Find-KitFile 'ntoskrnl.lib' '*\km\x64\*'
cl /nologo /W4 /WX /O2 "$PSScriptRoot\pcm_test.c" /Fe:pcm_test.exe
.\pcm_test.exe
cl /nologo /W4 /WX /O2 "$PSScriptRoot\pipe_host.c" cfgmgr32.lib advapi32.lib /Fe:linko-mic-output.exe
cl /nologo /W4 /WX /O2 /DLINKO_SYNTHETIC_CHECK "$PSScriptRoot\pipe_host.c" /Fe:linko-mic-host.exe
# ExAllocatePool2 is available from Windows 10 version 2004.
cl /nologo /c /kernel /W3 /WX /O2 /D_AMD64_ /DAMD64 /D_WIN64 /D_WIN32_WINNT=0x0A00 /DNTDDI_VERSION=NTDDI_WIN10_VB "/I$km" "/I$shared" "$PSScriptRoot\windows.c"
link /nologo /driver /subsystem:native /nodefaultlib /entry:GsDriverEntry /out:LinkoMic.sys "/libpath:$libs" windows.obj ks.lib ntoskrnl.lib BufferOverflowFastFailK.lib
dumpbin /headers LinkoMic.sys | Select-String 'machine|subsystem'
Write-Host 'Built x64 microphone minidriver without loading it.'
