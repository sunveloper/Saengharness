@echo off
rem Saengharness installer: double-click. Runs the install.ps1 wizard (asks for UAC itself)
rem under PowerShell 7 (pwsh) when installed, else Windows PowerShell 5.1.
rem Arguments pass through, e.g. install.cmd -Dir "D:\Apps\Saengharness" -NonInteractive
rem Steps and parameters: docs/dev-scripts.md#install
set "PS=powershell"
where pwsh >nul 2>nul && set "PS=pwsh"
%PS% -NoProfile -ExecutionPolicy Bypass -File "%~dp0install.ps1" %*
set "CODE=%ERRORLEVEL%"
if not "%CODE%"=="0" pause
exit /b %CODE%
