@echo off
setlocal

:: Rust MCP Server Build Script for Windows
:: https://github.com/yuunnn-w/Rust-MCP-Server
::
:: Builds the Windows 7 x64 release artifact published by this project:
::   target\x86_64-win7-windows-msvc\release\rust-mcp-server.exe
::
:: The command below is the exact one used for the published release build; it
:: mirrors Rust-Win7-Compatibility-Guide.md. VC-LTL5 + YY-Thunks injection, the
:: icon/version resource, and the pdfium assets are handled automatically by
:: build.rs. No frontend dependency download is needed (the WebUI charts are
:: drawn on a canvas in script.js and do not load Chart.js).
::
:: This script never publishes by itself: the released exe next to StartMCP.bat
:: is a runtime product, so publishing is an explicit manual step (see the hint
:: printed at the end).

echo ========================================
echo   Rust MCP Server Build Script (Windows)
echo ========================================
echo.

:: Get script directory and project root
set "SCRIPT_DIR=%~dp0"
set "PROJECT_ROOT=%SCRIPT_DIR%.."
cd /d "%PROJECT_ROOT%"

:: Check required tools
where rustc >nul 2>nul
if %errorlevel% neq 0 (
    echo Error: rustc not found, please install Rust
    echo Visit: https://rustup.rs/
    exit /b 1
)

where cargo >nul 2>nul
if %errorlevel% neq 0 (
    echo Error: cargo not found, please install Rust
    exit /b 1
)

cargo +nightly --version >nul 2>nul
if %errorlevel% neq 0 (
    echo Error: the nightly toolchain is required for -Z build-std but was not found.
    echo Install the prerequisites and try again:
    echo   rustup toolchain install nightly
    echo   rustup component add rust-src --toolchain nightly
    exit /b 1
)

echo [OK] Build environment check passed
echo.

echo Building Rust MCP Server (Windows 7 x64 release)...
echo The first build compiles the standard library from source and can take 10+ minutes.
echo.

cargo +nightly build --release -Z build-std=std,panic_abort --target x86_64-win7-windows-msvc
if %errorlevel% neq 0 (
    echo.
    echo [Error] Build failed. See the cargo output above for details.
    exit /b 1
)

set "ARTIFACT=target\x86_64-win7-windows-msvc\release\rust-mcp-server.exe"
if not exist "%ARTIFACT%" (
    echo [Error] Build failed: %ARTIFACT% not found
    exit /b 1
)

for %%A in ("%ARTIFACT%") do set "ARTIFACT_SIZE=%%~zA"

echo.
echo ========================================
echo      Build completed successfully!
echo ========================================
echo.
echo [OK] Artifact: %ARTIFACT% (%ARTIFACT_SIZE% bytes)
echo [OK] Version:
"%ARTIFACT%" --version
echo.
echo To publish it to the workspace root (replaces the released exe used by StartMCP.bat):
echo   copy /Y "%ARTIFACT%" "..\rust-mcp-server.exe"
echo.
echo Quick Start (run the artifact directly, or from the workspace root after publishing):
echo   rust-mcp-server.exe                    Start with default settings
echo   rust-mcp-server.exe --webui-port 8080  Start with a custom WebUI port
echo   rust-mcp-server.exe --mcp-port 8080    Start with a custom MCP port
echo   rust-mcp-server.exe --help             Show all available options
echo.
echo MCP clients connect over streamable HTTP (single endpoint):
echo   http://localhost:3344/mcp              Default MCP port
echo.
echo Documentation:
echo   README.md / README-zh.md               English / Chinese documentation
echo   docs\                                  Detailed documentation
echo   Rust-Win7-Compatibility-Guide.md       Win7 compatibility guide (workspace root)
echo.

pause
