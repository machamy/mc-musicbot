@echo off
REM ASCII only in this file. cmd.exe parses batch files with the OEM codepage
REM (CP949 on Korean Windows), so UTF-8 Korean text corrupts the parser.
REM
REM Applies an update that was staged earlier, right before the bot starts.
REM
REM Why here and not at deploy time: swapping the exe while the bot runs means
REM killing it, and a running bot must not be interrupted just because a build
REM is ready. So the deploy tool only puts the new exe next to the old one
REM (mc-musicbot.exe.next). This runs at the next start, when nothing holds the
REM file, and puts it in place. It is the only place that swaps the exe.
REM
REM Nothing staged -> does nothing at all. Safe to call on every start.
REM
REM The deploy tool writes PENDING_BUILD.txt first and creates .next
REM last, after checking the hash. A .next without a version did not come from a
REM finished deploy, so it is left alone.
REM
REM Exit code: 0 = applied or nothing to do, 1 = a staged build was NOT applied
REM (the old build is still in place), 2 = applied, but BUILD_ID.txt still has the
REM old version. The caller prints that.
REM
REM "Apply-Staged-Update.cmd verify" is called after the bot was started with a new
REM build. If the bot is gone after 10 seconds it puts the old build back and exits
REM with 1, so the caller starts that one (2 = gone, and there is no old build). Nobody is watching when a staged build
REM starts, so without this the bot would stay off.

REM STAGED is set on a line of its own, not inside an if-block: cmd expands %name%
REM when it parses a block, before the assignment runs, so there it would read empty.
setlocal
cd /d "%~dp0.."

set "EXE=bot-mk2\mc-musicbot.exe"
set "NEXT=bot-mk2\mc-musicbot.exe.next"
set "PREV=bot-mk2\mc-musicbot.exe.prev"
set "PENDING=bot-mk2\PENDING_BUILD.txt"
set "PREVID=bot-mk2\PREV_BUILD.txt"

REM Windows refuses to open a running exe for writing, so "can append nothing to it"
REM means it is not running. Any other trouble also reads as running: then nothing is
REM swapped, and a second bot is never started next to a live one.
set "GONE="
if "%~1"=="verify" "%SystemRoot%\System32\ping.exe" -n 11 127.0.0.1 >nul
if "%~1"=="verify" 2>nul (>>"%EXE%" (call )) && set "GONE=1"
if "%~1"=="verify" (
    if not defined GONE exit /b 0
    if not exist "%PREV%" echo [update] The new build did not stay up, and there is no old build to go back to.
    if not exist "%PREV%" exit /b 2
    echo [update] The new build did not stay up. Putting the old build back.
    move /y "%EXE%" "%EXE%.failed" >nul 2>&1
    move /y "%PREV%" "%EXE%" >nul 2>&1
    if exist "%PREVID%" copy /y "%PREVID%" BUILD_ID.txt >nul 2>&1 || echo [update] Could not put the old version back into BUILD_ID.txt.
    exit /b 1
)

set "STAGED="
REM Only a line that is exactly a version (v5.05 or v5.05.1) counts. Anything else is no version.
if exist "%PENDING%" for /f "usebackq" %%v in (`%SystemRoot%\System32\findstr.exe /r /x /c:"v[0-9][0-9]*\.[0-9][0-9]*" /c:"v[0-9][0-9]*\.[0-9][0-9]*\.[0-9][0-9]*" "%PENDING%"`) do set "STAGED=%%v"
if not exist "%NEXT%" if defined STAGED (
    echo [update] PENDING_BUILD.txt says %STAGED% but there is no staged build. That deploy did not finish.
    exit /b 1
)
if not exist "%NEXT%" exit /b 0
if "%STAGED%"=="" (
    echo [update] Found %NEXT% without a version number. Not applying it.
    exit /b 1
)

echo [update] A staged build is waiting. Applying it now.

REM Never delete the old exe before the new one is in place. If the move fails
REM after the old one is gone there is nothing left to fall back to, and the
REM bot would not start at all. Move it aside instead, and put it back on error.
REM If only the .prev is left, it is the last old build: keep it as the fallback.
if exist "%EXE%" if exist "%PREV%" del /f /q "%PREV%" >nul 2>&1
if exist "%EXE%" move /y "%EXE%" "%PREV%" >nul 2>&1
if exist "%EXE%" (
    echo [update] Could not set the old build aside. Keeping it and starting as usual.
    exit /b 1
)

move /y "%NEXT%" "%EXE%" >nul 2>&1
if not exist "%EXE%" (
    echo [update] Could not put the new build in place. Rolling back.
    if exist "%PREV%" move /y "%PREV%" "%EXE%" >nul 2>&1
    exit /b 1
)

REM The .prev and its version stay: "verify" needs them if the new build does not run.
copy /y BUILD_ID.txt "%PREVID%" >nul 2>&1

REM The staged version number becomes the running one. BUILD_ID.txt is what the
REM bot reports in logs and in the web UI, so it has to move together with the exe.
del /f /q "%PENDING%" >nul 2>&1
set "RC=0"
(> BUILD_ID.txt echo %STAGED%) || set "RC=2"
if "%RC%"=="0" echo [update] Now running %STAGED%.
if "%RC%"=="2" echo [update] %STAGED% is in place, but BUILD_ID.txt could not be written. Put %STAGED% in it by hand.
exit /b %RC%
