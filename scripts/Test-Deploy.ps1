# 배포 도구 시험 — 진짜 Deploy-Seamless.ps1 · Deploy-Remote.ps1 · Apply-Staged-Update.cmd · START-MK2.cmd 를 임시 폴더에서
# 끝까지 돌린다. ssh·scp·예약 작업·봇 프로세스·healthz·시계만 가짜다. 어느 PC 의 봇도 건드리지 않는다.
#
#     powershell -NoProfile -ExecutionPolicy Bypass -File scripts\Test-Deploy.ps1            전부(나눠서 같이 돈다)
#     powershell -NoProfile -ExecutionPolicy Bypass -File scripts\Test-Deploy.ps1 -Only 7    하나만, 출력까지
[CmdletBinding()]
param(
    [int]$Only = -1,
    [int]$Part = -1,
    [int]$Parts = 8,
    # 다른 START-MK2.cmd · Apply-Staged-Update.cmd 로 돌려 본다(봇 PC 에 있는 옛것과도 맞는지). 이때 새 파일에만 있는 기동 시험은 뺀다.
    [string]$Launchers
)

$ErrorActionPreference = 'Stop'
[Console]::OutputEncoding = [Text.Encoding]::UTF8

if ($Only -lt 0 -and $Part -lt 0) {
    $runs = foreach ($n in 0..($Parts - 1)) {
        $out = Join-Path $env:TEMP "test-deploy-$PID-$n.txt"
        $p = Start-Process powershell -NoNewWindow -PassThru -RedirectStandardOutput $out -RedirectStandardError "$out.err" -ArgumentList `
            '-NoProfile', '-ExecutionPolicy', 'Bypass', '-File', "`"$PSCommandPath`"", '-Part', $n, '-Parts', $Parts, '-Launchers', "`"$Launchers`""
        $null = $p.Handle
        [pscustomobject]@{ P = $p; Out = $out }
    }
    $bad = 0
    foreach ($run in $runs) {
        $run.P.WaitForExit()
        if ($run.P.ExitCode -ne 0) { $bad++ }
        Get-Content $run.Out, "$($run.Out).err" -Encoding UTF8
        Remove-Item $run.Out, "$($run.Out).err"
    }
    if ($bad) { Write-Host '실패가 있어요'; exit 1 }
    Write-Host '모두 통과'
    exit 0
}

$cmdFrom = if ($Launchers) { (Resolve-Path $Launchers).Path } else { $PSScriptRoot }
$box = Join-Path $env:TEMP "test-deploy-box-$PID"
$root = "$box\root"
$state = "$box\state"
$null = New-Item -ItemType Directory $box
$changelog = "$box\CHANGELOG.md"
[IO.File]::WriteAllText($changelog, "## v9.02`r`n")
$new = "$box\new.exe"
[IO.File]::WriteAllText($new, 'NEW ## v9.02')

