# 끊김을 최소로 줄이는 배포 (V3 §24).
#
#     1. 준비   — 새 exe 를 봇 PC 의 작업 폴더에 올리고 해시를 확인하고 옛 exe 를 복사해 둔다. 봇은 계속 돈다.
#     2. 기다림 — 곡이 끝나는 순간까지(아무것도 안 틀면 바로). 봇은 계속 돈다.
#     3. 교체   — 예약(`.next`)하고 봇을 껐다 켠다. 시작 파일의 Apply-Staged-Update.cmd 가 exe 를 바꾼다.
#                 새 빌드가 안 뜨면 옛 빌드를 같은 방법으로 되돌려 켠다.
# `-Stage` 는 1 뒤에 예약만 하고 끝낸다. 다음에 봇이 켜질 때 바뀐다.
#
# 봇 PC 에서 하는 일은 Deploy-Remote.ps1 에 있다. 단계마다 무엇이 실패할 수 있고 그때 어떻게 되는지: docs/DEPLOY-TOOL.md.
# 봇은 다음 기동에서 저장한 지점부터 이어서 튼다. 접속 중인 브라우저에는 미리 `server.restarting` 이 나간다.

[CmdletBinding()]
param(
    [Parameter(Mandatory = $true)][string]$LocalExe,
    # **버전은 반드시 준다.** 규칙이다 — 모든 빌드·배포에는 버전 번호와 패치노트가 있어야 한다.
    # 날짜 자동값을 쓰면 "무엇이 바뀐 배포인지"가 아무 데도 안 남는다.
    [Parameter(Mandatory = $true)][ValidatePattern('^v[0-9]+\.[0-9]+(\.[0-9]+)?$')][string]$Version,
    # 배포 대상은 호스트마다 다르다. 저장소에 개인 경로를 박지 않고 환경변수로 받는다.
    # 봇 호스트 PC 에서 한 번만: setx MUSICBOT_DEPLOY_REMOTE "<ssh 별칭>"
    #                            setx MUSICBOT_DEPLOY_ROOT   "<포터블 루트>"
    [string]$Remote  = $(if ($env:MUSICBOT_DEPLOY_REMOTE) { $env:MUSICBOT_DEPLOY_REMOTE } else { 'bot-host' }),
    [string]$Root    = $(if ($env:MUSICBOT_DEPLOY_ROOT) { $env:MUSICBOT_DEPLOY_ROOT } else { 'C:\musicbot-portable' }),
    [string]$TaskName = 'MusicBot Portable',
    [string]$ChangelogPath = "$PSScriptRoot\..\docs\CHANGELOG.md",
    # **돌고 있는 봇을 건드리지 않는다.** 새 exe 를 예약해 두기만 하고 끝낸다.
    # 다음에 봇이 꺼졌다 켜질 때 `Apply-Staged-Update.cmd` 가 알아서 갈아 끼운다.
    #
    # 준비된 빌드가 있다는 이유만으로 듣고 있는 사람의 노래를 끊을 이유는 없다.
    # 급한 고침이 아니면 이쪽이 기본이어야 한다.
    [switch]$Stage,
    # 곡이 끝나기를 기다리지 않고 바로 껐다 켠다(급할 때).
    [switch]$NoWait
)

$ErrorActionPreference = 'Stop'

# ── 규칙 검사: 이 버전의 패치노트가 있어야 배포한다 ────────────────────────
# 패치노트 없이 나간 빌드는 몇 주 뒤에 "이게 언제 뭐가 바뀐 거지"가 되고,
# 인앱 패치노트(§30)도 이 파일을 그대로 읽으므로 화면에서도 빈칸이 된다.
if (-not (Test-Path $ChangelogPath)) { throw "패치노트 파일이 없어요: $ChangelogPath" }
$changelog = [IO.File]::ReadAllText((Resolve-Path $ChangelogPath), [Text.Encoding]::UTF8)
# 줄 단위로 본다. 부분 문자열로 찾으면 `## v4.30` 만 있어도 `v4.3` 배포가 통과한다.
if ($changelog -notmatch "(?m)^##\s+$([Regex]::Escape($Version))(\s|$)") {
    throw @"
패치노트에 '## $Version' 항목이 없어요.
docs/CHANGELOG.md 맨 위에 이 버전 항목을 먼저 쓰고 다시 실행하세요.
(모든 빌드·배포에는 버전 번호와 패치노트가 있어야 한다 — 프로젝트 규칙)
"@
}
Write-Host "[deploy] 버전 $Version · 패치노트 확인됨"

if (-not (Test-Path $LocalExe)) { throw "빌드 결과가 없어요: $LocalExe" }

