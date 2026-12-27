@echo off
rem reefora-drop command line (installed in <Reefora Drop>\bin, on PATH): the Rust program, or with MESHDROP_ENGINE=ts
rem (or without the program) cli.cjs run by the bundled Electron in Node mode.
setlocal
if "%MESHDROP_ENGINE%"=="ts" goto node
if not exist "%~dp0..\resources\core\reefora-drop.exe" goto node
"%~dp0..\resources\core\reefora-drop.exe" %*
exit /b %ERRORLEVEL%
:node
set ELECTRON_RUN_AS_NODE=1
"%~dp0..\ReeforaDrop.exe" "%~dp0..\resources\cli.cjs" %*
