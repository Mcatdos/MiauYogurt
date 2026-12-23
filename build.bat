@echo off
rem Alternativa en Windows (cmd, "x64 Native Tools Command Prompt for VS" con Rust instalado).
rem Deja el zip instalable en dist\miauyogurt-windows-x64.zip
setlocal
cd /d "%~dp0core" || exit /b 1
cargo build --release --features python || exit /b 1
set "OUT=%~dp0dist\windows-x64"
if exist "%OUT%" rmdir /s /q "%OUT%"
mkdir "%OUT%" || exit /b 1
copy /y target\release\miauyogurt_core.dll "%OUT%\miauyogurt_core.pyd" >nul || exit /b 1
copy /y ..\addon\*.py "%OUT%\" >nul || exit /b 1
rem UTF-8 sin BOM: con otra codificacion Blender rechaza el manifiesto
powershell -NoProfile -Command "$t=[IO.File]::ReadAllText('%~dp0addon\blender_manifest.toml').Replace('PLATFORM','windows-x64'); [IO.File]::WriteAllText('%OUT%\blender_manifest.toml',$t,(New-Object Text.UTF8Encoding $false))" || exit /b 1
powershell -NoProfile -Command "Compress-Archive -Force -Path '%OUT%\*' -DestinationPath '%~dp0dist\miauyogurt-windows-x64.zip'" || exit /b 1
echo Listo: dist\miauyogurt-windows-x64.zip
