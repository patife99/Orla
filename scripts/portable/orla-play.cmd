@echo off
rem Starts the game through Orla with the settings of scripts\play.ps1 -Fast -Stream.
rem Put Orla.exe and the orla-*.cmd files next to game_scarlett_master.exe.
rem Each session writes its runtime.log under the Orla profile's runs folder.
rem   orla-play.cmd raytracing    also turns the title's ray tracing on (slower)
rem   orla-play.cmd fsr3          AMD's PC upscaler, FSR 3.1, in place of the title's own
rem                                  (3840x2160 out; add balanced or performance for less in
rem                                  than quality's 2560x1440). Upscaling only (frame
rem                                  generation: framegen). Needs AMD's DLL: see
rem                                  orla-settings.cmd.
rem   orla-play.cmd fsr4          the same with FSR 4 where the card has it (else FSR 3.1)
rem   orla-play.cmd fsr3 framegen AMD's FSR frame generation on top (with fsr3 or fsr4):
rem                                  a frame made between each two of the game's. Needs
rem                                  amd_fidelityfx_framegeneration_dx12.dll next to the
rem                                  upscaler's DLL (AMD FSR SDK 2.4.0, Kits\FidelityFX\
rem                                  signedbin); without it, upscaling only (the log says
rem                                  so). The menu (F1, Game settings) turns it on and off.
rem                                  The game's HUD is kept out of interpolation.
rem   orla-play.cmd borderless    the whole screen without a frame, the picture at its own
rem                                  size in the middle (black sides on a wider screen)
rem   Streaming goes through the software page table by default, as scripts\play.ps1 does
rem   (ORLA_SOFT_PAGES=1 with the title's maps, the wide clamp batches and joined sends played with it).
rem   orla-play.cmd nosoftpages   the streaming of the build of 2026-11-27 11:55 instead
rem                                  (docs/streaming-paths.md); "softpages" is still accepted.
rem The words go together in any order: orla-play.cmd fsr3 balanced borderless
setlocal
call "%~dp0orla-settings.cmd"
if not exist "%ORLA_CLI%" (
    echo Orla engine not found at "%ORLA_CLI%".
    pause
    exit /b 1
)
if not exist "%~dp0game_scarlett_master.exe" (
    echo game_scarlett_master.exe is not in this folder: put these files in the game's folder.
    pause
    exit /b 1
)
set "FSR_PROFILE=quality"
set "ORLA_FSR_VERSION="
set "ORLA_FSR_4K="
set "ORLA_FSR_FRAMEGEN="
set "SOFT_PAGES=1"
:words
if "%~1"=="" goto words_done
if /i "%~1"=="raytracing" set ORLA_BVH_BUILDER=1
if /i "%~1"=="borderless" set ORLA_BORDERLESS=1
if /i "%~1"=="softpages" set "SOFT_PAGES=1"
if /i "%~1"=="nosoftpages" set "SOFT_PAGES="
if /i "%~1"=="fsr3" set "ORLA_FSR_VERSION=3"
if /i "%~1"=="fsr4" set "ORLA_FSR_VERSION=4"
if /i "%~1"=="framegen" set "ORLA_FSR_FRAMEGEN=1"
if /i "%~1"=="quality" set "FSR_PROFILE=quality"
if /i "%~1"=="balanced" set "FSR_PROFILE=balanced"
if /i "%~1"=="performance" set "FSR_PROFILE=performance"
rem /1: %0 (this file's folder, %~dp0) stays.
shift /1
goto words
:words_done
if not defined SOFT_PAGES goto soft_done
set ORLA_SOFT_PAGES=1
set ORLA_SOFT_TITLE_MAPS=2
set ORLA_SOFT_WRITE_PAGES=1
set ORLA_INDIRECT_BATCH_WIDE=1
set ORLA_CLAMP_SCAN=1
set ORLA_JOIN_SEND=1
echo Streaming through the software page table (softpages)
:soft_done
if not defined ORLA_FSR_VERSION goto fsr_done
set "ORLA_FSR_4K=%FSR_PROFILE%"
if defined ORLA_FIDELITYFX_DIR echo FSR %ORLA_FSR_VERSION% %FSR_PROFILE%, AMD's DLL from %ORLA_FIDELITYFX_DIR%
if not defined ORLA_FIDELITYFX_DIR echo FSR %ORLA_FSR_VERSION% %FSR_PROFILE%: AMD's DLL's folder from orla.toml [paths].fidelityfx_dir, see orla-settings.cmd
if defined ORLA_FSR_FRAMEGEN echo Frame generation on (needs amd_fidelityfx_framegeneration_dx12.dll in the same folder)
:fsr_done
if defined ORLA_FSR_FRAMEGEN if not defined ORLA_FSR_4K (
    echo framegen needs fsr3 or fsr4: frame generation takes the PC upscaler's depth and motion vectors.
    pause
    exit /b 1
)

for /f %%i in ('powershell -NoProfile -Command "Get-Date -Format yyyyMMdd-HHmmss"') do set "STAMP=%%i"
rem Earlier engines use ORLA_LOG_FILE directly; Orla logs by session ID.
if not defined ORLA_LOG_FILE set "ORLA_LOG_FILE=%ORLA_PROFILE%\logs\play-%STAMP%.log"
echo Orla session logs: "%ORLA_PROFILE%\runs"

pushd "%~dp0"
"%ORLA_CLI%" run "%~dp0game_scarlett_master.exe" --execute
set "CODE=%ERRORLEVEL%"
popd
echo Orla engine ended with code %CODE% (0 is normal).
if exist "%ORLA_LOG_FILE%" echo Log: "%ORLA_LOG_FILE%"
pause
endlocal & exit /b %CODE%
