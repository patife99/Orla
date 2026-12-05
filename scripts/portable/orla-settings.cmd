@echo off
rem The settings scripts\play.ps1 plays with by default (-Fast -Stream; keep in step with
rem it); orla-play.cmd adds what -SoftPages does unless given the word nosoftpages.
rem Called by orla-play.cmd and orla-shaders.cmd; not meant to be run alone.

set "ORLA_CLI=%ORLA_ENGINE%"
if not defined ORLA_CLI set "ORLA_CLI=%~dp0Orla.exe"
if not defined ORLA_ENGINE if not exist "%ORLA_CLI%" if exist "%~dp0Orla.exe" set "ORLA_CLI=%~dp0Orla.exe"
for %%F in ("%ORLA_CLI%") do set "ORLA_CLI=%%~fF"
if defined ORLA_HOME for %%F in ("%ORLA_HOME%") do set "ORLA_HOME=%%~fF"
set "ORLA_PROFILE=%ORLA_HOME%"
if not defined ORLA_PROFILE set "ORLA_PROFILE=%LOCALAPPDATA%\Orla-next"

rem Where the game is: the folder these files are in.
set "ORLA_GAME_DIR=%~dp0."

rem The folder holding AMD's amd_fidelityfx_upscaler_dx12.dll (FidelityFX SDK,
rem Kits\FidelityFX\signedbin), for "orla-play.cmd fsr3": a "fidelityfx"
rem folder next to these files if there is one; or name yours here, e.g.
rem   set "ORLA_FIDELITYFX_DIR=D:\Orla-data\fidelityfx-2.4.0"
rem (else [paths].fidelityfx_dir in a orla.toml next to these files).
rem For "orla-play.cmd fsr3 framegen" the same folder also holds
rem amd_fidelityfx_framegeneration_dx12.dll from the same SDK release.
if not defined ORLA_FIDELITYFX_DIR if exist "%~dp0fidelityfx\amd_fidelityfx_upscaler_dx12.dll" set "ORLA_FIDELITYFX_DIR=%~dp0fidelityfx"

rem Base settings.
set ORLA_TEXTURE_NO_WAIT=1
set ORLA_RELAY_COPY=1
set ORLA_AMBIENT=0.8
rem The title's own 30 fps cap (0 uncaps, 16.667 for 60).
set ORLA_FRAME_INTERVAL_MS=33.333

rem The newer, faster ways (what -Safe leaves out).
set ORLA_THIN=1
set ORLA_JOIN_PARTS=8
set ORLA_UPLOAD_AHEAD=1

rem -Fast.
set ORLA_PORT_GUARD=1
set ORLA_PORT_JOURNAL=1
set ORLA_PORT_DESCRIPTORS=1
set ORLA_PORT_CONSTANTS=1
set ORLA_CARD_BUFFERS_MIN_KB=1024
set ORLA_UP_QUEUE=1
set ORLA_JOIN_BARRIERS=1
set ORLA_WIDE_SPIN=200
set ORLA_THIN_THREADS=12
set ORLA_PLACED_ORDER=1
set ORLA_GPU_ONLY=1
set ORLA_ASYNC_ALIAS=1
set ORLA_PIPELINE_WAIT_MS=5
set ORLA_PIPELINE_BOOK=1
set ORLA_DSTORAGE_PRIORITY=below
set ORLA_PICKED_WRITES=2
set ORLA_PRECISE_BARRIERS=1
set ORLA_TITLE_CBV_ALIGN=256
set ORLA_TITLE_RING_PAGES=64
set ORLA_TITLE_PUMP_RETIRE=1
set ORLA_TITLE_PUMP_POLL=1
set ORLA_TITLE_PUMP_WAIT_US=1500
set ORLA_TITLE_POLL_MID=1
rem The end of each submission on a thread of its own.
set ORLA_SEND_STAGE=1
set ORLA_TITLE_SUBMIT_MERGE=1
rem (ORLA_INDIRECT_BATCH_WIDE, ORLA_CLAMP_SCAN and ORLA_JOIN_SEND: only with the
rem software page table, "orla-play.cmd softpages", which sets them.)
set "ORLA_INDIRECT_BATCH_WIDE="
set "ORLA_CLAMP_SCAN="
set "ORLA_JOIN_SEND="
rem Device-removed data kept to the faulting address (diagnostics builds).
set ORLA_D3D12_DRED=faults

rem -Stream.
set ORLA_TITLE_STREAM_RING=32
set ORLA_TITLE_TEX_JOB_CAPS=2

rem The streaming path of 2026-11-27 11:55 (docs/streaming-paths.md): the software
rem page table off. "orla-play.cmd softpages" (scripts\play.ps1 -SoftPages) turns the
rem table on, with the five switches it is played with.
set "ORLA_SOFT_PAGES="
set "ORLA_SOFT_TITLE_MAPS="
set "ORLA_SOFT_WRITE_PAGES="