# ── 봇 PC 흉내 ──────────────────────────────────────────────────────────────
# 시계는 가짜다: Start-Sleep 이 시간을 앞으로 보내서 45초 기다림도 바로 끝난다. exe 글이 CRASH 로 시작하면 켜자마자 꺼지고
# SICK 이면 떠도 healthz 가 안 된다. @EXTRA@ 에 경우마다 다른 고장을 넣는다.
$stubs = @'
$S = '@STATE@'; $R = '@ROOT@'
$global:Now = [datetime]::Now
function Get-Date { $global:Now }
function Tick {}
function Start-Sleep { param([int]$Seconds, [int]$Milliseconds) $global:Now = $global:Now.AddSeconds($Seconds).AddMilliseconds($Milliseconds); Tick }
function Set-Bot([string]$To) { [IO.File]::WriteAllText("$S\bot", $To) }
function Read-Bot { [IO.File]::ReadAllText("$S\bot") }
function Get-Process {
    param($Name, $ErrorAction)
    if ((Test-Path "$R\data\SHUTDOWN.request") -and -not (Test-Path "$S\deaf")) { Set-Bot '' }
    if (Read-Bot) { [pscustomobject]@{ Id = 1; StartTime = [datetime]::Today; Path = $(if (Test-Path "$S\otherbot") { 'C:\other\mc-musicbot.exe' } else { "$R\bot-mk2\mc-musicbot.exe" }) } }
}
function Stop-Process { [CmdletBinding()] param([Parameter(ValueFromPipeline)]$InputObject, $Id, [switch]$Force) process { if (-not (Test-Path "$S\immortal")) { Set-Bot '' } else { Write-Error 'denied' } } }
function Get-ScheduledTask { [CmdletBinding()] param($TaskName) if (-not (Test-Path "$S\notask")) { [pscustomobject]@{ State = [IO.File]::ReadAllText("$S\task"); Actions = @([pscustomobject]@{ Execute = $(if (Test-Path "$S\othertask") { 'C:\other\START-MK2.cmd' } else { "$R\START-MK2.cmd" }); Arguments = $null }) } } }
function Stop-ScheduledTask { [CmdletBinding()] param($TaskName) Add-Content "$S\calls" 'stop'; if (-not (Test-Path "$S\stuck")) { [IO.File]::WriteAllText("$S\task", 'Ready') } }
function Start-ScheduledTask {
    [CmdletBinding()] param($TaskName)
    Add-Content "$S\calls" 'start'
    if ([IO.File]::ReadAllText("$S\task") -eq 'Running') { return }
    $refuse = [int][IO.File]::ReadAllText("$S\refuse")
    if ($refuse -gt 0) { [IO.File]::WriteAllText("$S\refuse", "$($refuse - 1)"); return }
    $null = cmd /c "`"$R\START-MK2.cmd`" 2>&1"
    if (-not (Test-Path "$R\launched")) { return }
    $body = [IO.File]::ReadAllText("$R\launched"); Remove-Item "$R\launched"
    if ($body -notlike 'CRASH*') { Set-Bot $body }
}
function Get-CimInstance { [CmdletBinding()] param($ClassName, $Filter) if (Test-Path "$S\stuck") { Remove-Item "$S\stuck"; [IO.File]::WriteAllText("$S\task", 'Ready') } }
function Invoke-WebRequest { [CmdletBinding()] param([switch]$UseBasicParsing, $Uri, $TimeoutSec) if ((Read-Bot) -and (Read-Bot) -notlike 'SICK*') { [pscustomobject]@{ StatusCode = 200 } } else { throw 'down' } }
@EXTRA@
'@

function global:ssh {
    $global:SshCount++
    if ($global:SshFail -and $global:SshFail -eq $global:SshCount) { $global:LASTEXITCODE = 255; return }
    $script = [Text.Encoding]::Unicode.GetString([Convert]::FromBase64String(($args[-1] -split ' ')[-1]))
    $file = "$box\ssh.ps1"
    $head = $stubs.Replace('@STATE@', $state).Replace('@ROOT@', $root).Replace('@EXTRA@', $global:Extra)
    [IO.File]::WriteAllText($file, "$head`r`n$script", (New-Object Text.UTF8Encoding($true)))
    $keep = $ErrorActionPreference
    $ErrorActionPreference = 'Continue'
    $lines = powershell -NoProfile -ExecutionPolicy Bypass -File $file 2>"$box\ssh.err"
    $ErrorActionPreference = $keep
    # 접속이 끊긴 흉내: 원격은 끝까지 돌았지만 출력은 못 받는다.
    if ($global:DropOn -and $script -match $global:DropOn) { $global:LASTEXITCODE = 255; return }
    $lines
}
function global:scp {
    $to = $args[-1] -replace '^fake:', ''
    if ($global:ScpFail -and $to -like $global:ScpFail) { [IO.File]::WriteAllText($to, 'half'); $global:LASTEXITCODE = 1; return }
    Copy-Item $args[-2] $to -Force
    if ($global:ScpSpoil -and $to -like $global:ScpSpoil) { [IO.File]::AppendAllText($to, ' ') }
    $global:LASTEXITCODE = 0
}
function global:Start-Sleep { param($Seconds, $Milliseconds) }

function Reset-Box {
    Remove-Item $root, $state -Recurse -Force -ErrorAction SilentlyContinue
    $null = New-Item -ItemType Directory "$root\bot-mk2", "$root\data\logs", "$root\scripts", "$root\bot", $state
    [IO.File]::WriteAllText("$root\bot-mk2\mc-musicbot.exe", 'OLD')
    [IO.File]::WriteAllText("$root\BUILD_ID.txt", 'v9.01')
    [IO.File]::WriteAllText("$root\bot\botsettings.json", '{}')
    # 「켜진 뒤 살아 있나」는 켜려 한 exe 의 글로 본다. 진짜 프로세스로 보는 시험은 맨 아래에 있다.
    $apply = [IO.File]::ReadAllText("$cmdFrom\Apply-Staged-Update.cmd") -replace '2>nul \(>>"%EXE%" \(call \)\)', 'findstr /b CRASH launched >nul 2>&1' -replace 'ping.exe" -n 11', 'ping.exe" -n 1'
    [IO.File]::WriteAllText("$root\scripts\Apply-Staged-Update.cmd", $apply)
    # 진짜 시작 파일에서 브라우저와 기다림을 빼고, 봇을 켜는 명령은 켤 exe 를 launched 로 복사하는 것으로 바꾼다.
    $cmd = [IO.File]::ReadAllText("$cmdFrom\START-MK2.cmd").Replace('start "MusicBot" bot-mk2\mc-musicbot.exe', 'copy /y bot-mk2\mc-musicbot.exe launched >nul 2>&1')
    $cmd = $cmd -replace '(?m)^start [^\r\n]*', 'REM' -replace '(?m)^(\s*)timeout [^\r\n]*', '$1REM'
    if ($cmd -notmatch 'launched' -or $cmd -match 'start "') { throw 'START-MK2.cmd 에서 봇을 켜는 줄을 못 찾음' }
    [IO.File]::WriteAllText("$root\START-MK2.cmd", $cmd)
    [IO.File]::WriteAllText("$state\bot", 'OLD')
    [IO.File]::WriteAllText("$state\task", 'Ready')
    [IO.File]::WriteAllText("$state\refuse", '0')
    [IO.File]::WriteAllText($new, 'NEW ## v9.02')
    $global:Extra = ''; $global:SshCount = 0; $global:SshFail = 0; $global:DropOn = ''; $global:ScpFail = ''; $global:ScpSpoil = ''
}
function Set-Staged([string]$Exe = 'EARLIER', [string]$Label = 'v9.00') {
    if ($Exe) { [IO.File]::WriteAllText("$root\bot-mk2\mc-musicbot.exe.next", $Exe) }
    [IO.File]::WriteAllText("$root\bot-mk2\PENDING_BUILD.txt", "$Label`r`n")
}
function Add-Log([string]$Text, [string]$Time = '00:00:05', [int]$Day = 0) {
    $date = [datetime]::Today.AddDays($Day)
    [IO.File]::AppendAllText("$root\data\logs\mc-musicbot-$($date.ToString('yyyyMMdd')).jsonl",
        "{`"timestamp`":`"$($date.ToString('yyyy-MM-dd'))T$Time.000+09:00`",`"level`":`"Info`",`"category`":`"Playback`",`"message`":`"$Text`"}`n")
}
# 특정 파일을 다루는 명령만 실패하게 한다.
function Get-Breaker([string]$Command, [string]$Match) {
    "function $Command { [CmdletBinding()] param([Parameter(ValueFromPipeline)]`$Value, [string[]]`$LiteralPath, `$Path, `$Destination, `$Encoding, [switch]`$Force, [switch]`$Recurse)
        if (`"`$LiteralPath|`$Path|`$Destination`" -like '$Match') { Write-Error 'locked'; return }
        Microsoft.PowerShell.Management\$Command @PSBoundParameters }"
}

$script:failed = 0
$script:number = 0
# Want: Throw(오류 글의 일부, 없으면 성공해야 함) · Exe(파일) · Bot(도는 것) · Id · Next · Note
function Test-Case([string]$Name, [scriptblock]$Setup, [hashtable]$Want, [string[]]$Flags = @('-NoWait'), [scriptblock]$Also) {
    $script:number++
    if ($Only -ge 0 -and $Only -ne $script:number) { return }
    if ($Only -lt 0 -and ($script:number % $Parts) -ne $Part) { return }
    Reset-Box
    . $Setup
    $call = @{ LocalExe = $new; Version = $(if ($Want.Version) { $Want.Version } else { 'v9.02' }); Remote = 'fake'; Root = $root; ChangelogPath = $changelog }
    foreach ($flag in $Flags) { $call[$flag.TrimStart('-')] = $true }
    $thrown = ''
    $said = @(try { & "$PSScriptRoot\Deploy-Seamless.ps1" @call 3>&1 6>&1 } catch { $thrown = $_.Exception.Message })
    $read = { param($path) if (Test-Path $path) { [IO.File]::ReadAllText($path).Trim() } else { '' } }
    $got = @{
        Exe = & $read "$root\bot-mk2\mc-musicbot.exe"; Bot = & $read "$state\bot"; Id = & $read "$root\BUILD_ID.txt"
        Next = & $read "$root\bot-mk2\mc-musicbot.exe.next"; Note = & $read "$root\bot-mk2\PENDING_BUILD.txt"
    }
    $wrong = @()
    foreach ($key in 'Exe', 'Bot', 'Id', 'Next', 'Note') {
        $expect = "$($Want[$key])"
        if ($Want.ContainsKey($key) -and $(if ($expect) { $got[$key] -notlike "$expect*" } else { $got[$key] })) { $wrong += "$key='$($got[$key])' (바람 '$expect')" }
    }
    if ($Want.Throw) { if ($thrown -notlike "*$($Want.Throw)*") { $wrong += "오류='$thrown' (바람 '$($Want.Throw)')" } } elseif ($thrown) { $wrong += "오류='$thrown'" }
    # 어느 경우든 지켜야 하는 것: 종료 요청이 남지 않고, 번호 없는 예약이 없다.
    if (Test-Path "$root\data\SHUTDOWN.request") { $wrong += '종료 요청이 남음' }
    if ($got.Next -and -not $got.Note -and -not $Want.NoLabel) { $wrong += '번호 없는 예약' }
    $left = @(Get-ChildItem $root -Directory -Filter 'deploy-*')
    if (-not $thrown -and $left -and -not $Want.Left) { $wrong += '작업 폴더가 남음' }
    if ($Also) { $wrong += @(. $Also) }
    if ($wrong) { $script:failed++; Write-Host "✗ $($script:number) $Name — $($wrong -join ' · ')" } else { Write-Host "✓ $($script:number) $Name" }
    if ($Only -ge 0) { $said | ForEach-Object { Write-Host "    $_" }; Write-Host "    오류: $thrown"; Get-Content "$box\ssh.err" -ErrorAction SilentlyContinue }
}

$same = @{ Exe = 'OLD'; Bot = 'OLD'; Id = 'v9.01'; Next = 'EARLIER'; Note = 'v9.00' }        # 아무것도 안 바뀜
$done = @{ Exe = 'NEW'; Bot = 'NEW'; Id = 'v9.02'; Next = ''; Note = '' }                    # 새 빌드가 돈다
$back = @{ Exe = 'OLD'; Bot = 'OLD'; Id = 'v9.01'; Next = ''; Note = '' }                    # 옛 빌드로 돌아왔다
function With([hashtable]$Base, [hashtable]$More) { $all = $Base.Clone(); foreach ($k in $More.Keys) { $all[$k] = $More[$k] }; $all }
$isUntouched = { if (Test-Path "$state\calls") { '예약 작업을 건드림' } }

# ── 준비 ────────────────────────────────────────────────────────────────────
Test-Case '접속이 안 됨' { Set-Staged; $global:SshFail = 1 } (With $same @{ Throw = '작업 폴더를 못 만들었어요' }) -Also $isUntouched
Test-Case 'exe 를 올리다 끊김' { Set-Staged; $global:ScpFail = '*new.exe' } (With $same @{ Throw = '다 올리지 못했어요' }) -Also $isUntouched
Test-Case '스크립트를 올리다 끊김' { Set-Staged; $global:ScpFail = '*.ps1' } (With $same @{ Throw = '스크립트를 올리지 못했어요' }) -Also $isUntouched
Test-Case '올린 exe 가 다름' { Set-Staged; $global:ScpSpoil = '*new.exe' } (With $same @{ Throw = '준비가 안 됐어요' }) -Also $isUntouched
Test-Case '올린 스크립트가 다름' { Set-Staged; $global:ScpSpoil = '*.ps1' } (With $same @{ Throw = '스크립트가 달라요' }) -Also $isUntouched
Test-Case '시작 파일이 예약을 안 끼움' { Set-Staged; [IO.File]::WriteAllText("$root\START-MK2.cmd", '@echo off') } (With $same @{ Throw = '준비가 안 됐어요' }) -Also $isUntouched
Test-Case '예약 작업이 없음' { Set-Staged; Set-Content "$state\notask" x } (With $same @{ Throw = '준비가 안 됐어요' }) -Also $isUntouched
Test-Case '옛 exe 를 복사할 수 없음' { Set-Staged; $global:Extra = Get-Breaker 'Copy-Item' '*old.exe*' } (With $same @{ Throw = '준비가 안 됐어요' }) -Also $isUntouched
Test-Case '준비 중 접속이 끊김' { Set-Staged; $global:DropOn = 'Action Check' } (With $same @{ Throw = '준비가 안 됐어요' }) -Also $isUntouched
Test-Case '패치노트가 없음' { Set-Staged } (With $same @{ Throw = "'## v9.03' 항목이 없어요"; Version = 'v9.03' }) -Also $isUntouched
Test-Case 'exe 안의 패치노트가 옛것' { Set-Staged; [IO.File]::WriteAllText($new, 'NEW ## v9.01') } (With $same @{ Throw = '패치노트가 없어요' }) -Also $isUntouched
Test-Case '예약 작업이 다른 설치를 켬' { Set-Staged; Set-Content "$state\othertask" x } (With $same @{ Throw = '준비가 안 됐어요' }) -Also $isUntouched
Test-Case '다른 폴더의 봇이 돌고 있음' { Set-Staged; Set-Content "$state\otherbot" x } (With $same @{ Throw = '준비가 안 됐어요' }) -Also $isUntouched
Test-Case '지금 버전을 모름' { Set-Staged; [IO.File]::WriteAllText("$root\BUILD_ID.txt", '') } (With $same @{ Throw = '준비가 안 됐어요'; Id = '' }) -Also $isUntouched
Test-Case '지금 번호가 번호 모양이 아님' { Set-Staged; [IO.File]::WriteAllText("$root\BUILD_ID.txt", 'v9.') } (With $same @{ Throw = '준비가 안 됐어요'; Id = 'v9.' }) -Also $isUntouched
Test-Case '예약의 번호가 번호 모양이 아님' { Set-Staged 'EARLIER' 'v9' } @{ Throw = '준비가 안 됐어요'; Exe = 'OLD'; Bot = 'OLD'; Next = 'EARLIER'; Note = 'v9' } -Also $isUntouched
Test-Case '번호 없는 예약이 남아 있음' { Set-Staged 'EARLIER' '' } @{ Throw = '준비가 안 됐어요'; Exe = 'OLD'; Bot = 'OLD'; Next = 'EARLIER'; Note = ''; NoLabel = $true } -Also $isUntouched

# ── 기다림 ──────────────────────────────────────────────────────────────────
$waited = { if ("$said" -notmatch $script:waitFor) { "기다림 결과가 $($script:waitFor) 가 아님" } }
Test-Case '곡이 끝나면 바꾼다' { $script:waitFor = 'SONG_CHANGED'; Add-Log 'Streaming starting for guild 1: file=a'
    $global:Extra = "function Tick { if (`$global:Now -gt [datetime]::Now.AddSeconds(60) -and -not (Test-Path '$state\sung')) { Set-Content '$state\sung' x; [IO.File]::AppendAllText((Get-ChildItem '$root\data\logs' | Select-Object -First 1).FullName, '{""timestamp"":""2026-01-01T00:01:00"",""message"":""Completed track for guild 1 (advanced).""}' + [char]10) } }" } $done -Flags @() -Also $waited
