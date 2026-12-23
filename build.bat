@echo off
rem Alternativa en Windows (cmd, "x64 Native Tools Command Prompt for VS" con Rust instalado).
rem Deja el modulo en dist\windows-x64\ ; copia ahi __init__.py y blender_manifest.toml
rem (cambiando PLATFORM por windows-x64) y comprime la carpeta en un zip.
cd /d "%~dp0core"
cargo build --release --features python || exit /b 1
if not exist "..\dist\windows-x64" mkdir "..\dist\windows-x64"
copy /y target\release\miauyogurt_core.dll "..\dist\windows-x64\miauyogurt_core.pyd"
copy /y ..\addon\__init__.py "..\dist\windows-x64\"
powershell -NoProfile -Command "(Get-Content ..\addon\blender_manifest.toml) -replace 'PLATFORM','windows-x64' | Set-Content ..\dist\windows-x64\blender_manifest.toml"
echo Listo: dist\windows-x64
