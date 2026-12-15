# mc-musicbot

Rust로 만든 셀프호스팅 디스코드 음악봇입니다. [serenity](https://github.com/serenity-rs/serenity) + [songbird](https://github.com/serenity-rs/songbird) 기반이고, **웹 관리자 패널**이 봇과 하나의 프로세스로 함께 돌아갑니다.

- 🎵 YouTube / YouTube Music / SoundCloud 재생 (`yt-dlp` + `ffmpeg`)
- 🔁 대기열 — 반복(없음/한곡/전체), 셔플, **자동추천(autoplay 라디오)**
- 🔎 디스코드 안에서 검색 후 골라 재생 (`/검색`, `/사클검색`)
- 🧠 다운로드 캐시(LRU) — 같은 곡은 다시 받지 않고 즉시 재생
- 🚫 차단 목록(제목/URL, 길드별·전역) · 📜 저장 플레이리스트(전역·길드)
- 🖥️ **웹 관리자** — 대시보드 · 재생설정 · 캐시 · 로그 · 차단목록 · 플레이리스트 · 비밀번호
- 🇰🇷 한국어 + 영어 슬래시 명령

---

## 기존 음악봇과 비교

대형 **호스티드** 음악봇(남의 서버에서 돌아가는 봇)들은 YouTube의 제재로 줄줄이 사라졌습니다 — Rythm·Groovy는 2021년 종료, Hydra는 2023년 음악 기능 제거. 호스티드 봇은 설치가 필요 없지만 **운영 주체가 언제든 닫을 수 있고**, 재생 요청이 제3자 서버를 거칩니다.

그래서 현실적인 비교 대상은 **셀프호스팅 오픈소스** 봇들(JMusicBot, Muse, FredBoat 등)입니다. 이들과 같은 진영에서, 이 봇의 위치는 다음과 같습니다.

| | **이 봇** | JMusicBot | Muse | FredBoat | 호스티드(Jockie 등) |
|---|---|---|---|---|---|
| 셀프호스팅 / 오픈소스 | ✅ / ✅ | ✅ / ✅ | ✅ / ✅ | ✅ / ✅ | ❌ / ❌ |
| 런타임 | **Rust 단일 실행파일** | Java(JVM) | Node.js(TS) | Java + Lavalink | — |
| 웹 관리자 패널 | ✅ **풀 패널** | ❌ (텍스트·DJ롤) | ❌ (슬래시+임베드) | 제한적 | 일부 프리미엄 대시보드 |
| 로컬 다운로드 캐시 | ✅ (LRU) | — | ✅ | — | — |
| 자동추천(라디오) | ✅ | — | — | — | 일부 |
| 소스 | YouTube/YTM/SoundCloud | YouTube/SC/Bandcamp/Twitch… | YouTube/Spotify→YT | YouTube/SC/Bandcamp | YouTube/Spotify/SC |
| 셧다운 리스크 | 없음(내가 운영) | 없음 | 없음 | 없음 | 있음(전례 다수) |

**이 봇만의 차별점**

- **Rust 단일 바이너리(~26MB).** JVM(JMusicBot·FredBoat)이나 Node 런타임이 필요 없고 메모리가 가볍습니다.
- **풀 웹 관리자 패널.** 대부분의 셀프호스트 봇은 명령/DJ롤 중심인데, 이 봇은 브라우저에서 재생설정·캐시 라이브러리·로그·차단목록·플레이리스트·비밀번호까지 관리합니다.
- **자동추천 + 로컬 캐시 내장.** 큐가 비면 라디오식으로 비슷한 곡을 이어주고, 받아둔 곡은 즉시 재생됩니다.
- **운영 안정성은 `yt-dlp`에 위임.** YouTube가 바뀌어 다운로드가 깨지면 `yt-dlp`만 업데이트하면 됩니다(다른 yt-dlp 기반 봇과 동일한 정비 모델).

> 공정을 위해: JMusicBot은 설치가 가장 간단하고 문서가 풍부합니다. Muse는 Spotify 링크를 YouTube로 자동 변환해줍니다. 이 봇은 그 둘이 없는 **웹 관리자 + 자동추천**을 단일 Rust 바이너리로 제공하는 쪽에 강점이 있습니다.

---

## 로컬 세팅 (단계별)

처음부터 끝까지 따라 하면 됩니다. 예시는 Windows 기준이며, Linux/macOS도 도구 설치 명령만 다릅니다.

### 1) Rust 설치

[rustup](https://rustup.rs/)으로 설치합니다.

```sh
# Windows: https://rustup.rs 에서 rustup-init.exe 실행
# Linux/macOS:
curl --proto '=https' --tlsv1.2 -sSf https://sh.rustup.rs | sh
```

설치 후 `cargo --version`이 나오면 됩니다. (edition 2024 → Rust 1.85 이상 권장)

### 2) ffmpeg 설치 (yt-dlp는 자동)

봇은 `ffmpeg`로 오디오를 디코딩합니다. `PATH`에 두거나 봇 옆 `tools/` 폴더에 넣으세요.

```sh
# Windows
winget install Gyan.FFmpeg          # 또는: scoop install ffmpeg
# Debian/Ubuntu
sudo apt install ffmpeg
# macOS
brew install ffmpeg
```

**`yt-dlp`는 직접 설치하지 않아도 됩니다.** 봇이 처음 켤 때 `yt-dlp`가 `PATH`/`tools/`에 없으면 **GitHub 최신 릴리스에서 `tools/`로 자동 다운로드**하고, 봇이 받은 yt-dlp는 **하루 1회 자동 업데이트**(`yt-dlp -U`)합니다. (YouTube 변경으로 인한 다운로드 실패를 예방 — 웹 설정에서 끌 수 있고, 직접 설치한 `PATH`/시스템 yt-dlp는 건드리지 않습니다.)

> 미리 깔고 싶으면 `winget install yt-dlp.yt-dlp` / `pip install -U yt-dlp` / `brew install yt-dlp`도 됩니다.

### 3) 디스코드 봇 만들기 (토큰 + 인텐트 + 초대)

1. [Discord Developer Portal](https://discord.com/developers/applications) → **New Application** 생성.
2. 좌측 **Bot** 탭 → **Reset Token** → **토큰 복사**(한 번만 보임, 안전하게 보관).
3. 같은 **Bot** 탭에서 **Privileged Gateway Intents** 활성화:
   - **MESSAGE CONTENT INTENT** ✅
   - **SERVER MEMBERS INTENT** ✅
4. 좌측 **OAuth2 → URL Generator**:
   - Scopes: **`bot`** + **`applications.commands`**
   - Bot Permissions: **Connect**, **Speak**, **Send Messages**, **Embed Links**, **Read Message History** (Use Slash Commands 포함)
   - 생성된 URL로 봇을 내 서버에 초대.

### 4) 소스 받고 빌드

> ⚠️ **반드시 `git clone`으로 받으세요.** GitHub "Download ZIP"으로 받으면 git 이력이 없어 나중에 업데이트(`update-and-run` = `git pull`)가 동작하지 않습니다.

```sh
git clone https://github.com/machamy/mc-musicbot.git
cd mc-musicbot
cargo build --release
```

결과물: `target/release/mc-musicbot` (Windows는 `mc-musicbot.exe`).

### 5) 설정 파일 만들기

샘플을 복사해 토큰을 채웁니다.

```sh
cp botsettings.sample.json botsettings.json
```

```json
{
  "token": "3단계에서_복사한_봇_토큰",
  "dataRoot": ".musicbot-data",
  "toolsRoot": "tools"
}
```

| 필드 | 기본값 | 설명 |
|------|--------|------|
| `token` | — | 디스코드 봇 토큰 (**필수**) |
| `dataRoot` | `.musicbot-data` | DB·캐시·로그·웹 비밀번호 해시 저장 위치(설정 파일 기준 상대경로) |
| `toolsRoot` | `tools` | `ffmpeg`/`yt-dlp`를 먼저 찾을 폴더(없으면 `PATH` 탐색) |
| `ytDlpPath` / `ffmpegPath` | 자동 | 도구 경로 직접 지정 |
| `registerGuildId` | — | 슬래시 명령을 특정 길드에 **즉시** 등록(전역은 최대 1시간) |
| `botOwnerUserId` | — | 전역 플레이리스트 소유자 |

> `botsettings.json`은 `.gitignore` 대상이라 커밋되지 않습니다. 봇은 실행파일 옆 → `../bot/` → `../` → 현재 디렉터리 순으로 이 파일을 찾습니다.
>
> **명령이 바로 안 뜨면**: 전역 등록은 디스코드 반영까지 최대 1시간 걸립니다. 테스트 중엔 `registerGuildId`에 서버 ID를 넣으면 즉시 등록됩니다.
>
> **YouTube 쿠키는 필수가 아닙니다.** yt-dlp는 기본적으로 **쿠키 없이(공개 접근)** 동작하고, 봇은 *브라우저 쿠키 → 쿠키 파일 → 공개 접근* 순으로 시도해 대부분 공개 접근만으로 재생됩니다. 연령제한·지역제한·회원전용 영상이거나 YouTube가 봇으로 의심해 막을 때만 쿠키가 도움이 되며, 그땐 **웹 관리자 → 재생 설정**에서 "선호 브라우저 프로필"(예: `chrome` / `edge`) 또는 "쿠키 파일 경로"(Netscape 형식)를 지정하면 됩니다.

### 6) 실행

직접 실행:

```sh
./target/release/mc-musicbot      # Windows: target\release\mc-musicbot.exe
```

또는 편의 스크립트로 — **그냥 시작** vs **업데이트 후 시작** 두 가지를 둡니다:

| 목적 | Windows | Linux/macOS |
|------|---------|-------------|
| 그냥 시작 (업데이트 확인 X) | `scripts\run.cmd` | `scripts/run.sh` |
| 최신 받아서 시작 (`git pull`→재빌드→시작) | `scripts\update-and-run.cmd` | `scripts/update-and-run.sh` |

콘솔에 `Registered N slash commands` / `Discord bot connected as ...`가 뜨면 성공입니다.

> **봇 업데이트 = 소스 갱신 후 재빌드**입니다. `update-and-run`이 `git pull` + `cargo build --release`를 해줍니다. (자동 정기 업데이트는 없음 — 셀프호스팅이라 직접 갱신합니다. 단, **`yt-dlp`는 봇이 자동으로 최신 유지**합니다.)

### 7) 웹 관리자 — 최초 비밀번호 설정

웹 관리자는 기본 `http://0.0.0.0:8693`에서 동작합니다(`MUSICBOT_WEB_URLS`로 변경 가능).

처음엔 **비밀번호가 없습니다.** 봇이 돌아가는 **그 PC에서** `http://localhost:8693`에 접속하면 설정 페이지가 떠 비밀번호를 정합니다. **보안상 최초 설정은 localhost(같은 PC)에서만** 가능합니다. 이후엔 어디서든 로그인하고, 사이드바 **비밀번호 변경**에서 바꿉니다.

> 운영 시 `MUSICBOT_WEB_PASSWORD` 환경변수로 비밀번호를 고정할 수도 있습니다(저장값보다 우선).

### 8) 외부 노출(선택)

집 밖에서 웹 관리자에 접속하려면 `8693` 포트를 직접 열기보다 **Cloudflare Tunnel**이나 리버스 프록시 뒤에 두고, 가능하면 별도 인증(Access 등)을 한 겹 더 두는 것을 권장합니다. 봇 자체의 비밀번호는 그 안쪽의 방어선입니다.

**관리자 패널과 웹 리모컨을 서로 다른 도메인으로 갈라놓고 싶다면** 호스트명 두 개를 환경변수로 줍니다.

```
MUSICBOT_ADMIN_HOST=musicbot.example.com    # 운영 패널. Access 등으로 한 겹 더 막는 곳
MUSICBOT_REMOTE_HOST=music.example.com      # 웹 리모컨. Discord 로그인만으로 들어오는 곳
```

이걸 주면 리모컨 도메인에서는 `/music/*`와 `/healthz` 외의 모든 경로가 404가 됩니다. **주지 않으면 분리가 꺼져서 한 호스트에서 관리자 화면까지 전부 열립니다** — 리모컨을 외부에 공개할 거라면 반드시 설정하세요.

### 9) 환경변수와 `.env`

Discord OAuth, 공개 주소, 호스트 분리처럼 **설치마다 달라지는 값**은 전부 환경변수입니다. `.env.sample`을 복사해 쓰면 됩니다.

```bash
cp .env.sample .env      # Windows: copy .env.sample .env
```

봇은 `botsettings.json`과 같은 자리에서 `.env`를 찾습니다(exe 폴더 → `exe/../bot` → exe 상위 → 현재 폴더). 없으면 그냥 넘어갑니다.

**이미 설정된 환경변수는 `.env`가 덮지 않습니다.** 포터블 배포는 `START-MK2.cmd`가 `bot\remote.env.cmd`를 먼저 읽으므로 그쪽이 이깁니다. `.env`는 직접 빌드해서 돌릴 때 쓰세요. 어느 파일이 읽혔는지는 기동 로그의 `환경변수 파일을 읽었습니다:` 줄로 확인합니다.

> 봇 토큰은 `.env`가 아니라 `botsettings.json`의 `token` 필드입니다.
>
> **`.env`는 절대 커밋하지 마세요.** 이미 `.gitignore`에 있지만, 포크해서 쓸 때 `git add -f`나 다른 이름으로 복사해 올리는 실수가 잦습니다. 키가 한 번 공개 저장소에 올라가면 지워도 이력에 남으니, 그때는 키를 새로 발급하세요.

### 10) (선택) YouTube Data API 키 — 웹 리모컨 검색용

포크해서 직접 돌린다면 **YouTube Data API 키는 각자 발급**해야 합니다. 키는 프로젝트(Google Cloud)마다 하루 할당량이 따로라, 남의 키를 같이 쓰면 금방 바닥납니다.

**키가 하는 일.** 웹 리모컨의 검색창(YouTube/YouTube Music)이 봇 PC를 거치지 않고 **브라우저에서 직접** YouTube를 검색합니다(`search.list` 한 번 + 길이를 알아내는 `videos.list` 한 번). 키가 없어도 봇은 돌아갑니다 — 그때는 봇 PC의 `yt-dlp`가 검색하고, 브라우저 검색이 실패해도(할당량 초과 등) 조용히 그쪽으로 넘어갑니다. 링크 붙여넣기와 디스코드의 `/검색`은 키와 상관없이 `yt-dlp`로 동작합니다.

**발급 방법 요약**

1. [Google Cloud 콘솔](https://console.cloud.google.com/)에서 프로젝트를 하나 만듭니다.
2. **API 및 서비스 → 라이브러리**에서 **YouTube Data API v3**를 찾아 **사용 설정**합니다.
3. **API 및 서비스 → 사용자 인증 정보 → 사용자 인증 정보 만들기 → API 키**로 키를 만듭니다.
4. **키를 꼭 제한하세요.** 이 키는 리모컨 페이지에 그대로 실려 **브라우저로 나가는 값**입니다.
   - 애플리케이션 제한: **웹사이트(HTTP 리퍼러)** — 리모컨 주소, 예: `https://music.example.com/*`
   - API 제한: **YouTube Data API v3**만

**하루 할당량** ([공식 문서](https://developers.google.com/youtube/v3/getting-started#quota) · [비용 표](https://developers.google.com/youtube/v3/determine_quota_cost), 2026-12-15 확인)

| 항목 | 기본값 |
|------|--------|
| `search.list` | **하루 100회**(별도 할당, 호출당 1) |
| 그 밖의 엔드포인트 합계 | 하루 10,000단위 (`videos.list`는 호출당 1단위) |
| 초기화 | 매일 태평양 시간(PT) 자정 |

리모컨 검색 한 번이 `search.list` 1회를 쓰므로, **그 키로 하는 검색은 모든 사용자를 합쳐 하루 약 100번**이 상한입니다. 넘으면 그날은 봇 PC 검색으로 넘어갑니다. 기본값은 Google이 바꿀 수 있으니 위 문서에서 다시 확인하세요(늘리려면 콘솔에서 할당량 증설을 신청).

**키 넣는 법** — 둘 중 하나입니다. 봇은 기동할 때 읽습니다(`crates/mc-app/src/web/remote.rs`의 `RemoteAuthConfig::load`).

1. **운영 패널 `/botsettings`의 OAuth 설정 칸**에 넣고 저장 → `<dataRoot>/remote-oauth.json`의 `youtubeApiKey`에 저장됩니다.
2. **`.env`(또는 환경변수)의 `MUSICBOT_YOUTUBE_API_KEY`**

```bash
MUSICBOT_YOUTUBE_API_KEY=여기에_키
```

> ⚠️ **우선순위가 "필드 단위"가 아닙니다.** `<dataRoot>/remote-oauth.json` **파일이 있기만 하면** 환경변수를 아예 보지 않습니다 — 그 파일에 `youtubeApiKey`가 비어 있어도 `MUSICBOT_YOUTUBE_API_KEY`로 넘어가지 않습니다(Discord OAuth 값들도 마찬가지). 운영 패널에서 OAuth 설정을 한 번이라도 저장했다면 키도 운영 패널에서 넣으세요. 파일이 없을 때만 `.env`/환경변수 값이 쓰입니다.
>
> `remote-oauth.json`도 `.gitignore` 대상입니다. 둘 다 커밋하지 마세요.

---

## 슬래시 명령

재생/대기열: `/재생` `/바로재생` `/검색` `/사클검색` `/대기열` `/현재곡` `/스킵` `/지정스킵` `/정지` `/나가기` `/일시정지` `/재개` `/이동시간` `/이전곡` `/다시재생`

대기열 편집: `/이동` `/제거` `/큐비우기` `/셔플` `/반복`

설정/정보: `/볼륨` `/평준화` `/자동추천` `/플레이리스트` `/상태`

영어 별칭(`/play`, `/queue`, `/leave`, `/status` …)도 모두 동작합니다.

---

## 전체 기능

**재생 / 소스**
- YouTube · YouTube Music · SoundCloud (`yt-dlp` + `ffmpeg`)
- URL 직접 재생, 플레이리스트·앨범 URL은 펼쳐서 대기열에 추가
- 디스코드 안 검색(`/검색`=YouTube, `/사클검색`=SoundCloud) 후 셀렉트 메뉴로 골라 재생
- 특정 시간으로 이동(`/이동시간`), 다시재생, 이전곡
- 곡 추가/검색 응답에 ✖ 취소 버튼, 제목은 원본 URL 하이퍼링크

**대기열**
- 반복: 없음 / 한곡 / 전체(큐 전체 루프)
- 셔플, 순서 이동(`/이동`), 제거(`/제거`), 비우기(`/큐비우기`), 지정 순번으로 점프(`/지정스킵`)
- 현재곡 카드(진행바·썸네일·다음곡)와 재생 컨트롤 버튼

**자동추천(라디오)** — 아래 [작동 방식](#자동추천라디오-작동-방식) 참고

**오디오 / 품질**
- 볼륨 0–200% (전역 + 길드별 override), 음량 평준화
- 송출 비트레이트 설정
- 끊김 방지: 스톨 워치독(10초 멈춤 감지) + 위치 보존 자동 이어재생
- 인트로/아웃트로 제거 (SponsorBlock, 선택)

**캐시**
- 받은 곡 로컬 LRU 캐시 → 같은 곡은 다시 안 받고 즉시 재생, 용량 한도 자동 정리

**운영 / 관리**
- 차단 목록(제목·URL, 길드/전역), 저장 플레이리스트(전역/길드)
- 빈 음성 채널 자동 퇴장 정책(없음/정지/퇴장 + 지연)
- 곡 시작 알림 카드
- **yt-dlp 자동 다운로드 + 하루 1회 자동 업데이트**
- 웹 관리자 패널(아래), 최초 비밀번호 설정(localhost) + 변경
- 한국어 + 영어 명령, 길드 즉시 등록(`registerGuildId`) 옵션

---

## 자동추천(라디오) 작동 방식

`/자동추천 켜기`(또는 웹의 "자동추천 기본값")를 켜면 **대기열이 비어도 비슷한 곡을 라디오처럼 계속 이어 줍니다.** 동작은 다음과 같습니다.

1. **시드(seed) 선정** — 길드 설정의 방식대로 고릅니다. "최근 튼 곡"이면 지금 나오는 곡(없으면 최근 곡), "기준 곡"이면 등록해 둔 곡, "차트·재생목록"이면 고른 목록의 곡입니다.
2. **후보 수집** (순서대로 시도):
   1. **공급자 라디오 믹스** — YouTube `RD`(라디오) · YouTube Music `RDAMVM` · SoundCloud `/recommended` 스테이션을 `yt-dlp`로 펼쳐 후보를 모읍니다.
   2. **제목+아티스트 검색** — 라디오가 비면 시드의 제목·아티스트로 검색합니다.
   3. **최후 보루** — 그래도 없으면 모은 후보 중 시드가 아닌 곡 아무거나.
3. **거르기**:
   - **최근 25곡 + 현재/대기열 곡 제외** — 같은 곡이 금방 다시 나오지 않게 합니다.
   - **차단 목록**에 걸리면 건너뜁니다.
   - **10분(600초) 초과 영상 제외** — 보통 믹스·루프·긴 라이브라 "노래가 아닌" 경우가 많아 거릅니다.
   - 통과하는 곡이 나올 때까지 **최대 8회 재시도**하고, 매 시도를 로그로 남깁니다.
4. **미리 받아두기(preview)** — 현재 곡이 재생되는 동안 **다음 추천 후보를 미리 골라 캐시에 받아 둡니다.** 그래서 곡이 끝나면 **끊김 없이 즉시** 다음 곡이 시작됩니다.

자동추천을 끄면 대기열에 남은 곡만 재생하고, 큐가 비면 멈춥니다. (반복 모드가 켜져 있으면 자동추천 대신 반복이 우선합니다.)

### 흐름 보정 (선택 · AI 필터, 기본 꺼짐)

**문제.** "최근 튼 곡" 방식은 지금 나오는 곡을 시드로 씁니다. 그 곡도 자동추천이 고른 곡이라, 몇 시간 틀어 두면 시드가 조금씩 옆으로 미끄러져 **처음 분위기와 동떨어진 곡**(다른 나라·다른 장르)이 나오기 시작합니다. 라디오 후보는 매번 "지금 곡과 비슷한 것"이라 엔진 혼자서는 이 미끄러짐을 알 수 없습니다.

**동작.** 켜 두면 추천 한 번마다 후보 묶음을 Anthropic의 싼 모델 **`claude-haiku-5-5`**에 **딱 한 번** 보내, 이번 세션의 **기준 곡**과 분위기·언어·장르가 확실히 어긋나는 후보만 뺀 뒤 평소 규칙(정책·쿨다운·감쇠)대로 고릅니다.

- **기준 곡** = 사람이 고른 곡. 지금 곡·대기열 중 사람이 넣은 곡, 그리고 최근 12시간 안에 사람이 고른 재생 기록에서 최대 5곡. 사람이 고른 곡이 없으면 "기준 곡"·"차트·재생목록" 방식은 그 목록을 기준으로 쓰고, "최근 튼 곡" 방식은 필터를 건너뜁니다.
- **보내는 것** = 곡 제목·아티스트(한 줄 80자까지)뿐입니다. 재생 중·대기열·`이 곡 말고`·10분 넘는 곡처럼 어차피 못 뽑히는 곡은 빼고, 앞쪽(유사도 상위) **최대 30곡**만 보냅니다. 심사를 받았으면 통과한 곡만 남깁니다.
- **실패해도 재생은 안 멈춥니다.** 키가 없거나, API 오류·6초 초과·이상한 답이 오거나, 전부 빼라는 답이 오면 **필터 없이 지금 동작 그대로** 고릅니다. 같은 추천 안에서 재시도할 때는 다시 부르지 않습니다.
- 운영 로그의 `Autoplay` 줄에 `흐름 보정 필터: 후보 N곡 중 M곡을 남겼어요 … 뺀 곡: …` 가 찍힙니다.

**켜는 법** (`.env` 또는 환경변수, 기동할 때 읽음)

```bash
MUSICBOT_AUTOPLAY_AI_FILTER=1
```

API 키는 **키 파일이나 환경변수로만** 받습니다. 위에서부터 먼저 찾은 것을 씁니다.

1. `MUSICBOT_ANTHROPIC_API_KEY_FILE`이 가리키는 파일 (없으면 기본 경로 `<dataRoot>/anthropic-api-key.secret`) — 파일 안에 키만 한 줄로
2. 환경변수 `ANTHROPIC_API_KEY`

키는 [Claude Console](https://platform.claude.com/)에서 발급합니다. 기동 로그에 `자동추천 AI 필터: 켜짐 (claude-haiku-5-5, 키 파일 …)` 이 보이면 켜진 것입니다(키 값은 찍지 않습니다). 키 파일·`.env`는 커밋하지 마세요(`*.secret`, `.env`, `.musicbot-data/`는 `.gitignore` 대상).

**예상 비용** — 가격은 [Anthropic 공식 가격표](https://platform.claude.com/docs/en/about-claude/pricing) 기준(2026-12-15 확인): Claude Haiku 5.5, 프롬프트 10만 토큰 이하 **입력 $0.10 / 출력 $0.50 (100만 토큰당)**.

| 가정 | 값 |
|------|-----|
| 호출 1회 입력 | 약 1,500토큰 (지시문 + 기준 곡 5 + 후보 30, 한·일 제목은 토큰이 많이 듦) |
| 호출 1회 출력 | 약 200토큰 이하 (번호 목록 JSON, effort `low`) |
| 호출 1회 비용 | 약 $0.00025 (입력 $0.00015 + 출력 $0.0001) |
| 호출 횟수 | 자동추천 1곡당 약 1회 (`🎲 다시 뽑기`·`이 곡 말고`를 누르면 그만큼 더) |

| 사용량 | 월 호출 | 월 비용(추정) |
|--------|--------|----------|
| 하루 4시간 자동 재생 × 시간당 15곡 × 30일 | 약 1,800회 | **약 $0.45** |
| 하루 12시간 × 시간당 15곡 × 30일 | 약 5,400회 | 약 $1.35 |

실제 토큰 수는 제목 길이·언어에 따라 달라집니다. 정확한 사용량은 Claude Console의 사용량 화면에서 확인하세요.

## 음성 비서 내부 API (선택 · 기본 꺼짐)

같은 PC에서 도는 음성 비서가 "○○ 틀어 줘" 를 받아 곡을 대기열에 넣을 때 쓰는 내부 API입니다. 웹(`0.0.0.0:8693`)·터널과 섞지 않고 **`127.0.0.1` 에만 따로 리스너를 엽니다.**

**켜는 법**

1. 키 파일 `<dataRoot>/voice-api-key.secret` 에 32바이트 이상 무작위 문자열을 한 줄로 넣습니다(경로는 `MUSICBOT_VOICE_API_KEY_FILE` 로 바꿀 수 있음). 음성 비서도 같은 키를 씁니다.
2. 허용 사용자 목록 `<dataRoot>/voice-api-allow.json` (경로: `MUSICBOT_VOICE_API_ALLOW_FILE`). **요청마다 다시 읽어서** 고치면 재시작 없이 바로 먹습니다. 없거나 깨졌으면 전부 거부합니다.
   ```json
   { "guilds": { "<guild_id>": ["<user_id>", "<user_id>"] } }
   ```
3. `MUSICBOT_VOICE_API=1` (포트는 `MUSICBOT_VOICE_API_PORT`, 기본 `8696`) 로 기동합니다. 기동 로그에 `음성 비서 내부 API: 켜짐 (http://127.0.0.1:8696/internal/voice/play, 루프백 전용)` 이 보이면 켜진 것입니다. 키 값은 찍지 않습니다.

**요청** — `POST /internal/voice/play`, 본문 JSON (ID는 문자열 권장, 숫자도 받음)

```json
{ "guild_id": "…", "user_id": "…", "voice_channel_id": "…", "query": "아이유 밤편지", "request_id": "uuid", "ts": 1800000000 }
```

헤더 두 개를 붙입니다.

```
X-Voice-Timestamp: <ts 와 같은 unix 초>
X-Voice-Signature: hex(HMAC-SHA256(key, "v1:" + <X-Voice-Timestamp> + ":" + <보낸 본문 바이트 그대로>))
```

서명 비교는 상수 시간이고, 타임스탬프가 30초 넘게 어긋나거나 같은 `request_id` 를 다시 쓰면 거부합니다. 통과하면 허용 목록 → 사용자당 10초 1회 → 요청자가 실제로 그 음성 채널에 있는지 → 봇이 다른 채널에 있으면 거부(**옮기지 않음**) → 서버 승인·정지·`곡 담기` 권한 규칙 → 재생목록 링크 거부(펼치지 않음) → yt-dlp 단곡 검색 → 차단 목록·곡 길이 → 봇이 음성에 없으면 요청자 채널로 **실제 합류를 확인**(15초 제한, 실패하면 곡을 담지 않고 `join_failed`) → 중복·대기열 한도 판정과 삽입을 같은 잠금 안에서(웹 리모컨과 같은 길) 순으로 보고 대기열 끝에 넣습니다. 바로 재생은 없습니다. 잠금은 서버(길드)별이고 검색·곡 받기는 잠금 밖에서 돕니다. `200` 은 "봇이 요청자 채널에 있고 곡이 대기열에 들어갔다" 는 뜻이며, 곡 받기·재생은 응답 뒤에 진행됩니다. 알림 채널이 기록돼 있으면 `🎵 @사람 음성 요청: 곡명` 한 줄을 남깁니다(멘션 알림은 울리지 않음).

**응답** — 성공 `200 {"ok":true,"title","durationSeconds","queuePosition","itemId","joined"}`, 실패 `{"ok":false,"code","message"}`:

| code | HTTP | 뜻 |
|------|------|----|
| `unauthorized` | 401 | 서명 없음·틀림, 헤더와 본문 `ts` 불일치 |
| `expired` | 401 | 타임스탬프가 ±30초 밖 |
| `replayed` | 409 | 이미 쓴 `request_id` |
| `bad_request` | 400 | 본문 형식 오류(필드 누락, `query` 1~200자 아님 등) |
| `not_allowed` | 403 | 허용 목록에 없음 |
| `rate_limited` | 429 | 10초 안에 다시 부름 (`retryAfterSeconds`, 올림한 초). 실패한 요청도 10초를 씁니다 |
| `guild_unavailable` | 403 | 봇이 서버에 없거나 서버가 승인 전 |
| `not_in_voice` | 409 | 요청자가 그 음성 채널에 없음 |
| `other_channel` | 409 | 봇이 다른 음성 채널에 있음 |
| `suspended` | 403 | 대기열(또는 전체) 정지 중 |
| `forbidden` | 403 | 서버의 `곡 담기` 권한 규칙에 막힘 |
| `not_found` | 404 | 검색 결과 없음 |
| `unsupported` | 422 | 재생목록·앨범 링크 |
| `blocked` | 422 | 차단 목록에 걸림 |
| `too_long` | 422 | 서버 곡 길이 제한 초과 |
| `duplicate` | 409 | 이미 재생 중이거나 대기열에 있음 |
| `queue_full` | 409 | 서버·1인 대기열 한도 |
| `join_failed` | 502 | 요청자 채널에 들어가지 못함(시간 초과 포함). 곡은 담기지 않음 |

---

## 웹 관리자 패널

| 페이지 | 내용 |
|--------|------|
| 메인 대시보드 | 봇 프로세스 · 도구 상태 |
| 진단 / 상태 | 길드별 재생 · 자동추천 · 큐 |
| 재생 설정 | 볼륨 · 평준화 · 자동추천 기본값 · 자동퇴장 · 알림 · 인트로 제거(SponsorBlock) · 비트레이트 |
| 봇 설정 / 공용 설정 | 토큰·명령 등록·소유자·경로 (읽기 전용) |
| 서버 설정 | 길드별 볼륨/자동추천 override |
| 도구 / 캐시 · 캐시 라이브러리 | yt-dlp/ffmpeg 상태 · 받아둔 곡 관리 |
| 플레이리스트 · 차단 목록 · 로그 뷰어 | CRUD · 최근 운영 로그 |
| 비밀번호 변경 | 웹 관리자 비밀번호 |

---

## 라이선스

**소스 공개(source-available)이지만 오픈소스는 아닙니다.** — [LICENSE](LICENSE) 참고.

- ✅ 허용: 소스 열람·학습, **본인이 직접 빌드해 개인·비상업 용도로 실행**, 본인용 수정.
- ❌ 금지: 재배포·재공개·판매·서브라이선스(소스/바이너리 모두), **상업적 이용**(유료든 무료든 남에게 서비스로 제공 포함).

명시되지 않은 모든 권리는 저작권자에게 유보됩니다. 다른 용도가 필요하면 별도 허락을 받으세요.