Test-Case '곡이 안 끝남' { Set-Staged; Add-Log 'Streaming starting for guild 1: file=a' } (With $same @{ Throw = '곡이 끝나는 때를 못 잡았어요' }) -Flags @() -Also $isUntouched
Test-Case '아무것도 안 틀고 있음' { $script:waitFor = 'IDLE'; Add-Log 'Streaming starting for guild 1: file=a'; Add-Log 'Completed track for guild 1 (advanced).' '00:00:09' } $done -Flags @() -Also $waited
Test-Case '봇이 다시 켜지기 전의 곡은 안 센다' { $script:waitFor = 'IDLE'; Add-Log 'Streaming starting for guild 1: file=a' '23:00:00' -1 } $done -Flags @() -Also $waited
Test-Case '봇이 꺼져 있으면 바로 켠다' { $script:waitFor = 'IDLE'; [IO.File]::WriteAllText("$state\bot", '') } $done -Flags @() -Also $waited
Test-Case '쉬던 서버가 트는 것은 곡 끝이 아님' { Set-Staged; Add-Log 'Streaming starting for guild 1: file=a'
    $global:Extra = "function Tick { if (`$global:Now -gt [datetime]::Now.AddSeconds(60) -and -not (Test-Path '$state\sung')) { Set-Content '$state\sung' x; [IO.File]::AppendAllText((Get-ChildItem '$root\data\logs' | Select-Object -First 1).FullName, '{""timestamp"":""2026-01-01T00:01:00"",""message"":""Streaming starting for guild 2: file=b""}' + [char]10) } }" } (With $same @{ Throw = '곡이 끝나는 때를 못 잡았어요' }) -Flags @() -Also { . $isUntouched; if (-not (Test-Path "$state\sung")) { '다른 서버의 줄을 안 적음' } }