# ── 패치노트가 **exe 안에도** 들어 있는지 본다 ─────────────────────────────
#
# 위 검사는 디스크의 `docs/CHANGELOG.md` 를 본다. 그런데 화면이 보여 주는 것은
# `include_str!` 로 **exe 에 박힌 사본**이다(`mc-assets/src/lib.rs`). 패치노트를 쓰기
# 전에 빌드하면 이 둘이 어긋나는데, 예전에는 아무도 안 잡았다 — 배포는 통과하고
# 화면의 패치노트만 옛날 것으로 남았다(v4.61 에서 실제로 그랬다).
#
# 바이너리에서 `## <버전>` 을 직접 찾는다. 못 찾으면 **빌드를 다시 하라는 뜻**이다.
$needle = [Text.Encoding]::UTF8.GetBytes("## $Version")
$bytes = [IO.File]::ReadAllBytes((Resolve-Path $LocalExe))
$found = $false
$limit = $bytes.Length - $needle.Length
for ($i = 0; $i -le $limit; $i++) {
    if ($bytes[$i] -ne $needle[0]) { continue }
    $ok = $true
    for ($j = 1; $j -lt $needle.Length; $j++) {
        if ($bytes[$i + $j] -ne $needle[$j]) { $ok = $false; break }
    }
    if ($ok) { $found = $true; break }
}
if (-not $found) {
    throw @"
빌드된 exe 안에 '## $Version' 패치노트가 없어요.
docs/CHANGELOG.md 를 먼저 쓰고 **그다음에** 빌드하세요 — exe 는 빌드 시점의
패치노트를 통째로 품고 나가고, 화면은 그걸 읽습니다.
    cargo build --release
"@
}
Write-Host '[deploy] exe 안의 패치노트도 확인됨'
$localHash = (Get-FileHash $LocalExe -Algorithm SHA256).Hash
Write-Host "[deploy] 로컬 SHA256 $localHash"

