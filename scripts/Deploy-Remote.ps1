# 봇 PC 에서 도는 쪽. Deploy-Seamless.ps1 이 작업 폴더(<Root>\deploy-<번호>)에 새 exe 와 같이 올려 놓고 부른다.
# 손으로 부르지 않는다. 단계와 실패 표: docs/DEPLOY-TOOL.md, 시험: scripts/Test-Deploy.ps1.
#
# **exe 를 바꾸는 곳은 Apply-Staged-Update.cmd 하나다.** 여기서는 예약(`.next` + PENDING_BUILD.txt)만 하고 봇을 껐다
# 켠다. 새 빌드가 안 뜨면 옛 exe 를 같은 방법으로 예약하고 다시 켠다.
#
# 마지막 줄 `RESULT=…` 가 결과다. 줄마다 작업 폴더의 report.txt 에도 남긴다 — ssh 가 끊겨도 이 스크립트는 끝까지 돌고,
# 부른 쪽이 나중에 그 파일을 읽는다.
[CmdletBinding()]
param(
    [Parameter(Mandatory = $true)][ValidateSet('Check', 'WaitSong', 'Stage', 'Swap')][string]$Action,
    [Parameter(Mandatory = $true)][string]$Root,
    [string]$Version,
    [string]$Hash,
    [string]$TaskName = 'MusicBot Portable',
    [int]$WaitMinutes = 12
)