Test-Case '봇은 도는데 로그가 없음' { Set-Staged } (With $same @{ Throw = '곡이 끝나는 때를 못 잡았어요' }) -Flags @() -Also $isUntouched
Test-Case '로그를 열 수 없음' { Set-Staged; Add-Log 'Streaming starting for guild 1: file=a'; $script:hold = [IO.File]::Open((Get-ChildItem "$root\data\logs")[0].FullName, 'Open', 'Read', 'None') } (With $same @{ Throw = '곡이 끝나는 때를 못 잡았어요' }) -Flags @() -Also { $script:hold.Dispose(); . $isUntouched }
Test-Case '기다리다 접속이 끊김' { Set-Staged; $global:DropOn = 'Action WaitSong' } (With $same @{ Throw = '곡이 끝나는 때를 못 잡았어요' }) -Flags @() -Also $isUntouched
Test-Case '기다리는 사이 다른 빌드로 바뀜' { $global:Extra = "if ([IO.File]::ReadAllText('$box\ssh.ps1') -match ('Action Sw' + 'ap')) { [IO.File]::WriteAllText('$root\bot-mk2\mc-musicbot.exe', 'OTHER') }" } @{ Throw = '바꾸지 못했어요'; Exe = 'OTHER'; Bot = 'OLD'; Next = ''; Note = '' } -Also $isUntouched

