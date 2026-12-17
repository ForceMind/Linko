@echo off
setlocal
for /f "usebackq delims=" %%i in (`"%ProgramFiles(x86)%\Microsoft Visual Studio\Installer\vswhere.exe" -latest -requires Microsoft.VisualStudio.Component.VC.Tools.x86.x64 -property installationPath`) do call "%%i\VC\Auxiliary\Build\vcvars64.bat"
if errorlevel 1 exit /b 1
cl /nologo /std:c11 /W4 /WX /O2 /Tc"%~dp0fixture.m" /link /out:out\linko-rw04\window-fixture.exe user32.lib gdi32.lib
if errorlevel 1 exit /b 1
cl /nologo /std:c++20 /W4 /WX /EHsc /utf-8 /DUNICODE /D_UNICODE /O2 "%~dp0picker.cpp" d3d11.lib dwmapi.lib user32.lib gdi32.lib windowsapp.lib /link /subsystem:console /out:out\linko-rw04\linko-window-picker.exe
if errorlevel 1 exit /b 1
cl /nologo /std:c++20 /W4 /WX /EHsc /utf-8 /DUNICODE /D_UNICODE /O2 /LD "%~dp0windows_wgc.cpp" d3d11.lib dwmapi.lib user32.lib gdi32.lib windowsapp.lib /link /out:out\linko-rw04\linko_wgc.dll /implib:linko_probe\linko_wgc.lib
exit /b %errorlevel%