# 명령 하나의 실패로 멈추지 않는다 — 봇을 내린 뒤 멈추면 꺼진 채 남는다. 멈춰야 하는 곳은 -ErrorAction Stop 과 try 로 적는다.
$ErrorActionPreference = 'Continue'
$ProgressPreference = 'SilentlyContinue'
$work = $PSScriptRoot
$Root = [IO.Path]::GetFullPath($Root).TrimEnd('\')
$exe = Join-Path $Root 'bot-mk2\mc-musicbot.exe'
$next = "$exe.next"
$pending = Join-Path $Root 'bot-mk2\PENDING_BUILD.txt'
$buildId = Join-Path $Root 'BUILD_ID.txt'
$request = Join-Path $Root 'data\SHUTDOWN.request'
$newExe = Join-Path $work 'new.exe'
$oldExe = Join-Path $work 'old.exe'

function Say([string]$Line) {
    $Line
    Add-Content -LiteralPath (Join-Path $work 'report.txt') -Value $Line -Encoding UTF8 -ErrorAction SilentlyContinue
}
function Get-Sha([string]$Path) { (Get-FileHash -LiteralPath $Path -Algorithm SHA256 -ErrorAction SilentlyContinue).Hash }
function Get-Text([string]$Path) { "$(Get-Content -LiteralPath $Path -TotalCount 1 -ErrorAction SilentlyContinue)".Trim() }
function Test-Version([string]$Text) { $Text -match '^v[0-9]+\.[0-9]+(\.[0-9]+)?$' }
function Test-Bot { [bool](Get-Process mc-musicbot -ErrorAction SilentlyContinue) }
function Test-TaskBusy { (Get-ScheduledTask -TaskName $TaskName -ErrorAction SilentlyContinue).State -eq 'Running' }

# 조건이 참이 될 때까지 기다린다. 됐으면 $true.
function Wait-Until([int]$Seconds, [scriptblock]$Test) {
    $deadline = (Get-Date).AddSeconds($Seconds)
    while (-not (& $Test)) {
        if ((Get-Date) -ge $deadline) { return $false }
        Start-Sleep -Milliseconds 300
    }
    $true
}

# 다음 기동에 끼울 exe 를 예약한다. 전 예약은 작업 폴더로 치워 두고, 실패하면 제자리에 돌려놓은 뒤 오류를 던진다.
# exe 를 늘 맨 나중에 놓아서, 번호 없는 `.next` 는 어느 순간에도 없다.
function Set-Reservation([string]$File, [string]$Label) {
    $heldNext = Join-Path $work 'held.next'
    $heldNote = Join-Path $work 'held.txt'
    Remove-Item -LiteralPath $heldNext, $heldNote -Force -ErrorAction SilentlyContinue
    $wrote = $false
    try {
        if (Test-Path -LiteralPath $next) { Move-Item -LiteralPath $next -Destination $heldNext -ErrorAction Stop }
        if (Test-Path -LiteralPath $pending) { Move-Item -LiteralPath $pending -Destination $heldNote -ErrorAction Stop }
        $wrote = $true
        Set-Content -LiteralPath $pending -Value $Label -Encoding ascii -ErrorAction Stop
        if ((Get-Text $pending) -ne $Label) { throw 'PENDING_BUILD.txt was not written' }
        Move-Item -LiteralPath $File -Destination $next -ErrorAction Stop
    } catch {
        $why = $_.Exception.Message
        try {
            # 새 번호가 전 예약의 exe 에 붙지 않게 먼저 지운다.
            if ($wrote -and (Test-Path -LiteralPath $pending)) { Remove-Item -LiteralPath $pending -Force -ErrorAction Stop }
            if (Test-Path -LiteralPath $heldNote) { Move-Item -LiteralPath $heldNote -Destination $pending -Force -ErrorAction Stop }
            if (Test-Path -LiteralPath $heldNext) { Move-Item -LiteralPath $heldNext -Destination $next -ErrorAction Stop }
        } catch {
            $script:reservationLost = $true
            $why += " / the earlier reservation could not be put back, it is in ${work}: " + $_.Exception.Message
        }
        throw $why
    }
}

# 봇을 껐다 켠다. 'UP'(프로세스와 healthz 확인) · 'DOWN' · 'STILL_RUNNING'(안 내려가서 아무것도 안 함)
function Restart-Bot {
    # 파일로 부탁하면 봇이 1초 안에 보고 재생 위치를 저장한 뒤 내려간다.
    Set-Content -LiteralPath $request -Value 'deploy' -Encoding ascii -ErrorAction SilentlyContinue
    if (-not (Wait-Until 8 { -not (Test-Bot) })) {
        Say 'NOTE forced stop - the song position may be lost' | Out-Host
        Get-Process mc-musicbot -ErrorAction SilentlyContinue | Stop-Process -Force -ErrorAction SilentlyContinue
        $null = Wait-Until 15 { -not (Test-Bot) }
    }
    # 남은 요청은 새로 켜진 봇도 지우지만, 못 지우면 켜지자마자 꺼지니 여기서 먼저 치운다.
    Remove-Item -LiteralPath $request -Force -ErrorAction SilentlyContinue
    if (Test-Bot) { return 'STILL_RUNNING' }

    # 작업이 「실행 중」으로 남아 있으면 시작 요청이 조용히 거절된다(v5.04 배포 때 1분 39초 끊긴 까닭).
    $null = Wait-Until 10 { if (Test-TaskBusy) { Stop-ScheduledTask -TaskName $TaskName -ErrorAction SilentlyContinue }; -not (Test-TaskBusy) }
    if (Test-TaskBusy) {
        Get-CimInstance Win32_Process -Filter "Name='cmd.exe'" -ErrorAction SilentlyContinue |
            Where-Object { $_.CommandLine -like '*START-MK2.cmd*' } |
            ForEach-Object { Stop-Process -Id $_.ProcessId -Force -ErrorAction SilentlyContinue }
    }
    # 켜고, 30초 안에 안 뜨면 작업을 끝내고 한 번 더 켠다. 그 전에는 시작 파일이 준비하는 중일 수 있다(보통 6초).
    foreach ($try in 1, 2) {
        Start-ScheduledTask -TaskName $TaskName -ErrorAction SilentlyContinue
        if (Wait-Until 30 { Test-Bot }) { break }
        Say "NOTE start $try did not bring the bot up" | Out-Host
        Stop-ScheduledTask -TaskName $TaskName -ErrorAction SilentlyContinue
        Start-Sleep -Milliseconds 500
    }
    if (-not (Test-Bot)) { return 'DOWN' }
    $healthy = Wait-Until 45 {
        (Test-Bot) -and $(try { (Invoke-WebRequest -UseBasicParsing 'http://localhost:8693/healthz' -TimeoutSec 3 -ErrorAction Stop).StatusCode -eq 200 } catch { $false })
    }
    if ($healthy) { 'UP' } else { 'DOWN' }
}

# 봇은 손대지 않았다. 부른 쪽도 0 이 아닌 종료 코드로 안다.
$reservationLost = $false
function Stop-Untouched([string]$Why) {
    Say "WHY $Why"
    Say $(if ($script:reservationLost) { 'RESULT=RESERVATION_LOST' } else { 'RESULT=UNTOUCHED' })
    exit 1
}

# 두 배포가 겹치면 서로의 예약을 지운다. 파일을 쥐고 있는 동안만 잠긴다(죽으면 저절로 풀린다).
if ($Action -in 'Stage', 'Swap') {
    try { $lock = New-Object IO.FileStream((Join-Path $Root 'deploy.lock'), 'OpenOrCreate', 'ReadWrite', 'None', 1, 'DeleteOnClose') }
    catch { Stop-Untouched "another deploy is running, or the folder is not writable: $($_.Exception.Message)" }
}

switch ($Action) {

    # 봇이 도는 동안 할 수 있는 준비를 모두 끝낸다: 새 exe 해시, 옛 exe 사본, 시작 경로.
    'Check' {
        if ((Get-Sha $newExe) -ne $Hash) { Stop-Untouched 'the uploaded exe does not match' }
        $start = Get-Content -LiteralPath (Join-Path $Root 'START-MK2.cmd') -Raw -ErrorAction SilentlyContinue
        if ($start -notmatch 'Apply-Staged-Update\.cmd' -or -not (Test-Path -LiteralPath (Join-Path $Root 'scripts\Apply-Staged-Update.cmd'))) {
            Stop-Untouched 'START-MK2.cmd does not apply staged builds on this PC'
        }
        # 작업이 다른 설치를 켜거나 다른 봇이 돌고 있으면, 바꾼 exe 가 아닌 것을 보고 「떴다」고 하게 된다.
        $starts = @((Get-ScheduledTask -TaskName $TaskName -ErrorAction SilentlyContinue).Actions | Where-Object { "$($_.Execute) $($_.Arguments)" -like "*$Root\START-MK2.cmd*" })
        if (-not $starts) { Stop-Untouched "scheduled task '$TaskName' is missing or does not run $Root\START-MK2.cmd" }
        $other = @(Get-Process mc-musicbot -ErrorAction SilentlyContinue | Where-Object { $_.Path -ne $exe })
        if ($other) { Stop-Untouched "another mc-musicbot is running: $($other[0].Path)" }
        # 번호 없는 예약은 도구가 만들지 않는다. 옛 Apply-Staged-Update.cmd 는 그런 것도 끼우므로 사람이 먼저 정리한다.
        if ((Test-Path -LiteralPath $next) -and -not (Test-Version (Get-Text $pending))) { Stop-Untouched "there is a staged exe without a version: $next" }
        Copy-Item -LiteralPath $exe -Destination $oldExe -ErrorAction SilentlyContinue
        $old = Get-Sha $oldExe
        if (-not $old -or $old -ne (Get-Sha $exe)) { Stop-Untouched 'could not keep a copy of the current exe' }
        # 되돌릴 때 이 번호로 예약하는데, 번호 모양이 아니면 시작 파일이 끼우지 않는다.
        if (-not (Test-Version (Get-Text $buildId))) { Stop-Untouched 'BUILD_ID.txt has no version, the current version is unknown' }
        Say 'RESULT=READY'
    }

    # 틀고 있던 곡이 끝나는 순간을 기다린다. 아무것도 안 틀고 있으면 바로 끝난다. 봇 로그를 읽기만 한다.
    'WaitSong' {
        $bot = Get-Process mc-musicbot -ErrorAction SilentlyContinue | Select-Object -First 1
        if (-not $bot) { Say 'RESULT=IDLE'; exit 0 }
        $songLine = 'T(\d\d:\d\d:\d\d).*(Streaming starting|Completed track) for guild (\d+)'
        $open = {
            param($day)
            $path = Join-Path $Root "data\logs\mc-musicbot-$($day.ToString('yyyyMMdd')).jsonl"
            try { New-Object IO.StreamReader([IO.File]::Open($path, 'Open', 'Read', 'ReadWrite, Delete')) } catch { $null }
        }
        # 서버마다 마지막 일이 「시작」이면 틀고 있는 것이다. 지금 봇이 켜지기 전의 줄은 뺀다.
        $playing = @{}
        $opened = 0
        $today = (Get-Date).Date
        $reader = $null
        foreach ($day in $today.AddDays(-1), $today) {
            if ($reader) { $reader.Dispose() }
            $reader = & $open $day
            if ($reader) { $opened++ }
            elseif (Test-Path (Join-Path $Root "data\logs\mc-musicbot-$($day.ToString('yyyyMMdd')).jsonl")) { Stop-Untouched 'the bot log cannot be read' }
            while ($reader -and $null -ne ($line = $reader.ReadLine())) {
                if ($line -match $songLine -and $day.Add([TimeSpan]$Matches[1]) -ge $bot.StartTime.AddSeconds(-1)) {
                    $playing[$Matches[3]] = $Matches[2] -eq 'Streaming starting'
                }
            }
        }
        # 봇은 켜질 때부터 로그를 적는다. 로그가 없으면 안 트는 것이 아니라 모르는 것이다.
        if (-not $opened) { Stop-Untouched 'there is no bot log' }
        if ($playing.Values -notcontains $true) { Say 'RESULT=IDLE'; exit 0 }
        $deadline = (Get-Date).AddMinutes($WaitMinutes)
        while ((Get-Date) -lt $deadline) {
            $line = if ($reader) { $reader.ReadLine() }
            if ($line -match $songLine) {
                # 쉬던 서버가 새로 트는 것은 곡이 끝난 것이 아니다.
                if ($playing[$Matches[3]]) { Say 'RESULT=SONG_CHANGED'; exit 0 }
                $playing[$Matches[3]] = $Matches[2] -eq 'Streaming starting'
            }
            if ($null -ne $line) { continue }
            if (-not $reader -or (Get-Date).Date -ne $today) {
                if ($reader) { $reader.Dispose() }
                $today = (Get-Date).Date
                $reader = & $open $today
            }
            Start-Sleep -Milliseconds 200
        }
        Stop-Untouched "no song ended within $WaitMinutes minutes"
    }

    'Stage' {
        try { Set-Reservation $newExe $Version } catch { Stop-Untouched $_.Exception.Message }
        Say 'RESULT=STAGED'
    }

    'Swap' {
        $oldHash = Get-Sha $oldExe
        $oldVersion = Get-Text $buildId
        # 기다리는 사이 봇이 껐다 켜져 다른 예약이 끼워졌으면 사본이 옛것이다.
        if (-not $oldHash -or -not $oldVersion -or $oldHash -ne (Get-Sha $exe)) { Stop-Untouched 'the copy is not the current build any more' }
        try { Set-Reservation $newExe $Version } catch { Stop-Untouched $_.Exception.Message }

        $clock = Get-Date
        $state = Restart-Bot
        $running = Get-Sha $exe
        Say "STATE $state SHA=$running"
        $back = $state -eq 'DOWN'
        if ($back) {
            Say "NOTE going back to $oldVersion"
            try { Set-Reservation $oldExe $oldVersion } catch { Say "NOTE $($_.Exception.Message)" }
            $state = Restart-Bot
            $running = Get-Sha $exe
            Say "STATE $state SHA=$running"
        }
        # OK_BUT: 새 빌드는 돌고 있지만 다 된 것은 아니다. 무엇인지는 WHY 줄에 있다.
        $result = if ($state -eq 'UP' -and $running -eq $Hash) { if ($back) { 'OK_BUT' } else { 'OK' } }
            # 예약이 쓰였는데 옛 빌드가 돌면 시작 파일이 먼저 되돌린 것이다.
            elseif ($state -eq 'UP' -and ($back -or -not (Test-Path -LiteralPath $next))) { 'ROLLED_BACK' }
            elseif ($state -eq 'UP') { 'OLD_STILL_IN_PLACE' }
            elseif ($state -eq 'STILL_RUNNING' -and -not $back) { 'STILL_RUNNING' }
            else { 'BOT_DOWN' }
        Say "DOWN_MS=$([int]((Get-Date) - $clock).TotalMilliseconds)"
        # 번호는 Apply-Staged-Update.cmd 가 적는다. 못 적었으면 한 번 더 적어 본다.
        if ($result -eq 'OK_BUT') { Say 'WHY the first start did not answer and going back failed; the new build came up on the next start' }
        $want = if ($result -like 'OK*') { $Version } elseif ($result -eq 'ROLLED_BACK') { $oldVersion }
        if ($want -and (Get-Text $buildId) -ne $want) {
            Set-Content -LiteralPath $buildId -Value $want -Encoding ascii -ErrorAction SilentlyContinue
            if ((Get-Text $buildId) -ne $want) {
                Say "WHY BUILD_ID.txt could not be written, put $want in it: $buildId"
                if ($result -eq 'OK') { $result = 'OK_BUT' }
            }
        }
        Say "RESULT=$result"
        if ($result -ne 'OK') { exit 1 }
    }
}
exit 0