# ── 교체 ────────────────────────────────────────────────────────────────────
Test-Case '보통 배포' { } $done
Test-Case '전 예약이 있어도 새 빌드가 뜬다' { Set-Staged } $done
Test-Case '전 예약을 치울 수 없음' { Set-Staged; $global:Extra = Get-Breaker 'Move-Item' '*exe.next*held.next*' } (With $same @{ Throw = '바꾸지 못했어요' }) -Also $isUntouched
Test-Case '전 예약의 번호만 치울 수 없음' { Set-Staged; $global:Extra = Get-Breaker 'Move-Item' '*PENDING*held.txt*' } (With $same @{ Throw = '바꾸지 못했어요' }) -Also $isUntouched
Test-Case '번호를 적을 수 없음' { Set-Staged; $global:Extra = Get-Breaker 'Set-Content' '*PENDING*' } (With $same @{ Throw = '바꾸지 못했어요' }) -Also $isUntouched
Test-Case '새 exe 를 예약 자리에 못 놓음' { Set-Staged; $global:Extra = Get-Breaker 'Move-Item' '*new.exe*' } (With $same @{ Throw = '바꾸지 못했어요' }) -Also $isUntouched
Test-Case '전 예약을 돌려놓지도 못함' { Set-Staged; $global:Extra = (Get-Breaker 'Move-Item' '*new.exe*').Replace("'*new.exe*'", "'*new.exe*' -or `"`$LiteralPath`" -like '*held.next*'") } @{ Throw = '전에 해 둔 예약이 빠졌어요'; Exe = 'OLD'; Bot = 'OLD'; Id = 'v9.01'; Next = '' } -Also { . $isUntouched; if (-not (Get-ChildItem "$root\deploy-*\held.next")) { '전 예약 exe 가 없어짐' } }
Test-Case '다른 배포가 돌고 있음' { Set-Staged; $script:hold = New-Object IO.FileStream("$root\deploy.lock", 'OpenOrCreate', 'ReadWrite', 'None', 1, 'DeleteOnClose') } (With $same @{ Throw = '바꾸지 못했어요' }) -Also { $script:hold.Dispose(); . $isUntouched }
Test-Case '종료 부탁을 못 듣는 봇은 강제로 내린다' { Set-Content "$state\deaf" x } $done
Test-Case '봇이 끝내 안 내려감' { Set-Content "$state\deaf" x; Set-Content "$state\immortal" x } @{ Throw = '안 내려가서'; Exe = 'OLD'; Bot = 'OLD'; Id = 'v9.01'; Next = 'NEW'; Note = 'v9.02' } -Also $isUntouched
Test-Case '예약 작업이 실행 중으로 남음' { [IO.File]::WriteAllText("$state\task", 'Running') } $done
Test-Case '작업이 끝내지지 않아 시작용 창을 닫음' { [IO.File]::WriteAllText("$state\task", 'Running'); Set-Content "$state\stuck" x } $done
Test-Case '첫 시작이 거절됨' { [IO.File]::WriteAllText("$state\refuse", '1') } $done
Test-Case '시작 파일이 exe 를 못 바꿈' { $script:hold = [IO.File]::Open("$root\bot-mk2\mc-musicbot.exe", 'Open', 'Read', 'Read') } @{ Throw = '옛 빌드예요'; Exe = 'OLD'; Bot = 'OLD'; Id = 'v9.01'; Next = 'NEW'; Note = 'v9.02' } -Also { $script:hold.Dispose() }
Test-Case '새 빌드가 켜자마자 꺼짐' { [IO.File]::WriteAllText($new, 'CRASH ## v9.02') } (With $back @{ Throw = '되돌려 켰어요' })
Test-Case '새 빌드가 떠도 응답이 없음' { [IO.File]::WriteAllText($new, 'SICK ## v9.02') } (With $back @{ Throw = '되돌려 켰어요' })
Test-Case '되돌릴 예약도 못 함' { [IO.File]::WriteAllText($new, 'SICK ## v9.02'); $global:Extra = Get-Breaker 'Move-Item' '*old.exe*' } @{ Throw = '봇이 꺼져 있거나'; Bot = 'SICK' } -Also { if (-not (Get-ChildItem "$root\deploy-*\old.exe")) { '옛 exe 사본이 없음' } }
Test-Case '아예 켜지지 않음' { [IO.File]::WriteAllText("$state\refuse", '99') } @{ Throw = '봇이 꺼져 있거나'; Bot = '' }
Test-Case '번호를 못 적어도 봇은 켜짐' { Set-ItemProperty "$root\BUILD_ID.txt" IsReadOnly $true } @{ Throw = '다 되지는 않았어요'; Exe = 'NEW'; Bot = 'NEW'; Id = 'v9.01' } -Also { Set-ItemProperty "$root\BUILD_ID.txt" IsReadOnly $false; if ("$said" -notmatch 'WHY BUILD_ID.txt could not be written, put v9.02') { '이유가 없음' } }
Test-Case '번호를 못 적고 접속도 끊김' { Set-ItemProperty "$root\BUILD_ID.txt" IsReadOnly $true; $global:DropOn = 'Action Swap' } @{ Throw = '다 되지는 않았어요'; Exe = 'NEW'; Bot = 'NEW'; Id = 'v9.01' } -Also { Set-ItemProperty "$root\BUILD_ID.txt" IsReadOnly $false; if ("$said" -notmatch 'WHY BUILD_ID.txt could not be written, put v9.02') { '이유가 없음' } }
Test-Case '되돌릴 예약은 못 했지만 새 빌드가 다시 뜸' { [IO.File]::WriteAllText($new, 'SICK ## v9.02'); $global:Extra = (Get-Breaker 'Move-Item' '*old.exe*') + "`r`nfunction Invoke-WebRequest { if ((Get-Content '$state\calls') -and @(Get-Content '$state\calls' | Where-Object { `$_ -eq 'start' }).Count -ge 2) { [pscustomobject]@{ StatusCode = 200 } } else { throw 'down' } }" } @{ Throw = '다 되지는 않았어요'; Exe = 'SICK'; Bot = 'SICK'; Id = 'v9.02' } -Also { if ("$said" -notmatch 'WHY the first start did not answer and going back failed') { '이유가 없음' } }
Test-Case '교체 중 접속이 끊겨도 결과를 안다' { $global:DropOn = 'Action Swap' } $done
Test-Case '교체 중 끊겼고 되돌려졌음' { $global:DropOn = 'Action Swap'; [IO.File]::WriteAllText($new, 'CRASH ## v9.02') } (With $back @{ Throw = '되돌려 켰어요' })
Test-Case '교체를 부르기 전에 접속이 끊김' { $global:SshFail = 4 } @{ Throw = '결과를 모르겠어요'; Exe = 'OLD'; Bot = 'OLD'; Next = ''; Note = '' } -Also $isUntouched
Test-Case '끊긴 뒤 기록도 못 읽음' { $global:DropOn = 'Action Swap|report.txt' } @{ Throw = '결과를 모르겠어요'; Exe = 'NEW'; Bot = 'NEW' }
Test-Case '작업 폴더를 못 지움' { $global:Extra = Get-Breaker 'Remove-Item' '*deploy-????????-??????|*' } (With $done @{ Left = $true }) -Also { if ("$said" -notmatch '못 지웠어요') { '안 알림' } }
Test-Case '뒷정리 전에 접속이 끊김' { $global:SshFail = 5 } (With $done @{ Left = $true }) -Also { if ("$said" -notmatch '지웠는지 확인하지 못했어요') { '안 알림' } }

