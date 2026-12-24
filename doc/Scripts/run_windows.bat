@echo off
rem One frontend starts and balances two backends.
rem   run_windows.bat       build and start the frontend
rem   run_windows.bat roll  running frontend starts new backends and retires old ones when idle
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
echo 启动一个前端。前端会拉起并保持 2 个后端，新查询在它们之间轮转。
echo 本脚本不另外启动后端。
echo.
echo 换代请另开一个终端，执行：
echo   "%~f0" roll
echo 前端会启动新后端，并把后续查询交给新后端。
echo 旧后端不再接新查询。正在处理的查询返回后，前端才发送关闭，旧后端再退出。
echo.
echo 在本窗口按 Ctrl+C 结束前端。下次再运行本脚本时，会关掉上一轮留下的后端。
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
if errorlevel 1 exit /b 1
for /f "delims=" %%T in ('powershell -NoProfile -Command "(Get-Item -LiteralPath $env:BACKEND).LastWriteTimeUtc.Ticks"') do set "AFTER=%%T"
if "%BEFORE%"=="%AFTER%" (
  powershell -NoProfile -Command "(Get-Item -LiteralPath $env:BACKEND).LastWriteTime = Get-Date"
  if errorlevel 1 (
    echo 无法标记后端程序已更新。
    exit /b 1
  )
)
echo 已通知前端换代。
echo 若前端正在运行，它会拉起新后端，后续查询交给新后端。
echo 旧后端空闲后退出，不会打断正在处理的查询。
echo 若前端没在运行，这次只更新了后端文件，不会单独启动进程。
exit /b 0

:usage
call :print_usage
exit /b 0

:print_usage
echo 用法：
echo   %SCRIPT%          编译并启动一个前端。前端负责拉起两个后端并分配查询。
echo   %SCRIPT% roll     让正在运行的前端换上新后端，旧后端空闲后再关闭。
echo   %SCRIPT% help     显示本说明。
exit /b 0
