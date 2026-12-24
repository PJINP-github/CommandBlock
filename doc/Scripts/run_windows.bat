@echo off
rem The frontend is the parent. It reads settings.backend.exe each time it starts a child.
rem   run_windows.bat       build and start the frontend
rem   run_windows.bat roll  rebuild cb-backend.exe. A running child locks that file.
rem Chinese text in this file is GBK (code page 936).
setlocal EnableExtensions
cd /d "%~dp0..\.." || exit /b 1
set "CARGO_TERM_PROGRESS_WHEN=never"
set "BACKEND=%CD%\target\debug\cb-backend.exe"
set "FRONTEND=%CD%\target\debug\cb-frontend.exe"
set "SCRIPT=%~nx0"

if /I "%~1"=="help" goto usage
if /I "%~1"=="/?" goto usage
if /I "%~1"=="roll" goto roll
if /I "%~1"=="reload" goto roll
if /I "%~1"=="run" goto run
if "%~1"=="" goto run

echo 未知命令：%~1
echo.
call :print_usage
exit /b 1

:run
where cargo >nul 2>&1
if errorlevel 1 (
  echo 找不到 cargo。请先安装 Rust，并重新打开终端。
  pause
  exit /b 1
)
echo 正在编译前端和后端...
cargo build --bins
if errorlevel 1 (
  echo 编译失败。
  pause
  exit /b 1
)
if not exist "%FRONTEND%" (
  echo 找不到前端程序。
  pause
  exit /b 1
)
if not exist "%BACKEND%" (
  echo 找不到后端程序。
  pause
  exit /b 1
)
title Command Block
echo.
echo 启动一个前端。前端是父进程，每次拉起后端前都读配置里的路径。
echo 本脚本不单独启动后端。
echo.
echo 要换成别的后端，把 settings.backend.exe 指到新的 exe。
echo 前端每次创建子进程都会先读这个路径。
echo 也可以另开终端执行：
echo   "%~f0" roll
echo 若那个 exe 正被子进程占用，编译会失败。
echo 在本窗口按 Ctrl+C 结束前端，它的后端子进程会一起退出。
echo.
"%FRONTEND%"
set "CODE=%ERRORLEVEL%"
echo.
echo 前端已退出。
pause
exit /b %CODE%

:roll
where cargo >nul 2>&1
if errorlevel 1 (
  echo 找不到 cargo。请先安装 Rust，并重新打开终端。
  exit /b 1
)
if not exist "%BACKEND%" (
  echo 正在编译后端...
  cargo build --bins
  if errorlevel 1 exit /b 1
)
for /f "delims=" %%T in ('powershell -NoProfile -Command "(Get-Item -LiteralPath $env:BACKEND).LastWriteTimeUtc.Ticks"') do set "BEFORE=%%T"
echo 正在编译后端...
cargo build --bin cb-backend
if errorlevel 1 (
  echo 编译失败。若后端正在运行，是因为它占用了这个 exe。
  echo 请把新程序放到别的路径，再改 settings.backend.exe。
  exit /b 1
)
for /f "delims=" %%T in ('powershell -NoProfile -Command "(Get-Item -LiteralPath $env:BACKEND).LastWriteTimeUtc.Ticks"') do set "AFTER=%%T"
if "%BEFORE%"=="%AFTER%" (
  powershell -NoProfile -Command "(Get-Item -LiteralPath $env:BACKEND).LastWriteTime = Get-Date"
  if errorlevel 1 (
    echo 无法标记后端程序已更新。
    exit /b 1
  )
)
echo 若前端正在运行，空闲的旧后端会退出，新查询交给新子进程。
echo 若前端没在运行，这次只更新了后端文件，不会单独启动进程。
exit /b 0

:usage
call :print_usage
exit /b 0

:print_usage
echo 用法：
echo   %SCRIPT%          编译并启动一个前端。前端按配置路径拉起后端子进程。
echo   %SCRIPT% roll     重新编译后端。正在占用该文件时会失败，请改配置路径。
echo   %SCRIPT% help     显示本说明。
exit /b 0