# ── 예약 배포와 다음 기동 ───────────────────────────────────────────────────
$reserved = @{ Exe = 'OLD'; Bot = 'OLD'; Id = 'v9.01'; Next = 'NEW'; Note = 'v9.02' }
Test-Case '예약 배포' { } $reserved -Flags '-Stage' -Also $isUntouched
Test-Case '예약을 새것으로 바꿈' { Set-Staged } $reserved -Flags '-Stage' -Also $isUntouched
Test-Case '새 예약에 실패하면 전 예약이 남음' { Set-Staged; $global:Extra = Get-Breaker 'Move-Item' '*new.exe*' } (With $same @{ Throw = '바꾸지 못했어요' }) -Flags '-Stage' -Also $isUntouched
Test-Case '예약 중 접속이 끊겨도 결과를 안다' { $global:DropOn = 'Action Stage' } $reserved -Flags '-Stage'

function Test-Boot([string]$Name, [scriptblock]$Setup, [string]$Exe, [string]$Id, [string]$Say, [int]$Code = 0, [switch]$NoBot, [switch]$OldToo) {
    if ($Launchers -and -not $OldToo) { return }
    $script:number++
    if ($Only -ge 0 -and $Only -ne $script:number) { return }
    if ($Only -lt 0 -and ($script:number % $Parts) -ne $Part) { return }
    Reset-Box
    $script:hold = $null
    . $Setup
    $keep = $ErrorActionPreference; $ErrorActionPreference = 'Continue'
    $out = "$(cmd /c "`"$root\START-MK2.cmd`" 2>&1")"
    $gotCode = $LASTEXITCODE
    $ErrorActionPreference = $keep
    if ($script:hold) { $script:hold.Dispose() }
    Set-ItemProperty "$root\BUILD_ID.txt" IsReadOnly $false
    # 켜진 exe 가 무엇인지 본다. 못 켰으면 켰다는 안내가 나오면 안 된다.
    $gotExe = if (Test-Path "$root\launched") { [IO.File]::ReadAllText("$root\launched") } else { '' }
    $gotId = [IO.File]::ReadAllText("$root\BUILD_ID.txt").Trim()
    $ok = $gotExe -eq $Exe -and $gotId -eq $Id -and $gotCode -eq $Code -and ($out -match 'MusicBot \(Rust') -eq (-not $NoBot) -and (-not $Say -or $out -match $Say)
    if ($ok) { Write-Host "✓ $($script:number) 기동: $Name" } else { $script:failed++; Write-Host "✗ $($script:number) 기동: $Name — exe=$gotExe id=$gotId 코드=$gotCode $out" }
}
Test-Boot '예약 없음' { } 'OLD' 'v9.01' -OldToo
Test-Boot '예약 있음' { Set-Staged } 'EARLIER' 'v9.00' 'Now running v9.00' -OldToo
Test-Boot '번호 파일이 없음' { Set-Staged; Remove-Item "$root\bot-mk2\PENDING_BUILD.txt" } 'OLD' 'v9.01' 'NOT applied' -Code 1
Test-Boot '번호가 빔' { Set-Staged 'EARLIER' " `r`n" } 'OLD' 'v9.01' 'NOT applied' -Code 1
Test-Boot '옛 exe 가 잠김' { Set-Staged; $script:hold = [IO.File]::Open("$root\bot-mk2\mc-musicbot.exe", 'Open', 'Read', 'Read') } 'OLD' 'v9.01' 'NOT applied' -Code 1
Test-Boot '새 exe 가 잠김' { Set-Staged; $script:hold = [IO.File]::Open("$root\bot-mk2\mc-musicbot.exe.next", 'Open', 'Read', 'Read') } 'OLD' 'v9.01' 'NOT applied' -Code 1
Test-Boot '번호를 못 적음' { Set-Staged; Set-ItemProperty "$root\BUILD_ID.txt" IsReadOnly $true } 'EARLIER' 'v9.01' 'BUILD_ID.txt could not be written' -Code 2
Test-Boot '번호만 있고 예약된 exe 가 없음' { Set-Staged '' } 'OLD' 'v9.01' 'did not finish.*NOT applied' -Code 1
Test-Boot '봇 exe 가 없음' { Remove-Item "$root\bot-mk2\mc-musicbot.exe" } '' 'v9.01' 'NOT running' -NoBot -Code 1
Test-Boot '봇 exe 를 켤 수 없음' { $script:hold = [IO.File]::Open("$root\bot-mk2\mc-musicbot.exe", 'Open', 'Read', 'None') } '' 'v9.01' 'NOT running' -NoBot -Code 1
Test-Boot '예약된 빌드가 켜자마자 꺼지면 옛 빌드를 켠다' { Set-Staged 'CRASH' } 'OLD' 'v9.01' 'did not stay up' -Code 1
Test-Boot '끼운 빌드가 바로 꺼졌는데 옛 빌드가 없음' { Set-Staged 'CRASH'; Remove-Item "$root\bot-mk2\mc-musicbot.exe" } 'CRASH' 'v9.00' 'no old build.*NOT running' -Code 1 -NoBot
Test-Boot '예약의 번호가 번호 모양이 아님' { Set-Staged 'EARLIER' 'garbage' } 'OLD' 'v9.01' 'NOT applied' -Code 1
# 새 exe 를 못 옮기고(잠김) 옛 exe 를 되돌리는 이동까지 실패하게 한다.
Test-Boot '끼우다 막히고 되돌리는 이동도 실패' { Set-Staged; $script:hold = [IO.File]::Open("$root\bot-mk2\mc-musicbot.exe.next", 'Open', 'Read', 'Read')
    $file = "$root\scripts\Apply-Staged-Update.cmd"; $text = [IO.File]::ReadAllText($file); $broken = $text.Replace('if exist "%PREV%" move /y "%PREV%" "%EXE%"', 'if exist "%PREV%" cmd /c exit 1')
    if ($broken -eq $text) { throw '되돌리는 줄을 못 찾음' }
    [IO.File]::WriteAllText($file, $broken) } 'OLD' 'v9.01' 'Rolling back.*NOT applied' -Code 1

