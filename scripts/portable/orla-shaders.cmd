@echo off
rem Optional, once: translates every shader of the game ahead of time, so the
rem first play does not stop to translate them. Takes a few minutes and uses
rem every core. Run it from the game's folder, like orla-play.cmd.
setlocal
call "%~dp0orla-settings.cmd"
if not exist "%ORLA_CLI%" (
    echo Orla engine not found at "%ORLA_CLI%".
    pause
    exit /b 1
)
pushd "%~dp0"
"%ORLA_CLI%" shaders
set "CODE=%ERRORLEVEL%"
popd
if "%CODE%"=="0" (echo Done. Now run orla-play.cmd.) else (echo Orla shader preparation failed with code %CODE%.)
pause
endlocal & exit /b %CODE%
