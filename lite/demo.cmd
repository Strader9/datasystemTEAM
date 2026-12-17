@echo off
setlocal
chcp 65001 >nul
set "bin=%~dp0datasystem_lite.exe"
if not exist "%bin%" set "bin=%~dp0target\release\datasystem_lite.exe"
"%bin%" --demo
pause