# 모양이 조금만 달라도 끼우지 않고, 맞는 모양은 모두 끼운다.
Test-Boot '번호 모양의 경계' {
    foreach ($label in 'v5', 'v5.', 'v5..05', 'v.5', 'v5.05.', 'v5.0.1.2', '5.05', 'xv5.05', 'v5.05 x', 'v5.05.1', 'v10.123') {
        Reset-Box; Set-Staged 'EARLIER' $label
        $null = cmd /c "`"$root\scripts\Apply-Staged-Update.cmd`" 2>&1"
        $took = -not (Test-Path "$root\bot-mk2\mc-musicbot.exe.next")
        if ($took -ne ($label -in 'v5.05.1', 'v10.123')) { throw "번호 '$label' 의 결과가 다름: 끼움=$took" }
    }
    Reset-Box; Set-Staged 'EARLIER' 'v9.00.1' } 'EARLIER' 'v9.00.1' 'Now running v9.00.1'

# 진짜 프로세스로: 작은 exe 를 만들어 start 와 「살아 있나」 확인까지 그대로 돌린다. 이름만 바꿔 이 PC 에서 도는 봇과 섞이지 않게 한다.
function Test-RealBoot([string]$Name, [string]$Staged, [string]$Want, [string]$Id, [string]$Say) {
    if ($Launchers) { return }
    $script:number++
    if ($Only -ge 0 -and $Only -ne $script:number) { return }
    if ($Only -lt 0 -and ($script:number % $Parts) -ne $Part) { return }
    Reset-Box
    $image = "mc-testbot-$PID"
    foreach ($kind in 'Good', 'Next', 'Crash') {
        Add-Type -OutputAssembly "$box\$kind.exe" -OutputType WindowsApplication -TypeDefinition "public class $kind { public static int Main() { $(if ($kind -ne 'Crash') { 'System.Threading.Thread.Sleep(60000);' }) return 3; } }"
    }
    Copy-Item "$box\Good.exe" "$root\bot-mk2\$image.exe"
    Copy-Item "$box\$Staged.exe" "$root\bot-mk2\$image.exe.next"
    [IO.File]::WriteAllText("$root\bot-mk2\PENDING_BUILD.txt", "v9.02`r`n")
    Remove-Item "$root\bot-mk2\mc-musicbot.exe"
    foreach ($pair in @('START-MK2.cmd', "$root\START-MK2.cmd"), @('Apply-Staged-Update.cmd', "$root\scripts\Apply-Staged-Update.cmd")) {
        $text = [IO.File]::ReadAllText("$PSScriptRoot\$($pair[0])").Replace('mc-musicbot.exe', "$image.exe") -replace '(?m)^start "" [^\r\n]*', 'REM' -replace '(?m)^(\s*)timeout [^\r\n]*', '$1REM' -replace 'ping.exe" -n 11', 'ping.exe" -n 4'
        [IO.File]::WriteAllText($pair[1], $text)
    }
    # 켜진 exe 가 출력 손잡이를 물려받으므로 파일로 받는다.
    $p = Start-Process cmd -ArgumentList '/c', "`"`"$root\START-MK2.cmd`" > `"$box\boot.txt`" 2>&1`"" -WindowStyle Hidden -PassThru
    $null = $p.WaitForExit(30000)
    $up = @(Get-Process $image -ErrorAction SilentlyContinue)
    $same = $up -and (Get-FileHash $up[0].Path).Hash -eq (Get-FileHash "$box\$Want.exe").Hash
    $gotId = [IO.File]::ReadAllText("$root\BUILD_ID.txt").Trim()
    $up | Stop-Process -Force
    $up | ForEach-Object { $null = $_.WaitForExit(5000) }
    $out = Get-Content "$box\boot.txt" -Raw
    if ($up.Count -eq 1 -and $same -and $gotId -eq $Id -and $out -match $Say) { Write-Host "✓ $($script:number) 진짜 기동: $Name" }
    else { $script:failed++; Write-Host "✗ $($script:number) 진짜 기동: $Name — 프로세스=$($up.Count) 맞는 exe=$same id=$gotId $out" }
}
Test-RealBoot '예약된 빌드가 뜬다' 'Next' 'Next' 'v9.02' 'Now running v9.02'
Test-RealBoot '예약된 빌드가 바로 꺼지면 옛 빌드가 뜬다' 'Crash' 'Good' 'v9.01' 'did not stay up'

Remove-Item $box -Recurse -Force
if ($script:failed) { exit 1 }
