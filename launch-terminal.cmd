@echo off
setlocal
set "engine=%~dp0target\release\datasystem_team.exe"
if not exist "%engine%" (
    echo Build the engine with cargo build --release --locked first.
    pause
    exit /b 1
)
if "%~1"=="" (
    "%engine%" --shell "%~dp0data"
) else (
    "%engine%" --shell "%~1"
)
exit /b %ERRORLEVEL%
