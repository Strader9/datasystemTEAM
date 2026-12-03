@echo off
setlocal
set "runner="
for /f "delims=" %%P in ('where pwsh.exe 2^>nul') do if not defined runner set "runner=%%P"
if not defined runner if exist "%ProgramFiles%\PowerShell\7\pwsh.exe" set "runner=%ProgramFiles%\PowerShell\7\pwsh.exe"
if not defined runner if exist "%USERPROFILE%\.cache\codex-runtimes\codex-primary-runtime\dependencies\native\powershell\pwsh.exe" set "runner=%USERPROFILE%\.cache\codex-runtimes\codex-primary-runtime\dependencies\native\powershell\pwsh.exe"
if not defined runner (
    echo PowerShell 7 could not be found. Install PowerShell 7 and try again.
    pause
    exit /b 1
)
"%runner%" -NoProfile -STA -File "%~dp0workbench.ps1" %*
set "result=%ERRORLEVEL%"
if not "%result%"=="0" if "%~1"=="" pause
exit /b %result%