$remoteScript = Join-Path $PSScriptRoot 'Deploy-Remote.ps1'
$scriptHash = (Get-FileHash $remoteScript -Algorithm SHA256).Hash
$work = "$Root\deploy-$((Get-Date).ToString('yyyyMMdd-HHmmss'))"
$workFwd = $work.Replace('\', '/')

function Invoke-Remote([string]$Script) {
    $encoded = [Convert]::ToBase64String([Text.Encoding]::Unicode.GetBytes(
        "`$ProgressPreference='SilentlyContinue'; [Console]::OutputEncoding=[Text.Encoding]::UTF8; $Script"))
    # 접속이 죽으면 1분 안에 안다. 원격 명령은 그래도 끝까지 돈다(실측).
    ssh -o BatchMode=yes -o ConnectTimeout=15 -o ServerAliveInterval=15 $Remote "powershell -NoProfile -OutputFormat Text -ExecutionPolicy Bypass -EncodedCommand $encoded"
}

# Deploy-Remote.ps1 의 한 단계를 부르고 `RESULT=` 값을 돌려준다. 접속이 끊겨 못 받았으면 빈 글.
function Invoke-Step([string]$Action) {
    $lines = @(Invoke-Remote "& '$work\deploy-remote.ps1' -Action $Action -Root '$Root' -Version '$Version' -Hash '$localHash' -TaskName '$TaskName'; exit `$LASTEXITCODE")
    Show-Lines $lines
    Get-Result $lines
}
function Show-Lines($Lines) { $Lines | Where-Object { "$_".Trim() } | ForEach-Object { Write-Host "[봇 PC] $_" } }
function Get-Result($Lines) { "$(@($Lines) -match '^RESULT=' | Select-Object -Last 1)".Trim() -replace '^RESULT=', '' }

$untouched = '봇은 그대로 돌고 있고 예약도 바뀌지 않았어요.'

# ── 1. 준비 ───────────────────────────────────────────────────────────────
Write-Host '[deploy] 새 exe 를 올리는 중 (봇은 계속 돌아요)'
$made = @(Invoke-Remote "if (Test-Path '$Root\bot-mk2\mc-musicbot.exe') { `$null = New-Item -ItemType Directory '$work' -ErrorAction Stop; 'MADE' }")
if ($made -notcontains 'MADE') { throw "봇 PC 에 작업 폴더를 못 만들었어요(접속·경로 확인). $untouched" }
scp -q -o BatchMode=yes $LocalExe "${Remote}:$workFwd/new.exe"
if ($LASTEXITCODE -ne 0) { throw "exe 를 다 올리지 못했어요. $untouched 남은 폴더: $work" }
scp -q -o BatchMode=yes $remoteScript "${Remote}:$workFwd/deploy-remote.ps1"
if ($LASTEXITCODE -ne 0) { throw "스크립트를 올리지 못했어요. $untouched 남은 폴더: $work" }
$sent = "$(Invoke-Remote "(Get-FileHash '$work\deploy-remote.ps1' -Algorithm SHA256).Hash" | Select-Object -Last 1)".Trim()
if ($sent -ne $scriptHash) { throw "올린 스크립트가 달라요. $untouched 남은 폴더: $work" }
if ((Invoke-Step 'Check') -ne 'READY') { throw "준비가 안 됐어요. $untouched 남은 폴더: $work" }

# ── 2. 기다림 ─────────────────────────────────────────────────────────────
# 교체와 따로 부른다. 기다리는 중에 이 창을 닫거나 접속이 끊겨도 봇 PC 에서는 아무 일도 안 일어난다.
# 그 대신 곡이 끝나고 2~3초 뒤에 봇이 내려간다(다시 접속하는 시간). 다음 곡은 앞부분에서 멈췄다가 이어진다.
if (-not $Stage -and -not $NoWait) {
    Write-Host '[deploy] 준비 끝. 곡이 끝나기를 기다려요 (지금 멈추면 아무것도 안 바뀌어요)'
    if ((Invoke-Step 'WaitSong') -notin 'SONG_CHANGED', 'IDLE') {
        throw "곡이 끝나는 때를 못 잡았어요. $untouched 바로 하려면 -NoWait 를 붙이세요. 남은 폴더: $work"
    }
}

# ── 3. 교체 (또는 예약만) ─────────────────────────────────────────────────
$action = if ($Stage) { 'Stage' } else { 'Swap' }
$result = Invoke-Step $action
if (-not $result) {
    # 접속만 끊겼다. 봇 PC 에서는 계속 돌고 있으니 남긴 기록을 읽는다. 가장 오래 걸려도 5분 안에 끝난다.
    Write-Host '[deploy] 접속이 끊겼어요. 봇 PC 에 남은 기록을 확인해요.'
    foreach ($try in 1..36) {
        $lines = @(Invoke-Remote "Get-Content -LiteralPath '$work\report.txt' -Encoding UTF8")
        # 앞 단계의 결과도 같은 파일에 있다.
        $result = Get-Result $lines
        if ($result -notin '', 'READY', 'IDLE', 'SONG_CHANGED') { Show-Lines $lines; break }
        $result = ''
        Start-Sleep -Seconds 10
    }
}

switch ($result) {
    'OK' { }
    'STAGED' { }
    'OK_BUT' { throw "$Version 은 돌고 있지만 다 되지는 않았어요. 이유는 위의 WHY 줄, 남은 폴더: $work" }
    'UNTOUCHED' { throw "바꾸지 못했어요. $untouched 이유는 위의 WHY 줄, 남은 폴더: $work" }
    'RESERVATION_LOST' { throw "바꾸지 못했어요. 봇은 그대로 돌고 있지만, 전에 해 둔 예약이 빠졌어요. 그 예약의 exe 와 번호: $work 의 held.next, held.txt" }
    'STILL_RUNNING' { throw "봇이 안 내려가서 그대로 뒀어요. $Version 은 예약돼 있어 다음에 켤 때 바뀌어요." }
    'OLD_STILL_IN_PLACE' { throw "봇은 켜져 있지만 옛 빌드예요. exe 를 바꾸지 못했어요. $Version 예약이 남아 있는지 확인하세요: $Root\bot-mk2" }
    'ROLLED_BACK' { throw "$Version 이 안 떠서 전 빌드로 되돌려 켰어요. 봇 로그를 확인하세요. 위에 WHY 줄이 있으면 그것도 하세요. 남은 폴더: $work" }
    'BOT_DOWN' { throw "봇이 꺼져 있거나 응답이 없어요! 되돌리기도 안 됐어요. 바로 봇 PC 에서 켜세요. 옛 exe: $work\old.exe 또는 $Root\bot-mk2" }
    default { throw "결과를 모르겠어요(접속 끊김). 봇이 켜져 있는지 바로 확인하세요. 기록: $work\report.txt" }
}

# 작업 폴더는 다음 배포에 영향이 없다. 못 지워도 알리기만 한다.
$cleaned = @(Invoke-Remote "Remove-Item -LiteralPath '$work' -Recurse -Force -ErrorAction SilentlyContinue; if (Test-Path '$work') { 'LEFT' }; 'CHECKED'")
if ($cleaned -notcontains 'CHECKED') { Write-Warning "작업 폴더를 지웠는지 확인하지 못했어요(접속 끊김). 남아 있으면 지우세요: $work" }
if ($cleaned -contains 'LEFT') { Write-Warning "작업 폴더를 못 지웠어요. 나중에 지우세요: $work" }
if ($Stage) { Write-Host "[deploy] 예약 완료 — 봇은 그대로 돌고 있어요. 다음에 껐다 켜면 $Version 로 바뀝니다." }
else { Write-Host "[deploy] 완료 — $Version" }
