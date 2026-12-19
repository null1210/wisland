@echo off
chcp 65001 >nul
cd /d "%~dp0"
if exist "%USERPROFILE%\.cargo\bin\cargo.exe" set "PATH=%USERPROFILE%\.cargo\bin;%PATH%"
echo 正在编译 Wisland Rust 原生版（release）...
cargo build --release
if errorlevel 1 (
    echo.
    echo 编译失败，请检查上方报错信息。
    pause
    exit /b 1
)
echo.
echo 编译完成：%~dp0target\release\wisland-rs.exe
echo 双击 wisland-rs.vbs 即可无黑框启动。
pause