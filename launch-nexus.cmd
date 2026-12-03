@echo off
setlocal
set "runner="
for /f "delims=" %%P in ('where node.exe 2^>nul') do if not defined runner set "runner=%%P"
if not defined runner if exist "%ProgramFiles%\nodejs\node.exe" set "runner=%ProgramFiles%\nodejs\node.exe"
if not defined runner if exist "%USERPROFILE%\.cache\codex-runtimes\codex-primary-runtime\dependencies\node\bin\node.exe" set "runner=%USERPROFILE%\.cache\codex-runtimes\codex-primary-runtime\dependencies\node\bin\node.exe"
if not defined runner (
    echo Node.js was not found.
    pause
    exit /b 1
)
if not exist "%~dp0target\release\datasystem_team.exe" (
    echo Build the engine with cargo build --release --locked first.
    pause
    exit /b 1
)
"%runner%" "%~dp0gui\server.mjs" %*
