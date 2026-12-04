@echo off
rem Saengharness cache cleaner: double-click. Deletes the repo's build cache (target\, ~23 GB;
rem the next cargo build or install rebuilds from scratch). Asks for UAC unless admin already.
rem   saengharness-clean.cmd [-DryRun]   -DryRun lists what would go, deletes nothing, no UAC.
rem Never touches .dev\, config.toml, .wt\, spikes\, .git\. Exit: 0 clean; 1 a path stayed
rem (a running test bot or cargo holds a file) or wrong folder. Docs: docs/dev-scripts.md#clean
setlocal
set "ROOT=%~dp0"
set "DRY="
set "ELEVATED="
for %%A in (%*) do (
  if /i "%%~A"=="-DryRun" set "DRY=1"
  if /i "%%~A"=="-Elevated" set "ELEVATED=1"
)
if not exist "%ROOT%Cargo.toml" goto wrong
if not exist "%ROOT%install.ps1" goto wrong
if defined DRY goto work
net session >nul 2>nul && goto work
rem Not admin: relaunch elevated, wait, pass its exit code back.
set "SELF=%~f0"
powershell -NoProfile -ExecutionPolicy Bypass -Command "$q=[char]34; try { $p = Start-Process -FilePath $env:ComSpec -ArgumentList ('/c ' + $q + $q + $env:SELF + $q + ' -Elevated' + $q) -Verb RunAs -Wait -PassThru; exit $p.ExitCode } catch { Write-Host '[X] UAC declined'; exit 1 }"
exit /b %ERRORLEVEL%

:work
set "CODE=0"
for %%D in (target) do call :remove "%ROOT%%%D"
if defined ELEVATED pause
exit /b %CODE%

:remove
if not exist "%~1\" (echo [OK] already gone: %~1& exit /b 0)
if defined DRY (echo would remove: %~1& exit /b 0)
echo -^> removing %~1
rd /s /q "%~1" 2>nul
if exist "%~1\" (echo [X] still there: %~1 ^(a running test bot or cargo holds a file^)& set "CODE=1") else echo [OK] removed: %~1
exit /b 0

:wrong
echo [X] not the Saengharness repo root: %ROOT%
if defined ELEVATED pause
exit /b 1
