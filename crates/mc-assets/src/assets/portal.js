/* 마참뮤직 리모컨 v2 — 유저 UI (portal.js)
 *
 * 서버는 빈 셸(#app)과 window.MACHAM만 준다. 화면은 전부 여기서 그린다.
 * 진입: /state/cold 1회 + /state/hot 1회 → 이후는 WebSocket 이벤트만으로 갱신한다.
 * innerHTML은 한 번도 쓰지 않는다. 모든 노드는 core.js의 h()로 만든다.
 */

import {
  ctx, store, connect, api, ApiError, clock, h, frag, list, tooltip, marquee, marqueeRows, mqText,
  toast, sheet, confirmSheet, notify, artColor, fmtTime, fmtAgo, fmtClock, fmtDate,
  parseUtc, escapeText, clear, debounce, prefersReduced,
} from './core.js';

/* ═══════════════════════ 상수 ═══════════════════════ */

const TIERS = {
  owner: { icon: '👑', label: '봇 주인', desc: '모든 서버의 모든 기능을 쓸 수 있어요.' },
  manager: { icon: '🛡', label: '서버 관리자', desc: '이 서버에서 관리 권한이 있어요.' },
  member: { icon: '🎵', label: '일반 멤버', desc: '서버 관리자가 정한 규칙 안에서 조작할 수 있어요.' },
  viewer: { icon: '👀', label: '읽기 전용', desc: '지금은 보기만 할 수 있어요.' },
};

const MODES = {
  score: {
    icon: '⭐', label: '점수제',
    desc: '좋아요를 많이 받은 곡이 먼저 나가요. 기다린 시간도 점수로 쌓여요.',
    formula: '📌 로 올린 곡 → (대기 + 👍 + ⭐×2) 높은 순 → 신청 순',
  },
  fifo: {
    icon: '⏱', label: '시간제',
    desc: '먼저 신청한 곡이 먼저 나가요. 좋아요는 표시만 되고 순서를 바꾸지 않아요.',
    formula: '📌 로 올린 곡 → 신청 순',
  },
  fair: {
    icon: '⚖', label: '공평제',
    desc: '사람별로 돌아가며 한 곡씩 재생해요. 미리 여러 곡을 넣어도 새치기가 안 되고, 늦게 온 사람도 금방 차례가 와요.',
    formula: '📌 로 올린 곡 → 라운드 → 마지막으로 재생된 지 오래된 사람 순',
  },
};

/* 서버(remote.rs permissions_json)가 내려주는 키를 그대로 따른다.
 * §10.5에서 `skip`이 `playback`에서 떨어져 나왔으니 라벨도 따로 가진다 —
 * 라벨이 합쳐져 있으면 "재생 권한은 있는데 왜 스킵이 안 되지"를 화면이 설명하지 못한다. */
const PERM_LABELS = {
  search: '곡 검색·신청',
  vote: '좋아요·슈퍼 좋아요·싫어요',
  playback: '재생 / 일시정지',
  skip: '곡 넘기기',
  seek: '재생 위치 이동',
  volume: '볼륨 조절',
  queueEdit: '대기열 편집',
  chat: '채팅 쓰기·반응·답장',
  autoplay: '자동 재생 켜고 끄기·기준 곡',
  bulkEnqueue: '재생목록·차트 전부 담기',
  library: '보관함·재생목록',
  suggest: '제안 작성·공감',
  autoplaySeed: '자동 재생 기준 곡 편집',
  stats: '기록 보기',
  chatDelete: '남의 채팅 삭제',
  suggestStatus: '제안 상태 변경',
  suspend: '유저 정지·해제',
  sortMode: '정렬 모드 변경',
  blacklist: '차단 목록 관리',
  console: '서버 관리 콘솔',
  ops: '운영 패널',
};

const RULE_LABELS = {
  guildMember: '모든 멤버',
  sameVoiceChannel: '같은 음성채널',
  configuredRole: '지정 역할',
  administrator: '관리자',
  disabled: '사용 안 함',
  manager: '관리자',
  owner: '봇 주인 전용',
};

const SCOPE_LABELS = { all: '전체', chat: '채팅만', queue: '곡 신청만' };

const QUICK_EMOJI = ['👍', '❤️', '🔥', '😂', '😮', '🎵', '👏', '🙏', '✨', '😭', '🤔', '💜'];

/* 제안은 §11에서 탭을 떠나 헤더 버튼 + 모달로 갔다. 그래서 여기에 없다. */
const SIDE_TABS = [
  { id: 'chat', icon: '💬', label: '채팅' },
  { id: 'members', icon: '👥', label: '멤버' },
  { id: 'recent', icon: '🕘', label: '최근' },
  { id: 'audit', icon: '📜', label: '로그' },
];

const LS = {
  lyrics: 'macham.lyrics.open',
  sideTab: 'macham.side.tab',
  railTab: 'macham.rail.tab',
  layout: 'macham.layout',        // 구버전 키 — 서버 저장이 없던 시절 값을 한 번 물려받는다
  prefs: 'macham.prefs',          // 서버 개인 설정의 로컬 거울
  theme: 'macham.theme',          // FOUC 방지 인라인 스크립트가 읽는 키
  seenChangelog: 'macham.changelog.seen',  // 어느 빌드까지 패치노트를 봤는지 (§30)
};

/* ── 테마 7종 + 시스템 따라가기 (§17) ──
 * 스와치 색은 tokens.css의 --surface-1 / --accent / --text-1 을 그대로 옮겨 적은 것이다.
 * 적용해 보기 전에는 그 테마의 토큰을 읽을 방법이 없어서 여기 한 벌 둔다.
 * tokens.css를 고치면 여기도 같이 고쳐야 색이 안 어긋난다. */
/* 밝은 테마 목록 — color-scheme 을 light 로 줘야 스크롤바·폼 위젯이 같이 밝아진다. */
const LIGHT_THEMES = new Set(['light', 'sepia']);

const THEMES = {
  auto: { label: '시스템 따라가기', desc: '기기가 밝으면 라이트, 어두우면 다크로 따라가요', swatch: null },
  dark: { label: '다크', desc: '거의 검정 배경에 남보라 강조', swatch: ['#0d111a', '#8b5cf6', '#f2f5fa'] },
  light: { label: '라이트', desc: '흰 배경. 밝은 방에서 잘 보여요', swatch: ['#ffffff', '#7c3aed', '#0f1622'] },
  midnight: { label: '미드나잇', desc: '짙은 곤색에 하늘색 강조', swatch: ['#1a1b26', '#7aa2f7', '#c8d3f5'] },
  slate: { label: '그레이', desc: '채도가 낮아 눈이 가장 덜 피곤해요', swatch: ['#22272e', '#539bf5', '#cdd9e5'] },
  sepia: { label: '베이지', desc: '따뜻한 종이색. 밝은 방에서 좋아요', swatch: ['#fdf6e3', '#9c5a2d', '#3a2f24'] },
  retro: { label: '레트로', desc: '옛날 CRT 터미널처럼 앰버 단색이에요', swatch: ['#12100a', '#ffb000', '#ffc457'] },
  nord: { label: '노르드', desc: '차가운 청회색 팔레트', swatch: ['#2e3440', '#88c0d0', '#eceff4'] },
};

/** 스와치 3색. `auto`는 고정 색이 없으니 지금 시스템이 가리키는 테마 것을 빌려 온다 —
 *  다크 색을 박아 두면 밝은 기기에서도 "시스템 따라가기"가 늘 어둡게 보인다. */
function themeSwatch(id) {
  const meta = THEMES[id];
  if (meta && meta.swatch) return meta.swatch;
  return THEMES[resolveTheme(id)]?.swatch || THEMES.dark.swatch;
}

/* 모바일 주소창 색. 각 테마의 --surface-0 이다. */
const THEME_META = {
  dark: '#07090f', light: '#f4f6fa', midnight: '#16161e', slate: '#1c2128',
  sepia: '#efe6d3', retro: '#0a0803', nord: '#242933',
};

/* 활동 로그 분류 (§13.4). 기본은 곡 + 재생목록만 켠다 — 투표까지 켜면 다른 게 안 보인다. */
const AUDIT_KINDS = {
  song: { icon: '🎵', label: '곡' },
  vote: { icon: '👍', label: '투표' },
  playback: { icon: '▶', label: '재생' },
  playlist: { icon: '📃', label: '재생목록' },
  moderation: { icon: '🛡', label: '관리' },
  admin: { icon: '⚙', label: '설정' },
  // 봇이 곡을 못 튼 일. 사람이 한 게 아니라 벌어진 일이라 따로 둔다.
  trouble: { icon: '⚠', label: '문제' },
};
/* 기본으로 켜 두는 칩.
 *
 * **'문제' 가 여기 있어야 한다.** 재생 실패는 '재생' 으로 묶여 있었는데 그 칩은 기본이
 * 꺼짐이라, 정작 "곡이 왜 자꾸 사라지지" 를 알아야 할 사람 눈에는 안 보였다. */
const AUDIT_DEFAULT = ['song', 'playlist', 'trouble'];

/* 차트 분류 카드 (§15.3). 서버가 주는 순서를 우선하고, 이건 아이콘·설명 사전이다.
 * 여기 키는 `models.rs` 의 `ChartCategory::as_str` 과 글자까지 같아야 한다. */
const CHART_CATEGORIES = {
  ours: { icon: '⭐', label: '우리 차트', desc: '우리가 실제로 많이 튼 곡' },
  popular: { icon: '🔥', label: '인기', desc: '지금 많이 듣는 곡' },
  korea_genre: { icon: '🇰🇷', label: '한국 장르', desc: '힙합·발라드·인디·트로트' },
  region: { icon: '🌏', label: '나라별', desc: '미국·일본·영국' },
  genre: { icon: '🌍', label: '전세계 장르', desc: '팝·힙합·록·EDM' },
  japan_genre: { icon: '🇯🇵', label: '일본 장르', desc: 'J-POP·애니송·시티팝' },
  karaoke: { icon: '🎤', label: '노래방', desc: 'TJ 공식 순위' },
  soundcloud: { icon: '☁', label: 'SoundCloud', desc: '사운드클라우드 인기곡' },
  custom: { icon: '📌', label: '커스텀 재생목록', desc: '이 서버가 등록해 둔 재생목록' },
};
const CHART_PERIODS = [['week', '이번 주'], ['month', '이번 달'], ['all', '전체']];

/* 화면 배치 6종 (§7.2). DOM은 한 벌이다.
 * 배치가 바꾸는 건 CSS 그리드 배치와 "누가 스크롤하는가"뿐이고, 기능은 6종 전부에서 똑같이 된다.
 * 패널형만 도킹 트리를 따로 그린다(패널 노드는 새로 만들지 않고 옮기기만 한다).
 * cells는 미니 도식 — true인 칸이 '주 영역'이다. */
const LAYOUTS = {
  three: {
    label: '3단',
    desc: '검색·대기열을 늘 왼쪽에 띄워요.',
    extra: '어느 화면에서나 무난하게 잘 맞아요.',
    when: '뭘 고를지 모르겠으면 이걸 고르세요.',
    hint: '무난해요',
    cells: [false, true, false],
    drawerUnder: 1280,
  },
  two: {
    label: '2단',
    desc: '재생 화면을 넓게 쓰고 채팅을 오른쪽에 고정해요.',
    extra: '노래를 크게 보면서 대화도 놓치지 않아요.',
    when: '노래를 크게 보면서 대화도 같이 볼 때 좋아요.',
    cells: [true, false, false],
    drawerUnder: 981,
  },
  focus: {
    label: '집중',
    desc: '재생 화면만 크게 띄우고 나머지는 접어 둬요.',
    extra: '검색·채팅은 가장자리에서 잠깐 열었다 닫아요.',
    when: '음악만 틀어놓고 볼 때 좋아요.',
    cells: [true],
    drawerUnder: 99999,     // 언제나 가장자리 오버레이로 연다
  },
  dj: {
    label: 'DJ',
    desc: '왼쪽에 넓은 대기열과 검색, 오른쪽에 작은 재생 화면과 채팅이에요.',
    extra: '곡을 계속 고르고 넣기 좋아요.',
    when: '곡을 계속 고르고 넣을 때 좋아요.',
    cells: [true, false, false],
    drawerUnder: 1180,
  },
  talk: {
    label: '수다',
    desc: '오른쪽 채팅을 가장 넓게 쓰고, 왼쪽은 작은 재생 바와 대기열이에요.',
    extra: '대화가 주인공일 때 좋아요.',
    when: '채팅이 주인공일 때 좋아요.',
    cells: [false, true],
    drawerUnder: 900,
  },
  panel: {
    label: '패널',
    desc: '창을 원하는 대로 붙이고 나눠요.',
    extra: '처음엔 재생·대기열·채팅이 한눈에 놓여요. 탭을 끌어다 옮기면 내 배치가 돼요.',
    when: '넓은 화면이라면 이게 제일 좋아요.',
    cells: [true, false, false, false],
    drawerUnder: 0,
  },
};

/* 패널형에서 다룰 수 있는 창 목록. id는 prefs.panelLayout에 그대로 저장된다.
 * 제안은 §11에서 모달로 빠졌으므로 패널 목록에 없다. */
const PANELS = {
  now: { icon: '▶', label: '지금 재생' },
  queue: { icon: '📋', label: '대기열' },
  search: { icon: '🔎', label: '검색' },
  charts: { icon: '📈', label: '차트' },
  library: { icon: '📚', label: '보관함' },
  chat: { icon: '💬', label: '채팅' },
  members: { icon: '👥', label: '멤버' },
  recent: { icon: '🕘', label: '최근' },
  audit: { icon: '📜', label: '로그' },
  lyrics: { icon: '🎤', label: '가사' },
};

/* 크기 조절 한계. 아무리 끌어도 화면이 깨지지 않는 선. */
const SIZE_LIMITS = { rail: { min: 240, max: 560, def: 320 }, side: { min: 300, max: 620, def: 380 } };

/* 배치마다 다른 한계. 예전에는 `SIDE_DEF_TWO` 상수 하나를
 * `key === 'side' && layout === 'two' ? SIDE_DEF_TWO : SIZE_LIMITS[key].def` 라는 삼항으로
 * **네 군데에** 베껴 두고 있었다. DJ 를 하나 더 넣으려니 그 네 곳이 전부 갈라지므로 표로 모은다.
 *
 * DJ 의 왼쪽 대기열은 화면의 절반을 넘는 자리다(비율 1.12 : 0.88). 공용 한계(240~560)를
 * 그대로 씌우면 지금 보이는 것보다 훨씬 좁아져 배치의 성격이 바뀌므로 따로 준다. */
const SIZE_OVERRIDES = {
  two: { side: { min: 300, max: 620, def: 390 } },   // 채팅이 배치의 절반이라 조금 더 넓다
  dj: { rail: { min: 320, max: 900, def: 560 } },
};

/* 열 손잡이 두 개. **`el` 에 얹으면 안 된다** — `applyLayoutSizes()` 가 모듈 최상단에서
 * 한 번 불리는데 그 시점의 `el` 은 아직 TDZ 라 `Cannot access 'el' before initialization`
 * 으로 스크립트가 통째로 죽는다(실제로 브라우저에서 그렇게 잡았다). 여기 선언한다. */
const gutters = {};

function limitsFor(layout, key) {
  return SIZE_OVERRIDES[layout]?.[key] || SIZE_LIMITS[key];
}

/* DJ 는 저장된 값이 있을 때만 고정 폭으로 돈다.
 *
 * 저장 전에는 CSS 가 비율(`1.12fr`)로 잡는다 — 한 번도 안 끌어 본 사람의 화면을
 * 기본값으로 갈아 끼워 좁게 만들지 않으려는 것이다. 끌기 시작하면 그때부터 고정 폭이다. */
function ratioSized(layout, key) {
  return layout === 'dj' && key === 'rail' && !Number.isFinite(Number(layoutSizes().dj?.rail));
}

/* ═══════════════════════ 개인 설정 (계정 저장) ═══════════════════════
 * 우선순위: 서버 값 > localStorage 거울 > 기본값.
 * 서버에서 받은 값은 즉시 거울에 적어 다음 첫 페인트가 안 튀게 한다.
 * 쓰기는 300ms 디바운스로 모아 보내고, 드래그 중에는 아예 부르지 않는다(끝난 뒤 한 번).
 */

const PREF_DEFAULTS = {
  layout: null, theme: 'dark', layoutSizes: null, panelLayout: null,
  lyricsOpen: '1', webPlayback: '0', webVolume: '60', webOffset: '0',
  nowVoters: '1',            // 지금 곡에 누가 눌렀는지 아래에 펼쳐 둘까
  auditFilter: null,          // JSON 배열 문자열. 없으면 곡+재생목록
  notify: null,               // {"song":1,"mention":1,"reply":1}
};

let prefsCache = readPrefsMirror();
let prefsRemoteOk = true;               // 서버에 prefs API가 없으면 조용히 로컬 전용으로 내려간다
const prefsPending = new Map();

function readPrefsMirror() {
  let raw = null;
  try { raw = localStorage.getItem(LS.prefs); } catch { /* 시크릿 모드 */ }
  let parsed = null;
  try { parsed = raw ? JSON.parse(raw) : null; } catch { parsed = null; }
  const out = parsed && typeof parsed === 'object' ? Object.assign({}, parsed) : {};
  // 서버 저장이 없던 시절의 낱개 키를 한 번만 물려받는다
  if (out.layout === undefined) {
    try {
      const old = localStorage.getItem(LS.layout);
      if (old) out.layout = old;
    } catch { /* 무시 */ }
  }
  if (out.lyricsOpen === undefined) {
    try {
      const old = localStorage.getItem(LS.lyrics);
      if (old !== null) out.lyricsOpen = old === '1' ? '1' : '0';
    } catch { /* 무시 */ }
  }
  return out;
}

function writePrefsMirror() {
  try { localStorage.setItem(LS.prefs, JSON.stringify(prefsCache)); } catch { /* 시크릿 모드 */ }
}

/** 문자열로 저장된 값. 없으면 기본값. */
function prefGet(key) {
  const value = prefsCache[key];
  if (value === undefined || value === null || value === '') return PREF_DEFAULTS[key] ?? null;
  return String(value);
}

/** JSON 문자열로 저장하는 값(layoutSizes / panelLayout)을 객체로 준다. */
function prefJson(key) {
  const raw = prefGet(key);
  if (!raw) return null;
  try { return JSON.parse(raw); } catch { return null; }
}

/** 값이 실제로 바뀔 때만 거울에 적고 서버로 보낸다. */
/* 개인 설정 하나를 바꾼다. `null`·`undefined`·빈 문자열은 **"기본으로 되돌리기"** 다.
 *
 * **되돌리기도 서버로 보낸다.** 예전에는 `if (next !== null)` 이라 지우기가 로컬에만
 * 남았다 — 다른 기기에서 열거나 서버 값을 다시 받으면 지운 값이 되살아났다.
 * 서버는 `null` 을 "그 키를 지운다" 로 읽는다.
 *
 * **빈 문자열을 그대로 보내면 안 된다.** `''` 는 서버 검증을 통과하지 못하는데,
 * `api_prefs_put` 은 키 하나만 틀려도 **배치 전체를 400 으로 거절**한다. 화면은 300ms
 * 동안 여러 설정을 모아 한 번에 보내므로, 콘솔 자리를 초기화하는 순간 같은 배치에 실린
 * 볼륨·싱크 보정 저장까지 같이 날아갔다 — 실측으로 확인했다. (`nowVoters`·`devPos` 에
 * 이어 같은 사고가 세 번째다. 그래서 이제 여기서 `null` 로 접는다.) */
function prefSet(key, value) {
  const next =
    value === null || value === undefined || value === '' ? null : String(value);
  if (String(prefsCache[key] ?? '') === String(next ?? '')) return;
  if (next === null) delete prefsCache[key];
  else prefsCache[key] = next;
  writePrefsMirror();
  prefsPending.set(key, next);
  pushPrefs();
}

const pushPrefs = debounce(async () => {
  if (!prefsRemoteOk || !prefsPending.size) { prefsPending.clear(); return; }
  const body = Object.fromEntries(prefsPending);
  prefsPending.clear();
  try {
    await api('/music/api/prefs', { method: 'PUT', body });
  } catch (error) {
    // 서버가 아직 이 API를 모르면 로컬 저장만으로 계속 간다. 화면은 멀쩡해야 한다.
    if (error && (error.status === 404 || error.status === 405 || error.status === 501)) prefsRemoteOk = false;
  }
}, 300);

/** /state/cold 나 GET /music/api/prefs 응답을 받아 서버 값을 최우선으로 반영한다. */
function adoptServerPrefs(serverPrefs) {
  if (!serverPrefs || typeof serverPrefs !== 'object') return false;
  let touched = false;
  for (const [key, value] of Object.entries(serverPrefs)) {
    if (!(key in PREF_DEFAULTS)) continue;
    const next = value === null || value === undefined ? null : String(value);
    if (String(prefsCache[key] ?? '') === String(next ?? '')) continue;
    if (next === null) delete prefsCache[key];
    else prefsCache[key] = next;
    touched = true;
  }
  if (touched) writePrefsMirror();
  return touched;
}

/* ═══════════════════════ 테마 (§17) ═══════════════════════
 * tokens.css가 [data-theme="X"]로 토큰을 통째로 갈아 끼운다. 여기서는 값 하나만 박으면 된다.
 * `auto`는 값이 아니라 규칙이라 여기서도 풀어 준다(remote_page.rs의 FOUC 스크립트도 auto를 푼다 —
 * 두 곳이 같은 규칙을 따라야 첫 페인트와 이후 페인트가 안 어긋난다).
 */

let themePreview = null;        // 미리보기 중 되돌릴 원래 값

function systemTheme() {
  return window.matchMedia && window.matchMedia('(prefers-color-scheme: light)').matches ? 'light' : 'dark';
}

/** 저장된 선택값. `auto`도 그대로 돌려준다. */
function themeChoice() {
  const saved = prefGet('theme');
  if (saved && THEMES[saved]) return saved;
  let local = null;
  try { local = localStorage.getItem(LS.theme); } catch { /* 시크릿 모드 */ }
  return local && THEMES[local] ? local : 'dark';
}

/** 실제로 화면에 박히는 값. `auto`는 여기서 풀린다. */
function resolveTheme(choice) {
  return choice === 'auto' ? systemTheme() : (THEMES[choice] ? choice : 'dark');
}

/** 화면에만 적용한다(미리보기). 저장은 하지 않는다. */
function paintTheme(choice) {
  const value = resolveTheme(choice);
  const root = document.documentElement;
  root.dataset.theme = value;
  // Chromium 은 문서의 color-scheme 을 **첫 페인트 때 확정**하고, 이후 data-theme 이 바뀌어도
  // CSS 의 color-scheme 선언을 다시 읽지 않는다. 그래서 스크롤바와 폼 기본 위젯만
  // 반대 색으로 남는다. 인라인 스타일은 바로 먹으므로 여기서 같이 박아 준다.
  root.style.colorScheme = LIGHT_THEMES.has(value) ? 'light' : 'dark';
  const meta = document.querySelector('meta[name="theme-color"]');
  if (meta) meta.setAttribute('content', THEME_META[value] || THEME_META.dark);
  if (el.themeBtn) el.themeBtn.textContent = themeIcon(choice);
  readVizColors();
  scheduleViz();
}

function themeIcon(choice) {
  if (choice === 'auto') return '🌗';
  return resolveTheme(choice) === 'light' ? '☀' : '🌙';
}

/** 고른 값을 확정한다. 계정(prefs)과 로컬 거울 양쪽에 남긴다. */
function commitTheme(choice) {
  const value = THEMES[choice] ? choice : 'dark';
  themePreview = null;
  paintTheme(value);
  prefSet('theme', value);
  try { localStorage.setItem(LS.theme, value); } catch { /* 시크릿 모드 */ }
}

/* 서버 셸의 FOUC 스크립트는 저장값을 그대로 박는다. `auto`만 여기서 한 번 풀어 준다.
 * el 이 아직 없는 시점이라 paintTheme 대신 최소한만 만진다. */
if (themeChoice() === 'auto') {
  const boot = systemTheme();
  document.documentElement.dataset.theme = boot;
  document.documentElement.style.colorScheme = LIGHT_THEMES.has(boot) ? 'light' : 'dark';
}

/* 시스템 따라가기를 골라 둔 사람은 OS 설정이 바뀌면 같이 바뀌어야 한다. */
if (window.matchMedia) {
  const media = window.matchMedia('(prefers-color-scheme: light)');
  const onChange = () => { if (themeChoice() === 'auto' && !themePreview) paintTheme('auto'); };
  if (media.addEventListener) media.addEventListener('change', onChange);
  else if (media.addListener) media.addListener(onChange);
}

/* ═══════════════════════ 화면 배치 ═══════════════════════
 * 첫 페인트에 배치가 튀면 안 된다. 셸을 만들기 전, 모듈이 로드되는 이 시점에 바로 박는다.
 * CSS는 <html data-layout="...">만 본다.
 */

/* 아직 안 고른 사람에게 무엇을 권하는가.
 * 패널형이 할 수 있는 게 가장 많아서 기본으로 권하지만, 680px 이하에서는 패널형이
 * 아예 안 돌아가고 3단으로 내려간다(effectiveLayout). 못 쓸 걸 권할 수는 없으니
 * 좁은 화면에는 3단을 권한다. 창 크기가 바뀌면 답도 바뀌므로 붙잡아 두지 않는다. */
function recommendedLayout() {
  return narrowScreen() ? 'three' : 'panel';
}

/** 카드에 붙는 배지. 지금 권하는 배치면 '추천'이 이기고, 아니면 배치가 가진 문구를 쓴다. */
function layoutHint(id) {
  if (id === recommendedLayout()) return '추천';
  return LAYOUTS[id]?.hint || null;
}

/* 아직 안 고른 사람의 첫 화면은 계속 3단이다. 권하는 게 패널형이어도 여기서 패널형을
 * 넣으면 안 된다 — 도킹 판은 applyLayout()의 mountDock()으로만 붙는데, 첫 페인트는
 * 그 전에 일어난다. data-layout만 panel이 되고 판은 없는 빈 화면이 된다.
 * 패널형으로는 시트에서 고를 때(setLayout) 제대로 된 경로로 들어간다. */
/* 자주 만지는 노드 참조.
 *
 * **선언이 여기 있는 것에 이유가 있다.** 바로 아래에서 `applyLayoutSizes()` 를 모듈
 * 최상단에서 한 번 부르는데, 그 호출이 `el` 을 만지는 함수를 타면 아직 초기화 전이라
 * `Cannot access 'el' before initialization` 으로 스크립트가 통째로 죽는다.
 * 이 함정에 두 번 걸렸다(열 손잡이 · 모바일 탭바 높이). 선언을 앞으로 올려 아예 없앤다. */
const el = {};

let layoutChosen = !!LAYOUTS[prefGet('layout')];
let activeLayout = layoutChosen ? prefGet('layout') : 'three';
document.documentElement.dataset.layout = effectiveLayout();
applyLayoutSizes();

/** 680px 이하에서는 패널형(도킹)을 쓰지 않는다. 단일 컬럼 + 하단 탭바로 내려간다. */
function narrowScreen() {
  return window.matchMedia('(max-width: 680px)').matches;
}

function effectiveLayout() {
  if (activeLayout === 'panel' && narrowScreen()) return 'three';
  return LAYOUTS[activeLayout] ? activeLayout : 'three';
}

function panelMode() {
  return effectiveLayout() === 'panel';
}

/* 우측 사이드가 드로어로 빠지는 구간인가. 3단은 1280px 미만, 2단은 981px 미만,
 * 집중 배치는 폭과 무관하게 언제나(가장자리 오버레이). */
function drawerActive() {
  if (narrowScreen()) return false;
  const layout = effectiveLayout();
  if (layout === 'panel') return false;
  return window.innerWidth < (LAYOUTS[layout] || LAYOUTS.three).drawerUnder;
}

/* 좌측 레일도 오버레이로 빠지는 배치는 집중 하나뿐이다. */
function railDrawerActive() {
  return !narrowScreen() && effectiveLayout() === 'focus';
}

function openRailDrawer(open) {
  if (!el.rail) return;
  el.rail.dataset.open = open ? '1' : '0';
  el.railDrawerBtn?.setAttribute('aria-expanded', String(!!open));
  syncScrim();
  if (open) marquee.scan(el.rail);
}

/* ── 열 너비 (prefs.layoutSizes) ── */

function layoutSizes() {
  const saved = prefJson('layoutSizes');
  return saved && typeof saved === 'object' ? saved : {};
}

function sizeFor(layout, key) {
  const saved = layoutSizes()[layout];
  const raw = saved && Number(saved[key]);
  if (Number.isFinite(raw) && raw > 0) return clampSize(layout, key, raw);
  return limitsFor(layout, key).def;
}

function clampSize(layout, key, value) {
  const limit = limitsFor(layout, key);
  if (!limit) return value;
  return Math.round(Math.min(limit.max, Math.max(limit.min, value)));
}

/** --rail-w / --side-w 를 지금 배치에 맞춰 박는다. 모듈 로드 시점에도 한 번 부른다. */
function applyLayoutSizes() {
  const layout = effectiveLayout();
  const host = document.documentElement;
  /* **조기 반환보다 먼저 잰다.** 탭바는 좁은 화면에서만 보이는데, 그 경우가 바로 아래
   * `narrowScreen()` 분기로 빠지는 경우다 — 뒤에 두면 정작 필요할 때 한 번도 안 돈다. */
  syncMobileTabsHeight();
  if (layout === 'panel' || narrowScreen()) {
    host.style.removeProperty('--rail-w');
    host.style.removeProperty('--side-w');
    return;
  }
  host.style.setProperty('--rail-w', `${sizeFor(layout, 'rail')}px`);
  host.style.setProperty('--side-w', `${sizeFor(layout, 'side')}px`);
  /* DJ 레일만 **전용 변수**로 간다. `--rail-w` 는 `tokens.css` 에 320px 기본값이 있어서
   * CSS 대체값이 영영 안 걸린다 — 한 번도 안 끌어 본 사람의 DJ 레일이 확 좁아진다.
   * 여기서는 저장된 값이 있을 때만 박고, 없으면 지워서 비율 배치로 남긴다. */
  if (ratioSized(layout, 'rail')) host.style.removeProperty('--rail-dj-w');
  else if (layout === 'dj') host.style.setProperty('--rail-dj-w', `${sizeFor(layout, 'rail')}px`);
  syncGutterRange();
  const compose = Number(layoutSizes().chat?.compose);
  if (Number.isFinite(compose) && compose > 0) host.style.setProperty('--compose-h', `${Math.round(compose)}px`);
}

/** 드래그가 끝난 뒤 한 번만 저장한다. */
function saveSize(layout, key, value) {
  const all = layoutSizes();
  const bucket = Object.assign({}, all[layout]);
  bucket[key] = value;
  all[layout] = bucket;
  prefSet('layoutSizes', JSON.stringify(all));
}

/* ═══════════════════════ 작은 헬퍼 ═══════════════════════ */

let searchResults = [];
let searchedQuery = '';
let searchSource = '';         // browser | server | '' — 결과가 어디서 왔는지
let searchNote = '';           // 링크였는데 못 읽었을 때 서버가 주는 이유 (§42)
let replyTo = null;            // { id, displayName, preview }
let lastReadId = 0;
let unread = 0;
let libraryTab = 'liked';      // liked | saved | playlists
let auditQuery = '';
/* 볼륨 슬라이더에 손이 닿아 있는 동안만 참. 서버가 보내오는 값이 끌고 있는
   손잡이를 빼앗지 않게 한다 — 자세한 사정은 아래 볼륨 갱신 자리에 적어 뒀다. */
let volumeDragging = false;
/* 다음 곡 후보를 화면에 몇 줄까지 늘어놓을지. 서버는 이보다 많이 보낸다(뽑는 비용이
   0이라 열 곡을 뽑는다) — 나머지는 `전체 후보` 시트에서 본다. */
const INLINE_OPTION_COUNT = 3;
let optionsSheet = null;   // { handle, body } — 열려 있을 때만
let libraryQuery = '';
let lastCurrentId = null;
let acState = null;            // 자동완성 { kind, from, to, items, index }
let serverSkewMs = 0;          // 서버 시계 − 내 시계. 카운트다운을 서버 기준으로 맞추는 데 쓴다
let lastBotState = null;       // presence.bot — WS 이벤트가 안 실어 보내도 잃어버리지 않게 따로 보관
let seedState = null;          // { seeds, max, canEdit } — 없으면 서버가 아직 시드곡을 모른다는 뜻
let autoplaySheet = null;      // 열려 있는 자동 재생 시트 { handle, body } — 갱신이 오면 안을 다시 그린다
let autoplayState = null;      // { mode, recentCount, genres, policy, genreOptions, canEdit }
let autoplayHeldKey = null;    // 마지막으로 그린 '반복이 자동 재생을 잡고 있음' 상태 — 바뀔 때만 시트를 다시 그린다
let myScore = null;            // 마참 점수 (§22.4)
let chartState = null;         // 차트 화면 상태 — 없으면 서버가 차트를 모른다는 뜻
let suggestUnread = false;
let queueTotal = 0;            // 서버가 잘라 보냈을 때의 전체 곡 수 (§18.2)
let queueTruncated = false;

/* ── 재정렬 주기 (§5 · §18.2 (3)) ──
 * **서버가 정한다.** 대기열이 길어지면 서버가 5초에서 15초로 늦추는데(`sortPeriodSeconds`),
 * 화면이 5초를 세면 카운트다운이 세 번 헛돌고 헤더도 거짓말을 한다.
 * 그래서 하드코딩된 5·15 는 여기 한 곳에서만 "서버가 아직 안 알려줬을 때의 기본값"으로 쓴다. */
const SORT_PERIOD_DEFAULT = 5;
let sortPeriodSec = SORT_PERIOD_DEFAULT;

/** 서버가 알려 준 재정렬 주기(초). 이상한 값은 기본값으로 되돌린다. */
function sortPeriodSeconds() {
  const value = Number(sortPeriodSec);
  if (!Number.isFinite(value) || value < 1 || value > 600) return SORT_PERIOD_DEFAULT;
  return Math.round(value);
}

function noteSortPeriod(value) {
  if (Number.isFinite(Number(value)) && Number(value) >= 1) sortPeriodSec = Math.round(Number(value));
}

/** 알림은 앱 스위치 → 종류 스위치 → 브라우저 권한을 다 통과해야 울린다 (§16 B3). */
function pushNotify(kind, payload) {
  if (!notifyOn(kind)) return null;
  return notify.push(payload);
}

/** 0 = 무제한 (§23.1). 숫자 설정을 화면에 쓸 때는 반드시 이걸로 통과시킨다. */
function fmtLimit(value, unit) {
  const n = Number(value);
  if (!Number.isFinite(n) || n <= 0) return '무제한';
  return `${n}${unit || ''}`;
}

function trackKey(track) {
  if (!track) return '';
  return track.cacheKey || `${track.provider || ''}:${track.contentId || ''}`;
}

/** 서버가 artUrl을 주면 그걸 쓰고, 없으면 유튜브 썸네일을 유추한다. */
/** 앨범아트 칸. **주소가 없으면 `<img>` 를 만들지 않는다.**
 *
 *  `src=""` 는 브라우저가 "불러오기 실패" 로 보고 깨진 이미지 아이콘을 그린다. 주소를
 *  모르는 곡(제공자·ID 를 안 실어 보낸 목록 등)에서 그게 줄마다 떴다. 자리는 CSS 가
 *  잡으므로 빈 칸으로 대신하면 줄이 흐트러지지 않는다. */
function artNode(track, cls) {
  const url = artUrl(track);
  return url
    ? h('img', { class: cls, src: url, alt: '', loading: 'lazy' })
    : h('div', { class: `${cls} row__art--none`, 'aria-hidden': 'true' });
}

function artUrl(track) {
  if (!track) return '';
  if (track.artUrl) return track.artUrl;
  if (track.thumbnailUrl) return track.thumbnailUrl;
  const provider = track.provider || '';
  if ((provider === 'YouTube' || provider === 'YouTubeMusic') && track.contentId) {
    return `https://i.ytimg.com/vi/${encodeURIComponent(track.contentId)}/hqdefault.jpg`;
  }
  return '';
}

function trackTitle(track) {
  return (track && (track.title || track.contentId)) || '제목 없음';
}

function trackSub(track) {
  if (!track) return '';
  const bits = [track.artist, track.provider].filter(Boolean);
  const seconds = trackSeconds(track);
  if (seconds) bits.push(fmtTime(seconds));
  return bits.join(' · ');
}

/** duration은 C# TimeSpan 문자열로 올 수 있다. durationSeconds가 있으면 그걸 우선한다. */
function trackSeconds(track) {
  if (!track) return 0;
  if (Number.isFinite(track.durationSeconds)) return track.durationSeconds;
  const raw = track.duration;
  if (typeof raw === 'number') return raw;
  if (typeof raw === 'string' && raw.includes(':')) {
    const parts = raw.split(':').map(Number);
    if (parts.every((n) => Number.isFinite(n))) {
      return parts.reduce((acc, n) => acc * 60 + n, 0);
    }
  }
  return 0;
}

/** 서버가 최종 판정을 하지만, 화면은 즉시 맞춘다.
 *  정지 통보(WS)는 cold 재조회보다 먼저 오므로 여기서 바로 반영해야 UI가 어긋나지 않는다. */
function can(key) {
  const state = store.get();
  if (state.conn === 'down') return false;
  if (state.tier === 'viewer') return false;
  const suspension = state.suspension;
  if (suspension && (suspension.scope === 'all' || matchScope(suspension.scope, key))) return false;
  const permissions = state.permissions;
  if (!permissions || !permissions.can) return false;
  return !!permissions.can[key];
}

function tierOf() {
  return store.get().tier || 'member';
}

/** 왜 못 하는지 + 누가 되는지 한 줄로 (§23.3). 정지 중이면 정지 사유가 이긴다.
 *  `권한 없음`은 답이 아니다. 조건을 그대로 말하고, 통과하는 대상(역할 이름 + 인원수)을 덧붙인다.
 *  사람 이름은 절대 나열하지 않는다 — 그러면 그 사람들이 부탁 받는 창구가 된다. */
function lockReason(key) {
  const state = store.get();
  if (state.conn === 'down') return '연결이 끊겨서 지금은 조작할 수 없어요. 새로고침해 주세요.';
  const suspension = state.suspension;
  if (suspension && (suspension.scope === 'all' || matchScope(suspension.scope, key))) {
    return `${SCOPE_LABELS[suspension.scope] || '전체'}가 정지돼 있어요 · ${suspensionRemain(suspension)}`;
  }
  if (state.tier === 'viewer') return '읽기 전용이라 조작할 수 없어요.';
  const entry = (state.permissions?.entries || []).find((row) => row.key === key);
  return [whyBlocked(entry, key), whoCan(entry), whereToChange()].filter(Boolean).join(' · ');
}

/** 1) 왜 안 되는지 — 조건을 그대로. */
function whyBlocked(entry, key) {
  if (!entry) return '이 기능을 쓸 권한이 없어요';
  if (entry.rule === 'disabled') return '이 기능은 서버에서 꺼 뒀어요';
  if (entry.reason) return String(entry.reason).replace(/\.$/, '');
  if (entry.rule === 'sameVoiceChannel') return '봇과 같은 음성 채널에 있어야 눌러요';
  if (entry.rule === 'administrator' || entry.rule === 'manager') return '서버 관리자만 할 수 있어요';
  if (entry.rule === 'owner') return '봇 주인만 할 수 있어요';
  if (entry.rule === 'configuredRole') {
    const roles = (entry.roleNames || []).map((name) => `@${name}`).join(' · ');
    return roles ? `${roles} 역할이 있어야 눌러요` : '지정된 역할이 있어야 눌러요';
  }
  // `모든 멤버만 할 수 있어요` 같은 비문을 만들면 안 된다 — 규칙 라벨을 그대로 문장에 끼우지 않는다 (§23.3)
  if (entry.rule === 'guildMember') return '이 서버의 멤버여야 눌러요';
  const label = entry.ruleLabel || RULE_LABELS[entry.rule];
  if (label) return `${label} 조건이라 지금은 눌러지지 않아요`;
  return '지금은 이 기능을 쓸 조건이 아니에요';
}

/** 2) 누구는 되는지 — 역할 이름 + 인원수까지만. */
function whoCan(entry) {
  if (!entry) return '';
  const names = entry.allowedRoleNames || entry.roleNames || [];
  const count = Number(entry.allowedCount);
  const who = names.length ? names.map((name) => `@${name}`).join(' · ') : '';
  if (who && Number.isFinite(count) && count > 0) return `지금은 ${who} 이 쓸 수 있어요 (${count}명)`;
  if (who) return `지금은 ${who} 이 쓸 수 있어요`;
  if (Number.isFinite(count) && count > 0) return `${count}명이 쓸 수 있어요`;
  return '';
}

/** 4) 어디서 바뀌는지 — 못 들어가는 사람에게 링크를 보여주면 놀리는 거다. */
function whereToChange() {
  return can('console') ? '관리 콘솔에서 바꿀 수 있어요' : '';
}

function matchScope(scope, key) {
  if (scope === 'chat') return key === 'chat' || key === 'suggest';
  if (scope === 'queue') return key === 'search' || key === 'vote' || key === 'queueEdit';
  return false;
}

function suspensionRemain(suspension) {
  if (!suspension) return '';
  if (!suspension.expiresUtc) return '무기한';
  const left = parseUtc(suspension.expiresUtc) - Date.now();
  if (left <= 0) return '곧 풀림';
  const minutes = Math.ceil(left / 60000);
  if (minutes < 60) return `${minutes}분 남음`;
  const hours = Math.floor(minutes / 60);
  return hours < 24 ? `${hours}시간 ${minutes % 60}분 남음` : `${Math.floor(hours / 24)}일 남음`;
}

/** `권한 없음`은 답이 아니다 (§23.3). 이유를 안 넘긴 호출부가 있어도 화면이 그 말을 하면 안 되므로
 *  최후의 문구도 조건을 가리키는 쪽으로 둔다. */
const LOCK_FALLBACK = '지금은 이 버튼을 쓸 조건이 아니에요. 서버 관리자가 정한 규칙을 따라요.';

/** 권한 없는 버튼은 숨기지 않는다. 비활성 모양 + 이유 툴팁으로 남긴다. */
function setLock(node, locked, reason) {
  if (!node) return node;
  if (node.__tipBase === undefined) node.__tipBase = node.getAttribute('data-tip') || '';
  node.setAttribute('aria-disabled', locked ? 'true' : 'false');
  node.classList.toggle('is-locked', !!locked);
  if (locked) {
    node.dataset.lockReason = reason || LOCK_FALLBACK;
    node.setAttribute('data-tip', reason || LOCK_FALLBACK);
  } else {
    delete node.dataset.lockReason;
    if (node.__tipBase) node.setAttribute('data-tip', node.__tipBase);
    else node.removeAttribute('data-tip');
  }
  return node;
}

/** 잠긴 버튼을 눌렀을 때는 이유를 알려준다. 조용히 씹지 않는다. */
function bindAct(node, fn) {
  node.addEventListener('click', (event) => {
    if (node.getAttribute('aria-disabled') === 'true') {
      event.preventDefault();
      event.stopPropagation();
      toast(node.dataset.lockReason || LOCK_FALLBACK, 'warn');
      return;
    }
    fn(event);
  });
  return node;
}

async function call(fn, okMessage) {
  try {
    const result = await fn();
    if (okMessage) toast(okMessage, 'ok');
    return result;
  } catch (error) {
    if (error instanceof ApiError || error instanceof Error) toast(error.message, 'danger');
    else toast('처리하지 못했어요.', 'danger');
    return null;
  }
}

/** Node.append()는 null을 문자열 "null"로 넣어버린다. 조건부 자식은 항상 이걸로 붙인다. */
function put(node, ...kids) {
  for (const kid of kids) {
    if (kid === null || kid === undefined || kid === false || kid === true) continue;
    if (Array.isArray(kid)) { put(node, ...kid); continue; }
    node.appendChild(kid instanceof Node ? kid : document.createTextNode(escapeText(kid)));
  }
  return node;
}

function avatar(url, name, size) {
  const cls = size === 'sm' ? 'ava ava--sm' : size === 'lg' ? 'ava ava--lg' : 'ava';
  if (url) return h('img', { class: cls, src: url, alt: '', loading: 'lazy' });
  const initial = (escapeText(name) || '?').trim().charAt(0) || '?';
  return h('span', {
    class: cls,
    style: { display: 'grid', placeItems: 'center', fontSize: '11px', color: 'var(--text-3)' },
    'aria-hidden': 'true',
  }, initial);
}

function skeletonRows(count) {
  return frag(...Array.from({ length: count }, () => h('div', { class: 'skel-row' },
    h('div', { class: 'skel' }),
    h('div', null, h('div', { class: 'skel skel--t' }), h('div', { class: 'skel skel--s' })))));
}

/* 빈 화면 한 장.
 *
 * **`action` 이 있는 이유**: 이 함수가 실패 화면 열 곳을 그리는데 아이콘·제목·설명뿐이라,
 * 못 불러왔을 때 사용자에게 **다시 해 볼 방법이 하나도 없었다.** 특히 차트는 강제 새로고침
 * 버튼이 운영자에게만 보여서(`tierOf()` 기본값이 `member`), 일반 멤버는 ← 로 나갔다 다시
 * 들어오는 것 말고는 되살릴 길이 없는 막다른 길이었다.
 *
 * `action` 은 `{ label, onClick }` 이다. 안 주면 예전과 바이트가 같다. */
function emptyState(icon, title, desc, action) {
  return h('div', { class: 'empty empty--sm' },
    h('div', { class: 'empty__icon' }, icon),
    h('div', { class: 'empty__title' }, title),
    desc ? h('div', { class: 'empty__desc' }, desc) : null,
    action ? h('div', { class: 'empty__act' },
      bindAct(h('button', { class: 'btn btn--sm', type: 'button' }, action.label), action.onClick)) : null);
}

/* ═══════════════════════ 셸 조립 ═══════════════════════ */

function buildShell() {
  const root = document.getElementById('app') || document.body.appendChild(h('div', { id: 'app' }));
  clear(root);

  el.banners = h('div', { class: 'portal__banners' });
  el.live = h('div', { class: 'sr-only', role: 'status', 'aria-live': 'polite' });

  el.rail = h('aside', { class: 'col rail' }, buildRail());
  el.stage = h('section', { class: 'col stage' }, buildStage());
  el.side = h('aside', { class: 'col side' }, buildSide());

  el.gutterRail = buildGutter('rail', '검색·대기열 열 너비');
  el.gutterSide = buildGutter('side', '채팅 열 너비');

  el.grid = h('main', { class: 'portal__grid' },
    el.rail, el.gutterRail, el.stage, el.gutterSide, el.side);

  // 패널형이 쓰는 도킹 판. 3단·2단일 때는 비어 있고 숨어 있다.
  el.dock = h('main', { class: 'dock', hidden: true });

  el.portal = h('div', {
    class: 'portal',
    dataset: { conn: 'connecting', layout: effectiveLayout() },
  },
    el.banners,
    buildHeader(),
    el.grid,
    el.dock,
    buildMobileTabs(),
    el.live);

  root.appendChild(el.portal);
  document.body.dataset.pane = 'stage';
  rememberPanelHomes();
  watchBannerHeight();
  bindComposeResize();
  watchViewport();
}

/** 2단의 sticky 사이드 높이는 "뷰포트 − 헤더 − 배너"다.
 *  배너는 접속이 끊기거나 정지당하면 생겼다 사라지므로 높이를 계속 알려준다. */
function watchBannerHeight() {
  const sync = () => el.portal.style.setProperty('--banner-h', `${el.banners.offsetHeight || 0}px`);
  if (window.ResizeObserver) new ResizeObserver(sync).observe(el.banners);
  else window.addEventListener('resize', sync);
  sync();
}

/** 창 크기가 바뀌면 패널형↔단일 컬럼 경계를 다시 판정한다. */
function watchViewport() {
  let timer = 0;
  let last = effectiveLayout();
  window.addEventListener('resize', () => {
    clearTimeout(timer);
    timer = setTimeout(() => {
      const next = effectiveLayout();
      if (next !== last) { last = next; applyLayout(); return; }
      applyLayoutSizes();
      if (panelMode()) layoutDock();
    }, 140);
  });
}

/* ═══════════════════════ 열 크기 조절 (§7.1) ═══════════════════════
 * 열 경계에 손잡이를 둔다. 드래그·더블클릭 초기화·키보드 조절 전부 된다.
 * 저장은 드래그가 끝난 뒤 한 번만 — 끄는 동안 서버를 두드리지 않는다.
 */

/* 모바일 하단 탭바의 **실제** 높이를 CSS 에 알려 준다.
 *
 * 토스트가 그 위에 떠야 하는데, 토스트는 클릭도 받으므로(`pointer-events: auto`) 겹치면
 * 탭이 눌리지도 않는다. 곡을 담을 때마다 토스트가 뜨니 연달아 담는 동선에서 계속 겹쳤다.
 *
 * **높이를 CSS 에 상수로 적으면 안 된다.** 탭바는 테두리·안전영역까지 합쳐야 하고,
 * 실제로 54px 로 적었다가 2px 이 겹치는 것을 브라우저에서 잡았다. 여기서 재서 넘긴다.
 * 탭바가 안 보이는 배치에서는 변수를 지워 CSS 대체값으로 돌아가게 둔다. */
function syncMobileTabsHeight() {
  const host = document.documentElement;
  const bar = document.querySelector('.mtabs');
  const height = bar ? Math.round(bar.getBoundingClientRect().height) : 0;
  if (height > 0) host.style.setProperty('--mtabs-h', `${height}px`);
  else host.style.removeProperty('--mtabs-h');
}

/* 탭바 높이를 **관찰**한다.
 *
 * 호출 시점에 기대지 않는 것이 요점이다. `applyLayoutSizes()` 에 얹었더니 그건 모듈
 * 최상단에서 한 번(셸 없음) 돌고 그 뒤로는 배치가 바뀔 때만 도는데, 폰은 처음부터
 * 좁으므로 배치가 안 바뀌어 영영 안 불렸다 — 브라우저에서 두 번 확인했다.
 * 관찰자는 탭바가 생기는 순간과 크기가 바뀌는 순간에 스스로 돈다. */
function watchMobileTabs() {
  syncMobileTabsHeight();
  const bar = document.querySelector('.mtabs');
  if (!bar || typeof ResizeObserver !== 'function') {
    // 관찰자를 못 쓰면 창 크기 변화에만 기댄다. 없는 것보다 낫다.
    window.addEventListener('resize', syncMobileTabsHeight);
    return;
  }
  new ResizeObserver(syncMobileTabsHeight).observe(bar);
}

/* 탭 줄에 화살표 키를 붙인다 (WAI-ARIA tablist 규약).
 *
 * `role="tablist"` 는 좌우 화살표로 옮겨 다닐 수 있어야 한다. 우리 탭 네 줄(패널·좌측·
 * 우측·모바일)은 전부 클릭만 받고 있었다. **패턴을 모르는 코드가 아니다** — 열 손잡이,
 * 패널 분할선, 영상 크기 그립, 재생 위치 슬라이더는 화살표 키를 이미 제대로 구현했다.
 * 탭에만 빠져 있었다.
 *
 * `Home`·`End` 도 같이 받는다. 규약이 요구하기도 하고, 탭이 여덟 개인 줄에서 실제로 쓴다.
 *
 * **활성화 방식은 "따라가기"다** — 화살표로 옮기면 포커스와 함께 그 탭이 바로 열린다.
 * 우리 탭은 내용이 이미 만들어져 있어서(숨김만 토글) 여는 비용이 없고, 그러면
 * 화살표 → Enter 두 번을 칠 이유가 없다. */
function bindTablistKeys(nodes, pick) {
  const list = () => nodes.filter((node) => node && !node.hidden && node.offsetParent !== null);
  for (const node of nodes) {
    if (!node) continue;
    node.addEventListener('keydown', (event) => {
      const items = list();
      const at = items.indexOf(node);
      if (at < 0) return;
      let to = -1;
      if (event.key === 'ArrowRight' || event.key === 'ArrowDown') to = (at + 1) % items.length;
      else if (event.key === 'ArrowLeft' || event.key === 'ArrowUp') to = (at - 1 + items.length) % items.length;
      else if (event.key === 'Home') to = 0;
      else if (event.key === 'End') to = items.length - 1;
      if (to < 0) return;
      event.preventDefault();
      /* **여는 것이 먼저, 포커스가 나중이다.**
       *
       * 탭을 열면 그 안에서 포커스를 가져가는 경우가 있다 — `setRailTab('search')` 는
       * 검색창에 커서를 놓는다. 클릭에는 맞는 동작이지만(눌렀으니 바로 치고 싶다)
       * 화살표로 훑는 중에는 **탭 줄 밖으로 끌려나가** 다음 화살표가 안 먹는다.
       * 실제로 `Home` 을 눌렀을 때 그렇게 되는 것을 브라우저에서 잡았다.
       * 뒤에 다시 포커스를 잡아 두면 훑기는 이어지고, 클릭 경로는 그대로다. */
      pick(items[to]);
      items[to].focus();
    });
  }
}

/** 지금 화면에 실제로 그려진 열 너비. 아직 안 그려졌으면 `null`. */
function measuredWidth(key) {
  const node = key === 'rail' ? el.rail : el.side;
  const width = node?.getBoundingClientRect().width;
  return Number.isFinite(width) && width > 0 ? Math.round(width) : null;
}

/* 손잡이의 값 범위를 지금 배치에 맞춘다.
 *
 * **한 번만 세팅하면 안 된다.** 범위가 배치마다 다른데(DJ 의 레일은 320~900) 손잡이는
 * 만들 때 한 번 그려지고 계속 산다. 스크린리더가 배치를 바꾼 뒤에도 옛 범위를 읽으면
 * "얼마나 남았는지" 를 계속 틀리게 말한다 (§20 · role=separator 규약). */
function syncGutterRange() {
  const layout = effectiveLayout();
  for (const key of ['rail', 'side']) {
    const node = gutters[key];
    if (!node) continue;
    const limit = limitsFor(layout, key);
    node.setAttribute('aria-valuemin', String(limit.min));
    node.setAttribute('aria-valuemax', String(limit.max));
    node.setAttribute('aria-valuenow', String(measuredWidth(key) ?? sizeFor(layout, key)));
  }
}

function buildGutter(key, label) {
  const node = h('div', {
    class: `gutter gutter--${key}`,
    role: 'separator', 'aria-orientation': 'vertical', tabindex: '0',
    'aria-label': label,
    tip: '끌어서 너비 조절 · 더블클릭하면 기본값 · 화살표 키로도 돼요',
  }, h('span', { class: 'gutter__grip', 'aria-hidden': 'true' }));

  const apply = (value, save) => {
    const layout = effectiveLayout();
    const next = clampSize(layout, key, value);
    document.documentElement.style.setProperty(`--${key}-w`, `${next}px`);
    // DJ 레일은 전용 변수를 읽는다 (`applyLayoutSizes` 주석 참고). 끄는 동안에도 같이 박아야
    // 열이 손끝을 따라온다 — 안 그러면 놓는 순간에야 움직이는 이상한 손잡이가 된다.
    if (layout === 'dj' && key === 'rail') {
      document.documentElement.style.setProperty('--rail-dj-w', `${next}px`);
    }
    node.setAttribute('aria-valuenow', String(next));
    // 끄는 동안 문서 전체를 다시 재는 건 낭비다. 저장하는 순간에만 마퀴를 다시 계산한다.
    if (save) { saveSize(layout, key, next); marquee.scan(); }
  };

  let dragging = false;
  let startX = 0;
  let startValue = 0;

  node.addEventListener('pointerdown', (event) => {
    if (event.button !== 0) return;
    dragging = true;
    startX = event.clientX;
    /* **저장값이 아니라 지금 실제로 그려진 폭**에서 시작한다. DJ 처럼 비율로 잡히는
     * 배치는 저장값이 없어서, 저장값으로 시작하면 잡는 순간 열이 툭 튄다. */
    startValue = measuredWidth(key) ?? sizeFor(effectiveLayout(), key);
    node.dataset.drag = '1';
    node.setPointerCapture(event.pointerId);
    document.body.dataset.resizing = 'col';
    event.preventDefault();
  });
  node.addEventListener('pointermove', (event) => {
    if (!dragging) return;
    // 좌측 레일은 오른쪽으로 끌면 넓어지고, 우측 사이드는 반대다.
    const delta = key === 'rail' ? event.clientX - startX : startX - event.clientX;
    apply(startValue + delta, false);
  });
  const finish = () => {
    if (!dragging) return;
    dragging = false;
    delete node.dataset.drag;
    delete document.body.dataset.resizing;
    const current = parseInt(document.documentElement.style.getPropertyValue(`--${key}-w`), 10);
    const layout = effectiveLayout();
    if (Number.isFinite(current)) saveSize(layout, key, clampSize(layout, key, current));
    marquee.scan();
  };
  node.addEventListener('pointerup', finish);
  node.addEventListener('pointercancel', finish);

  node.addEventListener('dblclick', () => {
    const layout = effectiveLayout();
    const def = limitsFor(layout, key).def;
    apply(def, true);
    toast(`${key === 'rail' ? '왼쪽' : '오른쪽'} 열 너비를 기본값으로 되돌렸어요.`, 'ok');
  });

  node.addEventListener('keydown', (event) => {
    const step = event.shiftKey ? 48 : 16;
    let next = null;
    const from = measuredWidth(key) ?? sizeFor(effectiveLayout(), key);
    if (event.key === 'ArrowRight') next = from + (key === 'rail' ? step : -step);
    else if (event.key === 'ArrowLeft') next = from - (key === 'rail' ? step : -step);
    else if (event.key === 'Home') next = limitsFor(effectiveLayout(), key).def;
    if (next === null) return;
    event.preventDefault();
    apply(next, true);
  });

  gutters[key] = node;
  // 드래그하기 전에도 지금 값을 읽을 수 있어야 한다. min/max 만 있으면 스크린리더가
  // "몇 픽셀인지"를 영영 못 말한다 (§20 · role=separator 규약).
  syncGutterRange();
  return node;
}

/** 채팅 열 안에서 목록과 입력창 사이를 세로로 조절한다. */
function bindComposeResize() {
  const node = h('div', {
    class: 'gutter gutter--row',
    role: 'separator', 'aria-orientation': 'horizontal', tabindex: '0',
    'aria-label': '채팅 입력창 높이',
    // 세로 손잡이도 값 범위를 말해야 한다. apply() 가 aria-valuenow 를 이어서 갱신한다.
    'aria-valuemin': '36', 'aria-valuemax': '260', 'aria-valuenow': '36',
    tip: '끌어서 입력창 높이 조절 · 더블클릭하면 기본값이에요',
  }, h('span', { class: 'gutter__grip', 'aria-hidden': 'true' }));
  el.composeGutter = node;
  el.compose.parentElement.insertBefore(node, el.compose);

  const apply = (value, save) => {
    const next = Math.round(Math.min(260, Math.max(36, value)));
    document.documentElement.style.setProperty('--compose-h', `${next}px`);
    el.chatInput.style.height = `${next}px`;
    node.setAttribute('aria-valuenow', String(next));
    if (save) {
      const all = layoutSizes();
      all.chat = Object.assign({}, all.chat, { compose: next });
      prefSet('layoutSizes', JSON.stringify(all));
    }
  };

  let dragging = false;
  let startY = 0;
  let startValue = 36;
  node.addEventListener('pointerdown', (event) => {
    if (event.button !== 0) return;
    dragging = true;
    startY = event.clientY;
    startValue = el.chatInput.getBoundingClientRect().height || 36;
    node.dataset.drag = '1';
    node.setPointerCapture(event.pointerId);
    document.body.dataset.resizing = 'row';
    event.preventDefault();
  });
  node.addEventListener('pointermove', (event) => { if (dragging) apply(startValue + (startY - event.clientY), false); });
  const finish = () => {
    if (!dragging) return;
    dragging = false;
    delete node.dataset.drag;
    delete document.body.dataset.resizing;
    apply(el.chatInput.getBoundingClientRect().height || 36, true);
  };
  node.addEventListener('pointerup', finish);
  node.addEventListener('pointercancel', finish);
  node.addEventListener('dblclick', () => apply(36, true));
  node.addEventListener('keydown', (event) => {
    const step = event.shiftKey ? 40 : 12;
    const current = el.chatInput.getBoundingClientRect().height || 36;
    if (event.key === 'ArrowUp') { event.preventDefault(); apply(current + step, true); }
    else if (event.key === 'ArrowDown') { event.preventDefault(); apply(current - step, true); }
    else if (event.key === 'Home') { event.preventDefault(); apply(36, true); }
  });

  const saved = Number(layoutSizes().chat?.compose);
  if (Number.isFinite(saved) && saved > 36) apply(saved, false);
}

/* ── 헤더 ── */

function buildHeader() {
  el.guildBtn = h('button', {
    class: 'hdr__guild', type: 'button', 'aria-haspopup': 'menu', 'aria-expanded': 'false',
    tip: '다른 서버로 이동',
    onClick: () => toggleMenu(el.guildMenu, el.guildBtn),
  }, h('span', { class: 'hdr__caret' }, '▾'));

  el.guildMenu = h('div', { class: 'dd__menu dd__menu--left', role: 'menu', hidden: true });

  el.presenceBtn = h('button', {
    class: 'hdr__presence', type: 'button',
    tip: '눌러서 지금 누가 듣고 보고 있는지 확인해요',
    onClick: () => { openWhoSheet(); },
  });

  el.themeBtn = h('button', {
    class: 'btn btn--ghost btn--icon', type: 'button', tip: '테마 고르기 · 7가지가 있어요',
    'aria-label': '테마 고르기', 'aria-haspopup': 'menu',
    onClick: (event) => openThemeMenu(event.currentTarget),
  }, themeIcon(themeChoice()));

  el.suggestBtn = h('button', {
    class: 'btn btn--ghost btn--icon hdr__suggest', type: 'button',
    tip: '제안 게시판 열기 · 불편한 걸 적어 두면 반영될 수도 있어요',
    'aria-label': '제안 게시판',
    onClick: openSuggestModal,
  }, '💡');
  el.suggestDot = h('span', { class: 'hdr__dot', hidden: true, 'aria-hidden': 'true' });
  el.suggestBtn.appendChild(el.suggestDot);

  // 집중 배치에서만 보이는 왼쪽 가장자리 손잡이. 검색·대기열을 잠깐 열었다 닫는다.
  el.railDrawerBtn = h('button', {
    class: 'btn btn--ghost btn--icon hdr__raildrawer', type: 'button',
    tip: '검색·대기열 열기', 'aria-label': '검색·대기열 열기',
    onClick: () => openRailDrawer(el.rail.dataset.open !== '1'),
  }, '📋');

  el.drawerBtn = h('button', {
    class: 'btn btn--ghost btn--icon hdr__drawer', type: 'button', tip: '채팅·멤버 열기',
    'aria-label': '우측 패널 열기',
    onClick: () => openSide(activeSideTab),
  }, '💬');
  el.drawerBadge = h('span', { class: 'badge', hidden: true }, '0');
  el.drawerBtn.appendChild(el.drawerBadge);

  el.meBtn = h('button', {
    class: 'hdr__me', type: 'button', 'aria-haspopup': 'menu', 'aria-expanded': 'false',
    tip: '내 권한 · 내 기록 · 설정',
    onClick: () => toggleMenu(el.meMenu, el.meBtn),
  });
  el.meMenu = buildProfileMenu();

  return h('header', { class: 'hdr' },
    h('div', { class: 'hdr__brand' }, '마참뮤직', h('small', null, 'REMOTE')),
    el.railDrawerBtn,
    h('div', { class: 'dd' }, el.guildBtn, el.guildMenu),
    h('div', { class: 'hdr__spacer' }),
    el.presenceBtn,
    el.suggestBtn,
    el.themeBtn,
    el.drawerBtn,
    h('div', { class: 'dd' }, el.meBtn, el.meMenu));
}

/* ── 테마 고르기 (§17.3) ──
 * 이름만 있으면 뭐가 뭔지 모른다. 스와치 세 색을 나란히 보여주고, 올리면 바로 미리보기로 적용한다.
 * 고르지 않고 닫으면 원래 테마로 되돌린다 — 실수로 바뀌어 있으면 그게 제일 당황스럽다.
 */
function openThemeMenu(anchor) {
  const original = themeChoice();
  themePreview = original;
  let done = false;

  const menu = h('div', { class: 'pop pop--menu themepop', role: 'menu', 'aria-label': '테마' });
  for (const [id, meta] of Object.entries(THEMES)) {
    const row = h('button', {
      class: 'themeopt', type: 'button', role: 'menuitemradio',
      'aria-checked': String(id === original),
      tip: meta.desc,
      onMouseenter: () => paintTheme(id),
      onFocus: () => paintTheme(id),
      onClick: () => { done = true; commitTheme(id); close(); toast(`${meta.label} 테마로 바꿨어요.`, 'ok'); },
    },
      h('span', { class: 'themeopt__sw', 'aria-hidden': 'true' },
        ...themeSwatch(id).map((color) => h('i', { style: { background: color } }))),
      h('span', { class: 'themeopt__main' },
        h('strong', null, meta.label),
        h('small', null, meta.desc)),
      id === original ? h('span', { class: 'themeopt__on', 'aria-hidden': 'true' }, '✓') : null);
    if (id === 'auto') row.classList.add('themeopt--auto');
    menu.appendChild(row);
  }

  const close = () => {
    if (!menu.isConnected) return;
    menu.remove();
    document.removeEventListener('pointerdown', onOutside, true);
    document.removeEventListener('keydown', onKey, true);
    if (!done) paintTheme(original);       // 확정 안 했으면 원래대로
    themePreview = null;
  };
  const onOutside = (event) => { if (!menu.contains(event.target) && event.target !== anchor) close(); };
  const onKey = (event) => { if (event.key === 'Escape') { event.stopPropagation(); close(); } };

  document.body.appendChild(menu);
  const rect = anchor.getBoundingClientRect();
  const box = menu.getBoundingClientRect();
  menu.style.left = `${Math.max(8, Math.min(rect.right - box.width, window.innerWidth - box.width - 8))}px`;
  menu.style.top = `${Math.min(rect.bottom + 6, Math.max(8, window.innerHeight - box.height - 8))}px`;
  menu.addEventListener('mouseleave', () => { if (!done) paintTheme(themePreview || original); });
  menu.querySelector('button')?.focus();
  setTimeout(() => {
    document.addEventListener('pointerdown', onOutside, true);
    document.addEventListener('keydown', onKey, true);
  }, 0);
}

function buildProfileMenu() {
  el.meHead = h('div', { class: 'dd__head' });

  const permBtn = h('button', { class: 'dd__item', type: 'button', role: 'menuitem', onClick: () => { closeMenus(); openPermissionSheet(); } },
    h('span', null, '🔐'), h('span', null, '내 권한'));

  el.consoleBtn = h('a', {
    class: 'dd__item', role: 'menuitem', 'data-testid': 'settings-open',
    href: `/music/guilds/${ctx.guildId}/admin`,
  }, h('span', null, '⚙'), h('span', null, '서버 관리 콘솔'));

  // href 는 여기서 정하지 않는다 — 운영 패널은 **다른 도메인**이라 서버가 알려 줘야 한다.
  // `renderMe` 가 권한 응답의 `ops.url` 로 채운다. 그때까지는 눌러도 아무 데도 안 간다.
  el.opsLink = h('a', { class: 'dd__item', role: 'menuitem', target: '_blank', rel: 'noreferrer' },
    h('span', null, '🛠'), h('span', null, '운영 패널'));
  el.ownerLink = h('a', { class: 'dd__item', role: 'menuitem', href: '/music/owner', hidden: true },
    h('span', null, '👑'), h('span', null, '봇 주인 설정'));

  // 서버 승인 (§26.2) — 봇 주인만. 대기 중인 서버가 있으면 개수를 배지로 붙인다.
  el.approvalBtn = h('button', {
    class: 'dd__item', type: 'button', role: 'menuitem', hidden: true,
    tip: '봇을 초대한 서버를 승인하거나 막아요',
    onClick: () => { closeMenus(); openApprovalSheet(); },
  }, h('span', null, '🛡'), h('span', null, '서버 승인'), el.approvalCount = h('span', { class: 'count', hidden: true }));

  el.statsBtn = h('button', {
    class: 'dd__item', type: 'button', role: 'menuitem',
    tip: '담은 곡·재생·받은 반응을 모아 봐요',
    onClick: () => { closeMenus(); openStatsModal(null); },
  }, h('span', null, '📊'), h('span', null, '내 기록'));

  // 버전 버튼을 누르면 역대 패치노트가 뜬다 (§30).
  el.changelogBtn = h('button', {
    class: 'dd__item', type: 'button', role: 'menuitem',
    tip: '무엇이 바뀌었는지 모아 봐요',
    onClick: () => { closeMenus(); openChangelog(); },
  }, h('span', null, '📝'), h('span', null, '패치노트'),
    h('span', { class: 'count' }, ctx.buildId || ''));

  const logout = h('button', {
    class: 'dd__item dd__item--danger', type: 'button', role: 'menuitem',
    onClick: async () => {
      closeMenus();
      if (!(await confirmSheet({ title: '로그아웃', desc: '이 기기에서 리모컨 로그인을 끊어요.', danger: true, confirmText: '로그아웃' }))) return;
      const form = h('form', { method: 'post', action: '/music/logout' },
        h('input', { type: 'hidden', name: 'csrf', value: ctx.csrf }));
      document.body.appendChild(form);
      form.submit();
    },
  }, h('span', null, '↩'), h('span', null, '로그아웃'));

  return h('div', { class: 'dd__menu dd__menu--wide', role: 'menu', hidden: true },
    el.meHead, permBtn, el.statsBtn, el.changelogBtn, el.consoleBtn, el.approvalBtn, el.ownerLink, el.opsLink,
    h('div', { class: 'dd__sep' }),
    buildLayoutPicker(),
    h('div', { class: 'dd__sep' }),
    buildNotifyBox(),
    logout);
}

/* ── 알림 켜고 끄기 (§16 B3) ──
 * 브라우저 권한은 JS로 철회할 수 없다. 그래서 앱이 자기 스위치를 따로 가진다.
 * 꺼 두면 브라우저 알림도, 탭 제목 숫자도 안 띄운다.
 */

const NOTIFY_KINDS = [
  ['song', '내 신청곡이 시작될 때'],
  ['mention', '나를 부를 때 (@멘션)'],
  ['reply', '내 메시지에 답장이 올 때'],
];

function notifySettings() {
  const raw = prefGet('notify');
  let parsed = null;
  try { parsed = raw ? JSON.parse(raw) : null; } catch { parsed = null; }
  const base = { on: 1, song: 1, mention: 1, reply: 1 };
  if (parsed && typeof parsed === 'object') Object.assign(base, parsed);
  return base;
}

function saveNotifySettings(next) {
  prefSet('notify', JSON.stringify(next));
  renderNotifyBox();
  notify.badge(titleBadgeOn() ? unread : 0);
}

/** 탭 제목의 숫자를 띄울지. **브라우저 알림 권한과는 무관하다** — 제목 숫자는 브라우저 알림이
 *  아니라 이 화면이 직접 쓰는 값이라 권한이 필요 없다. 판단 기준은 앱 스위치 하나뿐이고,
 *  두 군데가 서로 다른 기준을 쓰면 켰다 껐다에 따라 숫자가 오락가락한다 (§16 B3). */
function titleBadgeOn() {
  return !!notifySettings().on;
}

/** 앱 스위치 + 종류별 스위치 + 브라우저 권한을 모두 통과해야 울린다. */
function notifyOn(kind) {
  if (!notify.granted()) return false;
  const settings = notifySettings();
  if (!settings.on) return false;
  return kind ? !!settings[kind] : true;
}

function buildNotifyBox() {
  el.notifyMain = h('button', {
    class: 'dd__item dd__item--switch', type: 'button', role: 'menuitemcheckbox',
    onClick: onNotifyMainClick,
  },
    h('span', null, '🔔'),
    h('span', { class: 'dd__grow' }, '알림'),
    h('span', { class: 'sw', 'aria-hidden': 'true' }, h('i')));

  el.notifyKinds = NOTIFY_KINDS.map(([key, label]) => h('button', {
    class: 'dd__item dd__item--sub', type: 'button', role: 'menuitemcheckbox',
    tip: `${label} 알려 드릴게요`,
    onClick: () => {
      const next = notifySettings();
      next[key] = next[key] ? 0 : 1;
      saveNotifySettings(next);
    },
  },
    h('span', null, ''),
    h('span', { class: 'dd__grow' }, label),
    h('span', { class: 'sw sw--sm', 'aria-hidden': 'true' }, h('i'))));

  el.notifyBox = h('div', { class: 'notifybox' }, el.notifyMain, ...el.notifyKinds);
  return el.notifyBox;
}

async function onNotifyMainClick() {
  if (!notify.supported()) { toast('이 브라우저는 알림을 지원하지 않아요.', 'warn'); return; }
  if (Notification.permission === 'denied') {
    toast('브라우저 설정에서 알림이 막혀 있어요. 주소창 옆 자물쇠에서 풀 수 있어요.', 'warn');
    return;
  }
  if (Notification.permission === 'default') {
    const result = await notify.ask();
    if (result !== 'granted') { toast('알림 권한을 받지 못했어요.', 'warn'); renderNotifyBox(); return; }
    const next = notifySettings();
    next.on = 1;
    saveNotifySettings(next);
    toast('알림을 켰어요. 다른 탭을 보고 있을 때만 울려요.', 'ok');
    return;
  }
  const next = notifySettings();
  next.on = next.on ? 0 : 1;
  saveNotifySettings(next);
  toast(next.on ? '알림을 켰어요.' : '알림을 껐어요. 탭 제목의 숫자도 안 띄워요.', 'ok');
}

function renderNotifyBox() {
  if (!el.notifyMain) return;
  const supported = notify.supported();
  const permission = supported ? Notification.permission : 'denied';
  const settings = notifySettings();
  const on = supported && permission === 'granted' && !!settings.on;

  const label = !supported ? '알림을 못 써요'
    : permission === 'denied' ? '알림이 막혀 있어요'
      : permission === 'default' ? '알림 켜기'
        : on ? '알림 켜짐' : '알림 꺼짐';
  el.notifyMain.children[1].textContent = label;
  el.notifyMain.setAttribute('aria-checked', String(on));
  el.notifyMain.dataset.on = on ? '1' : '0';
  setLock(el.notifyMain, !supported || permission === 'denied',
    !supported ? '이 브라우저는 알림을 지원하지 않아요'
      : '브라우저 설정에서 알림이 막혀 있어요');
  if (supported && permission !== 'denied') {
    el.notifyMain.setAttribute('data-tip', permission === 'default'
      ? '누르면 브라우저에 알림 권한을 물어봐요'
      : on ? '지금은 알림이 켜져 있어요 · 누르면 꺼요' : '지금은 알림이 꺼져 있어요 · 누르면 켜요');
  }

  el.notifyKinds.forEach((node, index) => {
    const key = NOTIFY_KINDS[index][0];
    node.hidden = !on;
    node.setAttribute('aria-checked', String(!!settings[key]));
    node.dataset.on = settings[key] ? '1' : '0';
  });
}

/* ── 화면 배치 고르기 ── */

function buildLayoutPicker() {
  el.layoutOpts = Object.entries(LAYOUTS).map(([id, def]) => layoutOption(id, def, 'menuitemradio'));

  const reset = h('button', {
    class: 'dd__item', type: 'button', role: 'menuitem',
    tip: '기본 배치로 되돌려요. 저장해 둔 슬롯은 그대로예요',
    onClick: () => { closeMenus(); resetPanelLayout(); },
  }, h('span', null, '↺'), h('span', null, '패널 배치를 기본으로 되돌리기'));
  el.panelResetBtn = reset;

  // 슬롯·공유는 패널형에서만 의미가 있다. 다른 배치에서는 숨긴다.
  const slots = h('button', {
    class: 'dd__item', type: 'button', role: 'menuitem',
    tip: '배치를 여러 개 저장해 두거나, 코드로 남과 주고받아요',
    onClick: () => { closeMenus(); openSlotSheet(); },
  }, h('span', null, '▦'), h('span', null, '배치 슬롯 · 공유'));
  el.panelSlotsBtn = slots;

  return frag(
    h('div', { class: 'dd__label' }, '화면 배치'),
    h('div', { class: 'lay', role: 'group', 'aria-label': '화면 배치' }, ...el.layoutOpts),
    slots,
    reset);
}

/** 프로필 메뉴와 첫 진입 시트가 같은 카드를 쓴다. 6개라 3×2로 놓인다. */
function layoutOption(id, def, role) {
  return h('button', {
    class: 'lay__opt', type: 'button', role,
    'aria-checked': String(id === activeLayout),
    dataset: { layout: id },
    tip: def.when,
    onClick: () => setLayout(id),
  },
    h('span', { class: `lay__glyph lay__glyph--${id}`, 'aria-hidden': 'true' },
      ...def.cells.map((main) => h('i', { class: main ? 'is-main' : null }))),
    h('strong', null, def.label, layoutHint(id) ? h('span', { class: 'chip chip--accent' }, layoutHint(id)) : null),
    h('small', null, def.desc));
}

/** 새로고침 없이 즉시 바꾼다. 3단↔2단은 그리드만, 패널형은 도킹 판으로 갈아 끼운다. */
function setLayout(id, quiet) {
  const next = LAYOUTS[id] ? id : 'three';
  layoutChosen = true;
  if (next === activeLayout) { prefSet('layout', next); syncLayoutOptions(); return; }
  activeLayout = next;
  prefSet('layout', next);
  applyLayout();
  if (!quiet) {
    toast(next === 'panel' && narrowScreen()
      ? '패널 배치를 골랐어요. 화면이 좁아서 지금은 단일 화면으로 보여드려요.'
      : `${LAYOUTS[next].label} 배치로 바꿨어요.`, 'ok');
  }
}

function syncLayoutOptions() {
  for (const node of el.layoutOpts || []) {
    node.setAttribute('aria-checked', String(node.dataset.layout === activeLayout));
  }
  /* **`activeLayout` 이 아니라 `panelMode()` 로 판단한다.**
   *
   * 패널을 골라 둔 계정이 680px 이하로 들어오면 화면은 3단으로 강등되는데
   * (`effectiveLayout`), 이 두 줄이 고른 값만 보고 있어서 도킹 전용 항목이 그대로
   * 남아 있었다. 계정 설정이 기기 간에 따라다니므로 "데스크톱에서 패널을 고르고
   * 휴대폰으로 접속" 이라는 흔한 경로에서 그대로 재현된다.
   *
   * 게다가 눌러도 아무 일이 없는 것이 아니라 **저장은 됐다** — `resetPanelLayout` 이
   * `savePanelLayout()` 을 먼저 하고 `renderDock()` 만 패널일 때 부른다. 3단 화면에서
   * 무심코 누르면 쌓아 둔 패널 배치가 조용히 날아갔다. */
  const panel = panelMode();
  if (el.panelResetBtn) el.panelResetBtn.hidden = !panel;
  if (el.panelSlotsBtn) el.panelSlotsBtn.hidden = !panel;
}

function applyLayout() {
  const atEnd = nearChatEnd();
  const layout = effectiveLayout();

  // 전환 순간에 드로어가 슬라이드해 들어오는 등의 잔상이 남지 않게 한 프레임 동안 전환을 끈다
  el.portal.dataset.swap = '1';
  document.documentElement.dataset.layout = layout;
  el.portal.dataset.layout = layout;
  openDrawer(false);
  openRailDrawer(false);
  el.railDrawerBtn.hidden = !railDrawerActive();
  syncLayoutOptions();

  if (layout === 'panel') mountDock();
  else unmountDock();

  applyLayoutSizes();

  requestAnimationFrame(() => {
    delete el.portal.dataset.swap;
    if (atEnd) scrollChatToEnd(false);
    marquee.scan();
    scheduleViz();
  });
}

/** 서버에서 받은 개인 설정을 화면에 반영한다. 로컬 값과 다르면 서버 쪽이 이긴다. */
function applyServerPrefs() {
  const savedTheme = prefGet('theme');
  if (THEMES[savedTheme] && resolveTheme(savedTheme) !== document.documentElement.dataset.theme) {
    paintTheme(savedTheme);
    try { localStorage.setItem(LS.theme, savedTheme); } catch { /* 시크릿 모드 */ }
  }
  syncAuditChips();
  renderNotifyBox();

  const savedLyrics = prefGet('lyricsOpen') === '1';
  if (savedLyrics !== lyricsOpen && el.lyricsToggle) {
    lyricsOpen = savedLyrics;
    el.lyricsToggle.setAttribute('aria-expanded', String(lyricsOpen));
    el.lyricsToggle.classList.toggle('btn--primary', lyricsOpen);
    if (!panelMode()) el.lyricsBox.hidden = !lyricsOpen;
    if (lyricsOpen) loadLyrics();
  }

  dockTree = readDockTree();
  const savedLayout = prefGet('layout');
  if (LAYOUTS[savedLayout]) {
    layoutChosen = true;
    if (savedLayout !== activeLayout) { activeLayout = savedLayout; applyLayout(); return; }
  }
  applyLayoutSizes();
  if (panelMode()) renderDock();
}

/* ── 첫 진입 배치 선택 시트 (§3) ── */

let layoutSheetOpen = false;

function openLayoutSheet() {
  if (layoutSheetOpen) return;
  layoutSheetOpen = true;
  let handle = null;

  // 권하는 배치를 맨 앞에 둔다. 나머지 순서는 원래대로.
  const rec = recommendedLayout();
  const entries = Object.entries(LAYOUTS).sort((a, b) => (b[0] === rec) - (a[0] === rec));

  const cards = entries.map(([id, def]) => h('button', {
    class: 'pick__card', type: 'button', dataset: { layout: id },
    tip: def.when,
    onClick: () => { setLayout(id, true); handle?.close(id); },
  },
    h('span', { class: `lay__glyph lay__glyph--${id}`, 'aria-hidden': 'true' },
      ...def.cells.map((main) => h('i', { class: main ? 'is-main' : null }))),
    h('strong', null, def.label, layoutHint(id) ? h('span', { class: 'chip chip--accent' }, layoutHint(id)) : null),
    h('p', null, def.desc),
    h('small', null, def.extra)));

  handle = sheet({
    title: '화면을 어떻게 볼까요',
    desc: '처음 오셨네요. 여섯 가지 중 마음에 드는 걸 고르면 바로 그렇게 보여드려요.',
    wide: true,
    dismissValue: null,
    body: h('div', null,
      h('div', { class: 'pick' }, ...cards),
      h('p', { class: 'hint', style: { marginTop: 'var(--sp-4)' } },
        '나중에 프로필 메뉴에서 언제든 바꿀 수 있어요.')),
    actions: [],
  });

  handle.result.then((value) => {
    layoutSheetOpen = false;
    // ✕나 Esc로 닫아도 고른 것으로 쳐서 다시 묻지 않는다. 아무 말이 없으면 권하는 배치로.
    // setLayout을 거치므로 패널형이어도 도킹 판이 제대로 붙는다.
    if (!value) setLayout(recommendedLayout(), true);
    toast(`${LAYOUTS[activeLayout].label} 배치로 시작할게요.`, 'ok');
  });
}

/* ═══════════════════════ 패널형 도킹 (§7.2) ═══════════════════════
 * 트리는 { type:'split', dir:'row'|'col', ratio, a, b } 와
 *        { type:'tabs', panels:[...], active } 두 가지뿐이다.
 * 화면을 다시 그릴 때도 패널 알맹이는 **옮기기만** 한다. 새로 만들면 이벤트와 data-testid가 죽는다.
 */

/* 패널 알맹이가 원래 살던 자리. 패널형을 끄면 이 순서대로 되돌린다. */
const HOME_ORDER = {
  stage: ['now', 'lyrics'],
  rail: ['search', 'charts', 'queue', 'library'],
  side: ['chat', 'members', 'recent', 'audit'],
};

let dockTree = null;
let dockDrag = null;
let dockGid = 0;

function panelNode(id) {
  if (id === 'now') return el.nowCard;
  if (id === 'lyrics') return el.lyricsBox;
  if (el.railPanes && el.railPanes[id]) return el.railPanes[id];
  return el.sidePanes ? el.sidePanes[id] : null;
}

function homeHost(id) {
  if (HOME_ORDER.stage.includes(id)) return { host: el.stageScroll, order: HOME_ORDER.stage };
  if (HOME_ORDER.rail.includes(id)) return { host: el.railBody, order: HOME_ORDER.rail };
  return { host: el.sideBody, order: HOME_ORDER.side };
}

function rememberPanelHomes() {
  // 알맹이가 있어야 할 컨테이너는 buildRail/buildStage/buildSide가 el에 담아 뒀다.
  // 여기서는 존재만 확인한다 — 순서는 HOME_ORDER가 안다.
  for (const id of Object.keys(PANELS)) {
    if (!panelNode(id)) console.warn('[dock] 패널 알맹이를 못 찾았어요:', id);
  }
}

/** 패널 알맹이를 제자리로 돌려보낸다. 순서를 지켜 끼워 넣는다. */
function homePanel(id) {
  const node = panelNode(id);
  if (!node) return;
  const { host, order } = homeHost(id);
  if (!host) return;
  if (node.parentElement === host) return;
  let ref = null;
  for (let i = order.indexOf(id) + 1; i < order.length; i += 1) {
    const later = panelNode(order[i]);
    if (later && later.parentElement === host) { ref = later; break; }
  }
  host.insertBefore(node, ref);
}

/* ── 트리 만들기·검사 ── */

function defaultDockTree() {
  return {
    type: 'split', dir: 'row', ratio: 0.72,
    a: {
      type: 'split', dir: 'col', ratio: 0.56,
      a: { type: 'tabs', panels: ['now'], active: 'now' },
      b: { type: 'tabs', panels: ['queue', 'search', 'charts', 'library'], active: 'queue' },
    },
    b: { type: 'tabs', panels: ['chat', 'members', 'recent', 'audit'], active: 'chat' },
  };
}

/** 저장된 값은 남이 손댔을 수도 있다. 모르는 건 버리고 중복은 지운다. */
function sanitizeTree(raw, seen = new Set()) {
  if (!raw || typeof raw !== 'object') return null;
  if (raw.type === 'split') {
    const a = sanitizeTree(raw.a, seen);
    const b = sanitizeTree(raw.b, seen);
    if (a && b) {
      const ratio = Number(raw.ratio);
      return {
        type: 'split',
        dir: raw.dir === 'col' ? 'col' : 'row',
        ratio: Number.isFinite(ratio) ? Math.min(0.88, Math.max(0.12, ratio)) : 0.5,
        a, b,
      };
    }
    return a || b;
  }
  if (raw.type !== 'tabs') return null;
  const panels = (Array.isArray(raw.panels) ? raw.panels : [])
    .filter((id) => PANELS[id] && !seen.has(id));
  for (const id of panels) seen.add(id);
  if (!panels.length) return null;
  return { type: 'tabs', panels, active: panels.includes(raw.active) ? raw.active : panels[0] };
}

function readDockTree() {
  return sanitizeTree(prefJson('panelLayout')) || defaultDockTree();
}

function serializeTree(node) {
  if (node.type === 'split') {
    return { type: 'split', dir: node.dir, ratio: Number(node.ratio.toFixed(3)), a: serializeTree(node.a), b: serializeTree(node.b) };
  }
  return { type: 'tabs', panels: node.panels.slice(), active: node.active };
}

function savePanelLayout() {
  if (!dockTree) return;
  prefSet('panelLayout', JSON.stringify(serializeTree(dockTree)));
}

/* ═══════════════════════ 배치 슬롯과 공유 (패널형 전용) ═══════════════════════
 * 슬롯은 계정(prefs.panelSlots)에 저장한다. 기기를 바꿔도 따라온다.
 * 공유는 서버를 거치지 않는다 — 트리를 그대로 문자열로 만들어 주고받는다.
 * 남의 코드를 붙여넣는 자리라 sanitizeTree 로 반드시 걸러서 쓴다.
 */

const MAX_SLOTS = 5;

function readSlots() {
  const raw = prefJson('panelSlots');
  if (!Array.isArray(raw)) return [];
  return raw
    .map((slot) => {
      const tree = sanitizeTree(slot && slot.tree);
      if (!tree) return null;
      return { name: escapeText(String(slot.name || '이름 없음')).slice(0, 24), tree };
    })
    .filter(Boolean)
    .slice(0, MAX_SLOTS);
}

function writeSlots(slots) {
  prefSet('panelSlots', JSON.stringify(slots.slice(0, MAX_SLOTS)));
}

function saveSlot(name) {
  if (!dockTree) return;
  const slots = readSlots();
  const clean = escapeText(String(name || '').trim()).slice(0, 24) || `배치 ${slots.length + 1}`;
  const tree = serializeTree(dockTree);
  const at = slots.findIndex((slot) => slot.name === clean);
  if (at >= 0) slots[at] = { name: clean, tree };
  else if (slots.length >= MAX_SLOTS) { toast(`슬롯은 ${MAX_SLOTS}개까지예요. 하나를 덮어써 주세요.`, 'warn'); return; }
  else slots.push({ name: clean, tree });
  writeSlots(slots);
  toast(`"${clean}" 에 저장했어요.`, 'ok');
}

function loadSlot(index) {
  const slot = readSlots()[index];
  if (!slot) return;
  dockTree = slot.tree;
  savePanelLayout();
  if (panelMode()) renderDock();
  toast(`"${slot.name}" 배치를 불러왔어요.`, 'ok');
}

function deleteSlot(index) {
  const slots = readSlots();
  if (!slots[index]) return;
  const [gone] = slots.splice(index, 1);
  writeSlots(slots);
  toast(`"${gone.name}" 슬롯을 지웠어요.`, 'ok');
}

/** 트리 → 공유 코드. 사람이 실수로 자르기 쉬운 문자를 피하려고 base64url 로 만든다. */
function encodeLayout(tree) {
  const json = JSON.stringify(serializeTree(tree));
  const bytes = new TextEncoder().encode(json);
  let binary = '';
  for (const byte of bytes) binary += String.fromCharCode(byte);
  return 'MCM1' + btoa(binary).replace(/\+/g, '-').replace(/\//g, '_').replace(/=+$/, '');
}

/** 공유 코드 → 트리. **반드시 sanitizeTree 를 통과시킨다** — 남이 준 문자열이다. */
function decodeLayout(code) {
  const raw = String(code || '').trim().replace(/\s+/g, '');
  if (!raw.startsWith('MCM1')) return null;
  try {
    const b64 = raw.slice(4).replace(/-/g, '+').replace(/_/g, '/');
    const binary = atob(b64 + '='.repeat((4 - (b64.length % 4)) % 4));
    const bytes = Uint8Array.from(binary, (ch) => ch.charCodeAt(0));
    return sanitizeTree(JSON.parse(new TextDecoder().decode(bytes)));
  } catch {
    return null;
  }
}

async function copyLayoutCode() {
  if (!dockTree) return;
  const code = encodeLayout(dockTree);
  try {
    await navigator.clipboard.writeText(code);
    toast('배치 코드를 복사했어요. 붙여넣어 공유하세요.', 'ok');
  } catch {
    // 클립보드가 막힌 환경(비 HTTPS 등)에서는 직접 고를 수 있게 보여준다.
    sheet({
      title: '배치 코드',
      desc: '아래 코드를 전체 복사해서 공유해 주세요.',
      body: h('textarea', {
        class: 'field', rows: '4', readonly: true, value: code,
        ref: (node) => setTimeout(() => { node.focus(); node.select(); }, 20),
      }),
      actions: [{ label: '닫기', kind: 'primary', value: true, autofocus: false }],
    });
  }
}

async function importLayoutSheet() {
  const input = h('textarea', {
    class: 'field', rows: '4', placeholder: 'MCM1... 로 시작하는 코드를 붙여넣어 주세요',
    ref: (node) => setTimeout(() => node.focus(), 20),
  });
  const ok = await sheet({
    title: '배치 코드 가져오기',
    desc: '남이 준 코드를 붙여넣으면 그 사람 배치를 그대로 써요. 지금 배치는 덮어써요.',
    body: input,
    actions: [
      { label: '취소', kind: 'ghost', value: false },
      { label: '가져오기', kind: 'primary', value: true },
    ],
  });
  if (!ok) return;
  const tree = decodeLayout(input.value);
  if (!tree) { toast('코드를 알아볼 수 없어요. 전체를 복사했는지 확인해 주세요.', 'danger'); return; }
  dockTree = tree;
  savePanelLayout();
  if (panelMode()) renderDock();
  toast('배치를 가져왔어요.', 'ok');
}

/** 슬롯 목록 시트 — 저장·불러오기·삭제·공유를 한 자리에 모은다. */
async function openSlotSheet() {
  const slots = readSlots();
  const nameInput = h('input', {
    class: 'field', type: 'text', maxlength: '24',
    placeholder: `지금 배치 이름 (예: 노래고를때)`,
    ref: (node) => setTimeout(() => node.focus(), 20),
  });
  const list = h('div', { class: 'slotlist' },
    slots.length
      ? slots.map((slot, index) => h('div', { class: 'slotrow' },
        h('button', {
          class: 'slotrow__load', type: 'button', tip: `"${slot.name}" 배치로 바꿔요`,
          onClick: () => { closeSheets(); loadSlot(index); },
        }, h('span', null, '▦'), h('span', null, slot.name)),
        h('button', {
          class: 'btn btn--sm btn--ghost', type: 'button', tip: '지금 배치로 덮어써요',
          onClick: () => { saveSlot(slot.name); },
        }, '덮어쓰기'),
        h('button', {
          class: 'btn btn--sm btn--danger', type: 'button', tip: '이 슬롯을 지워요',
          onClick: (event) => { deleteSlot(index); event.currentTarget.closest('.slotrow').remove(); },
        }, '✕')))
      : h('p', { class: 'hint' }, '저장한 배치가 아직 없어요.'));

  const action = await sheet({
    title: '배치 슬롯',
    desc: `배치를 ${MAX_SLOTS}개까지 저장해 두고 골라 쓸 수 있어요. 계정에 저장돼서 다른 기기에서도 그대로예요.`,
    body: h('div', { class: 'slotbox' }, list, nameInput),
    wide: true,
    actions: [
      { label: '닫기', kind: 'ghost', value: 'close' },
      { label: '📋 코드 복사', kind: 'ghost', value: 'copy' },
      { label: '📥 코드 가져오기', kind: 'ghost', value: 'import' },
      { label: '＋ 지금 배치 저장', kind: 'primary', value: 'save' },
    ],
  });
  if (action === 'save') saveSlot(nameInput.value);
  else if (action === 'copy') copyLayoutCode();
  else if (action === 'import') importLayoutSheet();
}

/** 시트 안의 버튼이 시트를 닫아야 할 때 쓴다. */
function closeSheets() {
  document.querySelectorAll('.sheet-back').forEach((back) => back.remove());
}

/* ── 트리 조작 ── */

function eachNode(node, fn, parent = null) {
  if (!node) return;
  fn(node, parent);
  if (node.type === 'split') { eachNode(node.a, fn, node); eachNode(node.b, fn, node); }
}

function findGroup(predicate) {
  let hit = null;
  eachNode(dockTree, (node) => { if (!hit && node.type === 'tabs' && predicate(node)) hit = node; });
  return hit;
}

function parentOf(target) {
  let parent = null;
  eachNode(dockTree, (node) => {
    if (node.type === 'split' && (node.a === target || node.b === target)) parent = node;
  });
  return parent;
}

function replaceNode(target, replacement) {
  if (dockTree === target) { dockTree = replacement; return true; }
  const parent = parentOf(target);
  if (!parent) return false;
  if (parent.a === target) parent.a = replacement; else parent.b = replacement;
  return true;
}

function openPanels() {
  const ids = new Set();
  eachNode(dockTree, (node) => { if (node.type === 'tabs') for (const id of node.panels) ids.add(id); });
  return ids;
}

/** 그룹에서 패널 하나를 뺀다. 그룹이 비면 그룹째 접는다(마지막 하나는 남긴다). */
function detachPanel(id) {
  const group = findGroup((node) => node.panels.includes(id));
  if (!group) return null;
  group.panels = group.panels.filter((panel) => panel !== id);
  if (group.active === id) group.active = group.panels[0] || null;
  if (!group.panels.length && dockTree !== group) {
    const parent = parentOf(group);
    if (parent) replaceNode(parent, parent.a === group ? parent.b : parent.a);
  }
  return group;
}

/* ── 화면 붙이기·떼기 ── */

function mountDock() {
  if (!dockTree) dockTree = readDockTree();
  el.grid.hidden = true;
  el.dock.hidden = false;
  renderDock();
}

function unmountDock() {
  if (el.dock.hidden && !el.dock.firstChild) { el.grid.hidden = false; return; }
  for (const id of Object.keys(PANELS)) homePanel(id);
  clear(el.dock);
  el.dock.hidden = true;
  el.grid.hidden = false;
  // 그리드 쪽 탭 상태를 되살린다
  for (const [key, pane] of Object.entries(el.railPanes || {})) pane.hidden = key !== activeRailTab;
  for (const [key, pane] of Object.entries(el.sidePanes || {})) pane.hidden = key !== activeSideTab;
  el.lyricsBox.hidden = !lyricsOpen;
  el.nowCard.hidden = false;
}

function layoutDock() {
  if (!panelMode()) return;
  marquee.scan(el.dock);
}

function renderDock() {
  const scrollWasAtEnd = nearChatEnd();
  clear(el.dock);
  el.dock.appendChild(buildDockNode(dockTree));
  el.dock.appendChild(dropOverlay());

  // 트리에 없는 패널은 원래 자리로 돌려보낸다(패널형을 끌 때 바로 찾을 수 있게)
  const open = openPanels();
  for (const id of Object.keys(PANELS)) if (!open.has(id)) homePanel(id);

  requestAnimationFrame(() => {
    if (scrollWasAtEnd) scrollChatToEnd(false);
    marquee.scan(el.dock);
    scheduleViz();
  });
}

function dropOverlay() {
  if (!el.dockDrop) el.dockDrop = h('div', { class: 'dk-drop', hidden: true, 'aria-hidden': 'true' });
  return el.dockDrop;
}

function buildDockNode(node) {
  if (node.type === 'split') {
    const a = h('div', { class: 'dk-slot', style: { flexGrow: String(node.ratio) } }, buildDockNode(node.a));
    const b = h('div', { class: 'dk-slot', style: { flexGrow: String(1 - node.ratio) } }, buildDockNode(node.b));
    const divider = buildDivider(node);
    const wrap = h('div', { class: `dk-split dk-split--${node.dir}` }, a, divider, b);
    node.__slotA = a;
    node.__slotB = b;
    return wrap;
  }
  return buildDockGroup(node);
}

function buildDivider(split) {
  const node = h('div', {
    class: 'dk-div', role: 'separator', tabindex: '0',
    'aria-orientation': split.dir === 'row' ? 'vertical' : 'horizontal',
    'aria-label': '패널 크기 조절',
    tip: '끌어서 크기 조절 · 더블클릭하면 반반이에요',
  });

  const setRatio = (value) => {
    split.ratio = Math.min(0.88, Math.max(0.12, value));
    if (split.__slotA) split.__slotA.style.flexGrow = String(split.ratio);
    if (split.__slotB) split.__slotB.style.flexGrow = String(1 - split.ratio);
    node.setAttribute('aria-valuenow', String(Math.round(split.ratio * 100)));
  };

  let dragging = false;
  node.addEventListener('pointerdown', (event) => {
    if (event.button !== 0) return;
    dragging = true;
    node.dataset.drag = '1';
    node.setPointerCapture(event.pointerId);
    document.body.dataset.resizing = split.dir === 'row' ? 'col' : 'row';
    event.preventDefault();
  });
  node.addEventListener('pointermove', (event) => {
    if (!dragging) return;
    const box = node.parentElement.getBoundingClientRect();
    const ratio = split.dir === 'row'
      ? (event.clientX - box.left) / Math.max(1, box.width)
      : (event.clientY - box.top) / Math.max(1, box.height);
    setRatio(ratio);
  });
  const finish = () => {
    if (!dragging) return;
    dragging = false;
    delete node.dataset.drag;
    delete document.body.dataset.resizing;
    savePanelLayout();     // 끄는 동안이 아니라 끝난 뒤 한 번만
    marquee.scan(el.dock);
  };
  node.addEventListener('pointerup', finish);
  node.addEventListener('pointercancel', finish);
  node.addEventListener('dblclick', () => { setRatio(0.5); savePanelLayout(); });
  node.addEventListener('keydown', (event) => {
    const step = event.shiftKey ? 0.08 : 0.02;
    if (event.key === 'ArrowRight' || event.key === 'ArrowDown') { event.preventDefault(); setRatio(split.ratio + step); savePanelLayout(); }
    else if (event.key === 'ArrowLeft' || event.key === 'ArrowUp') { event.preventDefault(); setRatio(split.ratio - step); savePanelLayout(); }
    else if (event.key === 'Home') { event.preventDefault(); setRatio(0.5); savePanelLayout(); }
  });

  node.setAttribute('aria-valuemin', '12');
  node.setAttribute('aria-valuemax', '88');
  node.setAttribute('aria-valuenow', String(Math.round(split.ratio * 100)));
  return node;
}

function buildDockGroup(group) {
  if (!group.__gid) group.__gid = `g${++dockGid}`;

  const tabs = h('div', { class: 'dk-tabs', role: 'tablist', 'aria-label': '패널 탭' });
  const tabNodes = group.panels.map((id) => buildDockTab(group, id));
  for (const node of tabNodes) tabs.appendChild(node);
  bindTablistKeys(tabNodes, (node) => activateDockPanel(group, node.dataset.panel));

  // 닫은 패널을 되살리는 유일한 입구다. 아이콘만 두면 패널을 닫은 사람이
  // "되돌릴 방법이 없다"고 느낀다. 라벨을 붙이고, 닫아 둔 게 있으면 개수까지 보여준다.
  const closedCount = Object.keys(PANELS).length - openPanels().size;
  tabs.appendChild(h('button', {
    class: 'dk-add', type: 'button',
    dataset: { closed: closedCount > 0 ? '1' : '0' },
    tip: closedCount > 0
      ? `닫아 둔 창 ${closedCount}개를 여기서 다시 열어요`
      : '창을 추가해요. 지금은 전부 열려 있어요',
    'aria-label': '패널 추가',
    onClick: (event) => openAddPanelMenu(group, event.currentTarget),
  }, h('span', { 'aria-hidden': 'true' }, '＋'), h('span', null, '창'),
     closedCount > 0 ? h('span', { class: 'dk-add__n' }, String(closedCount)) : null));

  const body = h('div', { class: 'dk-body' });
  for (const id of group.panels) {
    const node = panelNode(id);
    if (!node) continue;
    node.hidden = id !== group.active;
    body.appendChild(node);
  }

  const wrap = h('div', { class: 'dk-group', dataset: { gid: group.__gid } }, tabs, body);
  group.__el = wrap;
  return wrap;
}

/* 탭 하나는 "전환"과 "닫기" 두 조작을 가진다. `<button>` 안에 `<button>` 을 넣으면 HTML이
 * 깨지고(브라우저가 파싱 단계에서 풀어 버린다) 보조기술에서 두 버튼이 하나로 뭉친다.
 * 그래서 바깥은 role=tab 을 단 div 로 두고 안쪽 ✕ 만 진짜 버튼으로 남긴다.
 * div 는 키보드가 안 먹으므로 Enter/Space 를 직접 받는다. */
function buildDockTab(group, id) {
  const meta = PANELS[id] || { icon: '·', label: id };
  const pick = () => {
    // 끌어서 옮긴 직후에 click이 한 번 더 온다. 그건 탭 전환이 아니다.
    if (tab.__afterDrag) { tab.__afterDrag = false; return; }
    activateDockPanel(group, id);
  };
  const tab = h('div', {
    class: 'dk-tab', role: 'tab', tabindex: '0',
    'aria-selected': String(group.active === id),
    tip: `${meta.label} 창을 앞으로 가져와요`,
    dataset: { panel: id },
    onClick: pick,
    onKeydown: (event) => {
      if (event.key !== 'Enter' && event.key !== ' ') return;
      event.preventDefault();
      pick();
    },
  },
    h('span', { 'aria-hidden': 'true' }, meta.icon),
    h('span', null, meta.label));

  // 마지막 하나 남은 창은 못 닫는다. 눌러도 아무 일이 없는 버튼을 그냥 두면 고장으로 보이니
  // 미리 비활성으로 알려 준다. (§23.3 — 막힌 컨트롤에는 이유가 붙는다)
  const isLast = openPanels().size <= 1;
  const close = h('button', {
    class: ['dk-x', isLast && 'is-locked'],
    type: 'button',
    tip: isLast ? '창이 하나뿐이라 닫을 수 없어요' : `${meta.label} 닫기`,
    'aria-label': isLast ? '창이 하나뿐이라 닫을 수 없어요' : `${meta.label} 닫기`,
    'aria-disabled': isLast ? 'true' : null,
    onClick: (event) => { event.stopPropagation(); if (!isLast) closeDockPanel(id); },
  }, '✕');
  tab.appendChild(close);

  bindTabDrag(tab, id, close);
  return tab;
}

function activateDockPanel(group, id) {
  if (group.active === id) return;
  group.active = id;
  for (const tab of group.__el.querySelectorAll('.dk-tab')) {
    tab.setAttribute('aria-selected', String(tab.dataset.panel === id));
  }
  for (const panel of group.panels) {
    const node = panelNode(panel);
    if (node) node.hidden = panel !== id;
  }
  savePanelLayout();
  onPanelShown(id);
}

/** 패널을 열면 그 탭이 필요로 하는 데이터도 같이 챙긴다. */
function onPanelShown(id) {
  if (id === 'chat') { markChatRead(); scrollChatToEnd(false); }
  if (id === 'audit') loadAudit();
  if (id === 'charts') loadCharts();
  if (id === 'lyrics' && lyricsOpen) loadLyrics();
  marquee.scan(el.dock);
  scheduleViz();
}

function closeDockPanel(id) {
  if (!dockTree) return;
  if (openPanels().size <= 1) { toast('마지막 패널까지 닫을 수는 없어요.', 'warn'); return; }
  detachPanel(id);
  if (id === 'lyrics') {
    lyricsOpen = false;
    prefSet('lyricsOpen', '0');
    el.lyricsToggle.setAttribute('aria-expanded', 'false');
    el.lyricsToggle.classList.remove('btn--primary');
  }
  renderDock();
  savePanelLayout();
}

function addDockPanel(id, group) {
  if (!dockTree || !PANELS[id]) return;
  if (openPanels().has(id)) { focusDockPanel(id); return; }
  const target = group && dockTree && findGroup((node) => node === group)
    ? group
    : findGroup(() => true);
  if (!target) return;
  target.panels.push(id);
  target.active = id;
  renderDock();
  savePanelLayout();
  onPanelShown(id);
}

/** 이미 열려 있는 패널을 앞으로 끌어온다. 그리드 배치의 setRailTab/openSide 자리다. */
function focusDockPanel(id) {
  if (!dockTree) return false;
  const group = findGroup((node) => node.panels.includes(id));
  if (!group) { addDockPanel(id); return true; }
  activateDockPanel(group, id);
  return true;
}

function openAddPanelMenu(group, anchor) {
  const open = openPanels();
  const closed = Object.entries(PANELS).filter(([id]) => !open.has(id));
  const menu = h('div', { class: 'pop pop--menu' },
    closed.length
      ? closed.map(([id, meta]) => h('button', {
        class: 'dd__item', type: 'button',
        onClick: () => { menu.remove(); addDockPanel(id, group); },
      }, h('span', null, meta.icon), h('span', null, meta.label)))
      : h('div', { class: 'hint', style: { padding: 'var(--sp-2) var(--sp-3)' } }, '전부 열려 있어요.'));

  document.body.appendChild(menu);
  const rect = anchor.getBoundingClientRect();
  const box = menu.getBoundingClientRect();
  menu.style.left = `${Math.max(8, Math.min(rect.left, window.innerWidth - box.width - 8))}px`;
  menu.style.top = `${Math.min(rect.bottom + 4, window.innerHeight - box.height - 8)}px`;
  menu.querySelector('button')?.focus();

  const close = (event) => {
    if (menu.contains(event.target)) return;
    menu.remove();
    document.removeEventListener('pointerdown', close, true);
  };
  setTimeout(() => document.addEventListener('pointerdown', close, true), 0);
}

function resetPanelLayout() {
  /* 화면에 없는 도킹 트리를 **저장으로 덮어쓰지 않는다.** 메뉴에서 새는 길은 막았지만
   * (`syncLayoutOptions`), 이 함수가 다른 경로로 불려도 같은 사고가 나면 안 된다.
   * 되돌리기는 되돌릴 방법이 없는 조작이라 여기서 한 번 더 막는다. */
  if (!panelMode()) {
    toast('패널 배치일 때만 되돌릴 수 있어요.', 'warn');
    return;
  }
  dockTree = defaultDockTree();
  savePanelLayout();
  renderDock();
  toast('패널 배치를 기본으로 되돌렸어요.', 'ok');
}

/* ── 탭 끌어서 옮기기 ──
 * 드롭 위치는 끌고 있는 동안 반투명 하이라이트로 미리 보여준다. 안 보이면 못 쓴다.
 */

function bindTabDrag(tab, id, closeBtn) {
  tab.addEventListener('pointerdown', (event) => {
    if (event.button !== 0 || closeBtn.contains(event.target)) return;
    const startX = event.clientX;
    const startY = event.clientY;
    let armed = false;

    const move = (moveEvent) => {
      if (!armed) {
        if (Math.abs(moveEvent.clientX - startX) + Math.abs(moveEvent.clientY - startY) < 5) return;
        armed = true;
        startTabDrag(id, moveEvent);
      }
      updateTabDrag(moveEvent);
    };
    const up = (upEvent) => {
      document.removeEventListener('pointermove', move);
      document.removeEventListener('pointerup', up);
      document.removeEventListener('pointercancel', cancel);
      if (armed) { tab.__afterDrag = true; endTabDrag(upEvent); upEvent.preventDefault(); }
    };
    const cancel = () => {
      document.removeEventListener('pointermove', move);
      document.removeEventListener('pointerup', up);
      document.removeEventListener('pointercancel', cancel);
      cancelTabDrag();
    };
    document.addEventListener('pointermove', move);
    document.addEventListener('pointerup', up);
    document.addEventListener('pointercancel', cancel);
  });
}

function startTabDrag(id, event) {
  const meta = PANELS[id] || { icon: '·', label: id };
  const ghost = h('div', { class: 'dk-ghost' }, h('span', null, meta.icon), h('span', null, meta.label));
  document.body.appendChild(ghost);
  document.body.dataset.dragging = 'tab';
  dockDrag = { id, ghost, target: null, zone: null };
  updateTabDrag(event);
}

function updateTabDrag(event) {
  if (!dockDrag) return;
  dockDrag.ghost.style.left = `${event.clientX + 12}px`;
  dockDrag.ghost.style.top = `${event.clientY + 12}px`;

  dockDrag.ghost.style.visibility = 'hidden';
  const under = document.elementFromPoint(event.clientX, event.clientY);
  dockDrag.ghost.style.visibility = '';
  const groupEl = under?.closest?.('.dk-group');
  if (!groupEl) { hideDropHint(); dockDrag.target = null; return; }

  const group = findGroup((node) => node.__gid === groupEl.dataset.gid);
  if (!group) { hideDropHint(); dockDrag.target = null; return; }

  /* **탭 바 위에서는 분할하지 않는다 — 순서를 바꾼다.**
   *
   * 예전에는 드롭 존을 그룹 박스 전체 기준으로만 계산했다. 그런데 탭 바는 그룹의
   * 맨 위에 있어서 `ry` 가 항상 작고, 그래서 **탭을 끌어 순서를 바꾸려 하면 어김없이
   * `top` 으로 잡혀 위아래로 쪼개졌다.** 순서를 바꿀 방법이 아예 없었다.
   *
   * 이제 포인터가 탭 바 안에 있으면 끼워 넣을 자리를 계산한다. 분할은 탭 바 **아래**
   * 본문 가장자리로 끌었을 때만 일어난다 — 두 동작이 서로 다른 자리를 쓴다. */
  const tabsEl = under?.closest?.('.dk-tabs');
  if (tabsEl && tabsEl.closest('.dk-group') === groupEl) {
    dockDrag.target = group;
    dockDrag.zone = 'tabs';
    dockDrag.index = tabInsertIndex(tabsEl, event.clientX);
    showTabInsertHint(tabsEl, dockDrag.index);
    return;
  }

  const box = groupEl.getBoundingClientRect();
  const rx = (event.clientX - box.left) / Math.max(1, box.width);
  const ry = (event.clientY - box.top) / Math.max(1, box.height);
  const edge = 0.24;
  let zone = 'center';
  const nearest = Math.min(rx, 1 - rx, ry, 1 - ry);
  if (nearest < edge) {
    if (nearest === rx) zone = 'left';
    else if (nearest === 1 - rx) zone = 'right';
    else if (nearest === ry) zone = 'top';
    else zone = 'bottom';
  }
  dockDrag.target = group;
  dockDrag.zone = zone;
  dockDrag.index = null;
  showDropHint(groupEl, zone);
}

/** 탭 바에서 포인터 x 가 몇 번째 자리인지. 탭 중앙을 기준으로 앞/뒤를 가른다. */
function tabInsertIndex(tabsEl, clientX) {
  const tabs = [...tabsEl.querySelectorAll('.dk-tab')];
  for (let i = 0; i < tabs.length; i += 1) {
    const box = tabs[i].getBoundingClientRect();
    if (clientX < box.left + box.width / 2) return i;
  }
  return tabs.length;
}

/** 끼워 넣을 자리에 얇은 세로 막대를 보여 준다. 분할 미리보기(면)와 구분되어야 한다. */
function showTabInsertHint(tabsEl, index) {
  const overlay = dropOverlay();
  const dockBox = el.dock.getBoundingClientRect();
  const tabs = [...tabsEl.querySelectorAll('.dk-tab')];
  const barBox = tabsEl.getBoundingClientRect();
  let x;
  if (!tabs.length) x = barBox.left + 4;
  else if (index >= tabs.length) x = tabs[tabs.length - 1].getBoundingClientRect().right;
  else x = tabs[index].getBoundingClientRect().left;
  overlay.style.left = `${x - dockBox.left - 1}px`;
  overlay.style.top = `${barBox.top - dockBox.top + 2}px`;
  overlay.style.width = '3px';
  overlay.style.height = `${Math.max(8, barBox.height - 4)}px`;
  overlay.dataset.zone = 'tabs';
  overlay.hidden = false;
}

function showDropHint(groupEl, zone) {
  const overlay = dropOverlay();
  const dockBox = el.dock.getBoundingClientRect();
  const box = groupEl.getBoundingClientRect();
  let left = box.left - dockBox.left;
  let top = box.top - dockBox.top;
  let width = box.width;
  let height = box.height;
  if (zone === 'left') width /= 2;
  else if (zone === 'right') { left += box.width / 2; width /= 2; }
  else if (zone === 'top') height /= 2;
  else if (zone === 'bottom') { top += box.height / 2; height /= 2; }
  overlay.style.left = `${left}px`;
  overlay.style.top = `${top}px`;
  overlay.style.width = `${width}px`;
  overlay.style.height = `${height}px`;
  overlay.dataset.zone = zone;
  overlay.hidden = false;
}

function hideDropHint() {
  if (el.dockDrop) el.dockDrop.hidden = true;
}

function cancelTabDrag() {
  if (!dockDrag) return;
  dockDrag.ghost.remove();
  delete document.body.dataset.dragging;
  hideDropHint();
  dockDrag = null;
}

function endTabDrag() {
  if (!dockDrag) return;
  const { id, target, zone } = dockDrag;
  // `cancelTabDrag` 가 `dockDrag` 를 지우므로 끼워 넣을 자리를 먼저 빼 둔다.
  const dockDrag_lastIndex = dockDrag.index;
  cancelTabDrag();
  if (!target || !zone) return;

  const source = findGroup((node) => node.panels.includes(id));

  /* 탭 바에 떨궜다 — 순서만 바꾼다. 트리는 그대로 둔다.
   * 같은 그룹 안이면 `detachPanel` 을 태우지 않는다. 그 함수는 그룹이 비면 트리를
   * 접어 버려서, 탭 두 개짜리 그룹에서 순서를 바꾸는 것만으로 배치가 흔들린다. */
  if (zone === 'tabs' && target) {
    const index = Number.isInteger(dockDrag_lastIndex) ? dockDrag_lastIndex : target.panels.length;
    if (source === target) {
      const from = target.panels.indexOf(id);
      if (from < 0) return;
      let to = index;
      if (to > from) to -= 1;              // 자기 자리를 뺀 뒤의 자리로 보정
      if (to === from) { activateDockPanel(target, id); return; }
      target.panels.splice(from, 1);
      target.panels.splice(to, 0, id);
      target.active = id;
    } else {
      detachPanel(id);
      const alive = findGroup((node) => node.__gid === target.__gid);
      if (!alive) { addDockPanel(id); return; }
      alive.panels.splice(Math.min(index, alive.panels.length), 0, id);
      alive.active = id;
    }
    renderDock();
    savePanelLayout();
    onPanelShown(id);
    return;
  }

  if (source === target && zone === 'center') { activateDockPanel(target, id); return; }
  if (source === target && source.panels.length === 1) return;   // 혼자 있는 패널을 자기 자리에 다시 떨구면 아무 일도 없다

  detachPanel(id);
  // 트리가 접히면서 target이 통째로 사라졌을 수 있다. gid로 다시 찾는다.
  const alive = findGroup((node) => node.__gid === target.__gid);
  if (!alive) { addDockPanel(id); return; }

  if (zone === 'center') {
    alive.panels.push(id);
    alive.active = id;
  } else {
    const fresh = { type: 'tabs', panels: [id], active: id };
    const moved = { type: 'tabs', panels: alive.panels.slice(), active: alive.active, __gid: alive.__gid };
    const first = zone === 'left' || zone === 'top';
    replaceNode(alive, {
      type: 'split',
      dir: zone === 'left' || zone === 'right' ? 'row' : 'col',
      ratio: first ? 0.38 : 0.62,
      a: first ? fresh : moved,
      b: first ? moved : fresh,
    });
  }
  renderDock();
  savePanelLayout();
  onPanelShown(id);
}

/* ── 메뉴 토글 (공용) ── */

function toggleMenu(menu, button) {
  const open = menu.hidden;
  closeMenus();
  if (!open) return;
  menu.hidden = false;
  button?.setAttribute('aria-expanded', 'true');
  menu.querySelector('button, a')?.focus();
}

function closeMenus() {
  for (const menu of document.querySelectorAll('.dd__menu')) {
    if (!menu.hidden) {
      menu.hidden = true;
      menu.parentElement?.querySelector('[aria-expanded]')?.setAttribute('aria-expanded', 'false');
    }
  }
}

document.addEventListener('pointerdown', (event) => {
  if (!event.target.closest?.('.dd')) closeMenus();
});
document.addEventListener('keydown', (event) => {
  if (event.key === 'Escape') closeMenus();
});

/* ═══════════════════════ 좌측 레일 ═══════════════════════ */

let activeRailTab = localStorage.getItem(LS.railTab) || 'queue';

function buildRail() {
  // 탭이 4개가 되니 아이콘 + 짧은 라벨로 (§15.3)
  const tabs = [
    { id: 'search', icon: '🔎', label: '검색', tip: '곡을 찾아 대기열에 담아요' },
    { id: 'charts', icon: '📈', label: '차트', tip: '인기·나라·장르·노래방 차트에서 곡을 담아요' },
    { id: 'queue', icon: '📋', label: '대기열', tip: '다음에 나갈 곡들이에요' },
    { id: 'library', icon: '📚', label: '보관함', tip: '좋아요·담아둔 곡·재생목록이에요' },
  ];
  el.railTabs = tabs.map((tab) => h('button', {
    class: 'tab', type: 'button', role: 'tab', id: `railtab-${tab.id}`,
    'aria-selected': String(tab.id === activeRailTab),
    dataset: { rail: tab.id }, tip: tab.tip,
    onClick: () => setRailTab(tab.id),
  }, h('span', { 'aria-hidden': 'true' }, tab.icon), tab.label));
  bindTablistKeys(el.railTabs, (node) => setRailTab(node.dataset.rail));

  el.railPanes = {
    search: buildSearchPane(),
    charts: buildChartsPane(),
    queue: buildQueuePane(),
    library: buildLibraryPane(),
  };
  for (const [id, pane] of Object.entries(el.railPanes)) pane.hidden = id !== activeRailTab;

  el.railBody = h('div', { class: 'pane__body' }, ...Object.values(el.railPanes));
  return h('div', { class: 'pane' },
    h('div', { class: 'pane__tabs', role: 'tablist', 'aria-label': '좌측 패널' }, el.railTabs),
    el.railBody);
}

function setRailTab(id) {
  activeRailTab = id;
  try { localStorage.setItem(LS.railTab, id); } catch { /* 시크릿 모드 */ }
  if (panelMode()) {
    focusDockPanel(id);
    if (id === 'search') el.searchInput?.focus();
    return;
  }
  for (const tab of el.railTabs) tab.setAttribute('aria-selected', String(tab.dataset.rail === id));
  for (const [key, pane] of Object.entries(el.railPanes)) pane.hidden = key !== id;
  if (narrowScreen()) document.body.dataset.pane = 'rail';
  else if (railDrawerActive()) openRailDrawer(true);
  if (id === 'search') el.searchInput?.focus();
  if (id === 'charts') loadCharts();
  syncMobileTabs();
  marquee.scan(el.rail);
}

/* ── 검색 ── */

function buildSearchPane() {
  el.searchInput = h('input', {
    class: 'field', type: 'search', 'data-testid': 'search-input',
    placeholder: '곡, 아티스트 또는 링크', autocomplete: 'off', enterkeyhint: 'search',
    onKeydown: (event) => {
      if (event.key === 'Enter') { event.preventDefault(); runSearch(); }
      if (event.key === 'Escape') closeSearch();
    },
    onInput: () => {
      // 검색어가 바뀌면 버튼은 다시 🔎로 돌아온다
      if (el.searchInput.value.trim() !== searchedQuery) syncSearchButton();
    },
  });

  el.searchBtn = bindAct(h('button', {
    class: 'btn btn--primary btn--icon', type: 'button', 'data-testid': 'search-submit',
    tip: '검색', 'aria-label': '검색',
  }, '🔎'), () => {
    if (el.searchBtn.dataset.mode === 'close') { closeSearch(); return; }
    runSearch();
  });

  el.searchProvider = h('select', { class: 'search__provider', tip: '검색할 서비스' },
    h('option', { value: 'YouTube' }, 'YouTube'),
    h('option', { value: 'YouTubeMusic' }, 'YT Music'),
    h('option', { value: 'SoundCloud' }, 'SoundCloud'));

  el.searchResults = h('div', {
    class: 'search__results', 'data-testid': 'search-results', hidden: true,
    role: 'region', 'aria-label': '검색 결과',
  });

  const pane = h('div', { class: 'tabpane', role: 'tabpanel', 'aria-labelledby': 'railtab-search' },
    h('div', { class: 'search' },
      h('div', { class: 'search__row' }, el.searchInput, el.searchProvider, el.searchBtn),
      el.searchResults),
    h('div', { class: 'hint', style: { padding: '0 var(--sp-4)' } },
      '링크를 그대로 붙여넣어도 돼요. 결과는 검색창 바로 아래에 떠요.'));
  return pane;
}

function syncSearchButton() {
  const open = !el.searchResults.hidden && el.searchInput.value.trim() === searchedQuery;
  el.searchBtn.dataset.mode = open ? 'close' : 'search';
  el.searchBtn.textContent = open ? '✕' : '🔎';
  el.searchBtn.setAttribute('data-tip', open ? '결과 닫기' : '검색');
  el.searchBtn.setAttribute('aria-label', open ? '검색 결과 닫기' : '검색');
}

function closeSearch() {
  el.searchResults.hidden = true;
  syncSearchButton();
}

async function runSearch() {
  const query = el.searchInput.value.trim();
  if (!query) { el.searchInput.focus(); return; }
  el.searchResults.hidden = false;
  clear(el.searchResults).appendChild(skeletonRows(4));

  try {
    const found = await searchTracks(query, el.searchProvider.value);
    searchResults = found.results;
    searchNote = found.note;
    searchSource = found.source;
    searchedQuery = query;
    renderSearchResults();
    // 결과를 먼저 그리고 나서 묻는다 — 물어보는 동안에도 곡 하나는 이미 담을 수 있다.
    await offerPlaylist(found.playlist, (found.results || []).length);
  } catch (error) {
    clear(el.searchResults).appendChild(emptyState(
      '⚠', '검색하지 못했어요', error.message,
      { label: '다시 시도', onClick: () => runSearch() },
    ));
  }
  syncSearchButton();
}

/** 검색 한 번. **검색 패널과 대기열 안 검색이 같은 것을 쓴다** —
 * 갈라 두면 한쪽만 고치고 다른 쪽은 옛 동작으로 남는다(스킵 경로에서 겪은 그 사고). */
async function searchTracks(query, provider) {
  if (browserSearchReady(query)) {
    try {
      const results = await youtubeSearch(query, provider);
      if (results.length) return { results, note: '', source: 'browser' };
    } catch (error) {
      console.warn('[search] 브라우저 검색이 실패해서 서버로 넘겨요', error);
    }
  }
  const data = await api(`/search?q=${encodeURIComponent(query)}&provider=${encodeURIComponent(provider)}`);
  return {
    results: data?.results || [],
    note: data?.note || '',
    // `watch?v=..&list=..` 처럼 재생목록이 딸려 온 링크면 서버가 곡 수까지 세어 준다.
    playlist: data?.playlist || null,
    source: browserSearchReady(query) ? 'fallback' : 'server',
  };
}

/* 링크에 재생목록이 딸려 있으면 통째로 담을지 물어본다 (§15.4).
 *
 * 예전에는 `watch?v=..&list=..` 를 붙여넣으면 **그 영상 한 곡만** 담기고 재생목록은
 * 조용히 버려졌다. 그런 게 있다는 사실조차 화면에 안 나타나서, 통째로 담고 싶으면
 * 재생목록 주소를 따로 구해 와야 했다.
 *
 * **묻기만 하고 기본은 안 바꾼다** — 취소하면 예전처럼 그 곡 하나만 담는 화면이 그대로다. */
async function offerPlaylist(playlist, resultCount) {
    if (!playlist || !playlist.url || !(playlist.total > 1)) return;
    if (!can('bulkEnqueue')) return;          // 권한이 없으면 물어봐야 헛일이다
    /* **묻는 말이 두 가지다.**
     *
     * `watch?v=..&list=..` 는 곡 하나가 정해진 채로 들어온 것이라 `이 곡만` 이 뜻이 있다.
     * 반면 재생목록 주소 자체로 들어오면 정해진 곡이 없다 — 그때 `이 곡만` 은 무슨 곡을
     * 말하는지 알 수 없는 말이 된다. 목록을 늘어놓아 뒀으니 `골라서 담기` 가 맞다. */
    const single = resultCount === 1;
    const ok = await confirmSheet({
      title: single ? '재생목록도 담을까요' : '재생목록을 전부 담을까요',
      desc: single
        ? `이 링크에는 ${playlist.total}곡짜리 재생목록이 같이 들어 있어요. `
          + '전부 담으면 순서대로 대기열에 들어가요. 한 번에 담는 양에는 상한이 있어요.'
        : `${playlist.total}곡짜리 재생목록이에요. 전부 담으면 순서대로 대기열에 들어가요. `
          + '한 번에 담는 양에는 상한이 있어요. 골라서 담고 싶으면 아래 목록에서 누르세요.',
      confirmText: `${playlist.total}곡 전부 담기`,
      cancelText: single ? '이 곡만' : '골라서 담기',
    });
    if (!ok) return;
    // 담긴 결과는 서버가 `broadcast_queue` 로 바로 밀어 준다 — 여기서 다시 받아올 게 없다.
    //
    // **몇 곡이 담겼는지 정확히 말한다.** 상한·중복·차단으로 일부만 들어가는 일이 흔한데
    // "담았어요" 로만 끝내면 15곡을 눌렀는데 5곡만 들어온 것을 고장으로 읽는다.
    // 차트 전부 담기와 같은 문구 규칙을 쓴다.
    const result = await call(() => api('/queue/collection', { body: { url: playlist.url } }));
    if (!result) return;
    const added = result.added ?? 0;
    if (result.limited) toast(`대기열 한도까지 ${added}곡만 담았어요.`, 'warn');
    else if (result.skipped) toast(`${added}곡을 담았어요. ${result.skipped}곡은 이미 있거나 담을 수 없어요.`, 'ok');
    else toast(`${added}곡을 담았어요.`, 'ok');
}

/* ── 대기열 안에서 바로 찾기 (C안) ── */
let qsQuery = '';
let qsList = [];
let qsNote = '';

async function runQueueSearch() {
  const query = el.qsInput.value.trim();
  if (!query) { el.qsInput.focus(); return; }
  el.qsResults.hidden = false;
  /* **불러오는 동안에도 닫을 수 있어야 한다.** 예전에는 결과가 다 온 뒤에야 닫기 줄이
   * 그려져서, 검색이 느리거나 실패하는 동안 결과 칸을 접을 방법이 없었다. */
  clear(el.qsResults).append(qsMetaRow('찾는 중이에요'), skeletonRows(3));
  try {
    const found = await searchTracks(query, 'YouTube');
    qsList = found.results;
    qsNote = found.note;
    qsQuery = query;
    renderQueueSearch();
    /* **대기열 안 검색에도 똑같이 물어본다.**
     *
     * `searchTracks` 는 둘이 같이 쓰는데 물어보는 쪽은 검색 패널에만 붙어 있었다.
     * 그래서 대기열에서 `watch?v=..&list=..` 를 붙여넣으면 재생목록이 딸려 있다는
     * 사실조차 안 나타나고 그 곡 하나만 담겼다. 같은 링크가 어느 칸에 들어가느냐에
     * 따라 다르게 동작하면 안 된다. */
    await offerPlaylist(found.playlist, (found.results || []).length);
  } catch (error) {
    clear(el.qsResults).append(qsMetaRow('검색 실패'), emptyState('⚠', '검색하지 못했어요', error.message));
  }
}

/** 결과 칸 머리줄. 언제 그리든 **닫기가 늘 붙어 있어야 한다.** */
function qsMetaRow(label) {
  return h('div', { class: 'qsearch__meta' },
    h('span', null, label),
    h('button', {
      class: 'iconbtn', type: 'button', tip: '결과를 닫고 대기열만 봐요',
      'aria-label': '검색 결과 닫기',
      onClick: () => { el.qsInput.value = ''; closeQueueSearch(); },
    }, '✕'));
}

function closeQueueSearch() {
  qsQuery = '';
  qsList = [];
  qsNote = '';
  if (el.qsResults) { el.qsResults.hidden = true; clear(el.qsResults); }
}

function renderQueueSearch() {
  if (!el.qsResults || el.qsResults.hidden) return;
  clear(el.qsResults);
  el.qsResults.appendChild(qsMetaRow(`검색 결과 ${qsList.length}곡`));
  if (!qsList.length) {
    el.qsResults.appendChild(qsNote
      ? emptyState('🔗', '이 링크는 못 불러왔어요', qsNote)
      : emptyState('🔍', '결과가 없어요', '다른 단어나 링크로 다시 찾아 보세요.'));
    return;
  }
  for (const track of qsList) el.qsResults.appendChild(trackRow(track, 'search'));
  marquee.scan(el.qsResults);
}

const SEARCH_SOURCE_NOTE = {
  browser: '이 브라우저에서 바로 찾았어요',
  fallback: '브라우저 검색이 안 돼서 서버에서 찾았어요',
  server: '',
};

function renderSearchResults() {
  clear(el.searchResults);
  const note = SEARCH_SOURCE_NOTE[searchSource] || '';
  el.searchResults.appendChild(h('div', { class: 'search__meta' },
    h('span', null, `${searchResults.length}건`),
    note ? h('span', { class: 'search__src' }, note) : null,
    h('button', { class: 'iconbtn', type: 'button', tip: '닫기', 'aria-label': '검색 결과 닫기', onClick: closeSearch }, '✕')));

  if (!searchResults.length) {
    // 서버가 이유를 알려 줬으면 그걸 그대로 보여준다. "결과가 없어요" 만 뜨면
    // 링크를 못 알아본 것인지 못 읽은 것인지 구분이 안 된다 (§42).
    el.searchResults.appendChild(searchNote
      ? emptyState('🔗', '이 링크는 못 불러왔어요', searchNote)
      : emptyState('🔍', '결과가 없어요', '다른 단어나 링크로 다시 찾아 보세요.'));
    return;
  }
  for (const track of searchResults) el.searchResults.appendChild(trackRow(track, 'search'));
  marquee.scan(el.searchResults);
}

/* ── 브라우저에서 검색하기 (§6) ──
 * 봇 호스트의 yt-dlp가 느리거나 막히면 검색이 통째로 죽는다. 키가 있으면 브라우저가 직접 묻는다.
 * 키는 어차피 공개되는 값이라 어드민이 HTTP 리퍼러 제한을 걸어 쓰는 전제다.
 */

function searchConfig() {
  return store.get().searchCfg || null;
}

function browserSearchReady(query) {
  const cfg = searchConfig();
  if (!cfg || cfg.mode !== 'browser' || !cfg.youtubeApiKey) return false;
  if (!String(el.searchProvider.value || '').startsWith('YouTube')) return false;
  // 링크는 서버가 그대로 풀어야 한다. 검색 API로는 못 다룬다.
  return !/^https?:\/\//i.test(query);
}

async function youtubeSearch(query, provider) {
  const key = searchConfig().youtubeApiKey;
  const base = 'https://www.googleapis.com/youtube/v3';
  const searchUrl = `${base}/search?part=snippet&type=video&maxResults=10&videoEmbeddable=true`
    + `&q=${encodeURIComponent(query)}&key=${encodeURIComponent(key)}`;

  const found = await fetchJson(searchUrl);
  const items = Array.isArray(found?.items) ? found.items : [];
  const ids = items.map((item) => item?.id?.videoId).filter(Boolean);
  if (!ids.length) return [];

  // search.list는 길이를 안 준다. videos.list로 한 번 더 물어 ISO8601을 초로 바꾼다.
  let durations = new Map();
  try {
    const detail = await fetchJson(`${base}/videos?part=contentDetails&id=${ids.join(',')}&key=${encodeURIComponent(key)}`);
    for (const item of detail?.items || []) durations.set(item.id, iso8601Seconds(item?.contentDetails?.duration));
  } catch (error) {
    // 길이는 없어도 담을 수 있다. 서버가 나중에 채운다.
    console.warn('[search] 길이를 못 가져왔어요', error);
    durations = new Map();
  }

  return items.map((item) => {
    const videoId = item.id.videoId;
    const snippet = item.snippet || {};
    const kind = provider === 'YouTubeMusic' ? 'YouTubeMusic' : 'YouTube';
    return {
      title: snippet.title || videoId,
      artist: snippet.channelTitle || '',
      provider: kind,
      contentId: videoId,
      // **서버의 TrackRef 는 sourceUrl 이 필수다.** 이게 빠지면 본문 해석이 실패해서
      // 곡을 담을 때 422 가 나고 화면에는 "입력값을 확인해 주세요" 만 뜬다.
      // 서버 검색 경로는 Rust 가 채워 주지만 브라우저 검색은 여기서 채워야 한다.
      sourceUrl: kind === 'YouTubeMusic'
        ? `https://music.youtube.com/watch?v=${videoId}`
        : `https://www.youtube.com/watch?v=${videoId}`,
      cacheKey: `${kind}:${videoId}`,
      durationSeconds: durations.get(videoId) || 0,
      artUrl: snippet.thumbnails?.medium?.url || snippet.thumbnails?.default?.url || null,
    };
  });
}

async function fetchJson(url) {
  const response = await fetch(url, { credentials: 'omit', mode: 'cors' });
  if (!response.ok) {
    let reason = `${response.status}`;
    try {
      const body = await response.json();
      reason = body?.error?.message || reason;
    } catch { /* 본문이 JSON이 아닐 수도 있다 */ }
    throw new Error(reason);
  }
  return response.json();
}

/** PT1H2M3S → 3723 */
function iso8601Seconds(text) {
  const match = /^P(?:\d+D)?T(?:(\d+)H)?(?:(\d+)M)?(?:(\d+)S)?$/.exec(String(text || ''));
  if (!match) return 0;
  return (Number(match[1]) || 0) * 3600 + (Number(match[2]) || 0) * 60 + (Number(match[3]) || 0);
}

/** 검색결과·차트·최근·보관함이 공유하는 트랙 행 */
function trackRow(track, source, extra, opts) {
  const inQueue = store.get().queue.some((item) => trackKey(item.track) === trackKey(track));
  const add = inQueue
    ? h('span', { class: 'chip', tip: '이미 대기열에 있는 곡이에요' }, '담김')
    : setLock(bindAct(h('button', { class: 'iconbtn', type: 'button', tip: '대기열에 담기', 'aria-label': '대기열에 담기' }, '＋'),
      () => enqueue(track)), !can('search'), lockReason('search'));

  const toList = bindAct(h('button', {
    class: 'iconbtn', type: 'button', tip: '재생목록에 넣기', 'aria-label': '재생목록에 넣기',
  }, '📃'), (event) => openPlaylistPicker(track, event.currentTarget));

  const save = bindAct(h('button', {
    class: 'iconbtn', type: 'button',
    tip: source === 'saved' ? '보관함에서 빼기' : '보관함에 담기',
    'aria-label': source === 'saved' ? '보관함에서 빼기' : '보관함에 담기',
  }, source === 'saved' ? '🗑' : '🔖'), () => toggleSaved(track, source !== 'saved'));
  setLock(save, !can('library'), lockReason('library'));

  const row = h('div', { class: 'row', dataset: { mqRow: '1' } },
    opts && opts.rank ? h('span', { class: 'row__rank', tip: `이 차트에서 ${opts.rank}위예요` }, String(opts.rank)) : null,
    artNode(track, 'row__art'),
    h('div', { class: 'row__main' },
      mqText(trackTitle(track), 'row__title'),
      h('div', { class: 'row__sub' }, extra || trackSub(track))),
    h('div', { class: 'row__acts' }, add, seedButton(track), toList, save));
  bindContextTarget(row, () => trackMenu(track, { source }));
  return row;
}

async function enqueue(track) {
  const key = trackKey(track);
  const dup = store.get().queue.find((item) => trackKey(item.track) === key);
  if (dup) {
    toast('이미 대기열에 있는 곡이에요.', 'warn');
    setRailTab('queue');
    flashQueueItem(dup.id);
    return;
  }
  const result = await call(() => api('/queue', { body: { track } }));
  if (!result) return;
  toast(result.playingNow ? '바로 재생을 시작했어요.' : `대기열 ${result.queuePosition ?? '?'}번에 담았어요.`, 'ok');
  closeSearch();
}

async function toggleSaved(track, present) {
  await call(() => api('/library', { body: { track, kind: 'saved', present } }),
    present ? '보관함에 담았어요.' : '보관함에서 뺐어요.');
  refetchCold();
}

/* ── 대기열 ── */

function buildQueuePane() {
  el.queueCount = h('span', { class: 'queue__count' });
  el.modeBadge = h('span', { class: 'modebadge' });
  // 툴팁 문구는 renderSortTick()이 서버 주기(sortPeriodSeconds)로 매번 다시 쓴다.
  el.sortTick = h('span', {
    class: 'sorttick', hidden: true, role: 'timer',
    tip: `${sortPeriodSeconds()}초마다 순서를 다시 정해요`,
  });

  // 5곡 이상일 때만 뜬다. 4곡 이하면 눈으로 봐도 알아서 굳이 안 띄운다 (§10.4)
  el.whyOrder = h('button', {
    class: 'whyorder', type: 'button', hidden: true,
    tip: '지금 순서가 왜 이렇게 정해졌는지 보여드려요',
    onClick: openModeSheet,
  }, '왜 이 순서인가요? ⓘ');

  el.queueClear = bindAct(h('button', {
    class: 'iconbtn iconbtn--danger', type: 'button', hidden: true,
    tip: '대기열을 통째로 비워요', 'aria-label': '대기열 비우기',
  }, '🧹'), clearQueue);

  el.queueList = h('div', { class: 'queue__list scroll', 'data-testid': 'queue-list' });
  el.queueList.addEventListener('scroll', onQueueScroll, { passive: true });

  /* ── 대기열 안에서 바로 찾기 (C안) ──
   *
   * 검색 결과를 **대기열 위 칸**에 끼워 넣는다. 담으면 바로 아래에 쌓이는 게 보이는 것이
   * 이 안의 요점이다 — 탭을 오갈 필요가 없다.
   *
   * 검토 때 걱정했던 셋을 설계로 막는다:
   * ① 좁은 패널에서 둘 다 반쪽이 된다 → 결과 칸에 **자기 스크롤과 높이 상한**을 준다.
   *    대기열은 어떤 경우에도 자기 자리를 잃지 않는다.
   * ② 담은 곡이 두 군데에 보인다 → 그걸 **피드백으로 뒤집는다.** 이미 담긴 곡은
   *    결과에서 `✓ 담김` 으로 바뀐다. 중복이 아니라 '내려갔다' 는 표시다.
   * ③ 스크롤이 한 통이라 서로 민다 → 두 칸이 각자 스크롤한다.
   *
   * 검색 패널은 **그대로 남긴다.** 패널 배치에서 둘을 나란히 쓰던 사람이 잃는 게 없어야 한다. */
  el.qsInput = h('input', {
    class: 'field', type: 'search', 'data-testid': 'queue-search-input',
    placeholder: '여기서 바로 찾아 담기 · 링크도 돼요',
    autocomplete: 'off', enterkeyhint: 'search',
    onKeydown: (event) => {
      if (event.key === 'Enter') { event.preventDefault(); runQueueSearch(); }
      if (event.key === 'Escape') { event.preventDefault(); closeQueueSearch(); }
    },
    onInput: () => { if (!el.qsInput.value.trim()) closeQueueSearch(); },
  });
  el.qsBtn = bindAct(h('button', {
    class: 'btn btn--primary btn--icon', type: 'button',
    tip: '검색', 'aria-label': '대기열에서 검색',
  }, '🔎'), runQueueSearch);
  /* **`scroll` 클래스를 달지 않는다.** 2단 배치가 레일 안의 `.scroll` 을 전부 풀어
   * 바깥 한 줄기로 잇는데(`:root[data-layout="two"] .rail .scroll { overflow: visible }`),
   * 그 규칙이 `.qsearch__results` 의 `overflow-y: auto` 를 이기면서 **`max-height` 만
   * 남는다.** 짝이 깨져서 결과가 300px 상자 밖으로 흘러나와 대기열 위에 겹쳐 그려졌다.
   * 필요한 것(`overflow-y`·`overscroll-behavior`)은 `.qsearch__results` 가 직접 선언한다. */
  el.qsResults = h('div', {
    class: 'qsearch__results', hidden: true,
    role: 'region', 'aria-label': '검색 결과',
  });
  el.qsRow = h('div', { class: 'qsearch' },
    h('div', { class: 'qsearch__row' }, el.qsInput, el.qsBtn),
    el.qsResults);

  const head = h('div', { class: 'queue__head' },
    h('h2', null, '대기열'),
    el.queueCount,
    h('span', { class: 'queue__spacer' }),
    el.queueClear,
    el.sortTick,
    el.modeBadge);
  bindContextTarget(head, () => queueHeadMenu());

  return h('div', { class: 'tabpane', role: 'tabpanel', 'aria-labelledby': 'railtab-queue' },
    el.qsRow,
    head,
    el.whyOrder,
    buildSeedBox(),
    el.queueList,
    el.repeatBox = h('div', { class: 'repeatbox', hidden: true, role: 'region', 'aria-label': '다음 바퀴에 돌아올 곡' }));
}

/** 전체 반복이 다음 바퀴에 돌려놓을 곡들. 전체 반복이 아니면 비어 있다. */
const repeatTotal = () => Number(store.get().repeatList?.total) || 0;

/** 대기열 아래의 반복 목록. 대기열이 비어 보여도 무엇이 돌아올지 보여 주고, 여기서 바로 뺄 수 있다. */
function renderRepeatBox(state) {
  const total = repeatTotal();
  el.repeatBox.hidden = !total;
  if (!total) { el.repeatBox.__key = ''; clear(el.repeatBox); return; }
  const items = state.repeatList.items || [];
  const me = String(state.user?.id || '');
  const first = state.queue.length;
  // 대기열은 몇 초마다 다시 그린다. 안 바뀌었으면 건드리지 않아야 스크롤과 포커스가 남는다.
  const key = JSON.stringify([state.repeatList, first, me, can('queueEdit'), can('search'), !!state.player?.shuffleEnabled]);
  if (el.repeatBox.__key === key) return;
  el.repeatBox.__key = key;
  const row = (item, index) => {
    const mine = !!me && String(item.requestedByUserId || '') === me;
    const remove = bindAct(h('button', {
      class: 'vote vote--danger', type: 'button', 'data-testid': 'repeat-remove',
      tip: '반복에서 빼기', 'aria-label': `${trackTitle(item.track)} 반복에서 빼기`,
    }, '✕'), async () => {
      const ok = await confirmSheet({
        title: '이 곡을 반복에서 뺄까요', desc: trackTitle(item.track), danger: true, confirmText: '빼기',
      });
      if (ok) call(() => api('/queue/action', { body: { action: 'remove', itemId: item.id } }), '반복에서 뺐어요. 다음 바퀴에 안 나와요.');
    });
    // 대기열에서 빼는 것과 같은 권한이다 — 내 곡은 `search` 만 있어도 뺄 수 있다.
    setLock(remove, !(mine ? can('queueEdit') || can('search') : can('queueEdit')),
      lockReason(mine ? 'search' : 'queueEdit'));
    return h('div', { class: 'repeatbox__row', 'data-testid': 'repeat-item' },
      h('span', { class: 'repeatbox__rank' }, String(first + index + 1)),
      h('span', { class: 'repeatbox__title', tip: trackTitle(item.track) }, trackTitle(item.track)),
      h('span', { class: 'repeatbox__who' }, item.requestedByDisplay || '알 수 없음'),
      remove);
  };
  const body = h('div', { class: 'repeatbox__list' }, items.map(row),
    total > items.length ? h('div', { class: 'repeatbox__more' }, `…외 ${total - items.length}곡`) : null);
  const keep = el.repeatBox.lastElementChild?.scrollTop || 0;
  put(clear(el.repeatBox),
    h('div', { class: 'repeatbox__head' }, h('b', null, '🔁 다음 바퀴에 돌아올 곡'), ` ${total}곡`,
      state.player?.shuffleEnabled ? ' · 순서는 다시 섞어요' : ''),
    body);
  body.scrollTop = keep;
}

function renderQueueHead(state) {
  const shown = state.queue.length;
  const total = queueTotal || shown;
  // 대기열이 길어지면 서버가 정렬 주기를 늘린다. 왜 갑자기 느려졌는지 알 수 있어야 한다 (§18.3).
  // **판단 기준은 서버가 준 주기 하나뿐이다** — `> 500`·`15초` 를 화면이 따로 알고 있으면
  // 서버가 실제로 늦추지 않았을 때 헤더만 거짓말을 한다.
  const period = sortPeriodSeconds();
  el.queueCount.textContent = period > SORT_PERIOD_DEFAULT
    ? `${total}곡 · 정렬은 ${period}초마다`
    : (queueTruncated ? `${total}곡 (앞 ${shown}곡 표시)` : `${total}곡`);
  el.queueCount.setAttribute('data-tip', queueTruncated
    ? `대기열이 길어서 앞 ${shown}곡만 받아 왔어요. 아래로 내리면 더 불러와요`
    : `지금 대기열에 ${total}곡이 있어요`);

  const mode = MODES[state.queueMode] || MODES.score;
  clear(el.modeBadge);
  el.modeBadge.appendChild(document.createTextNode(`${mode.icon} ${mode.label}`));
  el.modeBadge.setAttribute('data-tip', mode.desc);
  el.modeBadge.appendChild(h('button', {
    class: 'modebadge__i', type: 'button', tip: '정렬 방식 3종 비교',
    'aria-label': '정렬 방식 설명', onClick: openModeSheet,
  }, 'ⓘ'));

  el.whyOrder.hidden = total < 5;
  el.queueClear.hidden = !can('queueEdit') || tierOf() === 'member' || !(total + repeatTotal());
  setLock(el.queueClear, !can('queueEdit'), lockReason('queueEdit'));
  renderSortTick();
}

async function clearQueue() {
  const back = repeatTotal();
  const total = (queueTotal || store.get().queue.length) + back;
  const ok = await confirmSheet({
    title: '대기열을 비울까요',
    desc: back
      ? `다음 바퀴에 돌아올 ${back}곡까지 ${total}곡이 전부 지워져요. 지금 나오는 곡은 남아요. 되돌릴 수 없어요.`
      : `${total}곡이 전부 지워져요. 되돌릴 수 없어요.`,
    danger: true, confirmText: `${total}곡 비우기`,
  });
  if (!ok) return;
  await call(() => api('/queue/action', { body: { action: 'clear' } }), '대기열을 비웠어요.');
}

/* ── 개인화 필드 보존 (§10.4 · §18.2 (1)) ──
 * `queue.set` 브로드캐스트는 접속자 전원이 같은 프레임을 받으므로 서버가 `isMine`/`myVote` 를
 * 일부러 `null` 로 비워 보낸다(remote.rs `broadcast_queue`). 옳은 설계다 —
 * 대신 **클라이언트가 되붙여야** 한다. 안 붙이면 재정렬이 한 번 돌 때마다
 *   · `내 곡` 칩이 사라지고
 *   · 내 투표의 `aria-pressed` 가 풀려 취소를 못 하고
 *   · `canVote = can('vote') && !item.isMine` 이 `null`(falsy)을 통과해 자기 곡 투표 버튼이 열린다(서버는 403).
 * 그래서 "개인화된 프레임"(cold/hot/`GET /queue`)을 볼 때마다 id별로 기억해 두고 다시 얹는다.
 */
const QUEUE_PERSONAL_CAP = 4000;
const queuePersonal = new Map();      // itemId → { isMine, myVote }

function notePersonalFields(items) {
  for (const item of items || []) {
    if (!item || item.id === undefined || item.id === null) continue;
    // `isMine` 이 채워져 있으면 그 프레임은 개인화된 것이다. 브로드캐스트 프레임은 여기서 걸러진다.
    if (item.isMine === null || item.isMine === undefined) continue;
    queuePersonal.set(item.id, { isMine: !!item.isMine, myVote: item.myVote ?? null });
  }
  if (queuePersonal.size > QUEUE_PERSONAL_CAP) {
    // 오래된 것부터 버린다(Map은 삽입 순서를 지킨다). 대기열에서 빠진 곡의 잔재를 모아 두지 않는다.
    const drop = queuePersonal.size - QUEUE_PERSONAL_CAP;
    let index = 0;
    for (const key of queuePersonal.keys()) {
      if (index++ >= drop) break;
      queuePersonal.delete(key);
    }
  }
}

/* ── 지금 재생 중인 곡의 투표자 (§10.4) ──
 * "제일 궁금한 곡"인데 서버의 `current` 페이로드에는 `score` 가 없다(`current_json`). 재생이 시작되면
 * 그 곡은 `upcoming` 에서 빠져 점수 조회 대상이 아니기 때문이다. 그래서 **대기열에 있던 동안의
 * 점수를 id 로 기억해 뒀다가** 재생으로 넘어가는 순간 그대로 쓴다. 서버가 나중에 `current.score` 를
 * 실어 주면 그쪽이 이긴다. */
const SCORE_CACHE_CAP = 600;
const queueScoreCache = new Map();    // itemId → score

function noteQueueScores(items) {
  for (const item of items || []) {
    if (!item || !item.score) continue;
    queueScoreCache.set(item.id, item.score);
  }
  if (queueScoreCache.size > SCORE_CACHE_CAP) {
    const drop = queueScoreCache.size - SCORE_CACHE_CAP;
    let index = 0;
    for (const key of queueScoreCache.keys()) {
      if (index++ >= drop) break;
      queueScoreCache.delete(key);
    }
  }
}

function scoreForCurrent(current) {
  if (!current) return null;
  return current.score || queueScoreCache.get(current.id) || null;
}

function notePersonalVote(itemId, myVote) {
  const saved = queuePersonal.get(itemId);
  queuePersonal.set(itemId, { isMine: saved ? saved.isMine : false, myVote: myVote ?? null });
}

function applyPersonalFields(items) {
  if (!Array.isArray(items)) return [];
  return items.map((item) => {
    if (!item) return item;
    if (item.isMine !== null && item.isMine !== undefined) return item;   // 서버가 이미 채웠으면 건드리지 않는다
    const saved = queuePersonal.get(item.id);
    if (!saved) return item;
    return Object.assign({}, item, { isMine: saved.isMine, myVote: saved.myVote });
  });
}

/* ── 이미 불러온 뒤쪽 페이지 (§18.2 (1)) ──
 * 브로드캐스트는 언제나 앞 200곡뿐이다. 스크롤해서 `GET /queue?offset=200` 으로 받아 둔 뒷부분을
 * 매번 버리면 (1) 목록이 300곡→200곡으로 줄어 스크롤이 튀고 (2) 다시 스크롤 → 다시 요청이라
 * 사실상 5초 주기 폴링이 된다(§23.2 위반). 그래서 앞 200곡에 없는 항목만 뒤에 이어 붙여 둔다.
 * 뒤쪽의 **정확한 순서**는 서버만 아는 값이라 다음 전체 로드(`loadHot`) 때 버린다. */
let queueTail = [];

function keepQueueTail(head) {
  if (!queueTail.length) return head;
  const seen = new Set(head.map((item) => item.id));
  const room = Math.max(0, (queueTotal || 0) - head.length);
  queueTail = queueTail.filter((item) => item && !seen.has(item.id)).slice(0, room);
  return queueTail.length ? head.concat(queueTail) : head;
}

/** `queue.set` 프레임 하나를 화면에 쓸 대기열로. core.js의 통째 교체를 여기서 되돌린다. */
function mergeQueueFrame(items) {
  return keepQueueTail(applyPersonalFields(items));
}

/* ── 가상 스크롤 (§18.2) ──
 * 5000곡을 전부 그리면 브라우저가 죽는다. 보이는 만큼만 노드를 만들고
 * 위아래는 **컨테이너 패딩**으로 채워 스크롤 길이를 맞춘다. FLIP도 화면에 보이는 항목에만 걸린다.
 *
 * 빈 상자(자식 노드)로 채우면 안 된다 — core.js의 `list()` 는 `__mmKey` 없는 자식을 **먼저 제거**한 뒤
 * `getBoundingClientRect()` 로 레이아웃을 강제한다. 그 순간 컨테이너 높이가 슬라이스 높이로 줄어
 * 브라우저가 `scrollTop` 을 잘라 버리고, 상자를 다시 붙여도 스크롤 위치는 안 돌아온다(§18.2 (2)).
 * 패딩은 자식이 아니라서 `list()` 가 손댈 수 없고, 그래서 잘림 자체가 일어나지 않는다.
 */
const VIRT_THRESHOLD = 80;      // 이 아래로는 통째로 그리는 게 더 빠르다
const VIRT_ROW_DEFAULT = 74;    // 항목 하나의 대략 높이(px) — 실제 값은 그린 뒤에 재서 갱신한다
const VIRT_OVERSCAN = 8;

let virtWindow = { from: 0, to: 0 };
// 좁은 레일에서는 `.qitem__acts { flex-wrap: wrap }` 로 행이 두 줄이 된다. 고정 74px 로 계산하면
// 스페이서 총합과 실제 높이가 어긋나 스크롤바 길이와 위치가 같이 틀어진다. 그래서 재서 쓴다.
let virtRow = VIRT_ROW_DEFAULT;
let virtRemeasureQueued = false;

function virtualizing() {
  return store.get().queue.length > VIRT_THRESHOLD;
}

function computeVirtWindow(items) {
  if (!virtualizing()) return { from: 0, to: items.length };
  const row = virtRow;
  const top = el.queueList.scrollTop;
  const height = el.queueList.clientHeight || 480;
  const from = Math.max(0, Math.floor(top / row) - VIRT_OVERSCAN);
  const to = Math.min(items.length, Math.ceil((top + height) / row) + VIRT_OVERSCAN);
  return { from, to };
}

/** 그려 놓은 항목의 실제 간격을 재서 다음 계산에 쓴다. 여기서 다시 그리면 재귀가 되므로
 *  값이 크게 달라졌을 때만 한 프레임 뒤에 딱 한 번 다시 그린다. */
function measureVirtRow() {
  const nodes = el.queueList.querySelectorAll('.qitem');
  if (nodes.length < 2) return;
  const first = nodes[0];
  const last = nodes[nodes.length - 1];
  const pitch = (last.offsetTop - first.offsetTop) / (nodes.length - 1);
  if (!Number.isFinite(pitch) || pitch < 32 || pitch > 400) return;
  if (Math.abs(pitch - virtRow) < 1) return;
  virtRow = pitch;
  if (virtRemeasureQueued || !virtualizing()) return;
  virtRemeasureQueued = true;
  requestAnimationFrame(() => {
    virtRemeasureQueued = false;
    if (virtualizing()) renderQueue(store.get());
  });
}

let virtRaf = 0;
function onQueueScroll() {
  if (!virtualizing() || virtRaf) return;
  virtRaf = requestAnimationFrame(() => {
    virtRaf = 0;
    const next = computeVirtWindow(store.get().queue);
    if (next.from === virtWindow.from && next.to === virtWindow.to) {
      maybeLoadMoreQueue();
      return;
    }
    renderQueue(store.get());
    maybeLoadMoreQueue();
  });
}

/** 서버가 앞 200곡만 보냈으면 바닥 근처에서 다음 쪽을 불러온다. 평소에는 아예 안 일어난다. */
let queueLoadingMore = false;
async function maybeLoadMoreQueue() {
  if (!queueTruncated || queueLoadingMore) return;
  const list_ = el.queueList;
  if (list_.scrollHeight - list_.scrollTop - list_.clientHeight > 400) return;
  queueLoadingMore = true;
  try {
    const state = store.get();
    const data = await api(`/queue?offset=${state.queue.length}&limit=200`);
    const more = data?.items || data?.queue || [];
    if (more.length) {
      // 이 응답은 개인화된 프레임이다. 브로드캐스트가 비워 보낼 값을 여기서 기억해 둔다.
      notePersonalFields(more);
      const seen = new Set(state.queue.map((item) => item.id));
      queueTail = queueTail.concat(more.filter((item) => !seen.has(item.id)));
      store.patch({ queue: state.queue.concat(more) });
      if (Number.isFinite(data?.queueTotal)) queueTotal = data.queueTotal;
      queueTruncated = state.queue.length + more.length < queueTotal;
    } else {
      queueTruncated = false;
    }
  } catch {
    queueTruncated = false;      // 서버가 이 경로를 모르면 더 조르지 않는다
  }
  queueLoadingMore = false;
}

function renderQueue(state) {
  /* **담으면 결과 줄이 `✓ 담김` 으로 바뀐다.** 그게 C안의 요점이다 —
   * 같은 곡이 결과에도 대기열에도 보이는 것이 중복이 아니라 '내려갔다' 는 피드백이 된다.
   * `trackRow` 가 대기열을 보고 그 표시를 정하므로, 대기열이 바뀔 때 같이 다시 그린다. */
  renderQueueSearch();
  renderQueueHead(state);
  renderRepeatBox(state);
  const items = state.queue;
  noteQueueScores(items);
  if (!items.length) {
    list.reset(el.queueList);
    setVirtPad(0, 0);
    clear(el.queueList).appendChild(state.hotAt
      ? (state.next?.source === 'repeat'
        ? emptyState('🔁', '전체 반복 중이에요', '새로 담은 곡은 없고, 튼 곡들이 처음부터 다시 나와요.')
        : emptyState('🎧', '대기열이 비었어요', '검색해서 다음 곡을 담아 보세요.'))
      : skeletonRows(4));
    return;
  }

  const rounds = computeRounds(items);
  // 2단처럼 바깥이 스크롤하는 배치에서는 목록이 자기 스크롤을 가져야 가상화가 먹는다
  el.queueList.dataset.virt = virtualizing() ? '1' : '0';
  const win = computeVirtWindow(items);
  virtWindow = win;
  const slice = win.from === 0 && win.to === items.length ? items : items.slice(win.from, win.to);

  // 위아래 패딩으로 스크롤 길이를 맞춘다. list()보다 **먼저** 정해 둬야 레이아웃이 한 번도 줄지 않는다.
  setVirtPad(win.from * virtRow, Math.max(0, (items.length - win.to) * virtRow));

  // 그래도 남을 수 있는 잘림에 대비해 스크롤 위치를 붙잡아 둔다 (§18.2 (2)).
  const keepScroll = el.queueList.scrollTop;
  list(el.queueList, slice, (item) => item.id, createQueueItem,
    (node, item, index) => updateQueueItem(node, item, win.from + index, rounds));
  if (virtualizing() && el.queueList.scrollTop !== keepScroll) el.queueList.scrollTop = keepScroll;

  measureVirtRow();
  marquee.scan(el.queueList);
}

/** 가상 스크롤의 위아래 여백. 자식 노드가 아니라 CSS 변수라서 list()가 지울 수 없다. */
function setVirtPad(top, bottom) {
  el.queueList.style.setProperty('--virt-pad-top', `${Math.max(0, Math.round(top))}px`);
  el.queueList.style.setProperty('--virt-pad-bottom', `${Math.max(0, Math.round(bottom))}px`);
}

/* ── 대기열 갱신 카운트다운 (§5) ──
 * 순서가 갑자기 바뀌면 왜 움직였는지 알 수가 없다. 남은 초를 미리 보여줘서 인과를 눈에 보이게 한다.
 * 기준은 서버 시각(nextSortAt)이다. 클라 타이머만 쓰면 백그라운드에 갔다 오는 순간 어긋난다.
 */

/** 서버 시각 − 내 시계. 서버가 준 표본 시각으로 계속 보정한다. */
function noteServerTime(utc) {
  const ms = parseUtc(utc);
  if (!ms) return;
  const skew = ms - Date.now();
  // 몇 분씩 어긋난 값은 시계가 이상한 것이지 지연이 아니다. 그럴 땐 보정을 포기한다.
  serverSkewMs = Math.abs(skew) < 120000 ? skew : 0;
}

function serverNow() {
  return Date.now() + serverSkewMs;
}

/** 다음 재정렬까지 남은 초. fifo이거나 기준 시각을 모르면 null.
 *
 *  기준 시각(`nextSortAt`)은 서버가 준다. 문제는 그 시각이 **지나가도 다음 값이 안 오는 경우**가
 *  있다는 것이다 — `queue.set` 은 순서가 실제로 바뀐 길드에만 나가고, 곡이 1~2곡이면
 *  서버는 아예 재정렬을 시도하지 않는다. 그때 롤오버가 없으면 `갱신 0` 이 영구히 박힌다.
 *  그래서 지난 기준 시각은 **주기 단위로 앞으로 굴린다**. 주기도 서버가 준 값(§18.2 (3))을 쓴다.
 *
 *  `now` 를 받는 건 회귀 테스트에서 시계를 고정하기 위해서다.
 */
function sortRemainFrom(state, nowMs, periodSec) {
  if (!state || state.queueMode === 'fifo') return null;
  if (!state.queue || !state.queue.length) return null;

  const period = Math.max(1, Math.round(periodSec || SORT_PERIOD_DEFAULT));
  const periodMs = period * 1000;
  let target = parseUtc(state.nextSortAt) || null;
  if (!target) {
    const sorted = parseUtc(state.sortedAt);
    if (!sorted) return null;
    target = sorted + periodMs;
  }
  // 이미 지난 기준 시각은 주기만큼 굴려서 다음 경계로 옮긴다. 여기가 `갱신 0` 고착의 원인이었다.
  if (target <= nowMs) target += Math.ceil((nowMs - target + 1) / periodMs) * periodMs;

  const left = target - nowMs;
  // 롤오버를 거쳤으니 남은 시간은 한 주기를 넘을 수 없다. 넘으면 기준 시각이 미래로 크게 어긋난
  // 경우라 세는 시늉을 하지 않는다.
  if (left > periodMs + 1000) return null;
  return Math.max(0, Math.min(period, Math.ceil(left / 1000)));
}

function sortRemainSeconds() {
  return sortRemainFrom(store.get(), serverNow(), sortPeriodSeconds());
}

function renderSortTick() {
  if (!el.sortTick) return;
  const left = sortRemainSeconds();
  if (left === null) { el.sortTick.hidden = true; return; }
  const period = sortPeriodSeconds();
  el.sortTick.hidden = false;
  clear(el.sortTick).append(
    h('span', { class: 'sorttick__label' }, '갱신'),
    h('b', null, String(left)));
  el.sortTick.setAttribute('aria-label', `${left}초 뒤에 대기열이 다시 정렬돼요`);
  // 툴팁도 서버 주기를 따라간다 — `5초마다` 로 박아 두면 15초 서버에서 화면이 거짓말을 한다 (§20)
  el.sortTick.setAttribute('data-tip', `${period}초마다 순서를 다시 정해요`);
}

function startSortTick() {
  // 백그라운드 탭에서는 아무것도 그리지 않는다 (§23.2)
  let superTick = 0;
  setInterval(() => {
    if (document.hidden) return;
    renderSortTick();
    // 슈퍼 좋아요 쿨타임은 1초에 한 번만 다시 그린다
    superTick += 1;
    if (superTick % 4 === 0) tickSuperButtons();
  }, 250);
  document.addEventListener('visibilitychange', () => { if (!document.hidden) renderSortTick(); });
}

/** 쿨타임 카운트다운은 ⭐ 버튼의 글자 하나만 바뀐다. 여기서 `renderQueue(전체)` 를 부르면
 *  쿨타임이 도는 내내 1초마다 대기열 전체가 다시 그려진다 (§23.2 "전체 재렌더 금지").
 *  쿨타임이 **풀리는 순간** 한 번만 정식 렌더로 잠금·툴팁을 다시 계산한다. */
let superCooling = false;
function tickSuperButtons() {
  if (!el.queueList) return;
  const info = superLikeInfo();
  if (info.coolLeft <= 0) {
    if (superCooling) { superCooling = false; renderQueue(store.get()); }
    return;
  }
  superCooling = true;
  const label = fmtTime(info.coolLeft);
  for (const node of el.queueList.querySelectorAll('.qitem')) {
    const button = node.__parts?.superLike;
    const item = node.__item;
    if (!button || !item) continue;
    if (item.myVote === 'superLike') continue;      // 취소용 버튼에는 쿨타임을 안 씌운다
    button.textContent = `⭐ ${label}`;
    if (button.getAttribute('aria-disabled') === 'true' && !item.isMine) {
      setLock(button, true, `슈퍼 좋아요는 ${label} 뒤에 다시 쓸 수 있어요`);
    }
  }
}

/* ── 자동 재생 (§8) ──
 * 서버가 이 API를 모르면(404) 막대와 📻 버튼을 통째로 숨긴다. 새 기능이 실패해도 기본 동작은 살아 있어야 한다.
 *
 * 설정은 **대기열 탭 안이 아니라 별도 시트**에 있다. 예전에는 대기열 위 접이식 상자 하나에
 * 방식·정책·기준 곡·최근 곡·빼 둔 곡을 전부 욱여넣었는데, 폭이 레일 하나뿐이라
 * 무엇 하나 제대로 안 보였다(칩 12개로 잘린 목록, 260px 짜리 속 스크롤).
 * 시트는 배치 6종 어디서나 같은 크기로 열리고 좁은 화면에서는 화면 전체를 쓴다 —
 * 배치별로 다른 화면을 만들지 않고 자리를 넓히는 유일한 방법이다.
 * 대기열 탭에는 "지금 무엇을 근거로 고르는지" 한 줄 요약만 남긴다.
 */

function buildSeedBox() {
  el.seedSummary = h('span', { class: 'seedbar__sum' });
  el.seedCount = h('span', { class: 'chip' }, '0곡');
  // 막대 자체는 잠그지 않는다. 읽기 전용이어도 **무엇을 근거로 고르는지는 볼 수 있어야** 한다.
  // 못 바꾸는 것은 시트 안에서 버튼별로 비활성 + 이유로 알려 준다 (§23.3).
  el.seedBox = h('section', { class: 'seedbar', hidden: true },
    bindAct(h('button', {
      class: 'seedbar__btn', type: 'button', 'aria-haspopup': 'dialog',
      tip: '자동 재생이 무엇을 근거로 다음 곡을 고르는지 보고 바꿔요',
    },
      h('span', { class: 'seedbar__icon', 'aria-hidden': 'true' }, '📻'),
      h('span', { class: 'seedbar__label' }, '자동 재생'),
      el.seedSummary,
      h('span', { class: 'queue__spacer' }),
      el.seedCount,
      h('span', { class: 'seedbar__go', 'aria-hidden': 'true' }, '⚙')), openAutoplaySheet));
  return el.seedBox;
}

async function loadSeeds() {
  // 새 API(/autoplay)가 있으면 방식·정책까지 한 번에 받고, 없으면 예전 시드 목록만 받는다.
  try {
    const data = await api('/autoplay');
    autoplayState = {
      mode: data?.mode || 'recent',
      recentCount: Number(data?.recentCount) || 5,
      genres: Array.isArray(data?.genres) ? data.genres : [],
      genreOptions: Array.isArray(data?.genreOptions) ? data.genreOptions : [],
      policy: data?.policy || 'balanced',
      canEdit: !!data?.canEdit,
      basket: data?.basket || null,
    };
    seedState = {
      seeds: Array.isArray(data?.seeds) ? data.seeds : [],
      max: Number(data?.max) || 10,
      canEdit: !!data?.canEdit,
    };
    renderSeeds();
    return;
  } catch (error) {
    if (!(error && (error.status === 404 || error.status === 501))) {
      // 권한·네트워크 문제면 아래 예전 경로로 한 번 더 시도한다
    }
    autoplayState = null;
  }

  try {
    const data = await api('/autoplay/seeds');
    seedState = {
      seeds: Array.isArray(data?.seeds) ? data.seeds : [],
      max: Number(data?.max) || 10,
      canEdit: !!data?.canEdit,
    };
  } catch (error) {
    // 아직 없는 기능이면 조용히 접는다. 다른 이유면 마지막으로 받은 목록을 그대로 둔다.
    if (!error || error.status === 404 || error.status === 501) seedState = null;
  }
  renderSeeds();
}

const AUTOPLAY_MODES = [
  ['seed', '📻 기준 곡', '내가 고른 곡들과 비슷한 노래를 골라 와요'],
  ['recent', '🕘 최근 튼 곡', '최근에 튼 곡 몇 개를 참고해서 골라 와요'],
  ['genre', '🎸 차트·재생목록', '고른 차트와 보관함 재생목록에서 골라 와요'],
];

const AUTOPLAY_POLICIES = [
  ['similar', '비슷하게', '분위기를 유지해요'],
  ['balanced', '적당히', '비슷하되 매번 달라요'],
  ['explore', '새롭게', '예상 못 한 곡이 나와요'],
  ['popular', '무난하게', '많이 들은 곡 위주예요'],
];

async function saveAutoplay(patch) {
  const result = await call(() => api('/autoplay', { method: 'PUT', body: patch }), '자동 재생 설정을 바꿨어요.');
  if (result) loadSeeds();
}

async function resetBasket(scope, confirmText) {
  if (!window.confirm(confirmText)) return;
  const result = await call(() => api('/autoplay/reset', { body: { scope } }));
  if (result) {
    toast(result.message || '비웠어요.', 'ok');
    loadSeeds();
  }
}

function autoplayModeMeta(id) {
  return AUTOPLAY_MODES.find((row) => row[0] === id) || AUTOPLAY_MODES[1];
}

function autoplayPolicyMeta(id) {
  return AUTOPLAY_POLICIES.find((row) => row[0] === id) || AUTOPLAY_POLICIES[1];
}

/** 자동 재생을 지금 바꿀 수 있는가. 서버의 canEdit 과 권한(`autoplay`)은 다른 문제라 둘 다 본다.
 *  최종 판정은 언제나 서버다 — 여기서 규칙을 다시 구현하지 않는다. */
function autoplayEditable() {
  return !!autoplayState?.canEdit && canAutoplay();
}

/* ── 자동 재생 시트 (§8.7) ──
 *
 * 자동재생이 **무엇을 근거로** 곡을 고르는지 안 보이면, 이상한 곡이 나왔을 때 손댈 데가 없다.
 * 방식·정책·기준 곡·최근 튼 곡·빼 둔 곡을 한 화면에 전부 펼쳐 두고, 지금 쓰이지 않는 칸도
 * 지우지 않고 흐리게만 둔다 — 없애 버리면 방식을 바꿨을 때 그게 어디서 나타나는지 알 수가 없다.
 *
 * 시트는 배치와 무관하다. 3단이든 패널이든 모바일이든 같은 노드가 같은 크기로 열린다.
 */

function openAutoplaySheet() {
  if (autoplaySheet) { return; }        // 이미 열려 있으면 한 장 더 띄우지 않는다
  const body = h('div', { class: 'ap' });
  const handle = sheet({
    title: '📻 자동 재생',
    desc: '대기열이 비면 봇이 알아서 곡을 골라요. 무엇을 근거로 고를지 여기서 정해요.',
    wide: true,
    body,
    dismissValue: null,
    actions: [{ label: '닫기', kind: 'primary', value: null }],
  });
  autoplaySheet = { handle, body };
  renderAutoplaySheet();
  // 닫혀 있는 동안 곡이 몇 번 바뀌었을 수 있다. 갖고 있는 것을 먼저 그리고 바로 새로 받는다.
  loadSeeds();
  handle.result.then(() => { autoplaySheet = null; });
}

/** 서버 갱신(`loadSeeds`)이나 WS `autoplay` 이벤트가 올 때마다 시트 속을 통째로 다시 그린다.
 *  시트는 한 화면짜리라 부분 갱신을 아껴 봐야 얻는 게 없고, 어긋난 화면이 훨씬 비싸다. */
function renderAutoplaySheet() {
  if (!autoplaySheet) return;
  const body = autoplaySheet.body;
  clear(body);
  if (!seedState) {
    body.appendChild(emptyState('📻', '이 서버는 아직 자동 재생 설정을 몰라요',
      '봇을 최신 버전으로 올리면 여기서 바꿀 수 있어요.'));
    return;
  }
  put(body,
    apHeldBanner(),
    apModeSection(),
    apSeedSection(),
    apRecentSection(),
    apGenreSection(),
    apBlockedSection(),
    apPolicySection());
}

/** **반복이 켜져 있으면 이 시트에서 뭘 고르든 지금은 아무 일도 안 난다.** 그 사실을 맨 위에 둔다.
 *
 * 설정을 바꾸러 온 사람을 한참 만지게 두고 나서야 '왜 안 되지' 를 겪게 하면 안 된다. 아래 칸들이
 * 이미 쓰는 어휘(`ap__sec--idle`, '지금 방식에서는 참고하지 않아요')와 같은 결이지만, 이건 칸 하나가
 * 아니라 **시트 전체**가 쉬는 얘기라 맨 위에 따로 세운다.
 *
 * 끄는 버튼을 같이 둔다 — 알려만 주고 손댈 데가 없으면 알림이 아니라 잔소리다. 반복을 바꾸는 건
 * 재생 제어라 권한 키도 `playback` 으로, 옆 반복 버튼과 같은 기준을 쓴다. */
function apHeldBanner() {
  const player = store.get().player || {};
  const repeat = String(player.repeatMode || 'off').toLowerCase();
  if (repeat === 'off' || !autoplayIsOn(player)) return null;
  const word = repeat === 'track' ? '한 곡 반복' : '대기열 반복';
  const off = bindAct(h('button', { class: 'btn btn--sm', type: 'button' }, '반복 끄기'),
    () => control('repeat', null, { mode: 'off' }));
  setLock(off, !can('playback'), lockReason('playback'));
  return h('div', { class: 'ap__held' },
    h('span', { class: 'ap__held-icon', 'aria-hidden': 'true' }, '🔁'),
    h('div', { class: 'ap__held-main' },
      h('div', { class: 'ap__held-title' }, `${word}이 켜져 있어서 자동 재생은 쉬고 있어요`),
      h('div', { class: 'ap__held-sub' },
        '반복 중에는 곡을 새로 고르지도, 다음 곡을 미리 잡아 두지도 않아요. 아래 설정은 반복을 끈 뒤부터 쓰여요.')),
    off);
}

/** 시트 안 카드 한 장. `used === false` 면 지금 방식이 참고하지 않는 칸이라 흐리게 둔다. */
function apSection(opts) {
  return h('section', { class: `ap__sec${opts.used === false ? ' ap__sec--idle' : ''}` },
    h('div', { class: 'ap__head' },
      h('span', { class: 'ap__icon', 'aria-hidden': 'true' }, opts.icon),
      h('h3', { class: 'ap__title' }, opts.name),
      opts.count === undefined || opts.count === null
        ? null
        : h('span', { class: 'ap__count' }, String(opts.count)),
      h('span', { class: 'queue__spacer' }),
      opts.action || null),
    opts.desc ? h('p', { class: 'ap__note' }, opts.desc) : null,
    opts.used === false
      ? h('p', { class: 'ap__note ap__note--idle' }, '지금 방식에서는 참고하지 않아요')
      : null,
    ...(opts.children || []).filter(Boolean));
}

/** 기준 곡으로 보낼 수 있는 모양인가. 서버의 TrackRef 는 sourceUrl(또는 provider+contentId)이
 *  없으면 본문 해석 자체가 실패해서 422 가 돌아온다. 바구니의 최근 목록처럼 요약만 온 항목은
 *  담기 버튼을 아예 안 만든다 — 눌러도 "입력값을 확인해 주세요" 밖에 안 나온다. */
function seedableTrack(track) {
  if (!track || typeof track !== 'object') return false;
  return !!(track.sourceUrl || (track.provider && track.contentId));
}

/** 곡 한 줄. 시트 안에서는 버튼이 hover 로 나타나면 안 된다(터치 화면에서 찾을 수가 없다). */
function apRow(track, sub, acts, idle, idleTip) {
  const attrs = { class: `aprow${idle ? ' aprow--idle' : ''}` };
  // 빈 tip 을 달면 툴팁 대상이 되어 아무 글자도 없는 말풍선이 뜬다. 있을 때만 붙인다.
  if (idle && idleTip) attrs.tip = idleTip;
  /* **주소가 없으면 `<img>` 자체를 안 만든다.**
   * `src=""` 는 브라우저가 "불러오기 실패" 로 보고 깨진 이미지 아이콘을 그린다.
   * 자리는 CSS 가 잡아 주므로 빈 칸을 대신 넣으면 줄이 흐트러지지 않는다. */
  return h('div', attrs,
    artNode(track, 'row__art aprow__art'),
    h('div', { class: 'aprow__main' },
      h('div', { class: 'aprow__title' }, trackTitle(track)),
      h('div', { class: 'row__sub' }, sub || trackSub(track))),
    (acts || []).filter(Boolean).length ? h('div', { class: 'aprow__acts' }, ...acts.filter(Boolean)) : null);
}

/** 칸 하나를 통째로 비우는 버튼. 개별 삭제가 되는 칸에도 남겨 둔다 — 20곡을 하나씩 지우게 하면 안 된다. */
function apWipe(scope, name, count, confirmText) {
  const editable = autoplayEditable();
  const reason = lockReason('autoplay');
  const button = bindAct(h('button', {
    class: 'btn btn--sm btn--ghost btn--danger', type: 'button',
    tip: `${name}을(를) 한 번에 비워요.`,
  }, '전부 비우기'), () => resetBasket(scope, confirmText));
  return setLock(button, !editable || !count, !editable ? reason : `${name}이(가) 이미 비어 있어요.`);
}

/** 세그먼트 한 줄. 잠겨도 숨기지 않는다 — 무엇을 고를 수 있는 화면인지는 보여야 한다. */
function apSeg(label, tip, options, current, onPick) {
  const editable = autoplayEditable();
  const reason = lockReason('autoplay');
  const row = h('div', {
    class: 'lib__seg lib__seg--wrap', style: { padding: '0' },
    role: 'group', 'aria-label': label,
  },
    ...options.map(([id, text, hint]) => setLock(bindAct(h('button', {
      class: 'seg', type: 'button', 'aria-pressed': String(id === current), dataset: { seg: id },
      tip: hint || text,
    }, text), () => onPick(id)), !editable, reason)));
  return h('div', { class: 'autoplay__row' }, h('div', { class: 'hint', tip }, label), row);
}

function apModeSection() {
  if (!autoplayState) return null;
  const meta = autoplayModeMeta(autoplayState.mode);
  return apSection({
    icon: '🎛', name: '무엇을 기준으로 고를까요', desc: meta[2],
    children: [apSeg('추천 방식', '자동 재생이 무엇을 기준으로 곡을 고를지 정해요',
      AUTOPLAY_MODES, autoplayState.mode, (id) => saveAutoplay({ mode: id }))],
  });
}

function apPolicySection() {
  if (!autoplayState) return null;
  const meta = autoplayPolicyMeta(autoplayState.policy);
  return apSection({
    icon: '🎚', name: '어떤 느낌으로 고를까요', desc: meta[2],
    children: [apSeg('추천 정책', '같은 기준에서도 얼마나 비슷한 곡을 집을지 정해요',
      AUTOPLAY_POLICIES, autoplayState.policy, (id) => saveAutoplay({ policy: id }))],
  });
}

/* ── 기준 곡 ──
 * 예전에는 대기열·검색에서 📻 를 누르는 길 하나뿐이라, 설정을 열어 놓고도
 * "여기서 담을 수가 없네" 로 끝났다. 지금 재생 중인 곡과 대기열 앞쪽을 시트 안에서 바로 담는다.
 * 순서는 라운드로빈 순번이라(§8.2) 눈에 보여야 하고, 기존 `/autoplay/seeds/reorder` 로 바꾼다.
 */
function apSeedSection() {
  const editable = seedEditable();
  const reason = lockReason('autoplay');
  const seeds = seedState.seeds || [];
  const max = Number(seedState.max) || 0;
  const full = max > 0 && seeds.length >= max;

  const rows = seeds.map((seed, index) => {
    const track = seed.track || {};
    const up = setLock(bindAct(h('button', {
      class: 'iconbtn', type: 'button', tip: '앞으로 옮기기', 'aria-label': '앞으로 옮기기',
    }, '↑'), () => moveSeed(index, -1)), !editable || index === 0,
    !editable ? reason : '맨 앞이에요');
    const down = setLock(bindAct(h('button', {
      class: 'iconbtn', type: 'button', tip: '뒤로 옮기기', 'aria-label': '뒤로 옮기기',
    }, '↓'), () => moveSeed(index, 1)), !editable || index === seeds.length - 1,
    !editable ? reason : '맨 뒤예요');
    const remove = setLock(bindAct(h('button', {
      class: 'iconbtn iconbtn--danger', type: 'button',
      tip: '이 곡만 기준에서 빼요', 'aria-label': '기준 곡에서 빼기',
    }, '✕'), () => removeSeed(seed.cacheKey)), !editable, reason);
    const sub = [seed.addedByDisplayName, fmtAgo(seed.addedUtc)].filter(Boolean).join(' · ');
    const row = apRow(track, sub || trackSub(track), [up, down, remove]);
    row.insertBefore(h('span', {
      class: 'aprow__no', tip: `${index + 1}번째로 참고해요`,
    }, String(index + 1)), row.firstChild);
    return row;
  });

  // 담을 수 있는 후보. 이미 담긴 곡과 중복은 뺀다 — 눌러 봐야 중복이라고 400 이 돌아온다.
  const have = new Set(seeds.map((seed) => String(seed.cacheKey)));
  const state = store.get();
  const picks = [];
  if (state.current?.track) picks.push(['지금 곡', state.current.track]);
  for (const item of state.queue.slice(0, 8)) if (item.track) picks.push([null, item.track]);
  const pickable = picks.filter(([, track]) => {
    const key = trackKey(track);
    if (!seedableTrack(track) || have.has(key)) return false;
    have.add(key);                       // 지금 곡이 대기열에도 있으면 칩이 두 개 생긴다
    return true;
  });

  const pickBox = pickable.length
    ? h('div', { class: 'ap__pick' },
      h('span', { class: 'hint' }, '바로 담기'),
      ...pickable.slice(0, 8).map(([tag, track]) => setLock(bindAct(h('button', {
        class: 'ap__chip', type: 'button',
        tip: `📻 ${trackTitle(track)} 을(를) 기준 곡으로 담아요`,
      }, `📻 ${tag || trackTitle(track)}`), () => addSeed(track)),
      !editable || full, !editable ? reason : `기준 곡은 ${max}곡까지예요. 하나 빼고 담아 주세요.`)))
    : null;

  // "지금 이 칸을 보고 있는가" 는 서버가 바구니에 담아 준다. 방식이 `seed` 여도 시드가 없으면
  // 폴백 사슬(§8.2)을 타고 최근 곡으로 내려가므로, 모드만 보고 판단하면 화면이 거짓말을 한다.
  const basket = autoplayState?.basket;
  const usesSeeds = basket ? !!basket.usesSeeds : (!autoplayState || autoplayState.mode === 'seed');

  return apSection({
    icon: '📻', name: '기준 곡',
    used: usesSeeds,
    count: `${seeds.length} / ${fmtLimit(max, '곡')}`,
    action: apWipe('seeds', '기준 곡', seeds.length, '담아 둔 기준 곡을 전부 뺄까요?'),
    desc: seeds.length
      ? '위에서부터 돌아가며 참고해요. ↑↓ 로 순서를, ✕ 로 한 곡씩 뺄 수 있어요.'
      : '아직 담은 곡이 없어요. 곡 옆의 📻 를 누르거나 아래에서 바로 담아 보세요.',
    children: [rows.length ? h('div', { class: 'ap__rows' }, ...rows) : null, pickBox],
  });
}

/* ── 최근 튼 곡 ──
 * 한 줄만 빼는 것과 칸을 통째로 비우는 것을 둘 다 둔다. 20곡을 하나씩 지우게 하면 안 되고,
 * 반대로 한 곡이 거슬려서 이력 전체를 날리게 해서도 안 된다.
 *
 * 여기에 더해 "몇 곡까지 참고하는지"를 목록 위에 붙이고 범위 밖 줄은 흐리게 만든다 —
 * 지우지 않고도 **무엇이 지금 영향을 주고 있는지**가 눈에 보여야 한다.
 */
function apRecentSection() {
  const basket = autoplayState?.basket;
  if (!basket) return null;
  const recent = Array.isArray(basket.recent) ? basket.recent : [];
  const editable = seedEditable();
  const reason = lockReason('autoplay');
  const limit = Number(autoplayState.recentCount) || 0;
  const have = new Set((seedState.seeds || []).map((seed) => String(seed.cacheKey)));

  const input = h('input', {
    class: 'field field--num', type: 'number', min: '0', max: '20',
    value: String(autoplayState.recentCount ?? 5),
    'aria-label': '최근 몇 곡을 참고할지',
    onChange: () => saveAutoplay({ recentCount: Number(input.value) || 0 }),
  });
  setLock(input, !autoplayEditable(), lockReason('autoplay'));

  const rows = recent.slice(0, 12).map((item, index) => {
    const track = item.track || item;
    const idle = limit > 0 && index >= limit;
    const seedable = seedableTrack(track) && !have.has(trackKey(track));
    const toSeed = seedable
      ? setLock(bindAct(h('button', {
        class: 'iconbtn', type: 'button',
        tip: '📻 이 곡을 기준 곡으로 담아요', 'aria-label': '기준 곡으로 담기',
      }, '📻'), () => addSeed(track)), !editable, reason)
      : null;
    // 한 줄만 빼기. 서버가 준 행 id 가 있어야 지목할 수 있다 — 없는 옛 응답이면 버튼을 안 단다.
    const drop = Number.isFinite(Number(item.id))
      ? setLock(bindAct(h('button', {
        class: 'iconbtn', type: 'button',
        tip: '이 기록만 참고에서 빼요', 'aria-label': '이 기록만 빼기',
      }, '✕'), () => removeRecent(Number(item.id))), !editable, reason)
      : null;
    /* 지금 나오는 곡은 아직 '최근 기록' 이 아니라 재생 시각이 없다. `fmtAgo` 를 태우면
     * 빈 값이나 엉뚱한 값이 나오므로 그 자리에 무엇인지 적어 준다. 서버는 이 줄을
     * 엔진(`recent_seeds`)과 같은 순서로 맨 앞에 놓아 준다. */
    const when = item.current ? '지금 나오는 곡' : fmtAgo(item.playedUtc);
    const sub = [when, item.artist || track.artist].filter(Boolean).join(' · ');
    return apRow(track, sub, [toSeed, drop], idle, `최근 ${limit}곡만 참고해서 이 곡은 지금 영향이 없어요`);
  });

  return apSection({
    icon: '🕘', name: '최근 튼 곡',
    used: !!basket.usesRecent,
    count: `${recent.length}곡`,
    action: apWipe('recent', '최근 재생 기록', recent.length,
      '최근 재생 기록을 비울까요?\n추천만 초기화되고 통계와 차트는 그대로예요.'),
    desc: '자동 재생이 이 목록에서 골라요. 한 줄씩 뺄 수도 있고, 참고 범위를 줄여도 돼요.',
    children: [
      h('div', { class: 'autoplay__row' },
        h('div', { class: 'hint', tip: '0을 넣으면 최근에 튼 곡 전부를 참고해요' }, '최근 몇 곡을 참고할까요'),
        h('div', { class: 'autoplay__num' }, input,
          h('span', { class: 'hint' }, fmtLimit(autoplayState.recentCount, '곡')))),
      rows.length ? h('div', { class: 'ap__rows' }, ...rows) : h('p', { class: 'ap__note' }, '아직 튼 곡이 없어요.'),
      recent.length > 12 ? h('p', { class: 'ap__note' }, `외 ${recent.length - 12}곡`) : null,
    ],
  });
}

/* 보관함 재생목록의 묶음 이름. 서버가 보내는 `category` 는 저장용 scope 값이라 그대로 쓰면
 * `User` 같은 영어가 머리글에 뜬다. 차트 분류표(`CHART_CATEGORIES`)와 자리는 같고 출처만 다르다. */
const PLAYLIST_GROUPS = {
  User: { icon: '📃', label: '내 재생목록' },
  Guild: { icon: '🌐', label: '서버 재생목록' },
  Global: { icon: '🌏', label: '전체 공개 재생목록' },
};

function apGenreSection() {
  if (!autoplayState) return null;
  const editable = autoplayEditable();
  const reason = lockReason('autoplay');
  const options = autoplayState.genreOptions || [];
  // 장르 목록이 비어도 칸을 통째로 숨기지 않는다 — `🎸 장르` 를 골랐는데 아무것도 안 나오면
  // 고장인지 내가 뭘 잘못한 건지 알 수가 없다 (§23.3).
  /* **분류별로 묶는다.** 서버는 `category` 를 같이 보내는데(`genre_options`) 여태 안 썼고,
   * 칩에는 차트 이름만 떴다. 한국 장르가 생기면서 `힙합`·`전세계 힙합`·`TJ 힙합·랩` 이
   * 한 줄에 섞이게 돼서, 어느 나라 것인지 이름만으로 가려야 하는 상태가 된다. */
  const chip = (option) => {
    const on = autoplayState.genres.includes(option.key);
    // 보관함 재생목록은 곡 수까지 보여 준다. 차트와 달리 내가 직접 채운 것이라 '몇 곡짜리였더라'
    // 가 바로 궁금해진다. 차트는 수가 계속 바뀌므로 안 적는다.
    const label = option.group === 'playlist' && option.count
      ? `${option.label} · ${option.count}곡`
      : option.label;
    return setLock(bindAct(h('button', {
      class: 'seg', type: 'button', 'aria-pressed': String(on), dataset: { seg: option.key },
      tip: option.group === 'playlist'
        ? `${option.label} 에 담긴 곡을 기준으로 골라 와요`
        : `${option.label} 차트에서 곡을 골라 와요`,
    }, label), () => saveAutoplay({
      genres: on
        ? autoplayState.genres.filter((key) => key !== option.key)
        : autoplayState.genres.concat(option.key),
    })), !editable, reason);
  };
  const groups = [];
  options.forEach((option) => {
    /* 모르는 분류는 버리지 않고 제 이름으로 묶는다. 관리자가 만든 차트가 여기 온다. */
    const key = option.category || 'genre';
    let group = groups.find((entry) => entry.key === key);
    if (!group) {
      // 보관함 쪽은 차트 분류표에 없다. scope 값(`User`·`Guild`·`Global`)을 그대로 띄우면
      // 영어 머리글이 되므로 여기서 이름을 준다.
      const meta = PLAYLIST_GROUPS[key] || CHART_CATEGORIES[key] || {};
      groups.push(group = { key, icon: meta.icon || '🎸', label: meta.label || key, items: [] });
    }
    group.items.push(option);
  });

  const box = options.length
    ? h('div', { class: 'ap__genres' },
      ...groups.flatMap((group) => [
        h('p', { class: 'ap__note' }, `${group.icon} ${group.label}`),
        h('div', { class: 'lib__seg lib__seg--wrap', style: { padding: '0' } },
          ...group.items.map(chip)),
      ]))
    : h('p', {
      class: 'ap__note', tip: '장르 차트가 준비되면 여기에 고를 수 있는 장르가 나와요',
    }, '고를 수 있는 것이 아직 없어요. 관리 콘솔에서 차트를 켜거나, 보관함에 재생목록을 만들면 여기에 나와요.');

  return apSection({
    icon: '🎸', name: '장르',
    used: autoplayState.mode === 'genre',
    count: `${autoplayState.genres.length}개`,
    children: [box],
  });
}

function apBlockedSection() {
  const basket = autoplayState?.basket;
  if (!basket) return null;
  const blocked = Array.isArray(basket.blocked) ? basket.blocked : [];
  const editable = autoplayEditable();
  const reason = lockReason('autoplay');
  const rows = blocked.slice(0, 12).map((item) => {
    const track = item.track || null;
    /* **코드를 제목처럼 보여주지 않는다.** 서버가 트랙을 못 찾으면 `track` 이 없다
     * (v20 이전에 빼 뒀고 그 뒤로 한 번도 안 튼 곡은 어디에도 흔적이 없다).
     * 예전에는 그럴 때 `youtube:dQw4w9WgXcQ` 를 제목 자리에 그대로 박아서, 사용자에게는
     * 곡 이름이 코드로 나오는 것으로 보였다. 모르면 모른다고 말하는 편이 낫다. */
    const known = item.title || track?.title;
    const title = known || '제목을 못 찾은 곡';
    // 한 곡만 풀기. 전부 풀기는 옆에 그대로 두되, 하나만 되돌리고 싶을 때가 더 흔하다.
    const free = item.cacheKey
      ? setLock(bindAct(h('button', {
        class: 'iconbtn', type: 'button',
        tip: '이 곡만 다시 추천에 나오게 해요', 'aria-label': '이 곡만 풀기',
      }, '↩'), () => unblockCandidate(String(item.cacheKey))), !editable, reason)
      : null;
    // 왜 빠졌는지가 먼저다. 제목을 못 찾은 줄에는 그 사정을 덧붙인다 —
    // 아무 설명 없이 "제목을 못 찾은 곡" 만 있으면 고장으로 보인다.
    const why = item.reason || '자동 재생에서 빠져 있어요';
    const sub = known
      ? [why, track?.artist].filter(Boolean).join(' · ')
      : `${why} · 오래돼서 곡 정보가 안 남아 있어요`;
    return h('div', { class: 'aprow aprow--flat' },
      h('div', { class: 'aprow__main' },
        h('div', { class: 'aprow__title aprow__title--off' }, title),
        h('div', { class: 'row__sub' }, sub)),
      free ? h('div', { class: 'aprow__acts' }, free) : null);
  });

  return apSection({
    icon: '🚫', name: '빼 둔 곡',
    count: `${blocked.length}곡`,
    action: apWipe('blocked', '빼 둔 곡', blocked.length,
      '빼 둔 곡을 전부 풀까요?\n다시 추천에 나올 수 있어요.'),
    desc: '`🚫 이 곡은 당분간 그만` 으로 뺀 곡이에요. 7일이 지나면 스스로 사라져요.',
    children: [
      rows.length ? h('div', { class: 'ap__rows' }, ...rows) : h('p', { class: 'ap__note' }, '빼 둔 곡이 없어요.'),
      blocked.length > 12 ? h('p', { class: 'ap__note' }, `외 ${blocked.length - 12}곡`) : null,
    ],
  });
}

/** 순서 바꾸기는 관리 콘솔에만 있던 `/autoplay/seeds/reorder` 를 그대로 쓴다. 새 API 를 만들지 않는다. */
async function moveSeed(index, delta) {
  const keys = (seedState?.seeds || []).map((seed) => String(seed.cacheKey));
  const to = index + delta;
  if (to < 0 || to >= keys.length) return;
  const [moved] = keys.splice(index, 1);
  keys.splice(to, 0, moved);
  await call(() => api('/autoplay/seeds/reorder', { body: { cacheKeys: keys } }),
    '기준 곡 순서를 바꿨어요.');
  // 성공이든 실패든 서버가 가진 순서로 다시 맞춘다. 실패했는데 화면만 바뀐 채로 두면
  // 다음 ↑↓ 가 엉뚱한 자리를 옮긴다.
  loadSeeds();
}

function renderSeeds() {
  if (!el.seedBox) return;
  // 최종 판정은 서버의 canEdit(권한 키 autoplay)이다. 화면은 seedEditable() 로 덧대 막는다.
  // data-seeds 는 "**서버가 이 기능을 아는가**" 하나만 뜻한다. 권한 판정까지 여기에 섞으면
  // 권한 없는 사람에게 📻 버튼이 CSS로 사라져서 왜 없는지 물어볼 데도 없어진다 (§23.3).
  el.portal?.setAttribute('data-seeds', seedState ? '1' : '0');
  refreshSeedButtons();

  if (!seedState) { el.seedBox.hidden = true; return; }
  el.seedBox.hidden = false;

  // 대기열 탭에 남는 것은 한 줄 요약뿐이다. "지금 무엇을 근거로 고르는지" 를 읽을 수 있으면
  // 설정을 열지 않아도 되고, 이상하면 그때 눌러서 시트를 연다.
  const mode = autoplayState ? autoplayModeMeta(autoplayState.mode) : null;
  const policy = autoplayState ? autoplayPolicyMeta(autoplayState.policy) : null;
  const seeds = seedState.seeds.length;
  el.seedSummary.textContent = mode
    ? `· ${mode[1]}${policy ? ` · ${policy[1]}` : ''}`
    : '· 기준 곡';
  el.seedCount.textContent = mode && mode[0] !== 'seed'
    ? `기준 곡 ${seeds}곡`
    : `${seeds} / ${fmtLimit(seedState.max, '곡')}`;
  el.seedCount.setAttribute('data-tip', seedState.max > 0
    ? `기준 곡은 ${seedState.max}곡까지 넣을 수 있어요`
    : '기준 곡은 몇 곡이든 넣을 수 있어요');

  renderAutoplaySheet();
}

/** 대기열·검색 결과에 붙는 '기준으로 삼기'. 권한이 없으면 CSS가 통째로 숨긴다. */
/** 기준 곡으로 삼을 수 있는가. **서버가 이 기능을 아는지**(seedState)와 **내 권한**은 다른 문제다.
 *  기능이 없으면 버튼을 숨기고(있지도 않은 걸 회색으로 두면 더 헷갈린다),
 *  기능은 있는데 권한이 없으면 숨기지 말고 비활성 + 이유로 남긴다 (§23.3 · §20). */
function seedEditable() {
  const state = store.get();
  if (!seedState) return false;
  if (state.conn === 'down' || state.tier === 'viewer') return false;
  if (state.suspension && (state.suspension.scope === 'all' || state.suspension.scope === 'queue')) return false;
  return !!seedState.canEdit && canAutoplay();
}

/** 시드 기능 상태(`/autoplay`)는 대기열 렌더와 따로 도착한다. 그때 대기열 전체를 다시 그리지 않고
 *  📻 버튼의 잠금만 손본다 (§23.2 "전체 재렌더 금지"). */
function refreshSeedButtons() {
  if (!el.queueList) return;
  const locked = !seedEditable();
  const reason = lockReason('autoplay');
  for (const node of el.queueList.querySelectorAll('.qitem')) {
    if (node.__parts?.seed) setLock(node.__parts.seed, locked, reason);
  }
}

function seedButton(track, wide) {
  if (!track) return null;
  const button = bindAct(h('button', {
    class: wide ? 'vote seedbtn' : 'iconbtn seedbtn', type: 'button',
    tip: '📻 기준으로 삼기 — 자동 재생이 이 곡과 비슷한 노래를 골라 와요',
    'aria-label': '기준으로 삼기',
  }, wide ? '📻 기준' : '📻'), () => addSeed(track));
  return setLock(button, !seedEditable(), lockReason('autoplay'));
}

async function addSeed(track) {
  if (!seedState) return;
  const result = await call(() => api('/autoplay/seeds', { body: { track } }), '자동 재생 기준 곡에 담았어요.');
  // 예전에는 여기서 접이식 상자를 펼쳤다. 지금은 시트가 따로 있으니 목록만 다시 받는다 —
  // 시트가 열려 있으면 renderSeeds() 가 그 안까지 같이 고친다.
  if (result) loadSeeds();
}

async function removeSeed(cacheKey) {
  const result = await call(() => api('/autoplay/seeds/remove', { body: { cacheKey } }), '기준 곡에서 뺐어요.');
  if (result) loadSeeds();
}

/** 최근 재생 한 줄만 빼기. **행 id 로 보낸다** — 같은 곡을 여러 번 틀면 cacheKey 가 겹쳐서,
 *  키로 지우면 "이 한 번"이 아니라 그 곡 이력이 통째로 날아간다. */
async function removeRecent(id) {
  const result = await call(() => api('/autoplay/recent/remove', { body: { id } }), '최근 기록에서 뺐어요.');
  if (result) loadSeeds();
}

/** 빼 둔 곡 하나만 풀기. 곡 하나당 한 줄이라 키가 곧 그 줄이다. */
async function unblockCandidate(cacheKey) {
  const result = await call(() => api('/autoplay/blocked/remove', { body: { cacheKey } }), '다시 추천에 나올 수 있어요.');
  if (result) loadSeeds();
}

/** 서버가 round를 안 주면 신청자별 순번을 클라이언트가 센다. */
function computeRounds(items) {
  const seen = new Map();
  const rounds = new Map();
  for (const item of items) {
    const who = String(item.requestedByUserId ?? item.requestedByDisplay ?? '');
    const next = (seen.get(who) || 0) + 1;
    seen.set(who, next);
    rounds.set(item.id, item.round || next);
  }
  return rounds;
}

/* ── 점수 계산식은 서버 설정을 따라야 한다 (§10.1) ──
 * 좋아요를 2점으로 바꿔 뒀는데 화면이 1점으로 계산하면 화면이 거짓말을 하는 것이다. */
function votePointsFrom(settings) {
  const source = settings || {};
  // 서버는 `settings.votePoints` **중첩 객체**로 준다 (remote.rs `/state/cold`·`/state/hot`).
  // 평평한 `likePoints` 만 읽던 시절에는 값이 늘 undefined 라 화면이 항상 기본 배점(1/-1/2/1)으로
  // 계산했다 — 관리자가 좋아요를 3점으로 바꿔도 계산식이 1점을 말하는, §10.1이 금지한 상황이다.
  const nested = source.votePoints || {};
  const pick = (...values) => {
    for (const value of values) {
      if (value === null || value === undefined || value === '') continue;
      const number = Number(value);
      if (Number.isFinite(number)) return number;
    }
    return 0;
  };
  return {
    like: pick(nested.like, source.likePoints, 1),
    dislike: pick(nested.dislike, source.dislikePoints, -1),
    superLike: pick(nested.superLike, source.superLikePoints, 2),
    wait: pick(nested.wait, source.waitPoints, 1),
  };
}

function votePoints() {
  return votePointsFrom(store.get().settings);
}

/** 서버가 준 사용자 ID를 화면에 쓸 이름으로. 모르는 ID는 `누군가`다 (§10.4). */
function nameOf(userId) {
  const id = String(userId);
  const state = store.get();
  if (id === String(state.user?.id || '')) return state.user?.displayName || '나';
  const member = state.members.find((row) => String(row.userId ?? row.id) === id);
  if (member?.displayName) return member.displayName;
  const message = state.chat.find((row) => String(row.userId) === id);
  if (message?.displayName) return message.displayName;
  const queued = state.queue.find((row) => String(row.requestedByUserId) === id);
  if (queued?.requestedByDisplay) return queued.requestedByDisplay;
  return '누군가';
}

function avatarOf(userId) {
  const id = String(userId);
  const state = store.get();
  if (id === String(state.user?.id || '')) return state.user?.avatarUrl || '';
  const member = state.members.find((row) => String(row.userId ?? row.id) === id);
  if (member?.avatarUrl) return member.avatarUrl;
  const message = state.chat.find((row) => String(row.userId) === id);
  return message?.avatarUrl || '';
}

/** 슈퍼 좋아요 남은 횟수·쿨타임 (§10.6). 서버가 안 주면 제한이 없다는 뜻이다. */
function superLikeInfo() {
  const info = store.get().superLike;
  if (!info) return { limited: false, left: null, coolLeft: 0 };
  const daily = Number(info.dailyLimit) || 0;
  const used = Number(info.usedToday) || 0;
  const availableAt = parseUtc(info.availableAtUtc);
  const coolLeft = availableAt ? Math.max(0, Math.ceil((availableAt - serverNow()) / 1000)) : 0;
  return {
    limited: daily > 0 || Number(info.cooldownSec) > 0,
    left: daily > 0 ? Math.max(0, daily - used) : null,
    coolLeft,
    cooldownSec: Number(info.cooldownSec) || 0,
  };
}

function createQueueItem(item) {
  const node = h('article', { class: 'qitem', 'data-testid': 'queue-item', dataset: { mqRow: '1', id: item.id } });
  node.__parts = {
    rank: h('div', { class: 'qitem__rank' }),
    art: h('img', { class: 'qitem__art', alt: '', loading: 'lazy' }),
    title: mqText('', 'qitem__title'),
    who: h('div', { class: 'qitem__who' }),
    score: h('div', { class: 'score' }),
    acts: h('div', { class: 'qitem__acts' }),
  };
  const p = node.__parts;
  node.append(p.rank, p.art, h('div', { class: 'qitem__main' }, p.title, p.who, p.score), p.acts);

  // 투표 3종은 `vote--primary` 로 키운다. 점수로 순서가 정해지는 대기열에서 **투표가 주된 행동**인데
  // 보관·핀·빼기 같은 보조 버튼과 같은 크기라 눈에 안 들어왔다. 보조 버튼은 그대로 둔다 —
  // 다 키우면 줄 높이가 두 배가 되고 한 화면에 들어가는 곡이 반으로 준다.
  p.like = bindAct(h('button', { class: 'vote vote--primary', type: 'button', tip: '좋아요' }), () => vote(node.dataset.id, 'like'));
  p.superLike = bindAct(h('button', { class: 'vote vote--primary', type: 'button', tip: '슈퍼 좋아요' }), () => vote(node.dataset.id, 'superLike'));
  p.dislike = bindAct(h('button', { class: 'vote vote--primary vote--down', type: 'button', tip: '싫어요' }), () => vote(node.dataset.id, 'dislike'));
  p.save = bindAct(h('button', { class: 'vote', type: 'button', tip: '보관함에 담기', 'aria-label': '보관함에 담기' }, '🔖'),
    () => toggleSaved(node.__item.track, true));
  p.seed = bindAct(h('button', {
    class: 'vote seedbtn', type: 'button',
    tip: '📻 기준으로 삼기 — 자동 재생이 이 곡과 비슷한 노래를 골라 와요', 'aria-label': '기준으로 삼기',
  }, '📻 기준'), () => addSeed(node.__item.track));
  p.remove = bindAct(h('button', { class: 'vote vote--danger', type: 'button', tip: '대기열에서 빼기', 'aria-label': '대기열에서 빼기' }, '✕'),
    async () => {
      const ok = await confirmSheet({
        title: '이 곡을 뺄까요', desc: trackTitle(node.__item.track), danger: true, confirmText: '빼기',
      });
      if (ok) call(() => api('/queue/action', { body: { action: 'remove', itemId: node.dataset.id } }), '대기열에서 뺐어요.');
    });
  // 원본 링크 (§34). 버튼이 아니라 링크라서 새 탭·복사 같은 브라우저 기능이 그대로 먹는다.
  p.link = h('a', {
    class: 'vote vote--link', target: '_blank', rel: 'noreferrer noopener',
    tip: '원본에서 열기', 'aria-label': '원본에서 열기',
  }, '↗');
  // 📌 는 줄에서 뺐다. 우클릭 메뉴의 `맨 앞으로 올리기` 와 같은 일을 하는데, 관리자만 쓰고
  // 그나마 드문 기능이 투표 버튼 옆에 상시 노출돼 있었다. 이름도 `관리자 우선` 이라
  // "관리자가 담은 곡은 먼저 나간다" 는 특권처럼 읽혔다 — 실제로는 그런 규칙이 없다.
  p.acts.append(p.like, p.superLike, p.dislike, p.save, p.link, p.seed, p.remove);

  // 우클릭 / 롱프레스 — 곡 하나에 할 수 있는 걸 전부 한자리에 (§24.1)
  bindContextTarget(node, () => trackMenu(node.__item.track, {
    itemId: node.dataset.id, item: node.__item, source: 'queue',
  }));
  return node;
}

function updateQueueItem(node, item, index, rounds) {
  node.__item = item;
  node.dataset.id = item.id;
  const p = node.__parts;
  const state = store.get();
  const mode = state.queueMode;
  const score = item.score || {};

  node.classList.toggle('qitem--mine', !!item.isMine);
  node.classList.toggle('qitem--pinned', score.manualPriority !== null && score.manualPriority !== undefined);

  p.rank.textContent = String(index + 1);
  const art = artUrl(item.track);
  if (p.art.getAttribute('src') !== art) p.art.setAttribute('src', art);

  // 원본 링크 (§34). 주소를 모르면 숨긴다 — 눌러도 아무 데도 안 가는 버튼이 제일 나쁘다.
  const rowUrl = trackUrl(item.track);
  p.link.hidden = !rowUrl;
  if (rowUrl) p.link.href = rowUrl;

  const titleInner = p.title.firstElementChild;
  const title = trackTitle(item.track);
  if (titleInner.textContent !== title) titleInner.textContent = title;

  const round = rounds.get(item.id) || 1;
  put(clear(p.who),
    personButton(item.requestedByUserId, item.requestedByDisplay || '알 수 없음'),
    `의 ${round}번째 곡`,
    item.isMine ? h('span', { class: 'chip chip--accent', style: { marginLeft: 'var(--sp-2)' } }, '내 곡') : null);
  p.who.setAttribute('data-tip', `${item.requestedByDisplay || '누군가'}님이 이 서버에서 담은 ${round}번째 곡이에요`);

  renderScore(p.score, score, mode);

  const like = score.likeCount || 0;
  const superLike = score.superLikeCount || 0;
  const dislike = score.dislikeCount || 0;
  p.like.setAttribute('aria-pressed', String(item.myVote === 'like'));
  p.superLike.setAttribute('aria-pressed', String(item.myVote === 'superLike'));
  p.dislike.setAttribute('aria-pressed', String(item.myVote === 'dislike'));
  p.like.textContent = `👍 ${like}`;
  p.dislike.textContent = `👎 ${dislike}`;

  // 슈퍼 좋아요는 남은 횟수와 쿨타임을 숫자로 보여준다. 회색으로만 두면 고장인 줄 안다 (§10.6).
  // 다만 **내가 이미 슈퍼를 눌러 둔 곡**에는 쿨타임을 띄우지 않는다 — 그 버튼이 하는 일은
  // 새 슈퍼가 아니라 취소라서, 쿨타임을 보여주면 못 누르는 버튼처럼 보인다.
  const superInfo = superLikeInfo();
  const superMine = item.myVote === 'superLike';
  p.superLike.textContent = superInfo.coolLeft > 0 && !superMine
    ? `⭐ ${fmtTime(superInfo.coolLeft)}`
    : `⭐ ${superLike}`;

  const points = votePoints();
  const canVote = can('vote') && !item.isMine;
  const mineReason = '내가 신청한 곡에는 투표할 수 없어요';
  setLock(p.like, !canVote, item.isMine ? mineReason : lockReason('vote'));
  setLock(p.dislike, !canVote, item.isMine ? mineReason : lockReason('vote'));
  p.like.setAttribute('data-tip', canVote
    ? `좋아요 · ${points.like}점 올라가요`
    : p.like.getAttribute('data-tip'));
  p.dislike.setAttribute('data-tip', canVote
    ? `싫어요 · ${points.dislike}점이에요${boomttaNote(dislike)}`
    : p.dislike.getAttribute('data-tip'));

  /* 싫어요를 안 쓰는 서버에서는 버튼을 아예 안 보여준다 (§10.3).
   * 여기서만 회색으로 두면 "왜 안 눌리지" 가 되는데, 이건 권한이 없는 게 아니라
   * 그 기능 자체를 안 쓰기로 한 것이라 설명할 말이 없다. 없는 게 정확하다.
   * **내가 이미 눌러 둔 표는 예외** — 그건 뗄 수 있어야 한다. 서버도 취소는 받아 준다. */
  p.dislike.hidden = !dislikeAllowed() && item.myVote !== 'dislike';

  // 이미 내가 슈퍼를 눌러 둔 곡이면 **취소는 언제나 열어 둔다.** 서버도 취소는 제한 검사 없이
  // 허용하고 횟수까지 환불한다(§10.6 — "실수로 누른 걸 하루 종일 못 쓰게 하면 가혹해요").
  // 여기서 잠그면 하루 1회 설정에서 잘못 누른 슈퍼를 되돌릴 방법이 사라진다.
  const mySuper = superMine;
  const superBlocked = !canVote || (!mySuper && (superInfo.coolLeft > 0 || superInfo.left === 0));
  setLock(p.superLike, superBlocked,
    item.isMine ? mineReason
      : superInfo.coolLeft > 0 ? `슈퍼 좋아요는 ${fmtTime(superInfo.coolLeft)} 뒤에 다시 쓸 수 있어요`
        : superInfo.left === 0 ? '오늘 슈퍼 좋아요를 다 썼어요 (UTC 자정에 초기화돼요)'
          : lockReason('vote'));
  if (!superBlocked) {
    p.superLike.setAttribute('data-tip', mySuper
      ? '다시 누르면 슈퍼 좋아요를 취소해요 · 오늘 쓴 횟수도 돌려받아요'
      : superInfo.left === null
        ? `슈퍼 좋아요 · ${points.superLike}점 올라가요`
        : `슈퍼 좋아요 · ${points.superLike}점 · 오늘 ${superInfo.left}번 남았어요`);
  }

  setLock(p.save, !can('library'), lockReason('library'));
  // 📻 는 숨기지 않는다 — 기능이 있는 서버라면 비활성 + 이유로 남긴다 (§23.3).
  setLock(p.seed, !seedEditable(), lockReason('autoplay'));

  const canRemove = item.isMine ? can('queueEdit') || can('search') : can('queueEdit');
  // 내 곡은 `queueEdit` 이나 `search` 중 하나만 있어도 뺄 수 있다. 둘 다 막혔을 때 빈 문자열을
  // 넘기면 setLock 이 기본 문구로 떨어져 §23.3("왜 막혔는지")을 못 지킨다.
  setLock(p.remove, !canRemove, item.isMine ? lockReason('search') : lockReason('queueEdit'));
}

/** 이 서버가 싫어요를 쓰는가 (§10.3).
 *
 * 값이 아직 안 왔으면 **쓴다고 본다.** 여기서 없는 값을 "끔"으로 읽으면 설정을 받기 전
 * 한 프레임 동안 버튼이 사라졌다 나타나고, 옛 서버에 붙었을 때는 영영 안 보인다. */
function dislikeAllowed() {
  return (store.get().settings || {}).dislikeEnabled !== false;
}

/** 붐따가 켜져 있으면 몇 개 더 모이면 내려가는지 알려 준다 (§10.3). */
function boomttaNote(dislike) {
  const settings = store.get().settings || {};
  if (!settings.boomttaEnabled || !dislikeAllowed()) return '';
  const threshold = Number(settings.boomttaThreshold) || 0;
  if (threshold <= 0) return '';
  const left = Math.max(0, threshold - (dislike || 0));
  const action = settings.boomttaAction === 'remove' ? '대기열에서 빠져요' : '맨 뒤로 내려가요';
  return left > 0 ? ` · ${left}개 더 모이면 ${action}` : ` · 곧 ${action}`;
}

/** 서버가 준 계산식에서 `= 합계` 꼬리를 떼고 항 부분만 돌려준다.
 *  아직 점수가 없을 때 서버는 `아직 점수가 없어요 = 0` 을 주는데, 그건 우리 쪽 빈 상태 문구가 이긴다. */
function serverFormula(score) {
  const raw = typeof score?.formula === 'string' ? score.formula.trim() : '';
  if (!raw || raw.startsWith('아직 점수가 없어요')) return '';
  const cut = raw.lastIndexOf(' = ');
  const body = cut > 0 ? raw.slice(0, cut) : raw;
  return body.trim();
}

/** 시그니처 — 점수를 숫자 하나로 숨기지 않고 계산식과 막대로 보여준다.
 *  점수 배점은 서버 설정을 그대로 반영한다 (§10.1). 안 그러면 화면이 거짓말을 한다. */
function renderScore(host, score, mode) {
  const points = votePoints();
  const like = score.likeCount || 0;
  const superLike = score.superLikeCount || 0;
  const dislike = score.dislikeCount || 0;
  const wait = score.waitScore || 0;
  const total = score.totalScore
    ?? (wait * points.wait + like * points.like + superLike * points.superLike + dislike * points.dislike);

  clear(host);
  host.classList.toggle('score--muted', mode === 'fifo');

  const bar = h('div', { class: 'score__bar', 'aria-hidden': 'true' });
  const weights = [
    ['like', like * points.like],
    ['super', superLike * points.superLike],
    ['wait', wait * points.wait],
    ['down', Math.abs(dislike * points.dislike)],
  ];
  const sum = Math.max(1, weights.reduce((acc, [, value]) => acc + Math.max(0, value), 0));
  for (const [kind, value] of weights) {
    if (value <= 0) continue;
    bar.appendChild(h('span', { class: `score__seg score__seg--${kind}`, style: { flex: String(value / sum) } }));
  }
  if (!bar.children.length) bar.appendChild(h('span', { class: 'score__seg score__seg--wait', style: { flex: '1', opacity: '0.3' } }));

  // 배점이 1이면 곱셈을 안 쓴다. 음수 배점은 부호를 항목이 아니라 연산자로 낸다 —
  // `− 👎1×-1` 같은 이중 부정은 읽을 수가 없다.
  const term = (icon, count, per) => (Math.abs(per) === 1 ? `${icon}${count}` : `${icon}${count}×${Math.abs(per)}`);
  const parts = [];
  const push = (value, per, text) => { if (value) parts.push({ minus: per < 0, text }); };
  push(like, points.like, term('👍', like, points.like));
  push(superLike, points.superLike, term('⭐', superLike, points.superLike));
  push(wait, points.wait, term('대기', wait, points.wait));
  push(dislike, points.dislike, term('👎', dislike, points.dislike));

  const localFormula = parts.map((part, index) => (index === 0
    ? (part.minus ? `−${part.text}` : part.text)
    : `${part.minus ? ' − ' : ' + '}${part.text}`)).join('');
  // 계산식은 **서버가 만들어 준 것을 쓴다** (§10.4). 클라이언트가 배수를 다시 곱하면
  // 점수 설정이 바뀐 순간 화면과 실제 합계가 갈린다. 서버 문자열은 `👍3 + ⭐1×2 = 7` 꼴이라
  // `= N` 은 잘라 내고 우리 쪽 `score__total` 로 따로 고정한다.
  const formula = serverFormula(score) || localFormula;

  const text = h('span', { class: 'score__text' });
  // 합계는 절대 잘리면 안 된다. 계산식만 줄어들고 '= 7'은 따로 고정한다.
  if (mode === 'fifo') {
    // 점수가 보이는데 순서와 무관하면 그게 제일 헷갈린다. 흐리게 하고 한 줄 덧붙인다 (§10.4)
    text.textContent = parts.length ? `${formula} · 지금은 신청 순서대로 나가요` : '지금은 신청 순서대로 나가요';
    put(host, bar, text);
  } else if (parts.length) {
    text.textContent = formula;
    put(host, bar, text, h('b', { class: 'score__total' }, `= ${total}`));
  } else {
    text.textContent = '0점 · 방금 담겼어요';
    put(host, bar, text);
  }

  host.setAttribute('data-tip', mode === 'fifo'
    ? '시간제에서는 좋아요가 순서를 바꾸지 않아요'
    : `총 ${total}점 · 마우스를 올리면 누가 눌렀는지 보여요`);
  host.tabIndex = 0;
  host.__score = score;
  bindVoterCard(host);
}

/* ── 누가 눌렀는지 (§10.4) ──
 * 서버는 ID만 준다. 이름은 클라이언트가 이미 갖고 있는 목록으로 붙인다 —
 * 서버가 이름을 조회하면 대기열 길이만큼 쿼리가 는다.
 */
function voterList(score) {
  const rows = [];
  const add = (icon, label, ids, count) => {
    const list_ = (ids || []).map(String);
    if (!list_.length && !count) return;
    rows.push({ icon, label, ids: list_, extra: Math.max(0, (count || list_.length) - list_.length) });
  };
  add('👍', '좋아요', score.likeBy, score.likeCount);
  add('⭐', '슈퍼 좋아요', score.superBy, score.superLikeCount);
  add('👎', '싫어요', score.dislikeBy, score.dislikeCount);
  return rows;
}

function voterPanel(score) {
  const rows = voterList(score);
  if (!rows.length) {
    return h('div', { class: 'voters' }, h('p', { class: 'hint' }, '아직 아무도 안 눌렀어요.'));
  }
  return h('div', { class: 'voters' }, ...rows.map((row) => h('div', { class: 'voters__row' },
    h('span', { class: 'voters__kind' }, row.icon, ' ', row.label),
    h('div', { class: 'voters__who' },
      ...row.ids.map((id) => h('span', { class: 'voters__one' },
        avatar(avatarOf(id), nameOf(id), 'sm'),
        h('span', null, nameOf(id)))),
      row.extra > 0 ? h('span', { class: 'chip' }, `+${row.extra}명`) : null,
      !row.ids.length ? h('span', { class: 'hint' }, `${row.extra}명`) : null))));
}

let voterPop = null;
function bindVoterCard(host) {
  if (host.__voterBound) return;
  host.__voterBound = true;
  const show = () => {
    hideVoterCard();
    const score = host.__score || {};
    if (!voterList(score).length) return;
    voterPop = h('div', { class: 'pop voterpop' }, voterPanel(score));
    document.body.appendChild(voterPop);
    const rect = host.getBoundingClientRect();
    const box = voterPop.getBoundingClientRect();
    voterPop.style.left = `${Math.max(8, Math.min(rect.left, window.innerWidth - box.width - 8))}px`;
    voterPop.style.top = `${rect.top - box.height - 8 < 8 ? rect.bottom + 8 : rect.top - box.height - 8}px`;
  };
  host.addEventListener('pointerenter', show);
  host.addEventListener('focus', show);
  host.addEventListener('pointerleave', hideVoterCard);
  host.addEventListener('blur', hideVoterCard);
}

function hideVoterCard() {
  if (voterPop) { voterPop.remove(); voterPop = null; }
}

/* 지금 나오는 곡의 좋아요·슈퍼·싫어요 (§10.7).
 *
 * 전에는 곡이 재생을 시작하는 순간 버튼이 사라졌다. 정작 **듣고 나서 판단이 서는** 시점이
 * 그때인데 누를 데가 없었다. 점수는 우리 차트와 개인 통계로 가고, 이미 나가고 있는 곡의
 * 순서는 바뀌지 않는다 — 대기열 정렬 대상이 아니기 때문이다.
 *
 * 권한 판정과 잠금 문구는 대기열 행과 **똑같은 규칙**을 쓴다. 여기만 느슨하면
 * 같은 곡이 대기열에 있을 때와 재생 중일 때 서로 다르게 굴어 버린다.
 */
function nowVoteButtons(current) {
  const points = votePoints();
  const score = scoreForCurrent(current) || {};
  const isMine = current.isMine
    ?? (current.requestedByUserId && String(current.requestedByUserId) === String(store.get().user?.id));
  const canVote = can('vote') && !isMine;
  const mineReason = '내가 신청한 곡에는 투표할 수 없어요';
  const reason = isMine ? mineReason : lockReason('vote');

  /* 숫자는 **몇 명이 눌렀나**다. 예전에는 배점(`👍 1`)이 붙어 있었는데, 그 자리에
   * 숫자가 있으면 사람은 개수로 읽는다 — 아무도 안 눌렀는데 `👍 1` 이 떠 있었다.
   * 배점은 눌러야 아는 값이 아니라 설명이라, 툴팁으로 내린다. */
  const make = (kind, count, icon, tip, extraClass) => {
    const button = bindAct(h('button', {
      class: `vote vote--primary vote--now${extraClass ? ` ${extraClass}` : ''}`,
      type: 'button',
      'aria-pressed': String(current.myVote === kind),
      'aria-label': `${tipLabel(kind)} ${count}명`,
      dataset: { voteKind: kind },
      tip,
    },
      h('span', { class: 'vote__icon', 'aria-hidden': 'true' }, icon),
      h('span', { class: 'vote__count' }, String(count)),
    ), () => vote(current.id, kind));
    setLock(button, !canVote, reason);
    // 버튼에 올려도 누가 눌렀는지 뜬다 (§10.4). 점수 막대에만 있으면 정작 누르는
    // 자리에서는 확인할 수가 없다.
    button.__score = score;
    bindVoterCard(button);
    return button;
  };

  const likeCount = score.likeCount || 0;
  const superCount = score.superLikeCount || 0;
  const dislikeCount = score.dislikeCount || 0;

  const superInfo = superLikeInfo();
  const superMine = current.myVote === 'superLike';
  const superButton = make('superLike', superCount, '⭐', superMine
    ? '슈퍼 좋아요를 취소해요'
    : `슈퍼 좋아요 · 한 표에 ${points.superLike}점${superInfo.coolLeft > 0 ? ` · ${fmtTime(superInfo.coolLeft)} 뒤에 쓸 수 있어요` : ''}`);
  // 쿨타임이 돌면 개수 대신 남은 시간을 보여준다 — 회색으로만 두면 고장인 줄 안다 (§10.6).
  if (superInfo.coolLeft > 0 && !superMine) {
    superButton.querySelector('.vote__count').textContent = fmtTime(superInfo.coolLeft);
  }
  // 이미 눌러 둔 슈퍼의 **취소는 언제나 열어 둔다** — 대기열 행과 같은 규칙이다.
  if (!superMine && (superInfo.coolLeft > 0 || superInfo.left === 0)) {
    setLock(superButton, true, superInfo.coolLeft > 0
      ? `슈퍼 좋아요는 ${fmtTime(superInfo.coolLeft)} 뒤에 다시 쓸 수 있어요`
      : '오늘 슈퍼 좋아요를 다 썼어요 (UTC 자정에 초기화돼요)');
  }

  // 싫어요를 안 쓰는 서버면 여기서도 뺀다. 이미 눌러 둔 표는 뗄 수 있게 남긴다.
  const showDislike = dislikeAllowed() || current.myVote === 'dislike';

  return h('div', { class: 'nowvote', role: 'group', 'aria-label': '지금 곡에 투표' },
    make('like', likeCount, '👍', `좋아요 · 한 표에 ${points.like}점${voterHint(score)}`),
    superButton,
    showDislike
      ? make('dislike', dislikeCount, '👎',
        `싫어요 · 한 표에 ${points.dislike}점${boomttaNote(dislikeCount)}`, 'vote--down')
      : null,
    votersToggle(score));
}

/** 버튼 aria-label 에 쓸 이름. 이모지는 스크린리더가 못 읽는다. */
function tipLabel(kind) {
  return kind === 'like' ? '좋아요' : kind === 'superLike' ? '슈퍼 좋아요' : '싫어요';
}

/** 아무도 안 눌렀으면 "올려 보라"는 말을 안 붙인다 — 올려도 아무것도 안 뜬다. */
function voterHint(score) {
  return voterList(score).length ? ' · 마우스를 올리면 누가 눌렀는지 보여요' : '';
}

/* 아래 명단을 펼칠지 접을지 (§10.4).
 *
 * 늘 펼쳐 두면 좁은 화면에서 재생 카드가 명단에 밀려 진행바까지 내려간다. 그렇다고
 * 없애면 "누가 눌렀는지" 를 마우스 없는 기기에서는 볼 방법이 사라진다. 그래서 고르게 한다.
 * 선택은 계정에 저장돼서 기기를 옮겨도 따라간다. */
function votersToggle(score) {
  if (!voterList(score).length) return null;
  const open = nowVotersOpen();
  return h('button', {
    class: 'vote vote--primary vote--voters',
    type: 'button',
    'aria-expanded': String(open),
    'aria-label': open ? '누가 눌렀는지 접기' : '누가 눌렀는지 펼치기',
    tip: open ? '아래 명단을 접어요' : '누가 뭘 눌렀는지 아래에 펼쳐요',
    onClick: () => {
      prefSet('nowVoters', open ? '0' : '1');
      renderNow(store.get());
    },
  }, h('span', { 'aria-hidden': 'true' }, open ? '▾ 명단' : '▸ 명단'));
}

function nowVotersOpen() {
  return prefGet('nowVoters') !== '0';
}

/* 내 한 표를 화면에 **즉시** 반영한다 (§10.7).
 *
 * 서버 응답을 기다렸다 방송을 받아 그리면 아무리 빨라도 한 박자 늦고, 지금 나오는 곡은
 * 그보다 훨씬 늦게 왔다. 누른 사람 눈에는 "안 눌렸나?" 로 보여서 또 누르게 된다.
 *
 * 서버가 진짜 숫자를 보내오면 그게 이긴다 — 여기서 만든 값은 그때까지만 쓰는 임시값이다.
 * 그래서 총점(`totalScore`)·계산식은 손대지 않는다. 배점을 여기서 다시 계산하면
 * 서버 공식과 갈라져서, 잠깐이지만 **화면이 틀린 총점을 보여주게 된다.**
 */
function bumpScore(score, before, after) {
  if (!score) return score;
  const field = { like: 'likeCount', superLike: 'superLikeCount', dislike: 'dislikeCount' };
  const next = Object.assign({}, score);
  if (before && field[before]) next[field[before]] = Math.max(0, (next[field[before]] || 0) - 1);
  if (after && field[after]) next[field[after]] = (next[field[after]] || 0) + 1;

  // 누가 눌렀는지 목록에도 나를 넣고 뺀다. 숫자만 늘고 명단에 내가 없으면 그것도 거짓말이다.
  const by = { like: 'likeBy', superLike: 'superBy', dislike: 'dislikeBy' };
  const me = String(store.get().user?.id || '');
  if (me) {
    if (before && by[before]) next[by[before]] = (next[by[before]] || []).filter((id) => String(id) !== me);
    if (after && by[after]) next[by[after]] = [...(next[by[after]] || []), me];
  }
  return next;
}

async function vote(itemId, kind) {
  const state = store.get();
  // 대기열에도, **지금 나오는 곡에도** 투표할 수 있다 (§10.7).
  const item = state.queue.find((row) => row.id === itemId)
    || (state.current?.id === itemId ? state.current : null);
  const next = item && item.myVote === kind ? null : kind;
  const result = await call(() => api('/vote', { body: { itemId, kind: next } }));
  if (!result) return;

  // 서버 브로드캐스트(`queue.set`·`playback`)는 개인화 필드를 비워 보낸다. 내가 무엇을
  // 눌렀는지는 여기서만 알 수 있으므로 바로 기억하고 화면에도 반영한다 (§10.4).
  notePersonalVote(itemId, next);
  const patch = {
    queue: store.get().queue.map((row) => (row.id === itemId
      ? Object.assign({}, row, { myVote: next, score: bumpScore(row.score, item?.myVote, next) })
      : row)),
  };
  if (store.get().current?.id === itemId) {
    const now = store.get().current;
    const bumped = bumpScore(scoreForCurrent(now), item?.myVote, next);
    patch.current = Object.assign({}, now, { myVote: next, score: bumped });
    // 점수 캐시도 같이 올린다. 여기가 안 바뀌면 다음 렌더가 캐시의 옛 숫자로 되돌린다.
    if (bumped) queueScoreCache.set(itemId, bumped);
  }
  store.patch(patch);

  // 슈퍼 좋아요 남은 횟수·쿨타임은 응답에 실려 온다 (§10.6). 버리면 `⭐ 2:14` 가 절대 안 뜨고,
  // 다시 눌러 429 를 받기 전까지 화면은 아무 일도 없던 것처럼 보인다.
  if (result.superLike) store.patch({ superLike: result.superLike });
}

function flashQueueItem(itemId) {
  flashNode(el.queueList.querySelector(`[data-id="${CSS.escape(String(itemId))}"]`));
}

/** 어디에 있는지 눈으로 찾게 해준다 — 스크롤 + 잠깐 강조 */
function flashNode(node) {
  if (!node) return;
  node.scrollIntoView({ block: 'center', behavior: prefersReduced() ? 'auto' : 'smooth' });
  node.classList.remove('flash');
  void node.offsetWidth;
  node.classList.add('flash');
  setTimeout(() => node.classList.remove('flash'), 1400);
}

/* ── 보관함 ── */

function buildLibraryPane() {
  el.libFilter = h('input', {
    class: 'field', type: 'search', 'data-testid': 'library-filter', placeholder: '보관함에서 찾기',
    onInput: debounce(() => { libraryQuery = el.libFilter.value.trim(); renderLibrary(store.get()); }, 140),
  });
  // 4 세그먼트 (§12.2). 개인 재생목록과 서버 재생목록은 확실히 갈라 둔다 —
  // 실수로 서버 것을 지우면 곤란하다.
  const segments = [
    ['liked', '👍 좋아요', '내가 좋아요를 누른 곡이에요'],
    ['saved', '🔖 담아둔 곡', '나중에 들으려고 담아 둔 곡이에요'],
    ['mine', '📃 내 재생목록', '나만 쓰는 재생목록이에요. 어느 서버에서든 보여요'],
    ['server', '🌐 서버 재생목록', '이 서버가 같이 쓰는 재생목록이에요'],
  ];
  el.libSeg = h('div', { class: 'lib__seg lib__seg--wrap' },
    ...segments.map(([id, label, tip]) =>
      h('button', {
        class: 'seg', type: 'button', 'aria-pressed': String(id === libraryTab), dataset: { seg: id }, tip,
        onClick: () => {
          libraryTab = id;
          for (const btn of el.libSeg.children) btn.setAttribute('aria-pressed', String(btn.dataset.seg === id));
          renderLibrary(store.get());
        },
      }, label)));
  el.libBody = h('div', { class: 'lib__body scroll' });

  return h('div', { class: 'tabpane lib', role: 'tabpanel', 'aria-labelledby': 'railtab-library' },
    h('div', { class: 'lib__filter' }, el.libFilter),
    el.libSeg,
    el.libBody);
}

/** 내 것인지 서버 것인지. scope 를 안 주는 서버는 owner 로 판단한다. */
function isMyPlaylist(playlist) {
  const me = String(store.get().user?.id || '');
  const scope = String(playlist.scope || '').toLowerCase();
  if (scope === 'user') return true;
  if (scope === 'guild' || scope === 'global') return false;
  return !!playlist.ownerUserId && String(playlist.ownerUserId) === me;
}

function renderLibrary(state) {
  clear(el.libBody);
  const needle = libraryQuery.toLowerCase();
  const match = (track) => !needle || [track.title, track.artist, track.provider].join(' ').toLowerCase().includes(needle);

  if (libraryTab === 'mine' || libraryTab === 'server') {
    const mine = libraryTab === 'mine';
    const rows = state.playlists.filter((playlist) => isMyPlaylist(playlist) === mine
      && (!needle || String(playlist.name || '').toLowerCase().includes(needle)));

    /* **서버 재생목록을 만들 길이 아예 없었다.**
     *
     * 서버는 `create` 에서 `scope: 'guild'` 를 받을 준비가 돼 있는데(관리자 권한),
     * 화면에는 `내 재생목록` 탭에만 만들기 칸이 있었다. 그래서 서버 목록은 화면에서
     * 만들 방법이 없고 `서버 재생목록이 없어요` 만 계속 보였다.
     *
     * 어느 탭에 있느냐가 곧 만들 범위다 — 따로 고르게 하면 탭과 어긋날 수 있다. */
    if (mine || can('console')) el.libBody.appendChild(newPlaylistRow(mine ? 'user' : 'guild'));
    if (!rows.length) {
      el.libBody.appendChild(emptyState('📁',
        mine ? '내 재생목록이 없어요' : '서버 재생목록이 없어요',
        mine ? '자주 듣는 곡을 묶어 두면 한 번에 담을 수 있어요.' : '서버 관리자가 만들어 둔 목록이 여기 나와요.'));
      return;
    }
    for (const playlist of rows) el.libBody.appendChild(playlistCard(playlist, mine));
    marquee.scan(el.libBody);
    return;
  }

  const items = (libraryTab === 'liked' ? state.liked : state.saved).filter((row) => match(row.track || row));
  if (!items.length) {
    el.libBody.appendChild(emptyState(libraryTab === 'liked' ? '👍' : '🔖',
      libraryQuery ? '찾는 곡이 없어요' : (libraryTab === 'liked' ? '좋아요한 곡이 없어요' : '보관한 곡이 없어요'),
      libraryQuery ? '다른 단어로 찾아 보세요.' : '곡 옆의 🔖를 누르면 여기에 쌓여요.'));
    return;
  }
  for (const row of items) el.libBody.appendChild(trackRow(row.track || row, libraryTab));
  marquee.scan(el.libBody);
}

/** 모달 없이 인라인으로. 이름만 넣으면 끝이다 (§12.2). */
function newPlaylistRow(scope) {
  const server = scope === 'guild';
  const input = h('input', {
    class: 'field', placeholder: server ? '새 서버 재생목록 이름' : '새 재생목록 이름', maxlength: '60',
    onKeydown: (event) => { if (event.key === 'Enter') { event.preventDefault(); submit(); } },
  });
  const button = bindAct(h('button', { class: 'btn btn--sm btn--primary', type: 'button', tip: '이름만 넣으면 바로 만들어져요' }, '+ 만들기'),
    () => submit());

  async function submit() {
    const name = input.value.trim();
    if (!name) { input.focus(); return; }
    const created = await call(() => api('/playlists/action', { body: { action: 'create', name, scope } }),
      `${server ? '서버 ' : ''}재생목록 '${name}'을 만들었어요.`);
    if (created) { input.value = ''; refetchCold(); }
  }

  /* **코드로 받기는 내 재생목록 칸에만 둔다.** 받은 것은 언제나 내 개인 재생목록이 되므로
   * (서버 목록으로 바로 들어가지 않는다) 서버 칸에 두면 서버에 들어간다고 오해하게 된다. */
  const paste = server ? null : bindAct(h('button', {
    class: 'btn btn--sm btn--ghost', type: 'button', tip: '받은 공유 코드로 재생목록을 가져와요',
  }, '🔗 코드로 받기'), () => importPlaylistCode());

  return h('div', { class: 'plnew' }, input, button, paste);
}

function playlistDuration(entries) {
  const seconds = entries.reduce((acc, entry) => acc + trackSeconds(entry.track), 0);
  if (!seconds) return '';
  const minutes = Math.round(seconds / 60);
  return minutes >= 60 ? `${Math.floor(minutes / 60)}시간 ${minutes % 60}분` : `${minutes}분`;
}

function playlistCard(playlist, mine) {
  const entries = (playlist.entries || []).filter((entry) => entry.track);
  const count = playlist.entryCount ?? entries.length;
  const length = playlistDuration(entries);
  // 링크로 연결된 목록은 곡을 손으로 넣고 빼면 다음 갱신 때 덮인다. 그 버튼들을 안 그린다.
  const linked = !!playlist.link;

  const enqueueAll = bindAct(h('button', {
    class: 'btn btn--sm', type: 'button', tip: '이 목록을 통째로 대기열에 담아요',
  }, '▶ 전부 담기'), () => enqueuePlaylist(playlist));
  setLock(enqueueAll, !canBulk(), lockReason('bulkEnqueue'));

  /* **⋯ 버튼 자체는 잠그지 않는다.** 예전에는 서버 재생목록이면 관리자가 아닌 사람에게 통째로
   * 잠겼는데, 그 안에는 누구나 써도 되는 항목(전부 담기·공유 코드)이 있다. 항목마다 자기
   * 잠금이 따로 있으므로(`playlistMenu`) 버튼까지 잠글 이유가 없다. */
  const more = h('button', {
    class: 'iconbtn', type: 'button', tip: '재생목록 메뉴', 'aria-label': '재생목록 메뉴',
    onClick: (event) => openContextMenu(playlistMenu(playlist, mine), { anchor: event.currentTarget }),
  }, '⋯');

  const card = h('div', {
    class: `card plcard plcard--${mine ? 'mine' : 'server'}`,
    'data-testid': 'playlist-card', dataset: { mqRow: '1' },
  },
    h('div', { class: 'plcard__head' },
      h('span', { class: 'plcard__icon', 'aria-hidden': 'true' }, mine ? '📃' : '🌐'),
      h('strong', null, playlist.name),
      h('span', { class: 'chip', tip: length ? `${count}곡 · 다 들으면 ${length}쯤 걸려요` : `${count}곡이에요` },
        length ? `${count}곡 · ${length}` : `${count}곡`),
      enqueueAll, more),
    playlistMetaLine(playlist, mine),
    h('div', { class: 'plcard__entries' },
      entries.slice(0, 5).map((entry) => h('div', { class: 'plcard__entry' },
        h('span', { class: 'row__sub' }, trackTitle(entry.track)),
        setLock(bindAct(h('button', {
          class: 'iconbtn', type: 'button', tip: '이 곡만 대기열에 담기', 'aria-label': '대기열에 담기',
        }, '＋'), () => enqueue(entry.track)), !can('search'), lockReason('search')),
        mine && !linked ? bindAct(h('button', {
          class: 'iconbtn iconbtn--danger', type: 'button', tip: '재생목록에서 빼기', 'aria-label': '재생목록에서 빼기',
        }, '✕'), () => removeFromPlaylist(playlist, entry)) : null)),
      /* 예전엔 `· 외 N곡` 글자뿐이라 **나머지를 볼 방법이 없었다.** 서버는 곡을 전부 내려주는데
       * 화면이 앞 다섯 곡에서 잘랐다. 누르면 전부 보이게 한다. */
      count > 5 ? bindAct(h('button', {
        class: 'btn btn--sm btn--ghost plcard__all', type: 'button', tip: '이 재생목록의 곡을 전부 봐요',
      }, `전체 ${count}곡 보기`), () => openPlaylistEntries(playlist, mine)) : null));

  bindContextTarget(card, () => playlistMenu(playlist, mine));
  return card;
}

const LINKED_REASON = '링크로 연결된 재생목록이라 다음 갱신 때 덮여요. 연결을 끊으면 직접 고칠 수 있어요';

/** 카드 머리 밑 한 줄 — 만든 사람과 링크 상태. 둘 다 없으면 아무것도 안 그린다. */
function playlistMetaLine(playlist, mine) {
  const bits = [];
  // 만든 사람은 **서버 재생목록에만** 적는다. 개인 재생목록은 어차피 내 것이다.
  if (!mine && playlist.scope === 'Guild') {
    bits.push(h('span', { tip: '이 서버 재생목록을 만든 사람이에요' },
      `👤 ${playlist.ownerName || '알 수 없음'}`));
  }
  if (playlist.link) {
    const link = playlist.link;
    const when = link.syncedUtc ? `${fmtAgo(link.syncedUtc)} 받음` : '아직 안 받음';
    /* 마지막 갱신이 실패했으면 **옛 목록이 남아 있다는 것**까지 말한다. 서버는 실패해도
     * 곡을 지우지 않는다(`sync_linked_playlist`). 그걸 모르면 "왜 안 바뀌지" 가 된다. */
    bits.push(h('span', {
      class: link.lastError ? 'plcard__link plcard__link--warn' : 'plcard__link',
      tip: link.lastError
        ? `마지막 갱신이 실패했어요: ${link.lastError} 지금 곡은 그 전 것이에요.`
        : `이 링크를 30시간마다 다시 받아요: ${link.url}`,
    }, link.lastError ? `⚠ 갱신 실패 · ${when}` : `🔗 링크 연결 · ${when}`));
  }
  return bits.length ? h('div', { class: 'plcard__meta' }, ...bits) : null;
}

/** 재생목록의 곡 전부. 카드는 다섯 곡만 보여 준다. */
async function openPlaylistEntries(playlist, mine) {
  const entries = (playlist.entries || []).filter((entry) => entry.track);
  const linked = !!playlist.link;
  const list = h('div', { class: 'scroll', style: { maxHeight: '60vh' } },
    ...entries.map((entry, index) => h('div', { class: 'plcard__entry' },
      h('span', { class: 'row__sub', style: { minWidth: '2.2em', textAlign: 'right' } }, String(index + 1)),
      h('span', { class: 'row__sub', style: { flex: '1' } }, trackTitle(entry.track)),
      setLock(bindAct(h('button', {
        class: 'iconbtn', type: 'button', tip: '이 곡만 대기열에 담기', 'aria-label': '대기열에 담기',
      }, '＋'), () => enqueue(entry.track)), !can('search'), lockReason('search')),
      mine && !linked ? bindAct(h('button', {
        class: 'iconbtn iconbtn--danger', type: 'button', tip: '재생목록에서 빼기', 'aria-label': '재생목록에서 빼기',
      }, '✕'), () => removeFromPlaylist(playlist, entry)) : null)));
  const owner = !mine && playlist.scope === 'Guild' ? ` · 만든 사람 ${playlist.ownerName || '알 수 없음'}` : '';
  await sheet({
    title: playlist.name,
    desc: `${entries.length}곡${owner}`,
    body: list, wide: true, dismissValue: null,
    actions: [{ label: '닫기', kind: 'primary', value: null }],
  }).result;
}

/** 재생목록 링크 넣기 (§12.5). **복사**와 **연결** 중 고른다. */
async function openPlaylistUrlImport(playlist) {
  const linked = !!playlist.link;
  const count = playlist.entryCount ?? (playlist.entries || []).length;
  const input = h('input', {
    class: 'field', placeholder: 'https://www.youtube.com/playlist?list=…',
    value: linked ? playlist.link.url : '',
  });
  const note = h('div', { class: 'hint', style: { display: 'grid', gap: 'var(--sp-1)' } },
    h('div', null, h('strong', null, '복사해 넣기'), ' — 지금 링크에 있는 곡을 이 재생목록 뒤에 붙여요. 원본이 바뀌어도 안 따라가요. 이미 있는 곡은 건너뛰어요.'),
    h('div', null, h('strong', null, '링크로 연결'), ' — 차트처럼 30시간마다 다시 받아요. 곡 목록이 링크의 것으로 바뀌고, 그동안은 손으로 곡을 넣고 뺄 수 없어요.'));
  const choice = await sheet({
    title: linked ? '연결할 링크 바꾸기' : '재생목록 링크 넣기',
    desc: `'${playlist.name}' 에 유튜브·유튜브뮤직 재생목록을 한 번에 넣어요. 500곡까지예요.`,
    body: h('div', { style: { display: 'grid', gap: 'var(--sp-2)' } }, input, note),
    dismissValue: null,
    actions: [
      { label: '취소', kind: 'ghost', value: null },
      // 연결된 목록에 복사해 넣으면 다음 갱신 때 덮인다. 서버도 거절하지만 버튼부터 안 준다.
      linked ? null : { label: '복사해 넣기', kind: 'ghost', value: 'snapshot' },
      { label: '링크로 연결', kind: 'primary', value: 'link', autofocus: true },
    ].filter(Boolean),
  }).result;
  if (!choice) return;
  const url = input.value.trim();
  if (!url) { toast('재생목록 링크를 넣어 주세요.', 'warn'); return; }
  /* 연결하면 **지금 곡이 전부 링크의 것으로 바뀐다.** 곡이 있는데 말없이 갈아 끼우면
   * 공들여 모은 목록이 사라진다. 한 번 묻는다. */
  if (choice === 'link' && count > 0 && !linked) {
    const ok = await confirmSheet({
      title: '지금 곡을 바꿀까요',
      desc: `'${playlist.name}' 에 담긴 ${count}곡이 링크의 곡으로 바뀌어요. 지금 곡을 남기려면 취소하고 '복사해 넣기' 를 쓰세요.`,
      confirmText: '바꾸고 연결',
      danger: true,
    });
    if (!ok) return;
  }
  toast('재생목록을 받는 중이에요. 곡이 많으면 몇 초 걸려요.', 'info');
  const result = await call(() => api('/playlists/action', {
    body: { action: 'importUrl', playlistId: playlist.id, url, mode: choice },
  }));
  if (!result) return;
  if (result.mode === 'link') toast(`링크로 연결했어요. ${result.count}곡을 받았어요.`, 'ok');
  else if (result.skipped) toast(`${result.count}곡을 넣었어요. ${result.skipped}곡은 이미 있거나 규칙에 걸려 건너뛰었어요.`, 'ok');
  else toast(`${result.count}곡을 넣었어요.`, 'ok');
  refetchCold();
}

async function refreshPlaylistLink(playlist) {
  toast('링크를 다시 받는 중이에요.', 'info');
  const result = await call(() => api('/playlists/action', {
    body: { action: 'refreshLink', playlistId: playlist.id },
  }));
  if (result) toast(`다시 받았어요. ${result.count}곡이에요.`, 'ok');
  // 실패해도 다시 그린다 — 실패 사유가 카드의 링크 줄에 떠야 한다.
  refetchCold();
}

async function unlinkPlaylist(playlist) {
  const ok = await confirmSheet({
    title: '연결을 끊을까요',
    desc: `'${playlist.name}' 은 더 이상 갱신되지 않아요. 지금 담긴 곡은 그대로 남고, 이제 손으로 넣고 뺄 수 있어요.`,
    confirmText: '연결 끊기',
  });
  if (!ok) return;
  await call(() => api('/playlists/action', {
    body: { action: 'unlink', playlistId: playlist.id },
  }), '연결을 끊었어요. 지금 곡은 그대로예요.');
  refetchCold();
}

/** 전부 담기는 별도 권한이다 (§15.4). 서버가 아직 이 키를 모르면 검색 권한으로 판단한다. */
function canBulk() {
  const permissions = store.get().permissions?.can || {};
  if (permissions.bulkEnqueue !== undefined) return can('bulkEnqueue');
  return can('search');
}

async function enqueuePlaylist(playlist) {
  const result = await call(() => api('/playlists/action', { body: { action: 'enqueue', playlistId: playlist.id } }));
  if (!result) return;
  // 조용히 자르면 안 된다. 몇 곡만 담겼는지 반드시 말한다 (§12.3)
  if (result.limited) toast(`대기열 한도까지 ${result.added ?? 0}곡만 담았어요.`, 'warn');
  else toast(`${result.added ?? playlist.entryCount ?? ''}곡을 담았어요.`.replace('  ', ' '), 'ok');
}

async function removeFromPlaylist(playlist, entry) {
  const ok = await confirmSheet({
    title: '이 곡을 뺄까요', desc: `${playlist.name} · ${trackTitle(entry.track)}`,
    danger: true, confirmText: '빼기',
  });
  if (!ok) return;
  await call(() => api('/playlists/action', {
    body: { action: 'removeTrack', playlistId: playlist.id, entryId: entry.id, cacheKey: trackKey(entry.track) },
  }), '재생목록에서 뺐어요.');
  refetchCold();
}

function playlistMenu(playlist, mine) {
  const editable = mine || can('console');
  const reason = mine ? '' : '서버 재생목록은 서버 관리자만 고칠 수 있어요';
  const linked = !!playlist.link;
  return [
    { icon: '▶', label: '전부 대기열에 담기', disabled: !canBulk(), reason: lockReason('bulkEnqueue'), onPick: () => enqueuePlaylist(playlist) },
    { icon: '🔎', label: '곡 찾아서 담기', disabled: !editable || !can('search') || linked, reason: linked ? LINKED_REASON : (reason || lockReason('search')), onPick: () => openPlaylistAdder(playlist) },
    /* 재생목록 링크 한 번에 넣기 (§12.5). 복사해 넣기와 연결하기를 한 시트에서 고른다. */
    { icon: '📥', label: linked ? '연결할 링크 바꾸기' : '재생목록 링크 넣기', disabled: !editable, reason, onPick: () => openPlaylistUrlImport(playlist) },
    linked ? { icon: '🔄', label: '지금 다시 받기', disabled: !editable, reason, onPick: () => refreshPlaylistLink(playlist) } : null,
    linked ? { icon: '✂', label: '연결 끊기', disabled: !editable, reason, onPick: () => unlinkPlaylist(playlist) } : null,
    { icon: '✏', label: '이름 바꾸기', disabled: !editable, reason, onPick: () => renamePlaylist(playlist) },
    /* 공개 범위 바꾸기 (§12.2). **양쪽 다 서버 관리자만** — 올리는 것은 서버 사람
     * 모두가 보게 만드는 일이고, 내리는 것은 같이 쓰던 것을 한 사람 것으로 가져가는
     * 일이다. 서버 판정도 같은 규칙이라 화면과 어긋나지 않는다. */
    {
      icon: mine ? '🌐' : '📃',
      label: mine ? '서버 전체에 공개' : '내 것으로 되돌리기',
      disabled: !can('console'),
      reason: '서버 관리자만 공개 범위를 바꿀 수 있어요',
      onPick: () => togglePlaylistScope(playlist, mine),
    },
    /* 공유는 **읽기**다 — 보이는 목록의 사본을 뜨는 것이라 편집 권한이 필요 없다.
     * 서버 판정도 같은 규칙이라(`share` 를 `enqueue` 와 같은 자리에 뒀다) 화면과 안 어긋난다. */
    { icon: '🔗', label: '공유 코드 만들기', onPick: () => sharePlaylist(playlist) },
    { icon: '⬇', label: '파일로 내보내기', onPick: () => openExportSheet(`'${playlist.name}'`, `/music/api/guilds/${ctx.guildId}/playlists/${playlist.id}/export`) },
    { icon: '🗑', label: '재생목록 삭제', danger: true, disabled: !editable, reason, onPick: () => deletePlaylist(playlist) },
  ].filter(Boolean);
}

/** 공유 코드를 받아 보여 준다. **코드는 찍어 내는 순간의 사본**이라, 뒤에 목록을 고쳐도
 *  이미 나간 코드는 안 바뀐다. 그 말을 화면에도 적어 둔다 — 안 적으면 "고쳤는데 왜 그대로냐"
 *  가 된다. */
async function sharePlaylist(playlist) {
  const result = await call(() => api('/playlists/action', {
    body: { action: 'share', playlistId: playlist.id },
  }));
  if (!result?.code) return;
  const field = h('input', { class: 'field', value: result.code, readonly: true,
    style: { fontSize: 'var(--fs-lg)', textAlign: 'center', letterSpacing: '0.08em' } });
  // 열자마자 골라 둔다. 클립보드가 막힌 브라우저에서는 이게 유일한 복사 수단이다.
  setTimeout(() => { try { field.select(); } catch { /* 무시 */ } }, 0);
  const copy = bindAct(h('button', { class: 'btn btn--sm', type: 'button' }, '복사'), async () => {
    try { await navigator.clipboard.writeText(result.code); toast('코드를 복사했어요.', 'ok'); }
    catch { toast('복사가 막혀 있어요. 코드를 길게 눌러 직접 복사해 주세요.', 'warn'); }
  });
  await sheet({
    title: '공유 코드',
    desc: `'${playlist.name}' ${result.count}곡을 담았어요. 이 코드를 받은 사람은 어느 서버에서든 자기 보관함으로 가져갈 수 있어요.`,
    body: h('div', { style: { display: 'grid', gap: 'var(--sp-2)' } }, field, copy,
      h('p', { class: 'hint' }, '지금 담긴 곡을 그대로 찍어 둔 거예요. 나중에 이 재생목록을 고쳐도 이 코드로 받는 내용은 안 바뀌어요.')),
    dismissValue: null,
    actions: [{ label: '닫기', kind: 'primary', value: null }],
  }).result;
}

/** 코드로 받기. 들어오는 것은 **복사본**이라 원본과 이어지지 않는다. */
async function importPlaylistCode() {
  const input = h('input', { class: 'field', placeholder: 'MCP-A8CD-EF2G', maxlength: '24',
    style: { textAlign: 'center', letterSpacing: '0.08em' } });
  const ok = await sheet({
    title: '코드로 받기',
    desc: '받은 코드를 넣으면 내 재생목록에 사본이 생겨요.',
    body: input,
    dismissValue: false,
    actions: [{ label: '취소', kind: 'ghost', value: false },
      { label: '받기', kind: 'primary', value: true, autofocus: true }],
  }).result;
  if (!ok) return;
  const code = input.value.trim();
  if (!code) return;
  const result = await call(() => api('/playlists/action', { body: { action: 'import', code } }));
  if (!result) return;
  // 곡 수를 그대로 말한다. 길이 제한이나 차단곡 때문에 몇 곡이 빠질 수 있어서,
  // "42곡" 이라고 들은 사람이 40곡을 받는 경우가 실제로 생긴다.
  toast(`'${result.name}' 으로 ${result.count}곡을 받았어요.`, 'ok');
  refetchCold();
}

/** 공개 범위 전환. **되돌릴 수 있지만 남에게 보이는 것이 달라지므로 한 번 묻는다.** */
async function togglePlaylistScope(playlist, mine) {
  const toGuild = mine;
  const ok = await confirmSheet({
    title: toGuild ? '서버 전체에 공개할까요' : '내 것으로 되돌릴까요',
    desc: toGuild
      ? `'${playlist.name}' 을 이 서버 사람 모두가 보고 쓸 수 있게 돼요. 언제든 되돌릴 수 있어요.`
      : `'${playlist.name}' 이 내 재생목록으로 돌아와요. 서버 사람들은 더 이상 못 봐요.`,
    confirmText: toGuild ? '공개하기' : '되돌리기',
  });
  if (!ok) return;
  await call(() => api('/playlists/action', {
    body: { action: 'setScope', playlistId: playlist.id, scope: toGuild ? 'guild' : 'user' },
  }), toGuild ? '서버 전체에 공개했어요.' : '내 재생목록으로 되돌렸어요.');
  refetchCold();
}

/* ── 재생목록에 곡 찾아서 담기 (§12.2) ───────────────────────────
 *
 * 예전에는 **곡을 먼저 찾아 놓고** 그 곡의 우클릭 메뉴에서만 담을 수 있었다. 그래서
 * "이 재생목록을 채우자" 는 순서로는 담을 방법이 없었다 — 목록을 열어 둔 채로 곡을
 * 하나씩 검색해서, 결과에서 우클릭하고, 메뉴에서 목록을 다시 고르는 길뿐이었다.
 *
 * 여기서는 목록이 이미 정해져 있으니 검색해서 누르면 바로 담긴다. **시트를 닫지
 * 않는다** — 재생목록을 채우는 일은 보통 한 곡으로 안 끝난다. */
function openPlaylistAdder(playlist) {
  const input = h('input', {
    class: 'field', placeholder: '곡 이름이나 링크', autofocus: true,
    onKeydown: (event) => { if (event.key === 'Enter') { event.preventDefault(); run(); } },
  });
  const results = h('div', { class: 'pladd__results' });
  const body = h('div', { class: 'pladd' },
    h('div', { class: 'pladd__bar' }, input,
      bindAct(h('button', { class: 'btn btn--sm btn--primary', type: 'button' }, '찾기'), () => run())),
    results);
  const added = new Set();

  async function run() {
    const query = input.value.trim();
    if (!query) { input.focus(); return; }
    clear(results).appendChild(h('div', { class: 'row__sub' }, '찾는 중이에요…'));
    let found;
    try {
      found = await searchTracks(query, el.searchProvider?.value || 'YouTube');
    } catch (error) {
      clear(results).appendChild(emptyState('⚠', '찾지 못했어요', error.message));
      return;
    }
    const rows = found.results || [];
    clear(results);
    if (!rows.length) {
      results.appendChild(emptyState('🔍', '결과가 없어요', found.note || '다른 말로 찾아 보세요.'));
      return;
    }
    for (const track of rows) {
      const key = trackKey(track);
      const button = bindAct(h('button', { class: 'optrow', type: 'button' },
        artNode(track, 'optrow__art'),
        h('span', { class: 'optrow__main' },
          h('span', { class: 'optrow__title' }, trackTitle(track)),
          track.artist ? h('span', { class: 'optrow__by' }, track.artist) : null),
        h('span', { class: 'optrow__len' }, added.has(key) ? '담김' : '＋'),
      ), async () => {
        // 같은 곡을 두 번 누르면 두 번 담긴다. 눌린 것을 표시해 그걸 막는다.
        if (added.has(key)) return;
        const ok = await call(() => api('/playlists/action', {
          body: { action: 'addTrack', playlistId: playlist.id, track },
        }), `'${trackTitle(track)}' 을 담았어요.`);
        if (!ok) return;
        added.add(key);
        button.lastChild.textContent = '담김';
        refetchCold();
      });
      results.appendChild(button);
    }
  }

  sheet({
    title: `🔎 ${playlist.name} 에 담기`,
    desc: '찾아서 누르면 바로 담겨요. 여러 곡을 이어서 담을 수 있어요.',
    wide: true,
    body,
    dismissValue: null,
    actions: [{ label: '닫기', kind: 'primary', value: null }],
  });
}

async function renamePlaylist(playlist) {
  const input = h('input', { class: 'field', value: playlist.name || '', maxlength: '60' });
  const ok = await sheet({
    title: '이름 바꾸기', desc: '이 재생목록을 뭐라고 부를까요', body: input,
    dismissValue: false,
    actions: [{ label: '취소', kind: 'ghost', value: false }, { label: '저장', kind: 'primary', value: true, autofocus: true }],
  }).result;
  if (!ok) return;
  const name = input.value.trim();
  if (!name) return;
  await call(() => api('/playlists/action', { body: { action: 'rename', playlistId: playlist.id, name } }), '이름을 바꿨어요.');
  refetchCold();
}

async function deletePlaylist(playlist) {
  const ok = await confirmSheet({
    title: `'${playlist.name}'을 지울까요`,
    desc: `${playlist.entryCount ?? (playlist.entries || []).length}곡이 같이 사라져요. 되돌릴 수 없어요.`,
    danger: true, confirmText: '삭제',
  });
  if (!ok) return;
  await call(() => api('/playlists/action', { body: { action: 'delete', playlistId: playlist.id } }), '재생목록을 지웠어요.');
  refetchCold();
}

/* ── 재생목록 선택 팝오버 (§12.2) ──
 * 어디서든 ＋를 누르면 뜬다. 자주 쓴 순으로 놓고, 맨 위에 "새로 만들기"를 둔다.
 */
function openPlaylistPicker(track, anchor) {
  const state = store.get();
  const mine = state.playlists.filter(isMyPlaylist)
    .slice()
    .sort((a, b) => (b.usedCount || 0) - (a.usedCount || 0) || parseUtc(b.updatedUtc) - parseUtc(a.updatedUtc));

  const items = [{
    icon: '＋', label: '새로 만들어서 담기',
    onPick: async () => {
      const input = h('input', { class: 'field', placeholder: '재생목록 이름', maxlength: '60' });
      const ok = await sheet({
        title: '새 재생목록', desc: trackTitle(track), body: input, dismissValue: false,
        actions: [{ label: '취소', kind: 'ghost', value: false }, { label: '만들고 담기', kind: 'primary', value: true, autofocus: true }],
      }).result;
      if (!ok || !input.value.trim()) return;
      const created = await call(() => api('/playlists/action', {
        body: { action: 'create', name: input.value.trim(), scope: 'user', track },
      }), '새 재생목록에 담았어요.');
      if (created) refetchCold();
    },
  }];

  for (const playlist of mine.slice(0, 8)) {
    items.push({
      icon: playlist.link ? '🔗' : '📃', label: playlist.name,
      hint: `${playlist.entryCount ?? (playlist.entries || []).length}곡`,
      // 연결된 목록은 담아도 다음 갱신 때 덮인다. 목록에서 빼지 않고 잠가서 **왜 안 되는지** 보여 준다.
      disabled: !!playlist.link,
      reason: playlist.link ? LINKED_REASON : undefined,
      onPick: async () => {
        await call(() => api('/playlists/action', { body: { action: 'addTrack', playlistId: playlist.id, track } }),
          `'${playlist.name}'에 담았어요.`);
        refetchCold();
      },
    });
  }
  if (!mine.length) items.push({ icon: '·', label: '아직 내 재생목록이 없어요', disabled: true, reason: '위에서 하나 만들면 여기 나와요' });

  openContextMenu(items, { anchor });
}

/* ═══════════════════════ 중앙 스테이지 ═══════════════════════ */

/** 재생 중인 곡이 없을 때 쓰는 자리표시 아트. 외부 요청 없이 인라인으로 그린다. */
const ART_PLACEHOLDER =
  'data:image/svg+xml;charset=utf-8,' +
  encodeURIComponent(
    '<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 240 240">' +
      '<rect width="240" height="240" fill="none"/>' +
      '<g fill="currentColor" opacity="0.22" transform="translate(88 78)">' +
      '<path d="M60 0 22 9v46.5a19 19 0 1 0 8 15.5V21l30-7.2z"/>' +
      '</g></svg>',
  );

function buildStage() {
  el.nowArt = h('img', { class: 'now__art', alt: '', loading: 'eager', src: ART_PLACEHOLDER });
  el.nowEyebrow = h('div', { class: 'now__eyebrow' });
  el.nowTitle = mqText('', 'now__title');
  // 원본 열기 (§34). 우클릭 메뉴에만 있으면 모바일에서는 사실상 없는 기능이다.
  // 제목 옆에 조용히 붙여 두고, 주소를 모르는 곡에서는 아예 숨긴다.
  el.nowLink = h('a', {
    class: 'now__link', target: '_blank', rel: 'noreferrer noopener', hidden: true,
    tip: '원본에서 열기', 'aria-label': '원본에서 열기',
  }, '↗');
  el.nowBy = h('div', { class: 'now__by' });
  el.viz = h('canvas', { class: 'viz', 'aria-hidden': 'true' });

  el.seekFill = h('span', { class: 'seek__fill' });
  el.seekKnob = h('span', { class: 'seek__knob' });
  el.seekTrack = h('div', {
    class: 'seek__track', 'data-testid': 'seek-bar', role: 'slider', tabindex: '0',
    'aria-label': '재생 위치', 'aria-valuemin': '0', 'aria-valuenow': '0',
  }, h('div', { class: 'seek__rail' }, el.seekFill, el.seekKnob));
  el.timeNow = h('span', null, '0:00');
  el.timeEnd = h('span', null, '0:00');

  el.playBtn = bindAct(h('button', {
    class: 'pbtn pbtn--main', type: 'button', 'data-testid': 'play-pause', tip: '재생 / 일시정지', 'data-tip-key': 'Space',
    'aria-label': '재생 / 일시정지',
  }, '▶'), () => control(store.get().player?.isPaused ? 'resume' : 'pause'));

  el.skipBtn = bindAct(h('button', {
    class: 'pbtn', type: 'button', 'data-testid': 'skip', tip: '다음 곡', 'aria-label': '다음 곡',
  }, '⏭'), doSkip);

  el.restartBtn = bindAct(h('button', {
    class: 'pbtn', type: 'button', tip: '처음부터 다시', 'aria-label': '처음부터 다시',
  }, '⏮'), () => control('seek', 0));

  el.repeatBtn = bindAct(h('button', { class: 'pbtn', type: 'button', tip: '반복', 'aria-label': '반복' }, '🔁'),
    () => {
      const order = ['off', 'queue', 'track'];
      const current = String(store.get().player?.repeatMode || 'off').toLowerCase();
      control('repeat', null, { mode: order[(order.indexOf(current) + 1) % order.length] });
    });

  el.shuffleBtn = bindAct(h('button', { class: 'pbtn', type: 'button', tip: '무작위 섞기', 'aria-label': '무작위 섞기' }, '🎲'),
    () => control('shuffle', store.get().player?.shuffleEnabled ? 0 : 1));

  // 자동 재생 켜고 끄기 — 관리자 전용이 아니라 autoplay 권한을 본다 (§24.3)
  el.autoplayBtn = bindAct(h('button', {
    class: 'pbtn', type: 'button', tip: '자동 재생 켜기/끄기', 'aria-label': '자동 재생',
  }, '📻'), async () => {
    const on = autoplayIsOn(store.get().player);
    /* 화면을 먼저 뒤집고 서버에 보낸다. WS 로 확인이 오기 전까지 버튼이 옛 상태로 남아 있으면
     * "눌렀는데 아무 일도 안 난다" 로 보이기 때문이다.
     *
     * 다만 **먼저 알리지는 않는다.** 권한이 없어 거절당해도 "켰어요" 가 떠 버린다.
     * 실패하면 화면을 원래대로 되돌린다 — 서버가 진실이고 화면은 앞당겨 보여 줄 뿐이다. */
    const rollback = () => store.patch({
      player: Object.assign({}, store.get().player, { autoplayEnabled: on }),
    });
    store.patch({ player: Object.assign({}, store.get().player, { autoplayEnabled: !on }) });
    const result = await control('autoplay', on ? 0 : 1);
    if (result === null) { rollback(); return; }
    toast(on ? '자동 재생을 껐어요. 대기열이 비면 조용해져요.' : '자동 재생을 켰어요. 대기열이 비면 알아서 골라 와요.', 'ok');
  });

  el.volume = h('input', {
    class: 'vol__range', type: 'range', 'data-testid': 'volume', min: '0', max: '200', value: '100',
    'aria-label': '서버 볼륨 (모두에게 적용돼요)',
    // 손이 닿아 있는 동안에는 서버 값이 슬라이더를 뺏지 않게 표시해 둔다.
    onPointerDown: () => { volumeDragging = true; },
    onKeyDown: () => { volumeDragging = true; },
    onInput: () => { el.volumeLabel.textContent = `${el.volume.value}%`; },
    onChange: () => { volumeDragging = false; control('volume', Number(el.volume.value)); },
    // 끌다가 창 밖에서 손을 떼거나 포커스를 잃어도 반드시 풀린다 — 안 풀면 그 사람
    // 화면만 영영 서버 값을 안 따라간다.
    onPointerUp: () => { volumeDragging = false; },
    onPointerCancel: () => { volumeDragging = false; },
    onBlur: () => { volumeDragging = false; },
  });
  el.volumeLabel = h('span', { class: 'vol__label' }, '100%');
  el.volumeWrap = h('div', {
    class: 'vol vol--server',
    tip: '서버 볼륨이에요. 바꾸면 Discord로 듣는 모든 사람에게 같이 적용돼요.',
  },
    h('span', { class: 'vol__tag' }, '🔊 서버 볼륨(모두)'),
    el.volume, el.volumeLabel);

  buildWebPlayback();

  el.lyricsToggle = h('button', {
    class: 'btn btn--sm btn--ghost', type: 'button', 'data-testid': 'lyrics-toggle', tip: '가사 열기/접기',
    'aria-expanded': 'false',
  }, '가사');
  el.lyricsToggle.addEventListener('click', toggleLyrics);
  el.lyricsView = h('div', { class: 'lyrics__view' });
  el.lyricsMode = h('button', { class: 'btn btn--sm btn--ghost', type: 'button', tip: '전체 가사 / 따라가기' }, '전체 보기');
  el.lyricsMode.addEventListener('click', () => { lyricsFull = !lyricsFull; el.lyricsMode.textContent = lyricsFull ? '따라가기' : '전체 보기'; renderLyrics(); });
  el.lyricsBox = h('div', { class: 'panel lyrics', hidden: true },
    h('div', { class: 'lyrics__head' }, h('h2', null, '가사'), el.lyricsMode,
      h('button', { class: 'iconbtn', type: 'button', tip: '접기', 'aria-label': '가사 접기', onClick: toggleLyrics }, '✕')),
    el.lyricsView);

  // 지금 재생 중인 곡에 누가 좋아요를 눌렀는지는 카드에 바로 보여준다 (§10.4)
  el.nowVoters = h('div', { class: 'nowvoters', hidden: true });

  // 다음 곡 한 줄 (§14.3). 카드를 하나 더 만들면 화면만 무거워진다.
  el.nextRow = h('div', { class: 'nextrow', hidden: true, dataset: { mqRow: '1' } });
  // 다음 곡 후보 (§8.6). 고를 게 없으면 통째로 숨는다 — 예전 화면과 같아진다.
  el.nextOptions = h('div', { class: 'nextopts', hidden: true, role: 'group', 'aria-label': '다음 곡 후보' });

  el.nowCard = h('section', { class: 'now', 'data-testid': 'now-playing', dataset: { mqRow: '1' } },
    (el.nowArtWrap = h('div', { class: 'now__artwrap' }, el.nowArt)),
    h('div', { class: 'now__side' },
      el.nowEyebrow,
      h('div', { class: 'now__titlerow' }, el.nowTitle, el.nowLink),
      el.nowBy,
      el.nowVoters,
      el.viz,
      h('div', { class: 'seek' }, el.seekTrack, h('div', { class: 'seek__times' }, el.timeNow, el.timeEnd)),
      h('div', { class: 'ctrl' },
        el.restartBtn, el.playBtn, el.skipBtn,
        el.repeatBtn, el.shuffleBtn, el.autoplayBtn,
        h('span', { class: 'ctrl__spacer' }),
        el.lyricsToggle,
        el.videoBtn,
        el.webBtn),
      h('div', { class: 'vols' }, el.volumeWrap, el.webVolWrap, el.webSync, el.directBtn, el.directRetry, el.webNote, el.directStatus)),
    el.nextRow,
    el.nextOptions);

  bindSeek();
  bindContextTarget(el.nowCard, () => {
    const current = store.get().current;
    return current ? trackMenu(current.track, { itemId: current.id, item: current, source: 'now' }) : null;
  });
  el.stageScroll = h('div', { class: 'stage__scroll scroll' }, el.nowCard, el.lyricsBox);
  return el.stageScroll;
}

/* ── 스킵 (§10.5) ──
 * 투표 모드면 버튼이 `⏭ 스킵 2/3`이 되고, 다시 누르면 내 표를 뺀다.
 */
async function doSkip() {
  const vote = store.get().skipVote;
  if (vote && vote.mine) {
    await call(() => api('/control', { body: { action: 'skipVoteCancel' } }), '스킵 투표를 취소했어요.');
    return;
  }
  const result = await call(() => api('/control', {
    body: { action: 'skip', value: null, expectedItemId: store.get().current?.id || null },
  }));
  if (!result) return;
  if (result.skipped === false && result.vote) {
    store.patch({ skipVote: result.vote });
    const left = Math.max(0, (result.vote.need || 0) - (result.vote.have || 0));
    toast(left > 0 ? `스킵에 한 표 넣었어요. ${left}표 더 모이면 넘어가요.` : '스킵 투표를 넣었어요.', 'ok');
  }
}

const SKIP_BASIS = {
  listeners: '듣는 사람',
  viewers: '리모컨을 보는 사람',
  either: '듣는 사람이나 보는 사람',
  both: '듣는 사람과 보는 사람',
};

/** 스킵 권한은 §10.5에서 `playback` 에서 떨어져 나왔다. 서버는 오직 `skip_rule` 만 본다.
 *  그런데도 `can('skip') || can('playback')` 로 두면, `곡 넘기기 = 관리자`인 서버에서 일반 멤버에게
 *  ⏭ 가 **활성으로 보이고 누르면 403** 이 난다(§23.3 정면 위반). 그래서 구버전 폴백은
 *  서버가 `skip` 키를 아예 모를 때만 쓴다 — `canAutoplay()` 가 쓰는 것과 같은 가드다. */
function canSkipNow() {
  const permissions = store.get().permissions?.can || {};
  if (permissions.skip !== undefined) return can('skip');
  return can('skip') || can('playback');
}

function renderSkipButton(offline, offlineReason) {
  const state = store.get();
  const vote = state.skipVote;
  const canSkip = canSkipNow();
  const instant = tierOf() !== 'member' || !!state.current?.isMine;

  let tip;
  if (vote && vote.need) {
    el.skipBtn.classList.add('pbtn--wide');
    el.skipBtn.textContent = `⏭ 스킵 ${vote.have || 0}/${vote.need}`;
    el.skipBtn.setAttribute('aria-pressed', String(!!vote.mine));
    // 한 표 남았다는 걸 알면 누를 마음이 생긴다
    el.skipBtn.classList.toggle('pbtn--almost', (vote.need - (vote.have || 0)) === 1);
    el.skipBtn.setAttribute('aria-label', `스킵 투표 ${vote.have || 0} / ${vote.need}`);
    // 모수(`pool`)는 서버가 줄 때만 말한다. `pool ?? need` 로 두면 듣는 사람 5명 중 3명 필요일 때
    // `3명 중 3명` 이라는 거짓 문장이 뜬다.
    const basis = SKIP_BASIS[vote.basis] || '듣는 사람';
    tip = vote.mine
      ? '내 표가 들어가 있어요 · 다시 누르면 빼요'
      : Number.isFinite(Number(vote.pool))
        ? `${basis} ${Number(vote.pool)}명 중 ${vote.need}명이 동의하면 넘어가요`
        : `${basis} ${vote.need}명이 동의하면 넘어가요`;
  } else {
    el.skipBtn.classList.remove('pbtn--wide', 'pbtn--almost');
    el.skipBtn.removeAttribute('aria-pressed');
    const voteMode = !!(state.settings && state.settings.voteSkipEnabled);
    el.skipBtn.textContent = '⏭';
    el.skipBtn.setAttribute('aria-label', '다음 곡');
    tip = voteMode
      ? (instant ? '바로 넘기기 — 관리자라서 투표 없이 넘어가요' : '스킵 투표를 열어요')
      : '다음 곡으로 넘겨요';
  }
  // setLock 은 잠금이 풀릴 때 처음 붙어 있던 툴팁으로 되돌린다. 그래서 순서가 중요하다 — 잠금 먼저.
  setLock(el.skipBtn, offline || !canSkip, offline ? offlineReason : lockReason('skip'));
  if (!offline && canSkip) el.skipBtn.setAttribute('data-tip', tip);
}

/* ── 다음 곡 (§14.3) ── */
/* 다음 곡 후보 (§8.6).
 *
 * 자동 재생이 하나만 정해 주는 대신 셋을 보여 주고 고르게 한다. **안 고르면 예전과
 * 똑같이** 첫 번째가 나간다 — 이 줄은 순전히 덤이라, 후보가 둘 미만이면 아예 안 그린다.
 *
 * 아무나 고를 수 있다. 마지막에 누른 사람의 선택이 남고 누가 골랐는지는 활동 기록에 남는다. */
function renderNextOptions(state) {
  /* 서버가 `{ resolving, items }` 로 준다. 곡이 막 넘어가 다음 판을 고르는 중이면
   * `resolving` 이 참이고 `items` 는 비어 있다 — 지난 판의 잔여를 고를 수 있는 것처럼
   * 보여 주지 않기 위해서다. */
  const payload = state.nextOptions || {};
  const options = payload.items || [];
  /* **권한 키로 잠그지 않는다.** 서버는 뷰어·정지자만 막고 나머지는 아무나 고를 수 있게
   * 열어 두었으니(§8.6) 화면도 같은 규칙이어야 한다.
   *
   * 처음에 없는 권한 키(`queue`)로 잠갔다가 후보 줄이 아무에게도 안 보였다 — 그 키는
   * **존재하지 않는 권한 키**라 `permissions.can['queue']` 가 늘 `undefined` 였다.
   * `can()` 은 모르는 키를 조용히 거짓으로 돌려주므로 화면에는 아무 흔적도 안 남는다. */
  const blocked = tierOf() === 'viewer'
    || state.conn === 'down'
    || (state.suspension && (state.suspension.scope === 'all' || state.suspension.scope === 'queue'));
  if (blocked) { el.nextOptions.hidden = true; el.nextOptions.__key = ''; return; }
  if (payload.resolving) {
    /* **비워 두지 않고 말한다.** 후보 셋이 사라졌다 나타나면 고장으로 읽힌다.
     * 자리를 지키고 무슨 일이 일어나는 중인지 한 줄로 알려 준다 (§23.3). */
    el.nextOptions.hidden = false;
    if (el.nextOptions.__key === 'resolving') return;
    el.nextOptions.__key = 'resolving';
    clear(el.nextOptions);
    put(el.nextOptions, h('span', { class: 'nextopts__tag' }, '다음 곡 후보를 고르는 중이에요…'));
    return;
  }
  if (options.length < 2) { el.nextOptions.hidden = true; el.nextOptions.__key = ''; return; }
  el.nextOptions.hidden = false;
  /* **바뀐 게 없으면 다시 그리지 않는다.**
   *
   * 이 함수는 실시간 프레임마다 도는데(초당 여러 번) 그때마다 후보 셋을 통째로 헐고
   * 다시 지었다. 눈에 보이는 변화는 없으면서 노드만 계속 버려져서, 흐름 관찰자가
   * 그 버려진 노드를 붙들면 그대로 누수가 된다. `다음` 줄이 이미 쓰고 있는 방식이다. */
  const key = options.map((o) => `${o.item?.id ?? o.id}:${o.picked ? 1 : 0}`).join('|');
  if (el.nextOptions.__key === key) return;
  el.nextOptions.__key = key;
  clear(el.nextOptions);
  put(el.nextOptions, h('span', { class: 'nextopts__tag' }, '하나 고르면 그걸로 가요'));
  /* **뽑은 수와 늘어놓는 수는 다르다.** 서버는 열 곡을 보내지만(뽑는 비용이 0이라)
   * 좁은 화면에 열 줄을 깔 수는 없다. 앞의 셋만 늘어놓고 나머지는 시트에서 본다. */
  for (const option of options.slice(0, INLINE_OPTION_COUNT)) {
    const track = option.item?.track || option.track;
    if (!track) continue;
    const id = option.item?.id ?? option.id;
    const picked = !!option.picked;
    const chip = bindAct(h('button', {
      class: 'nextopt', type: 'button', 'aria-pressed': String(picked),
      tip: picked ? '지금 이 곡이 다음에 나가요' : '이 곡을 다음에 틀어요',
    },
      h('span', { class: 'nextopt__dot', 'aria-hidden': 'true' }, picked ? '●' : '○'),
      mqText(trackTitle(track), 'nextopt__title'),
    ), () => pickNextOption(id));
    /* **후보에도 우클릭이 있어야 한다.**
     *
     * 여기만 빠져 있었다. 배경 우클릭 메뉴는 `button` 을 제외하므로 후보를 우클릭하면
     * 아무것도 안 열렸다 — 제목을 복사하거나 원본을 열어 보려면 방법이 없었다.
     * 곡 하나에 할 수 있는 일은 다른 줄과 똑같이 여기서도 된다. */
    bindContextTarget(chip, () => trackMenu(track, { source: 'option', optionId: id, picked }));
    put(el.nextOptions, chip);
  }
  /* 나머지는 버려지는 게 아니라 여기 있다. 고를 게 많으면 `🎲 다시 뽑기` 를 덜
   * 누르게 되고, 그 버튼은 누를 때마다 라디오를 통째로 다시 긁어 10초 안팎이 든다. */
  if (options.length > INLINE_OPTION_COUNT) {
    put(el.nextOptions, bindAct(h('button', {
      class: 'btn btn--sm btn--ghost nextopts__more', type: 'button',
      tip: '이번에 고른 후보를 전부 봐요. 다시 뽑지 않아요',
    }, `▤ 전체 후보 ${options.length}곡`), openOptionsSheet));
  }
  marquee.scan(el.nextOptions);
  renderOptionsSheet();
}

/* ── 전체 후보 시트 (§8.6) ────────────────────────────────────────
 *
 * 자동 재생은 열 곡을 뽑아 두는데 화면에는 셋만 늘어놓는다(좁은 화면). 예전에는 나머지
 * 일곱을 **버렸다** — 그래서 셋이 다 안 당기면 `🎲 다시 뽑기` 밖에 방법이 없었고,
 * 그 버튼은 누를 때마다 라디오를 통째로 다시 긁어 10초 안팎을 쓴다.
 *
 * 이미 뽑아 둔 것을 보여 주는 것뿐이라 **유튜브를 다시 부르지 않는다.**
 * 다시 뽑기도 여기 같이 둔다 — 다 보고도 마음에 안 들 때 누르는 게 자연스럽다.
 */
function openOptionsSheet() {
  if (optionsSheet) return;                 // 이미 열려 있으면 한 장 더 띄우지 않는다
  const body = h('div', { class: 'optsheet' });
  const handle = sheet({
    title: '▤ 다음 곡 후보',
    desc: '자동 재생이 이번에 고른 곡들이에요. 하나 누르면 그게 다음에 나가요.',
    wide: true,
    body,
    dismissValue: null,
    actions: [{ label: '닫기', kind: 'primary', value: null }],
  });
  optionsSheet = { handle, body };
  renderOptionsSheet();
  handle.result.then(() => { optionsSheet = null; });
}

/** 후보가 바뀔 때마다 시트 속을 통째로 다시 그린다 (`renderAutoplaySheet` 와 같은 방식).
 *  남이 고르거나 다시 뽑으면 열어 둔 사람 화면도 같이 바뀌어야 한다. */
function renderOptionsSheet() {
  if (!optionsSheet) return;
  const body = optionsSheet.body;
  clear(body);
  const payload = store.get().nextOptions || {};
  const options = Array.isArray(payload.items) ? payload.items : [];

  if (payload.resolving || !options.length) {
    // 비워 두지 않고 말한다 (§23.3) — 셋이 사라졌다 나타나면 고장으로 읽힌다.
    put(body, emptyState('📻', '후보를 고르는 중이에요',
      '자동 재생이 라디오에서 곡을 고르고 있어요. 잠시만요.'));
    return;
  }

  for (const option of options) {
    const track = option.item?.track || option.track;
    if (!track) continue;
    const id = option.item?.id ?? option.id;
    const picked = !!option.picked;
    const row = bindAct(h('button', {
      class: 'optrow', type: 'button', 'aria-pressed': String(picked),
      tip: picked ? '지금 이 곡이 다음에 나가요' : '이 곡을 다음에 틀어요',
    },
      h('span', { class: 'optrow__dot', 'aria-hidden': 'true' }, picked ? '●' : '○'),
      /* 썸네일. `artNode` 는 주소를 모르면 `<img>` 대신 빈 칸을 만든다 —
       * `src=""` 는 브라우저가 실패로 보고 깨진 이미지를 그린다(그 주석 참고). */
      artNode(track, 'optrow__art'),
      h('span', { class: 'optrow__main' },
        h('span', { class: 'optrow__title' }, trackTitle(track)),
        track.artist ? h('span', { class: 'optrow__by' }, track.artist) : null),
      h('span', { class: 'optrow__len' }, fmtTime(trackSeconds(track))),
    ), () => pickNextOption(id));
    // 곡 하나에 할 수 있는 일은 여기서도 똑같이 (제목 복사 · 원본 열기 등).
    bindContextTarget(row, () => trackMenu(track, { source: 'option', optionId: id, picked }));
    put(body, row);
  }

  const reroll = bindAct(h('button', {
    class: 'btn btn--sm btn--ghost', type: 'button',
    tip: '후보를 전부 새로 골라요. 차단하지는 않아요 (라디오를 다시 긁어서 10초쯤 걸려요)',
  }, '🎲 다시 뽑기'), refreshAutoplayOptions);
  setLock(reroll, !canAutoplay(), lockReason('autoplay'));
  put(body, h('div', { class: 'optsheet__foot' }, reroll));
}

async function pickNextOption(itemId) {
  if (!itemId) return;
  // 서버가 `queue.set` 을 다시 쏘므로 모두의 화면이 같이 바뀐다. 여기서 낙관적으로
  // 칠하지 않는다 — 남이 고른 것과 뒤섞이면 무엇이 진짜인지 알 수 없게 된다.
  await call(() => api('/autoplay/pick', { body: { itemId } }));
}

/** 대기열이 비었을 때 전체 반복이 돌려놓을 곡. 셔플이면 무엇이 먼저일지 아직 모른다(`item: null`). */
function renderRepeatNext(next) {
  const track = next.item?.track || null;
  el.nextRow.hidden = false;
  el.nextRow.dataset.kind = 'repeat';
  const key = `repeat:${track ? trackKey(track) : ''}`;
  if (el.nextRow.__key === key) return;
  el.nextRow.__key = key;
  put(clear(el.nextRow),
    h('span', { class: 'nextrow__tag' }, '🔁 다음 (전체 반복)'),
    mqText(track ? trackTitle(track) : '튼 곡들을 다시 섞어서 틀어요', 'nextrow__title'),
    track ? h('span', { class: 'nextrow__sub' }, `· ${next.item.requestedByDisplay || '알 수 없음'}`) : null);
  el.nextRow.setAttribute('data-tip', '전체 반복이 켜져 있어서 튼 곡들이 다시 나와요. 누가 곡을 담으면 그 곡이 먼저예요');
  bindContextTarget(el.nextRow, () => (track ? trackMenu(track, { source: 'queued' }) : null));
  marquee.scan(el.nextRow);
}

function renderNextRow(state) {
  const next = state.next;
  if (next?.source === 'repeat') { renderRepeatNext(next); return; }
  if (!next || !next.item || !next.item.track) { el.nextRow.hidden = true; return; }
  const fromAutoplay = next.source === 'autoplay';
  const track = next.item.track;

  el.nextRow.hidden = false;
  el.nextRow.dataset.kind = fromAutoplay ? 'autoplay' : 'queue';

  const key = `${next.source}:${trackKey(track)}`;
  if (el.nextRow.__key === key) return;      // 안 바뀌었으면 다시 그리지 않는다
  const changed = !!el.nextRow.__key && el.nextRow.__key !== key;
  el.nextRow.__key = key;

  clear(el.nextRow);
  put(el.nextRow,
    h('span', { class: 'nextrow__tag' }, fromAutoplay ? '📻 다음 (자동)' : '다음'),
    mqText(trackTitle(track), 'nextrow__title'),
    fromAutoplay
      ? h('span', { class: 'nextrow__sub' }, '대기열이 비면 이 곡이 나와요')
      : h('span', { class: 'nextrow__sub' }, `· ${next.item.requestedByDisplay || '알 수 없음'}`),
    h('span', { class: 'ctrl__spacer' }),
    fromAutoplay ? nextRowActions(track) : null);

  el.nextRow.setAttribute('data-tip', fromAutoplay
    ? '자동 재생이 골라 둔 후보예요. 누가 곡을 담으면 밀려요'
    : `다음에 나갈 곡이에요 · ${next.item.requestedByDisplay || '알 수 없음'}님이 담았어요`);

  /* `source: 'next'` 만으로는 부족하다 — 이 줄은 **자동 추천일 때도 있고 누가 담은 곡일 때도**
   * 있다. `🚫 이 곡은 당분간 그만` 은 자동 추천에만 뜻이 있어서, 안 갈라 두면 사람이 담은
   * 곡에도 그 줄이 뜨고 눌러 봐야 `지금은 다시 뽑을 추천곡이 없어요` 만 돌아온다. */
  bindContextTarget(el.nextRow, () => trackMenu(track, { source: fromAutoplay ? 'next' : 'queued' }));
  if (changed) flashNode(el.nextRow);
  marquee.scan(el.nextRow);
}

function nextRowActions(track) {
  /* **`📻 이 곡 말고` 였다.**
   *
   * 후보를 셋 보여 주게 된 뒤로 그 이름이 맞지 않는다. 누르면 세 곡이 다 바뀌는데
   * 문구는 한 곡만 가리키고 있었고, 게다가 조용히 7일 차단 목록에 적었다. "이번 셋은
   * 다 별로다" 가 "이 곡은 앞으로도 싫다" 로 기록되니, 나중에 왜 그 곡이 안 나오는지
   * 아무도 설명하지 못한다. 이제 버튼은 **다시 뽑기만** 하고, 한 곡을 찍어서 그만
   * 보는 것은 그 줄 우클릭 메뉴로 옮겼다. */
  const reroll = bindAct(h('button', {
    class: 'btn btn--sm btn--ghost', type: 'button',
    tip: '추천 후보 세 곡을 전부 새로 골라요. 차단하지는 않아요',
  }, '🎲 후보 다시 뽑기'), refreshAutoplayOptions);
  setLock(reroll, !canAutoplay(), lockReason('autoplay'));

  const add = bindAct(h('button', {
    class: 'btn btn--sm', type: 'button', tip: '이 곡을 대기열에 확정으로 담아요',
  }, '＋ 담기'), () => enqueue(track));
  setLock(add, !can('search'), lockReason('search'));

  return h('span', { class: 'nextrow__acts' }, reroll, add);
}

function canAutoplay() {
  const permissions = store.get().permissions?.can || {};
  // autoplay 권한이 아직 없는 서버는 예전 키(autoplaySeed)로 판단한다
  if (permissions.autoplay !== undefined) return can('autoplay');
  return can('autoplaySeed');
}

/** 후보 세 곡을 통째로 새로 뽑는다. **아무것도 차단하지 않는다.** */
async function refreshAutoplayOptions() {
  const result = await call(() => api('/autoplay/refresh', { body: {} }),
    '후보를 새로 골랐어요.');
  if (result) refetchHot();
}

/** 지금 잡혀 있는 후보 한 곡을 7일간 안 뽑히게 하고 그 자리를 다시 채운다. */
async function rejectPreviewTrack() {
  const key = trackKey(store.get().next?.item?.track);
  const result = await call(() => api('/autoplay/reroll', { body: { cacheKey: key } }),
    '한동안 이 곡은 안 뽑을게요.');
  if (result) refetchHot();
}

/** 서버 응답을 그대로 돌려준다. 실패면 `call()` 이 토스트를 띄우고 `null` 을 준다 —
 *  화면을 미리 바꿔 둔 호출부가 그걸 보고 되돌릴 수 있어야 한다. */
async function control(action, value, extra) {
  const state = store.get();
  return call(() => api('/control', {
    body: Object.assign({ action, value: value ?? null, expectedItemId: state.current?.id || null }, extra),
  }));
}

/* ═══════════════════════ 웹에서 듣기 (§9) ═══════════════════════
 * 서버는 오디오를 한 바이트도 나르지 않는다. 브라우저가 YouTube·SoundCloud 에서 직접 받아
 * 재생하고, 위치·곡 정보만 서버에서 받아 봇을 따라간다. 그래서 서버 추가 부담이 0이다.
 * 듣기 전용이라 플레이어 UI는 안 보여준다 — 여기서 조작해도 봇은 꿈쩍하지 않는다.
 *
 * 제공자마다 플레이어가 다르다. **둘을 동시에 켜면 소리가 겹친다.** 그래서 곡이 바뀔 때
 * 쓰지 않는 쪽을 반드시 먼저 멈춘다(`stopVideoQuietly`).
 */

const WEB_SYNC_GAP = 2;        // 봇과 이만큼 벌어지면 조용히 맞춘다 (초)
const WEB_OFFSET_LIMIT = 10;   // 싱크 보정 한계 (초). 서버 검증값과 같아야 한다.
/* 이 안쪽이면 "방금 시작한 곡"으로 보고 0초부터 튼다 (§31).
 * 곡이 바뀌는 순간 계산된 위치가 0.3초쯤 나오는데, 거기서 시작하면 도입부가 잘려
 * 사람에게는 곡이 끊긴 것처럼 들린다. 앞부분은 잘라내지 않는 쪽이 낫다. */
const WEB_START_SNAP = 1.5;
/* 0.1초 단위. 0.5초는 "조금만 더" 를 못 맞춘다 — 사람 귀는 100ms 어긋남을 잡아낸다.
 * 길게 누르면 빨라지므로 ±10초까지 가는 데도 오래 안 걸린다. */
const WEB_OFFSET_STEP = 0.1;

/* 브라우저 자동재생 정책 때문에 새로고침 뒤에는 반드시 사용자가 한 번 눌러야 한다.
 * 그래서 "켜 두겠다는 뜻"(webWanted)과 "지금 켜져 있다"(webOn)를 나눠 둔다. */
const webWanted = prefGet('webPlayback') === '1';
let webOn = false;
let webVolume = clampVolume(Number(prefGet('webVolume')));
let ytApiPromise = null;
let ytPlayer = null;
let ytReady = false;
let scApiPromise = null;
let scWidget = null;
let scReady = false;
/** 지금 물린 소스. `{ kind: 'yt'|'sc', key }` — 같은 곡이면 다시 로드하지 않는다. */
let webSource = null;
let webTimer = 0;
let webBlocked = '';           // 외부 스크립트를 못 불러왔을 때의 이유
let webOffset = clampOffset(Number(prefGet('webOffset')));
let directWanted = false;
try { directWanted = localStorage.getItem('macham.direct-stream') === '1'; } catch {}
let directActive = null;
let webLocalPaused = false;
const directSlots = [];
let directUiUpdatedAt = 0;
let directPolicyKey = '';

function releaseDirect(slot) {
  slot.controller?.abort();
  slot.audio.pause();
  slot.audio.removeAttribute('src');
  slot.audio.load();
  if (slot.blobUrl) URL.revokeObjectURL(slot.blobUrl);
  Object.assign(slot, { id: null, controller: null, blobUrl: null, ready: false, blocked: false, retryAt: 0,
    mode: null, received: 0, total: 0, fetchStarted: 0, waiting: false, lastSeekAt: 0 });
  Object.assign(slot, { routeIndex: 0, source: null, nativeSource: null, cacheWaitAt: 0, waitingSince: 0 });
  if (directActive === slot) directActive = null;
}

function stopDirect() { directSlots.forEach(releaseDirect); }

function directAllowed() {
  return webOn && directWanted && !videoJoined && store.get().stream?.enabled;
}

function directRoutes() {
  return (store.get().stream?.routes || [{ source: 'server', enabled: true }, { source: 'embed', enabled: true }])
    .filter(route => route.enabled).map(route => route.source);
}

function nextDirectRoute(slot) {
  const id = slot.id;
  const routeIndex = (slot.routeIndex || 0) + 1;
  releaseDirect(slot);
  Object.assign(slot, { id, routeIndex });
  syncWebNow(false);
}

async function resolveDirectOrigin(slot, descriptor, current) {
  const controller = new AbortController();
  slot.controller = controller;
  slot.mode = 'resolving';
  const timeout = setTimeout(() => controller.abort(), 17000);
  try {
    if (!descriptor.sourceUrl) throw new Error('no origin resolver');
    const response = await fetch(descriptor.sourceUrl, { credentials: 'same-origin', cache: 'no-store', signal: controller.signal });
    if (!response.ok) throw new Error('origin unavailable');
    const { source } = await response.json();
    if (!source || !slot.audio.canPlayType(source.mime)) throw new Error('origin format');
    const url = new URL(source.url);
    if (url.protocol !== 'https:' || url.username || url.password || url.port ||
      !['.googlevideo.com', '.sndcdn.com'].some(suffix => url.hostname.endsWith(suffix))) throw new Error('origin host');
    if (source.expiresAt && source.expiresAt * 1000 <= Date.now() + 30000) throw new Error('origin expired');
    if (slot.controller !== controller || !directAllowed()) return;
    slot.controller = null;
    const origin = { streamUrl: source.url, sizeBytes: source.sizeBytes, mime: source.mime };
    slot.nativeSource = origin;
    if (source.sizeBytes > 0 && source.sizeBytes <= Math.min(32 * 1024 * 1024, store.get().stream.blobLimitBytes)) {
      fetchDirect(slot, origin);
    } else {
      startDirectRange(slot, origin, current);
    }
  } catch {
    if (slot.controller === controller) nextDirectRoute(slot);
  } finally {
    clearTimeout(timeout);
    if (slot.controller === controller) slot.controller = null;
    syncDirectUi(true);
  }
}

function directFallbackNote() {
  if (!directAllowed()) return '';
  const descriptor = store.get().stream?.current;
  if (!descriptor) return '이 곡은 직접 받기를 지원하지 않아 유튜브·사운드클라우드로 들어요.';
  if (directSlots.some((slot) => slot.id === descriptor.id && slot.blocked)) return '파일이 준비됐어요. 직접 재생 버튼을 한 번 눌러 주세요.';
  if (!directSlots[0]?.audio.canPlayType('audio/ogg; codecs="opus"')) return '이 브라우저는 직접 받기 형식을 지원하지 않아 유튜브·사운드클라우드로 들어요.';
  return '직접 받기를 기다리는 동안 유튜브·사운드클라우드로 들어요.';
}

function buildDirectAudio() {
  for (let index = 0; index < 2; index++) {
    const audio = document.createElement('audio');
    audio.preload = 'auto';
    audio.hidden = true;
    document.body.appendChild(audio);
    const slot = { audio, id: null, controller: null, blobUrl: null, ready: false, blocked: false, retryAt: 0 };
    audio.addEventListener('loadedmetadata', () => {
      if (!slot.ready) return;
      const stream = store.get().stream;
      const descriptor = [stream?.current, stream?.next].find((item) => item?.id === slot.id);
      const expected = Number(descriptor?.durationSeconds);
      // 구간 제거된 캐시는 원본 시각표와 다를 수 있다. 어긋난 파일을 끝까지 따라가면
      // 뒷부분이 무음이 되므로 기존 임베드의 원본 시간축으로 돌아간다.
      if (!Number.isFinite(audio.duration) || audio.duration <= 0 || (expected > 0 && Math.abs(audio.duration - expected) > 2)) {
        nextDirectRoute(slot);
        return;
      }
      syncWebNow(false);
    });
    for (const event of ['progress', 'waiting', 'playing', 'canplay', 'timeupdate']) {
      audio.addEventListener(event, () => {
        if (event === 'waiting') { slot.waiting = true; slot.waitingSince ||= Date.now(); }
        if (event === 'playing' || event === 'canplay') { slot.waiting = false; slot.waitingSince = 0; }
        syncDirectUi();
      });
    }
    audio.addEventListener('error', () => {
      if (!slot.id || !audio.error) return;
      nextDirectRoute(slot);
    });
    audio.addEventListener('ended', () => {
      if (directAllowed() && directActive === slot) loadHot().catch(() => {});
    });
    directSlots.push(slot);
  }
}

async function fetchDirect(slot, descriptor) {
  const controller = new AbortController();
  slot.controller = controller;
  Object.assign(slot, { mode: 'blob', received: 0, total: descriptor.sizeBytes, fetchStarted: 0 });
  syncDirectUi(true);
  const timeout = setTimeout(() => controller.abort(), slot.source === 'origin' ? 30000 : 210000);
  try {
    const response = await fetch(descriptor.streamUrl, { credentials: slot.source === 'origin' ? 'omit' : 'same-origin',
      referrerPolicy: 'no-referrer', signal: controller.signal, cache: 'no-cache' });
    if (!response.ok) throw new Error(`HTTP ${response.status}`);
    const limit = Math.min(32 * 1024 * 1024, Number(store.get().stream?.blobLimitBytes) || 0);
    const expected = Number(response.headers.get('Content-Length'));
    if (!limit || !Number.isFinite(expected) || expected <= 0 || expected > limit) throw new Error('size');
    slot.total = expected;
    slot.fetchStarted = performance.now();
    const reader = response.body.getReader();
    const chunks = [];
    let received = 0;
    while (true) {
      const { value, done } = await reader.read();
      if (done) break;
      received += value.byteLength;
      if (received > limit) { await reader.cancel(); throw new Error('size'); }
      chunks.push(value);
      slot.received = received;
      syncDirectUi();
    }
    if (received !== expected) throw new Error('size');
    if (!directAllowed() || slot.controller !== controller) return;
    slot.blobUrl = URL.createObjectURL(new Blob(chunks, { type: descriptor.mime || 'audio/ogg; codecs=opus' }));
    slot.ready = true;
    slot.audio.src = slot.blobUrl;
    slot.audio.load();
    syncWebNow(false);
  } catch {
    if (slot.controller === controller) {
      controller.abort();
      slot.controller = null;
      if (slot.source === 'origin' && slot.nativeSource) startDirectRange(slot, slot.nativeSource, slot.id === store.get().current?.id);
      else nextDirectRoute(slot);
    }
  } finally {
    clearTimeout(timeout);
    if (slot.controller === controller) slot.controller = null;
    syncDirectUi(true);
  }
}

function startDirectRange(slot, descriptor, current) {
  Object.assign(slot, { mode: 'range', ready: true, total: descriptor.sizeBytes, waiting: true, waitingSince: Date.now() });
  slot.audio.preload = 'auto';
  slot.audio.src = descriptor.streamUrl;
  slot.audio.load();
  syncDirectUi(true);
}

function directBytes(bytes) {
  return `${(Math.max(0, Number(bytes) || 0) / (1024 * 1024)).toFixed(1)} MiB`;
}

function directBufferedAhead(audio) {
  for (let index = 0; index < audio.buffered.length; index++) {
    if (audio.buffered.start(index) <= audio.currentTime && audio.buffered.end(index) >= audio.currentTime) {
      return Math.max(0, audio.buffered.end(index) - audio.currentTime);
    }
  }
  return 0;
}

function syncDirectUi(force = false) {
  if (!el.directStatus) return;
  el.directStatus.hidden = !directAllowed();
  if (el.directStatus.hidden) return;
  const now = performance.now();
  if (!force && now - directUiUpdatedAt < 250) return;
  directUiUpdatedAt = now;
  const state = store.get();
  const cached = directSlots.filter(slot => slot.id && slot.mode === 'blob' && slot.ready).length;
  el.directSummary.textContent = `다운로드 · 이 기기에 ${cached}곡 보관 중`;
  const rows = [];
  for (const [label, descriptor, item] of [
    ['현재 곡', state.stream?.current, state.current],
    ['다음 곡', state.stream?.next, state.next?.item],
  ]) {
    if (!descriptor) continue;
    const slot = directSlots.find(candidate => candidate.id === descriptor.id);
    const name = item?.id === descriptor.id ? item.track?.title : null;
    const row = h('div', { class: 'direct-status__item' }, h('strong', {}, `${label} · ${name || '곡 준비 중'}`),
      h('div', {}, `서버 캐시: ${descriptor.ready ? `준비됨 · ${directBytes(descriptor.sizeBytes)}` : '준비 중'}`));
    let message = '이 기기: 전송 대기';
    if (slot?.mode === 'resolving') {
      message = '원본 직접 받기 · 음원 주소 확인 중';
    } else if (slot?.mode === 'embed') {
      message = '유튜브·사운드클라우드 임베드 경로';
    } else if (slot?.mode === 'unavailable') {
      message = '허용된 재생 경로를 모두 시도했어요. 설정을 확인해 주세요';
    } else if (slot?.mode === 'range') {
      message = `구간 재생 (Range) · 앞으로 ${Math.floor(directBufferedAhead(slot.audio))}초 버퍼${slot.waiting ? ' · 버퍼 준비 중' : ''} · 전체 파일은 보관하지 않아요`;
    } else if (slot?.ready) {
      message = `이 기기: 받기 완료 · ${directBytes(slot.total)}${slot.blocked ? ' · 직접 재생 버튼을 눌러 주세요' : ''}`;
    } else if (slot?.controller && slot.fetchStarted) {
      const remaining = Math.max(0, slot.total - slot.received);
      const elapsed = (now - slot.fetchStarted) / 1000;
      const seconds = slot.received > 0 && elapsed >= 1 ? Math.ceil(remaining * elapsed / slot.received) : null;
      const percent = Math.min(100, Math.floor(slot.received * 100 / slot.total));
      message = `${percent}% · ${directBytes(slot.received)} / ${directBytes(slot.total)} · ${directBytes(remaining)} 남음${seconds === null ? '' : ` · 약 ${seconds}초`}`;
      row.append(h('progress', { max: String(slot.total), value: String(slot.received), 'aria-label': `${label} 다운로드` }));
    } else if (slot?.retryAt > Date.now()) {
      message = slot.retryAt === Infinity ? '이 파일은 직접 재생할 수 없어 임베드로 들어요' : '받기에 실패해서 잠시 뒤 다시 시도해요';
    }
    row.append(h('div', {}, `${slot?.source === 'origin' ? '원본 → 이 기기 · ' : slot?.source === 'server' ? '서버 캐시 → 이 기기 · ' : ''}${message}`));
    rows.push(row);
  }
  el.directRows.replaceChildren(...rows);
}

function playDirect(slot) {
  slot.blocked = false;
  slot.audio.volume = webVolume / 100;
  stopVideoQuietly();
  if (directActive && directActive !== slot) directActive.audio.pause();
  directActive = slot;
  slot.audio.currentTime = Math.min(webTargetPosition(), Math.max(0, slot.audio.duration - 0.01));
  slot.lastSeekAt = Date.now();
  const attempt = slot.audio.play();
  attempt?.catch((error) => {
    if (directActive !== slot) return;
    slot.audio.pause();
    directActive = null;
    slot.blocked = error.name === 'NotAllowedError';
    slot.retryAt = Date.now() + 10000;
    syncWebNow(true);
    syncWebUi();
    if (slot.blocked) setWebNote('파일이 준비됐어요. 직접 재생 버튼을 한 번 눌러 주세요.');
  });
  syncWebUi();
}

function syncDirect(force = false) {
  const state = store.get();
  if (!directAllowed()) {
    if (directSlots.some((slot) => slot.id)) stopDirect();
    syncDirectUi(true);
    return false;
  }
  const stream = state.stream;
  const routes = directRoutes();
  const policy = JSON.stringify([routes, stream.prefetch !== false]);
  if (directPolicyKey !== policy) { stopDirect(); directPolicyKey = policy; }
  const wanted = [stream.current, stream.prefetch !== false ? stream.next : null].filter((item) => item?.id);
  for (const slot of directSlots) {
    if (slot.id && !wanted.some((item) => item.id === slot.id)) releaseDirect(slot);
  }
  if (directActive && directActive.id !== state.current?.id) {
    directActive.audio.pause();
    directActive = null;
  }
  for (const descriptor of wanted) {
    let slot = directSlots.find((candidate) => candidate.id === descriptor.id);
    if (!slot) {
      slot = directSlots.find((candidate) => !candidate.id);
      if (!slot) continue;
      slot.id = descriptor.id;
    }
    if (slot.mode === 'range' && slot.waitingSince && Date.now() - slot.waitingSince > 20000) {
      nextDirectRoute(slot);
      return true;
    }
    if (!slot.ready && !slot.controller && Date.now() >= slot.retryAt) {
      slot.source = routes[slot.routeIndex || 0];
      if (!slot.source || slot.source === 'embed') {
        slot.mode = slot.source === 'embed' ? 'embed' : 'unavailable';
      } else if (slot.source === 'origin') {
        resolveDirectOrigin(slot, descriptor, descriptor.id === state.current?.id);
      } else if (!descriptor.ready || descriptor.sizeBytes <= 0) {
        slot.cacheWaitAt ||= Date.now();
        if (Date.now() - slot.cacheWaitAt > 30000) { nextDirectRoute(slot); return true; }
      } else if (!slot.audio.canPlayType('audio/ogg; codecs="opus"')) {
        nextDirectRoute(slot); return true;
      } else if (descriptor.sizeBytes > Math.min(32 * 1024 * 1024, Number(stream.blobLimitBytes) || 0)) {
        startDirectRange(slot, descriptor, descriptor.id === state.current?.id);
      } else {
        slot.audio.preload = 'auto';
        fetchDirect(slot, descriptor);
      }
    }
  }
  const slot = directSlots.find((candidate) => candidate.id === state.current?.id);
  syncDirectUi();
  if (slot?.mode === 'embed' || (!slot && routes.includes('embed'))) return false;
  if (!slot?.ready || slot.blocked || slot.audio.readyState < 1 || Date.now() < slot.retryAt) {
    stopVideoQuietly();
    setWebNote(slot?.blocked ? '파일이 준비됐어요. 직접 재생 버튼을 눌러 주세요.'
      : slot?.mode === 'unavailable' || !slot ? '허용된 재생 경로가 없어요. 봇 주인 설정을 확인해 주세요.'
      : '설정된 순서대로 직접 재생을 준비하고 있어요. 다운로드 현황을 확인해 주세요.');
    return true;
  }
  slot.audio.preload = 'auto';
  const paused = clock.paused || clock.stopped || webLocalPaused;
  if (paused) {
    stopVideoQuietly();
    directActive = slot;
    slot.audio.pause();
  } else if (directActive !== slot || (slot.audio.paused && !slot.audio.ended)) {
    playDirect(slot);
  }
  if (directActive !== slot) return false;
  const difference = webTargetPosition() - slot.audio.currentTime;
  const maySeek = slot.mode !== 'range' || (!slot.audio.seeking && slot.audio.readyState >= 2 && Date.now() - slot.lastSeekAt > 4000);
  if (maySeek && (force || Math.abs(difference) > 2)) {
    slot.audio.currentTime = Math.min(webTargetPosition(), Math.max(0, slot.audio.duration - 0.01));
    slot.lastSeekAt = Date.now();
    slot.audio.playbackRate = 1;
  } else {
    slot.audio.playbackRate = Math.abs(difference) < 0.1 ? 1 : difference > 0 ? 1.002 : 0.998;
  }
  slot.audio.volume = webVolume / 100;
  if ('mediaSession' in navigator) {
    navigator.mediaSession.playbackState = paused ? 'paused' : 'playing';
    try {
      navigator.mediaSession.setPositionState({ duration: slot.audio.duration,
        playbackRate: slot.audio.playbackRate, position: Math.min(slot.audio.currentTime, slot.audio.duration) });
    } catch {}
  }
  setWebNote(slot.mode === 'range'
    ? '필요한 구간을 받아 직접 재생해요. 전체 파일을 저장하지 않으므로 배경에서도 네트워크 연결이 필요해요.'
    : '직접 받아 듣고 있어요. 오래 잠갔을 때 멈추면 크롬의 배터리 사용량을 제한 없음으로 설정해 주세요.');
  return true;
}

function clampVolume(value) {
  const n = Number.isFinite(value) ? value : 60;
  return Math.round(Math.min(100, Math.max(0, n)));
}

/** 싱크 보정은 음수가 정상이다. 0.1초 단위로 반올림한다.
 *
 * 부동소수 누적을 막으려고 정수(밀리초)로 반올림해서 되돌린다. 0.1 을 그냥 더하면
 * `0.30000000000000004` 같은 값이 쌓여서 표시가 흔들리고 서버 검증에도 걸린다. */
function clampOffset(value) {
  const n = Number.isFinite(value) ? value : 0;
  const ms = Math.round(n * 1000 / (WEB_OFFSET_STEP * 1000)) * (WEB_OFFSET_STEP * 1000);
  const clamped = Math.min(WEB_OFFSET_LIMIT * 1000, Math.max(-WEB_OFFSET_LIMIT * 1000, ms));
  return Math.round(clamped) / 1000;
}

/* 부호 뜻을 글자로 못 박는다. `+0.3초` 만 보여 주면 그게 늦추는 건지 당기는 건지
 * 아무도 모르고, 실제로 툴팁은 "뒤로 미뤄요" 인데 계산은 앞당기고 있었다. */
function offsetLabel(value) {
  if (!value) return '딱 맞음';
  return value > 0
    ? `${value.toFixed(1)}초 늦춤`
    : `${Math.abs(value).toFixed(1)}초 당김`;
}

/** 봇 위치에 보정을 얹은 값. 웹 재생이 참고하는 유일한 시각이다.
 *
 * **양수 = 늦춘다** → 웹이 봇보다 앞서 들릴 때 쓰는 값이라, 더 **이른** 지점을 튼다.
 * 자막 싱크와 같은 규약이다.
 *
 * 서버가 준 0초 시각(`startedUtc`)이 있으면 그것으로 계산한다 (§31). 폴링으로 받은
 * "지금 몇 초"는 표본마다 흔들려서 곡이 바뀔 때마다 조금씩 다르게 맞았다.
 * 절대 시각은 곡이 바뀌어도 같은 식이라 **곡별 편차가 안 생긴다.**
 *
 * 보정은 두 겹이다. 서버 전역(`webSyncOffsetMs`)으로 큰 차이를 한 번에 잡고,
 * 개인(`webOffset`)이 사람마다 남는 차이를 다듬는다.
 */
function syncOffsetSeconds() {
  const state = store.get();
  const server = (state.schedule?.webSyncOffsetMs || 0) / 1000;
  /* **가상 재생 중에는 개인 보정을 안 쓴다.**
   *
   * 이 값의 목적은 "봇에서 나오는 소리와 내 브라우저 소리를 맞추는 것" 이다. 그런데 봇이
   * 음성에 없는 웹 재생기 모드에는 맞출 봇 소리가 자체가 없다 — 기준이 없는 보정값이다.
   *
   * 그대로 두면 더 나쁘다. 보정은 사람마다 최대 ±10초라, 각자 **다른 목표**를 따라가게 되어
   * "모두가 같은 곡 같은 위치" 가 깨진다. 기존 2초 보정은 나와 내 목표 사이만 맞출 뿐
   * 사람 사이 오차를 좁혀 주지 않는다. */
  if (state.player?.voiceConnected === false && state.settings?.webPlayerMode) return server;
  /* **같이보기 중에도 개인 보정은 그대로 쓴다** (§39).
   *
   * 한때 여기서 껐다가 되돌렸다. 논리는 그럴듯했다 — 보정이 사람마다 ±10초라 각자 다른
   * 지점을 본다는 것. 그런데 **거꾸로다.** 보정은 어긋나라고 있는 값이 아니라
   * 자기 기기가 밀린 만큼을 되돌려 결국 남들과 맞추라고 있는 값이다. 없애면 1초 밀린
   * 사람은 그 1초를 고칠 방법이 사라진다 — 같이보기에서 제일 아쉬운 사람이 손을 놓게 된다.
   *
   * 위의 가상 재생 예외는 성격이 다르다. 거기는 맞출 기준(봇 소리) 자체가 없어서 끈다. */
  return webOffset + server;
}

function webTargetPosition() {
  const startedAt = clock.startedAt();
  const raw = startedAt && !clock.paused && !clock.stopped
    ? (Date.now() - startedAt) / 1000
    : clock.position();
  const target = Math.max(0, raw - syncOffsetSeconds());
  /* **곡 길이를 넘어가지 않게 붙든다.**
   *
   * 목표 시각은 벽시계로 흐르는데 곡이 바뀐 사실은 서버가 알려 줘야 안다(최대 2초 늦다).
   * 그 사이 목표는 곡 끝을 지나 계속 커지고 재생은 끝에 멈춰 있으니 어긋남이 폭발한다 —
   * 그러면 곡이 넘어갈 때마다 `끝 너머로 seek + 재생` 이 걸리고, 끝난 플레이어에
   * 재생을 걸면 **처음부터 다시 튼다.** `clock.position()` 은 이미 같은 이유로 붙들고 있다. */
  return clock.duration > 0 ? Math.min(target, clock.duration) : target;
}

function buildWebPlayback() {
  buildDirectAudio();
  el.directSummary = h('summary', {}, '다운로드 · 기기 보관');
  el.directRows = h('div', {});
  el.directStatus = h('details', { class: 'direct-status', hidden: true, open: true }, el.directSummary,
    h('div', { class: 'muted' }, '서버 캐시와 이 기기에 받은 파일은 달라요. 기기 보관은 현재·다음 곡의 탭 메모리이며, 직접 받기를 끄거나 탭을 닫으면 비워져요.'), el.directRows);
  el.directBtn = h('button', { class: 'btn btn--sm btn--ghost', type: 'button', hidden: true,
    onClick: () => {
      directWanted = !directWanted;
      try { localStorage.setItem('macham.direct-stream', directWanted ? '1' : '0'); } catch {}
      syncWebNow(true);
      syncWebUi();
    },
  }, '🔊 직접 받기');
  el.directRetry = h('button', { class: 'btn btn--sm', type: 'button', hidden: true,
    onClick: () => {
      const slot = directSlots.find((candidate) => candidate.id === store.get().current?.id && candidate.ready);
      if (slot && directAllowed()) { webLocalPaused = false; slot.retryAt = 0; playDirect(slot); }
    },
  }, '직접 재생');
  el.videoBtn = bindAct(h('button', {
    class: 'btn btn--sm btn--ghost videobtn', type: 'button', 'aria-pressed': 'false',
    tip: '재생 카드에 유튜브 영상을 띄우고 같이 봐요. 소리도 영상에서 나요.',
  }, '🎬 영상으로 보기'), () => {
    if (videoJoined) { leaveVideo(); return; }
    const phase = watchPhase({
      watch: store.get().watch, meId: store.get().user?.id, joined: false, asked: watchAsked(),
    });
    // 이미 한 번 설명을 읽고 답한 사람에게 같은 시트를 또 내밀지 않는다.
    if (phase === 'start') confirmVideoStart(); else joinVideo();
  });

  el.webBtn = bindAct(h('button', {
    class: 'btn btn--sm btn--ghost webbtn', type: 'button', 'aria-pressed': 'false',
    tip: '이 브라우저에서도 같은 곡을 들어요. 나만 들리고 Discord 쪽은 그대로예요.',
  }, '🔊 웹에서 듣기'), toggleWebPlayback);

  el.webVol = h('input', {
    class: 'vol__range', type: 'range', min: '0', max: '100', value: String(webVolume),
    'aria-label': '내 볼륨 (나에게만 적용돼요)',
    onInput: () => {
      webVolume = clampVolume(Number(el.webVol.value));
      el.webVolLabel.textContent = `${webVolume}%`;
      try { ytPlayer?.setVolume(webVolume); } catch { /* 아직 준비 전 */ }
      directSlots.forEach((slot) => { slot.audio.volume = webVolume / 100; });
      prefSet('webVolume', String(webVolume));
    },
  });
  el.webVolLabel = h('span', { class: 'vol__label' }, `${webVolume}%`);
  el.webVolWrap = h('div', {
    class: 'vol vol--me', hidden: true,
    tip: '내 브라우저에서만 적용되는 볼륨이에요. 다른 사람에게는 영향이 없어요.',
  },
    h('span', { class: 'vol__tag' }, '🎧 내 볼륨(나만)'),
    el.webVol, el.webVolLabel);

  // 싱크 보정. 회선과 버퍼가 사람마다 달라 봇과 몇 초씩 어긋나는 걸 직접 맞춘다.
  el.webOffLabel = h('span', { class: 'sync__value' }, offsetLabel(webOffset));
  const bump = (delta) => bindAct(h('button', {
    class: 'btn btn--sm btn--ghost sync__btn', type: 'button',
    'aria-label': delta > 0 ? '웹 소리 늦추기' : '웹 소리 당기기',
    tip: delta > 0
      ? '웹이 봇보다 빨리 들릴 때. 0.1초씩 늦춰요.'
      : '웹이 봇보다 늦게 들릴 때. 0.1초씩 당겨요.',
  }, delta > 0 ? '＋' : '－'), () => setWebOffset(webOffset + delta));

  el.webSync = h('div', {
    class: 'sync', hidden: true,
    tip: '봇과 웹 소리가 어긋날 때 나만 쓰는 보정이에요. 계정에 저장돼서 다른 기기에서도 그대로예요.',
  },
    h('span', { class: 'sync__tag' }, '⏱ 싱크(나만)'),
    bump(-WEB_OFFSET_STEP), el.webOffLabel, bump(WEB_OFFSET_STEP),
    bindAct(h('button', {
      class: 'btn btn--sm btn--ghost sync__btn', type: 'button', tip: '보정을 0으로 되돌려요.',
    }, '↺'), () => setWebOffset(0)));

  el.webNote = h('div', { class: 'webnote', hidden: true, role: 'status' });

  // 숨긴 1×1 플레이어 둘. 화면에 안 보이지만 소리는 난다.
  el.webHost = h('div', { class: 'webhost', 'aria-hidden': 'true' },
    h('div', { id: 'macham-yt' }),
    h('div', { id: 'macham-sc' }));
  document.body.appendChild(el.webHost);

  /* 영상 위에 얹는 안내막 (§39).
   *
   * 영상은 `body` 밑 fixed 라 카드 안 요소로는 못 덮는다. 그래서 같은 방식으로 하나 더
   * 띄우고 `placeVideo` 가 둘을 같이 옮긴다. 멈춘 영상이 아무 설명 없이 얼어 있으면
   * 고장으로 보이는데, 실제로는 봇이 음성에서 빠졌거나 누가 일시정지한 것이다. */
  el.videoVeil = h('div', { class: 'videochrome__veil', hidden: true });
  el.videoCount = h('span', { class: 'videochrome__count' });
  /* **크기는 영상 모서리를 끌어서 바꾼다.**
   *
   * 처음에는 안내막 안에 슬라이더를 뒀는데, 안내막은 영상 자리를 rAF 로 쫓아간다.
   * 그래서 슬라이더를 끌면 → 영상이 커지고 → 안내막이 따라 움직이고 →
   * **슬라이더가 손가락 밑에서 빠져나갔다.** 컨트롤이 도망다니는 꼴이었다.
   *
   * 창 크기 조절과 같은 어법으로 바꾼다. 끄는 대상이 곧 크기가 바뀌는 대상이라
   * 도망갈 것이 없다. 영상은 가운데 정렬이라 한쪽을 dx 만큼 끌면 폭은 2·dx 만큼 변한다.
   *
   * 키보드로도 된다 — 패널 분할선(`buildDivider`)과 같은 `role=separator` 규약이다. */
  el.videoSizeLabel = h('span', { class: 'videosize__readout' });
  const grip = (side) => h('div', {
    class: `videogrip videogrip--${side}`,
    role: 'separator', tabindex: '0',
    'aria-orientation': 'vertical',
    'aria-label': '영상 크기',
    'aria-valuemin': String(VIDEO_W_MIN),
    'aria-valuemax': String(VIDEO_W_MAX),
    onPointerdown: (event) => startVideoResize(event, side),
    onKeydown: (event) => {
      const step = event.shiftKey ? 10 : 2;
      if (event.key === 'ArrowRight' || event.key === 'ArrowUp') { event.preventDefault(); nudgeVideoWidth(step); }
      else if (event.key === 'ArrowLeft' || event.key === 'ArrowDown') { event.preventDefault(); nudgeVideoWidth(-step); }
      else if (event.key === 'Home') { event.preventDefault(); setVideoWidth(VIDEO_W_DEFAULT); }
    },
  });
  el.videoGrips = ['w', 'e'].map(grip);

  /* **자막 켜고 끄기.**
   *
   * 영상 자체는 `pointer-events: none` 이라 유튜브의 CC 버튼을 누를 수 없다 — 그건
   * 일부러 그렇게 뒀다(유튜브 컨트롤로 되감으면 그 사람만 어긋난다). 그래서 자막이
   * 켜진 채로 뜨면 **끌 방법이 아예 없었다.** 우리 안내막에 토글을 단다.
   *
   * 기본은 꺼짐이다. 보는 사람이 원해서 켠 게 아니라 계정 설정이나 영상 쪽 강제 자막으로
   * 켜지는 경우가 대부분이라, 켜진 채로 시작하면 '왜 이게 떠 있지' 가 된다. */
  el.videoCcBtn = h('button', {
    class: 'iconbtn videocc', type: 'button',
    'aria-pressed': 'false',
    onClick: () => { wakeVideoChrome(); setVideoCaptions(!videoCaptionsOn()); },
  }, 'CC');

  el.videoChrome = h('div', { class: 'videochrome', hidden: true },
    el.videoVeil, el.videoCount, el.videoCcBtn, el.videoSizeLabel, ...el.videoGrips);
  document.body.appendChild(el.videoChrome);
  bindVideoChromeIdle();

  /* **떠날 때 끄되, 돌아오면 되살린다.**
   *
   * `pagehide` 에서 소리와 **동기화 루프를 같이** 껐는데 되살리는 짝이 없었다. 화면을
   * 껐다 켜면 소리는 렌더가 다시 물어 살아나지만 `webTimer` 는 영영 안 돌아온다 —
   * 그때부터 위치 보정도, 다음 곡 준비도, `멈춤` 감시도 죽은 채로 남는다.
   * `startWebLoop` 를 부르는 곳이 켜기 토글 안뿐이라 그랬다. */
  /* **뒤로 물러나는 것과 정말 떠나는 것을 갈라야 한다.**
   *
   * `pagehide` 는 둘 다에서 발화한다 — 홈 화면으로 나갈 때(설치형 앱)와 탭을 닫거나
   * 다른 데로 옮겨 갈 때. 그런데 여기서는 구분 없이 `stopVideoQuietly()` 를 불러
   * **우리가 직접 소리를 껐다.** 브라우저가 재워서 멈춘 게 아니라 우리가 끈 것이다.
   * v4.55·v4.57 이 백그라운드 재생을 손봤지만 이 줄은 그대로 남아 있어서, 무엇을
   * 얹든 홈 화면으로 나가는 순간 확정적으로 멎었다.
   *
   * 표준이 그 둘을 갈라 준다 — `persisted` 가 참이면 페이지가 살아 있는 채로
   * 잠시 치워지는 것이라(뒤로 가기 캐시) 돌아올 수 있다. 그때는 **동기화 루프만**
   * 끊는다(배터리·네트워크). 소리는 그대로 둔다.
   *
   * 정말 떠나는 것이면 예전처럼 소리까지 끈다 — 안 그러면 탭을 닫았는데 소리가
   * 남는다. 돌아오는 짝은 아래 `resumeWebIfNeeded` 가 이미 하고 있다. */
  window.addEventListener('pagehide', (event) => {
    /* **물러나는 것과 정말 떠나는 것은 다르다.**
     *
     * `persisted` 가 참이면 페이지가 살아 있는 채로 잠시 치워지는 것이다(뒤로 가기 캐시,
     * 설치형 앱을 홈 화면으로 밀어낸 경우). 돌아올 수 있으므로 **아무것도 건드리지 않는다.**
     *
     * 처음엔 여기서 동기화 루프만 꺼 두려 했는데, 그러면 **곡이 안 넘어간다** —
     * 다음 곡을 물어다 `loadVideoById` 로 갈아 끼우는 게 바로 그 루프다(1.5초 간격).
     * 배터리는 브라우저가 알아서 조인다. 우리가 미리 끊으면 백그라운드 재생 자체가
     * 한 곡짜리가 된다.
     *
     * 정말 떠나는 것이면 예전처럼 소리까지 끈다 — 안 그러면 탭을 닫았는데 소리가 남는다. */
    if (event.persisted) return;
    stopWebPlayback();
  });
  const resumeWebIfNeeded = () => {
    if (!webOn || document.hidden) return;
    if (!webTimer) startWebLoop();
    reportWebListening(true);   // 그동안 소켓이 끊겼다면 명단에서 빠져 있다
    syncWebNow(true);
  };
  window.addEventListener('pageshow', resumeWebIfNeeded);
  document.addEventListener('visibilitychange', resumeWebIfNeeded);
}

/* ═══════════════════════ 같이보기 · 영상 오버레이 (§39) ═══════════════════════
 *
 * **iframe 을 카드 안으로 옮기면 안 된다.** 부모가 바뀌는 순간 브라우저가 문서를 다시
 * 불러와 재생이 처음으로 돌아간다. 그리고 이 저장소에서는 그게 이론이 아니다 —
 * `renderDock` 이 `clear(el.dock)` 로 카드를 통째로 떼었다 붙이고, 배치를 바꿀 때마다
 * `homePanel` 이 옮긴다. 카드 안에 심으면 배치 전환 한 번에 무너진다.
 *
 * 그래서 **옮기지 않고 덮는다.** `.webhost` 는 지금처럼 body 밑에 fixed 로 두고,
 * 카드 안 자리(`el.nowArtWrap`)의 좌표에 맞춰 크기와 위치만 옮긴다. 화면상으로는
 * 카드 안에 있는 것처럼 보이는데 DOM 은 한 번도 안 건드린다.
 */

/** 지금 내가 영상으로 보고 있는가. 서버 명단의 거울이다. */
let videoJoined = false;
/** 영상 자리를 따라다니는 rAF. 영상 모드일 때만 돈다. */
let videoRaf = 0;
/** 마지막으로 쓴 좌표. 같은 값을 다시 쓰면 레이아웃이 헛되이 무효화된다. */
let videoBoxKey = '';
/* 마지막으로 `setSize` 에 넘긴 크기. 좌표가 아니라 **크기**만 담는다 — 스크롤 중에도
 * 크기는 안 바뀌므로, 이 값이 iframe 재배치를 초당 60번에서 0번으로 줄인다. */
let videoSizeKey = '';
/** 크기 슬라이더를 끄는 중인가. 그동안 안내막을 얼려 둔다. */
let videoSizeDragging = false;

/** 이번 방문에 이미 답한 판 id. 계정이 아니라 **탭 수명**으로 기억한다 —
 *  "거절했다" 가 다른 기기까지 따라다니면 안 된다. */
function watchAsked() {
  try { return sessionStorage.getItem(`macham.watchAsked.${ctx.guildId}`) || ''; } catch { return ''; }
}
function setWatchAsked(id) {
  try { sessionStorage.setItem(`macham.watchAsked.${ctx.guildId}`, id || ''); } catch { /* 시크릿 모드 */ }
}

/** 초대 시트가 열려 있는 동안 또 열리지 않게. */
let videoSheetOpen = false;
/** 들어오기 전에 이미 웹으로 듣고 있었나. 나갈 때 그대로 되돌리려고 기억한다. */
let webWasOnBeforeVideo = false;

/* 지금 무엇을 보여 줄 국면인가 (§39).
 *
 * **이 함수 하나가 이 기능의 판정 전부다.** 팝업 중복·늦은 합류·거절 후 재합류·
 * 탭 두 개가 전부 여기서 갈린다. 그래서 자가검사도 여기에 건다. */
function watchPhase({ watch, meId, joined, asked }) {
  const on = !!(watch && watch.on);
  if (!on) return 'start';
  if (joined) return 'watching';
  const me = String(meId || '');
  const watchers = (watch.watchers || []).map(String);
  // 다른 탭이 이미 보고 있다. 나에게 다시 물어보면 이상하다.
  if (me && watchers.includes(me)) return 'rejoin';
  // 이미 답한 판이면 안 묻는다. 버튼으로는 언제든 합류할 수 있다.
  if (asked && String(asked) === String(watch.id)) return 'rejoin';
  return 'invite';
}

/* 영상 크기 (§40).
 *
 * **폭이 기준이다.** 처음엔 높이 상한(vh)만 조절했는데, 넓은 화면에서는 카드 폭이 먼저
 * 걸려서 "크게" 를 눌러도 아무 일도 안 일어났다(실측: 458px 그대로). 사람이 보기에
 * 고장이다. 그래서 카드 폭의 몇 %를 쓸지로 바꿨다.
 *
 * 마지막 단계는 카드 좌우 여백까지 밀어내 **가장자리까지** 채운다. 그래야 "제일 크게" 가
 * 실제로 제일 크다. 높이는 16:9 를 지키되 화면을 넘지 않게 상한을 같이 둔다.
 */
/* 영상 폭(카드 대비 %). 단계가 아니라 **연속값**이다 — 창 크기 조절처럼 원하는 만큼.
 * 100% 를 넘으면 카드 여백까지 밀어내 가장자리를 채운다(`--video-bleed`). */
const VIDEO_W_MIN = 40;
const VIDEO_W_MAX = 112;
const VIDEO_W_DEFAULT = 80;
/** 이 값을 넘으면 카드 여백을 밀어낸다. */
const VIDEO_W_BLEED_FROM = 100;

/** 자막을 켜 둘 것인가. 기본은 꺼짐. */
function videoCaptionsOn() {
  return prefGet('videoCaptions') === '1';
}

function setVideoCaptions(on) {
  prefSet('videoCaptions', on ? '1' : null);   // 꺼짐이 기본이라 끌 때는 지운다
  applyVideoCaptions();
}

/** 지금 설정을 실제 플레이어에 건다. 곡이 바뀌어도 다시 불러야 한다. */
function applyVideoCaptions() {
  const on = videoCaptionsOn();
  if (el.videoCcBtn) {
    el.videoCcBtn.setAttribute('aria-pressed', String(on));
    el.videoCcBtn.dataset.on = on ? '1' : '0';
    el.videoCcBtn.dataset.tip = on ? '자막을 꺼요' : '자막을 켜요';
  }
  if (!ytPlayer || !ytReady) return;
  /* 유튜브 IFrame API 는 자막을 **모듈**로 다룬다. `captions` 와 `cc` 두 이름이
   * 플레이어 버전에 따라 갈려서 둘 다 건드린다. 없는 모듈을 내리면 조용히 무시된다. */
  for (const mod of ['captions', 'cc']) {
    try { on ? ytPlayer.loadModule(mod) : ytPlayer.unloadModule(mod); } catch { /* 무시 */ }
  }
}

function videoWidthPct() {
  const raw = Number(prefGet('videoWidth'));
  return Number.isFinite(raw) && raw >= VIDEO_W_MIN && raw <= VIDEO_W_MAX ? raw : VIDEO_W_DEFAULT;
}

/* **가만두면 사라진다.**
 *
 * 영상 위에 무언가 계속 떠 있으면 그게 곧 방해다. 마우스를 움직이면 나타나고,
 * 잠시 안 건드리면 사라진다 — 영상 플레이어의 보통 어법이다.
 *
 * `pointermove` 를 안내막에 못 건다: 안내막은 `pointer-events: none` 이라
 * 이벤트가 안 온다(그게 유튜브 컨트롤을 막는 수단이다). 그래서 문서에서 듣고
 * 좌표가 영상 안인지 본다. */
const VIDEO_CHROME_IDLE_MS = 2000;
let videoChromeIdleTimer = 0;

function wakeVideoChrome() {
  if (!el.videoChrome) return;
  el.videoChrome.dataset.idle = '0';
  clearTimeout(videoChromeIdleTimer);
  videoChromeIdleTimer = setTimeout(() => {
    // 끄는 중에는 안 숨긴다. 손이 올라가 있는데 사라지면 당황스럽다.
    if (videoSizeDragging) { wakeVideoChrome(); return; }
    if (el.videoChrome) el.videoChrome.dataset.idle = '1';
  }, VIDEO_CHROME_IDLE_MS);
}

function bindVideoChromeIdle() {
  document.addEventListener('pointermove', (event) => {
    if (!videoShowing() || !el.videoChrome || el.videoChrome.hidden) return;
    const box = el.videoChrome.getBoundingClientRect();
    const inside = event.clientX >= box.left && event.clientX <= box.right
      && event.clientY >= box.top && event.clientY <= box.bottom;
    if (inside) wakeVideoChrome();
  }, { passive: true });
  // 키보드로 그립에 들어와도 보여야 한다.
  document.addEventListener('focusin', (event) => {
    if (el.videoChrome?.contains(event.target)) wakeVideoChrome();
  });
}

function applyVideoSize() {
  const pct = videoWidthPct();
  const root = document.documentElement.style;
  root.setProperty('--video-w', `${pct}%`);
  /* **여백 밀어내기를 연속으로 준다.**
   *
   * 예전에는 100% 를 넘는 순간 `var(--sp-4)` 가 통째로 붙어서 끄는 도중 폭이 36px
   * **한 번에 튀었다.** 단계형(작게/보통/크게/꽉 차게)일 때는 어차피 계단이라 티가
   * 안 났는데, 연속으로 끌게 되니 그 계단이 그대로 손에 걸린다.
   * 100%→최대 구간에 걸쳐 0 에서 최대치까지 고르게 늘린다. */
  const over = Math.max(0, pct - VIDEO_W_BLEED_FROM) / (VIDEO_W_MAX - VIDEO_W_BLEED_FROM);
  root.setProperty('--video-bleed', `calc(${over.toFixed(3)} * var(--sp-4))`);
  /* **가운데로 세운다.** 넘치는 크기도 좌우로 똑같이 밀어내므로 그것도 가운데다.
   * 예전에 `margin-inline: auto` 를 빼는 바람에 작은 크기에서 왼쪽에 붙어 있었다. */
  root.setProperty('--video-margin', over > 0 ? `calc(-${over.toFixed(3)} * var(--sp-4))` : 'auto');
  if (el.videoSizeLabel) el.videoSizeLabel.textContent = `${Math.round(pct)}%`;
  for (const g of el.videoGrips || []) g.setAttribute('aria-valuenow', String(Math.round(pct)));
}

function setVideoWidth(pct) {
  const next = Math.min(VIDEO_W_MAX, Math.max(VIDEO_W_MIN, Math.round(pct)));
  if (next === videoWidthPct()) return;
  prefSet('videoWidth', String(next));
  applyVideoSize();
}

function nudgeVideoWidth(delta) {
  wakeVideoChrome();
  setVideoWidth(videoWidthPct() + delta);
}

/** 모서리를 끌어 크기를 바꾼다. 영상이 가운데라 한쪽을 dx 끌면 폭은 2·dx 변한다. */
function startVideoResize(event, side) {
  if (event.button !== 0) return;
  const slot = el.nowArtWrap;
  if (!slot) return;
  event.preventDefault();
  const startX = event.clientX;
  const startW = slot.getBoundingClientRect().width;
  const startPct = videoWidthPct();
  /* **지금 상태로 눈금을 잡는다.** `--video-w` 의 `%` 는 카드가 아니라 자리표시자의
   * 컨테이닝 블록 기준으로 풀린다(안쪽 패딩만큼 좁다). 그 폭을 따로 재려 하면
   * 어느 요소가 기준인지 계속 맞춰야 하고, 배치가 바뀌면 또 틀어진다.
   * 지금 폭이 곧 지금 %이므로 그 둘의 비를 쓰면 컨테이너를 몰라도 정확하다. */
  const pctPerPx = startPct / Math.max(1, startW);
  videoSizeDragging = true;
  document.body.dataset.resizing = 'col';
  const dir = side === 'e' ? 1 : -1;
  const move = (e) => {
    wakeVideoChrome();
    // 가운데 정렬이라 한쪽을 dx 끌면 폭은 2·dx 변한다.
    setVideoWidth(startPct + dir * (e.clientX - startX) * 2 * pctPerPx);
  };
  const done = () => {
    document.removeEventListener('pointermove', move);
    document.removeEventListener('pointerup', done);
    document.removeEventListener('pointercancel', done);
    videoSizeDragging = false;
    delete document.body.dataset.resizing;
    videoBoxKey = '';   // 얼어 있는 동안 건너뛴 자리를 다시 계산한다
    placeVideo();
  };
  document.addEventListener('pointermove', move);
  document.addEventListener('pointerup', done);
  document.addEventListener('pointercancel', done);
}

/** 지금 곡이 라이브인가 (§40). 라이브의 "지금" 은 계산한 위치가 아니라 **맨 끝**이다. */
function currentIsLive(track) {
  const t = track || store.get().current?.track;
  return !!(t && t.isLive);
}

/** 이 곡을 영상으로 보여 줄 수 있는가. 사운드클라우드에는 보여 줄 영상이 없다. */
function videoShowing() {
  if (!videoJoined) return false;
  const source = webSourceOf(store.get().current?.track);
  return !!source && source.kind === 'yt';
}

/** 조상들의 `overflow` 클립을 전부 교차한 "실제로 보이는" 사각형. */
function visibleRect(node) {
  let rect = node.getBoundingClientRect();
  let parent = node.parentElement;
  while (parent && parent !== document.body) {
    const style = getComputedStyle(parent);
    if (style.overflow !== 'visible' || style.overflowX !== 'visible' || style.overflowY !== 'visible') {
      rect = intersectRect(rect, parent.getBoundingClientRect());
      if (!rect) return null;
    }
    parent = parent.parentElement;
  }
  return rect;
}

/** 두 사각형의 교집합. 안 겹치면 `null`. */
function intersectRect(a, b) {
  const left = Math.max(a.left, b.left);
  const top = Math.max(a.top, b.top);
  const right = Math.min(a.right, b.right);
  const bottom = Math.min(a.bottom, b.bottom);
  if (right <= left || bottom <= top) return null;
  return { left, top, right, bottom, width: right - left, height: bottom - top };
}

/** 전체 상자 대비 보이는 부분만 남기는 `clip-path`. 안 잘리면 `none`. */
function insetPath(full, clip) {
  const top = Math.max(0, Math.round(clip.top - full.top));
  const right = Math.max(0, Math.round(full.right - clip.right));
  const bottom = Math.max(0, Math.round(full.bottom - clip.bottom));
  const left = Math.max(0, Math.round(clip.left - full.left));
  if (!top && !right && !bottom && !left) return 'none';
  return `inset(${top}px ${right}px ${bottom}px ${left}px)`;
}

/* 오버레이만 접는다. **카드 배치는 안 건드린다.**
 *
 * 이 구분이 이 파일에서 제일 중요하다. 예전에는 하나였고, 그래서 스크롤이 다음 고리를
 * 돌았다 — 가려짐 → 카드까지 원래대로 → 자리가 작아져 다시 다 보임 → 영상 켬 →
 * 16:9 로 커져 화면 밖으로 나감 → 가려짐. **60fps 로 켜졌다 꺼졌다 했다.**
 * 2단에서 스크롤을 내리면 눈에 보일 만큼 심했다(실측: 표본 14곳 중 10곳이 두 상태에서
 * 서로 반대로 판정했다).
 *
 * 규칙: **카드 배치는 `videoShowing()` 만 따른다.** 그건 스크롤과 무관하므로 고리가 없다.
 * 스크롤에 따라 변하는 것은 오버레이의 좌표와 클립뿐이다. */
function collapseVideoOverlay() {
  if (!el.webHost) return;
  if (el.webHost.dataset.video === '1') delete el.webHost.dataset.video;
  el.webHost.style.cssText = '';
  videoBoxKey = '';
  videoSizeKey = '';
  if (el.videoChrome) { el.videoChrome.hidden = true; el.videoChrome.style.cssText = ''; }
}

/** 영상 모드에서 완전히 나온다. 카드도 원래 배치로 되돌린다. */
function hideVideoBox() {
  collapseVideoOverlay();
  if (el.nowCard && el.nowCard.dataset.video === '1') delete el.nowCard.dataset.video;
}

/** 자리표시자 좌표에 영상 상자를 맞춘다. 보이지 않으면 접는다. */
function placeVideo() {
  const slot = el.nowArtWrap;
  if (!videoShowing() || !slot || !slot.isConnected || slot.offsetParent === null) {
    hideVideoBox();
    return;
  }
  /* **카드 배치가 먼저다.** 스크롤과 무관한 `videoShowing()` 만 보고 정한다
   * (`collapseVideoOverlay` 주석의 고리를 끊는 자리). 자리 크기를 재기 전에 해야 한다 —
   * 영상 배치가 아닌 상태에서 잰 자리는 작은 앨범아트라 항상 "너무 작다" 로 판정된다. */
  if (el.nowCard.dataset.video !== '1') el.nowCard.dataset.video = '1';

  const full = slot.getBoundingClientRect();
  /* 자리 자체가 영상이라고 하기 어려울 만큼 작으면 오버레이만 접는다.
   * **보이는 부분이 아니라 자리 크기로 판단한다** — 보이는 부분으로 재면 스크롤이
   * 판정을 흔들고, 그게 앞서 말한 고리였다. 자리 크기는 스크롤과 무관하다. */
  if (full.width < 80 || full.height < 45) { collapseVideoOverlay(); return; }

  /* 가려진 만큼은 `clip-path` 로 잘라 낸다. 영상이 줄어드는 게 아니라 **잘리는** 것이라
   * 임계값이 필요 없다 — 끝까지 매끄럽게 사라진다. 완전히 벗어나면 접는다. */
  const clip = visibleRect(slot);
  if (!clip) { collapseVideoOverlay(); return; }

  const key = [full.left, full.top, full.width, full.height, clip.top, clip.bottom, clip.left, clip.right]
    .map((n) => Math.round(n)).join(',');
  if (key === videoBoxKey) return;
  videoBoxKey = key;

  el.webHost.dataset.video = '1';
  el.webHost.style.left = `${Math.round(full.left)}px`;
  el.webHost.style.top = `${Math.round(full.top)}px`;
  el.webHost.style.width = `${Math.round(full.width)}px`;
  el.webHost.style.height = `${Math.round(full.height)}px`;
  el.webHost.style.clipPath = insetPath(full, clip);
  /* 안내막도 같은 자리로. 영상 위에 정확히 겹쳐야 한다.
   *
   * **단, 크기 슬라이더를 끄는 동안은 얼린다.** 안내막은 영상 자리를 rAF 로 쫓아가는데,
   * 그 안에 크기 슬라이더가 들어 있다. 그래서 슬라이더를 끌면 → 영상이 커지고 →
   * 안내막이 따라 움직이고 → **슬라이더가 손가락 밑에서 빠져나갔다.** 끄는 내내
   * 컨트롤이 도망다니는 꼴이었다.
   *
   * 영상은 그대로 실시간으로 커진다(미리보기는 살아 있다). 손을 뗄 때 안내막을
   * 새 자리로 옮긴다. */
  if (el.videoChrome && !videoSizeDragging) {
    el.videoChrome.hidden = false;
    el.videoChrome.style.left = el.webHost.style.left;
    el.videoChrome.style.top = el.webHost.style.top;
    el.videoChrome.style.width = el.webHost.style.width;
    el.videoChrome.style.height = el.webHost.style.height;
    el.videoChrome.style.clipPath = el.webHost.style.clipPath;
    paintVideoChrome();
  }
  /* 1×1 로 만들어진 플레이어라 iframe 에게도 커졌다고 알려 준다.
   *
   * **크기가 실제로 바뀔 때만 부른다.** 위 `key` 에는 좌표가 들어 있어서 스크롤하는 동안
   * 매 프레임 바뀐다. 그대로 두면 크기가 그대로인데도 `setSize` 를 초당 60번 부르게 되고,
   * 그때마다 iframe 이 다시 배치된다 — 그 자체로 영상이 깜빡인다. */
  const sizeKey = `${Math.round(full.width)}x${Math.round(full.height)}`;
  if (sizeKey !== videoSizeKey) {
    videoSizeKey = sizeKey;
    try { ytPlayer?.setSize?.(Math.round(full.width), Math.round(full.height)); } catch { /* 아직 준비 전 */ }
  }
}

/** 지금 무엇을 알려야 하나. 멈춰 있으면 그 이유를 말한다. */
function paintVideoChrome() {
  if (!el.videoVeil) return;
  const state = store.get();
  const count = state.watch?.count || 0;
  el.videoCount.textContent = count > 1 ? `🎬 ${count}명이 같이 보는 중` : '🎬 같이 보는 중';

  let note = '';
  if (clock.stopped) note = '멈춤 · 봇이 음성 채널에 없어요';
  else if (state.player?.isPaused) note = '⏸ 일시정지';
  el.videoVeil.textContent = note;
  el.videoVeil.hidden = !note;
}

/* 위치를 rAF 로 따라간다.
 *
 * 이벤트로 잡으려면 배치 전환·창 크기·패널 드래그·스플리터·스테이지 스크롤·채팅 스크롤·
 * 드로어 전환… 최소 여덟 곳을 걸어야 하고, 그러면 **반드시 하나를 빠뜨린다.** 빠뜨린
 * 자리에서 영상이 엉뚱한 데 남는다. 숨은 탭에서는 브라우저가 알아서 멈추고, 값이 안 바뀌면
 * 좌표를 다시 쓰지도 않아서 비용은 rect 읽기 하나뿐이다. */
function startVideoLoop() {
  if (videoRaf) return;
  const step = () => {
    videoRaf = 0;
    if (!videoJoined) { hideVideoBox(); return; }
    placeVideo();
    videoRaf = requestAnimationFrame(step);
  };
  videoRaf = requestAnimationFrame(step);
}

function stopVideoLoop() {
  if (videoRaf) cancelAnimationFrame(videoRaf);
  videoRaf = 0;
  hideVideoBox();
}

/** 들어가고 나가는 실제 동작. 소리는 `웹에서 듣기` 와 **같은 플레이어**를 쓴다. */
async function joinVideo() {
  if (videoJoined) return;
  // 영상 모드는 "디스코드로는 안 듣는다" 는 뜻이다(사용자 결정). 그래서 묻지 않고
  // 웹에서 듣기를 켠다 — 자동재생 제스처·리스너 보고·싱크 루프를 그 경로가 이미 다 한다.
  webWasOnBeforeVideo = webOn;
  videoJoined = true;
  stopDirect();
  if (webOn) syncWebNow(true);
  // 처음 켤 때 한 번 보여 준다 — 크기를 바꿀 수 있다는 걸 알려야 한다. 곧 사라진다.
  wakeVideoChrome();
  startVideoLoop();
  syncVideoUi();
  if (!webOn) await toggleWebPlayback();
  try { ytPlayer?.unMute?.(); ytPlayer?.setVolume?.(webVolume); } catch { /* 아직 준비 전 */ }

  const ok = await call(() => api('/watch', { body: { on: true } }));
  if (!ok) {
    // 서버가 거절했다(권한 등). 화면도 정확히 되돌린다.
    videoJoined = false;
    stopVideoLoop();
    if (!webWasOnBeforeVideo && webOn) toggleWebPlayback();
    syncVideoUi();
    return;
  }
  toast('영상으로 같이 봐요. 소리도 영상에서 나요.', 'ok');
}

function leaveVideo() {
  if (!videoJoined) return;
  videoJoined = false;
  stopVideoLoop();
  syncVideoUi();
  api('/watch', { body: { on: false } }).catch(() => { /* 조용히 */ });
  // 들어오기 전 상태 그대로 되돌린다. 원래 듣고 있었으면 소리는 계속 난다.
  if (!webWasOnBeforeVideo && webOn) toggleWebPlayback();
}

/** 켜는 사람이 한 번 확인받는다. 무엇이 바뀌는지 먼저 말한다. */
async function confirmVideoStart() {
  const inVoice = (store.get().presence?.listening || [])
    .map(String)
    .includes(String(store.get().user?.id || ''));
  const lines = [
    '재생 카드에 유튜브 영상이 뜨고, 소리도 영상에서 나요.',
    '다른 분들께 "같이 볼래요?" 가 뜨고, 수락한 사람만 바뀌어요.',
    // 해당되는 사람에게만 말한다. 아닌 사람에게는 헛소리다.
    inVoice ? '지금 디스코드 음성에도 계세요. 소리가 겹치니 그쪽을 줄여 주세요.' : null,
    '사운드클라우드 곡에는 영상이 없어요. 그때는 앨범 아트로 돌아가요.',
  ].filter(Boolean);
  const ok = await sheet({
    title: '🎬 다 같이 영상으로 볼까요?',
    body: h('ul', { class: 'bullets' }, ...lines.map((line) => h('li', null, line))),
    dismissValue: false,
    actions: [
      { label: '그만둘게요', kind: 'ghost', value: false },
      { label: '같이 보기 시작', kind: 'primary', value: true, autofocus: true },
    ],
  }).result;
  if (ok) await joinVideo();
}

/** 이미 도는 판에 초대한다. **한 판에 한 번만** 뜬다. */
async function offerVideo(watch) {
  if (videoSheetOpen) return;
  videoSheetOpen = true;
  // **시트를 기다리기 전에** 물어봤다고 적는다. `renderNow` 는 WS 프레임마다 도는데,
  // 기다리는 사이에 한 번 더 돌면 두 번째 시트가 열린다.
  setWatchAsked(watch.id);
  const who = watch.startedByDisplay || '누군가';
  try {
    const ok = await sheet({
      title: '🎬 같이 볼까요?',
      desc: `${who}님이 지금 영상으로 보고 있어요.`,
      body: h('ul', { class: 'bullets' },
        h('li', null, '수락하면 같은 자리에서 같은 영상이 재생돼요.'),
        h('li', null, '소리는 영상에서 나요.'),
        h('li', null, '안 해도 지금 듣던 소리는 그대로예요.')),
      dismissValue: false,
      actions: [
        { label: '소리만 들을게요', kind: 'ghost', value: false },
        { label: '같이 보기', kind: 'primary', value: true, autofocus: true },
      ],
    }).result;
    if (ok) await joinVideo();
  } finally {
    videoSheetOpen = false;
    // 답한 순간 버튼을 다시 그린다. 다음 WS 프레임까지 기다리면 라벨은 바뀌었는데
    // 강조는 안 바뀐 어중간한 모습으로 몇 초 남는다(실제로 그랬다).
    syncVideoUi();
  }
}

/** 버튼 모양을 지금 국면에 맞춘다. */
function syncVideoUi() {
  if (!el.videoBtn) return;
  const state = store.get();
  /* 보는 중인데 영상이 안 나오는 곡이면 **이유를 말한다.**
   * 아무 설명 없이 아트로 돌아가면 고장으로 보인다. 판은 그대로 두고 다음 곡에 다시 뜬다. */
  if (videoJoined && state.current && !videoShowing()) {
    const source = webSourceOf(state.current.track);
    setWebNote(source && source.kind === 'sc'
      ? '이 곡은 사운드클라우드라 영상이 없어요. 다음 유튜브 곡부터 다시 보여드려요.'
      : '이 곡은 영상으로 보여드릴 수 없어요. 다음 곡부터 다시 따라갈게요.');
  }
  const phase = watchPhase({
    watch: state.watch, meId: state.user?.id, joined: videoJoined, asked: watchAsked(),
  });
  const label = { watching: '🎬 같이 보는 중', rejoin: '🎬 같이 보기', invite: '🎬 같이 보기' }[phase]
    || '🎬 영상으로 보기';
  el.videoBtn.textContent = label;
  el.videoBtn.setAttribute('aria-pressed', String(videoJoined));
  el.videoBtn.classList.toggle('btn--primary', phase === 'watching' || phase === 'rejoin');
  // 시작만 권한을 본다. 이미 도는 판에 합류하는 것은 누구나 된다 — 서버도 그렇게 판정한다.
  const needsPermission = phase === 'start';
  setLock(el.videoBtn, needsPermission && !can('playback'), lockReason('playback'));
  el.videoBtn.hidden = !!webBlocked;
}

/** 서버가 알려 준 판을 화면에 반영한다. WS 와 `/state/hot` 이 같은 모양을 준다. */
function applyWatchState(watch) {
  store.patch({ watch: watch || null });
  const state = store.get();
  // 서버 명단에서 내가 빠졌으면(다른 기기에서 나갔거나 판이 끝났다) 화면도 접는다.
  const me = String(state.user?.id || '');
  const watchers = ((watch && watch.watchers) || []).map(String);
  if (videoJoined && me && !watchers.includes(me)) {
    videoJoined = false;
    stopVideoLoop();
  }
  syncVideoUi();
  const phase = watchPhase({
    watch, meId: state.user?.id, joined: videoJoined, asked: watchAsked(),
  });
  if (phase === 'invite') offerVideo(watch);
}

function setWebOffset(next) {
  webOffset = clampOffset(next);
  el.webOffLabel.textContent = offsetLabel(webOffset);
  prefSet('webOffset', String(webOffset));
  // 바로 체감되게 지금 위치를 다시 맞춘다. 다음 틱을 기다리면 조정한 티가 안 난다.
  seekWebTo(webTargetPosition());
}

/** 외부 스크립트라 실패할 수 있다. 실패하면 이유를 남기고 토글을 잠근다. */
function loadYouTubeApi() {
  if (ytApiPromise) return ytApiPromise;
  ytApiPromise = new Promise((resolve, reject) => {
    if (window.YT && window.YT.Player) { resolve(window.YT); return; }
    const timer = setTimeout(() => reject(new Error('유튜브 플레이어가 12초 안에 응답하지 않았어요.')), 12000);
    const previous = window.onYouTubeIframeAPIReady;
    window.onYouTubeIframeAPIReady = () => {
      clearTimeout(timer);
      try { previous?.(); } catch { /* 남의 콜백은 남의 사정 */ }
      resolve(window.YT);
    };
    const script = document.createElement('script');
    script.src = 'https://www.youtube.com/iframe_api';
    script.async = true;
    script.onerror = () => {
      clearTimeout(timer);
      reject(new Error('유튜브 스크립트를 불러오지 못했어요. 네트워크나 차단 확장 프로그램을 확인해 주세요.'));
    };
    document.head.appendChild(script);
  });
  return ytApiPromise;
}

function createYtPlayer() {
  return new Promise((resolve, reject) => {
    if (ytPlayer) { resolve(ytPlayer); return; }
    try {
      ytPlayer = new window.YT.Player('macham-yt', {
        height: '1', width: '1',
        // `cc_load_policy: 0` — 영상이 강제로 자막을 켜는 것을 막는다. 그래도 계정
        //  기본값으로 켜지는 경우가 있어서, 준비되면 아래에서 모듈째로 내린다.
        playerVars: {
          autoplay: 0, controls: 0, disablekb: 1, playsinline: 1, rel: 0,
          cc_load_policy: 0, origin: location.origin,
        },
        events: {
          onReady: () => {
            ytReady = true;
            try { ytPlayer.setVolume(webVolume); } catch { /* 무시 */ }
            applyVideoCaptions();
            resolve(ytPlayer);
          },
          onError: (event) => onWebError(event?.data),
        },
      });
    } catch (error) {
      reject(error);
    }
  });
}

/** SoundCloud Widget API. 유튜브와 달리 트랙 주소로 iframe 을 만들어 붙인다. */
function loadSoundCloudApi() {
  if (scApiPromise) return scApiPromise;
  scApiPromise = new Promise((resolve, reject) => {
    if (window.SC && window.SC.Widget) { resolve(window.SC); return; }
    const timer = setTimeout(() => reject(new Error('사운드클라우드 플레이어가 12초 안에 응답하지 않았어요.')), 12000);
    const script = document.createElement('script');
    script.src = 'https://w.soundcloud.com/player/api.js';
    script.async = true;
    script.onload = () => {
      clearTimeout(timer);
      if (window.SC && window.SC.Widget) resolve(window.SC);
      else reject(new Error('사운드클라우드 플레이어를 준비하지 못했어요.'));
    };
    script.onerror = () => {
      clearTimeout(timer);
      reject(new Error('사운드클라우드 스크립트를 불러오지 못했어요.'));
    };
    document.head.appendChild(script);
  });
  return scApiPromise;
}

/* SoundCloud 위젯은 곡을 바꿀 때 iframe src 를 갈아 끼운다. 유튜브의 loadVideoById 처럼
 * 한 플레이어를 재사용하는 API 가 없다. 그래서 곡마다 위젯을 새로 묶는다. */
function mountSoundCloud(sourceUrl, startSeconds, paused) {
  const host = document.getElementById('macham-sc');
  if (!host) return;
  host.textContent = '';
  const frame = document.createElement('iframe');
  frame.width = '1';
  frame.height = '1';
  frame.allow = 'autoplay';
  frame.setAttribute('frameborder', 'no');
  const params = new URLSearchParams({
    url: sourceUrl,
    auto_play: paused ? 'false' : 'true',
    show_artwork: 'false',
    visual: 'false',
  });
  frame.src = `https://w.soundcloud.com/player/?${params.toString()}`;
  host.appendChild(frame);

  scReady = false;
  scWidget = window.SC.Widget(frame);
  scWidget.bind(window.SC.Widget.Events.READY, () => {
    scReady = true;
    try {
      scWidget.setVolume(webVolume);
      if (startSeconds > 0) scWidget.seekTo(startSeconds * 1000);
      if (paused) scWidget.pause();
    } catch { /* 다음 틱에서 다시 맞춘다 */ }
  });
  // 임베드가 막힌 트랙이 꽤 있다. 조용히 무음이 되면 고장으로 보이니 이유를 말한다.
  scWidget.bind(window.SC.Widget.Events.ERROR, () => {
    webSource = null;
    setWebNote('이 사운드클라우드 곡은 다른 사이트에서의 재생이 막혀 있어요. Discord로 들어 주세요.');
  });
}

/** 서버에 "지금 이 브라우저에서 소리가 난다/안 난다" 를 알린다.
 *
 *  **서버는 이걸 모르면 듣는 사람을 셀 수 없다.** 화면을 열어 둔 것(`presence`)과 실제로
 *  듣는 것은 다르고, 개인 설정(`webPlayback`)은 "켜 두겠다는 뜻" 이라 새로고침 뒤에도 1 인 채
 *  소리는 안 나는 상태가 된다. 실패해도 조용히 넘어간다 — 알림이 실패했다고 재생을 막을 이유는 없다. */
function reportWebListening(on) {
  api('/web-listening', { body: { on: !!on } }).catch(() => { /* 조용히 */ });
}

/* 지난번에 켜 두었으면 **아무 데나 처음 누를 때** 알아서 되살린다.
 *
 * 브라우저는 사용자가 한 번 건드리기 전에는 소리를 못 내게 막는다. 그래서 예전에는
 * "🔊 웹에서 듣기를 한 번 눌러 주세요" 라고 안내만 했는데, 이미 켜 두겠다고 한 사람에게
 * 매번 같은 버튼을 찾아 누르게 하는 건 기억하고 있다는 말과 어긋난다.
 *
 * **자동재생 정책을 어기는 게 아니다.** 어디를 누르든 그 클릭이 곧 사용자 제스처라
 * 브라우저가 허락하는 순간이 된다. 다만 그 순간을 우리가 고르지 않을 뿐이다.
 *
 * 첫 제스처가 웹 버튼 자체이면 손대지 않는다 — 그쪽 핸들러가 이미 켤 것이고,
 * 여기서 같이 켜면 켰다 껐다 하며 서로 취소한다. */
function armWebResume() {
  setWebNote('지난번에 켜 두셔서, 화면을 한 번 누르면 바로 이어서 들려드려요.');

  const go = (event) => {
    if (event && event.target && event.target.closest && event.target.closest('.webbtn')) return;
    off();
    // 그 사이에 직접 켰거나 막힌 상태가 됐으면 아무것도 하지 않는다.
    if (webOn || webBlocked) return;
    toggleWebPlayback();
  };
  const off = () => {
    document.removeEventListener('pointerdown', go, true);
    document.removeEventListener('keydown', go, true);
  };
  // capture 로 듣는다. 다른 핸들러가 stopPropagation 을 해도 제스처는 놓치지 않는다.
  document.addEventListener('pointerdown', go, true);
  document.addEventListener('keydown', go, true);
}

async function toggleWebPlayback() {
  if (webBlocked) { toast(webBlocked, 'warn'); return; }
  if (webOn) {
    webOn = false;
    prefSet('webPlayback', '0');
    reportWebListening(false);
    stopWebPlayback();
    syncWebUi();
    /* **봇이 없으면 "Discord 쪽은 그대로" 가 거짓말이다.**
     * 그 말을 믿고 껐다가 소리가 통째로 사라지면 고장으로 보인다. 실제로 무슨 일이
     * 벌어졌는지, 계속 들으려면 무엇을 하면 되는지 말한다. 듣던 자리는 서버가 남겨 둔다. */
    const botHere = !!store.get().player?.voiceChannelId;
    toast(botHere
      ? '웹에서 듣기를 껐어요. Discord 쪽은 그대로 재생 중이에요.'
      : '웹에서 듣기를 껐어요. 봇이 음성 채널에 없어서 재생도 멈춰요 — /참여 로 부르면 듣던 자리에서 이어져요.',
      botHere ? 'ok' : 'warn');
    return;
  }

  // 토글을 누르는 행위 자체가 사용자 제스처다. 자동재생 정책을 통과하는 유일한 타이밍이라 여기서 다 한다.
  webOn = true;
  webLocalPaused = false;
  syncDirect(true);
  bindMediaSessionActions();
  prefSet('webPlayback', '1');
  reportWebListening(true);
  syncWebUi();
  setWebNote('플레이어를 준비하고 있어요…');

  // **지금 곡에 필요한 쪽만 준비한다.** 유튜브가 막혀 있어도 사운드클라우드 곡은 들려야 하고,
  // 그 반대도 마찬가지다. 예전엔 유튜브가 실패하면 토글을 통째로 잠갔다.
  const need = webSourceOf(store.get().current?.track);
  const kind = need?.kind || 'yt';
  try {
    if (kind === 'yt') {
      await loadYouTubeApi();
      await createYtPlayer();
    } else {
      await loadSoundCloudApi();
    }
  } catch (error) {
    const what = kind === 'yt' ? '유튜브' : '사운드클라우드';
    // 토글은 살려 둔다 — 다음 곡이 다른 제공자면 멀쩡히 들린다.
    const reason = `${error.message || `${what} 플레이어를 불러오지 못했어요.`} 이 곡은 Discord로 들어 주세요.`;
    setWebNote(reason);
    toast(reason, 'warn');
    startWebLoop();
    return;
  }
  startWebLoop();
  bindMediaSessionActions();
  syncWebNow(true);
  syncMediaSession();
  toast('웹에서 듣기를 켰어요. 봇이 있는 위치에 맞춰 재생할게요.', 'ok');
}

function stopWebPlayback() {
  stopDirect();
  clearInterval(webTimer);
  webTimer = 0;
  stopVideoQuietly();
  mediaSessionKey = '';
  syncMediaSession();
}

/* **보정이 스스로 끊김을 만들고 있었다.**
 *
 * 루프가 1.5초마다 도는데, 어긋남이 2초를 넘으면 `seekTo(위치, true)` 를 건다. 그 `true`
 * 는 "버퍼 밖이면 새로 받아와라" 라는 뜻이라 **보정 한 번이 새 버퍼링 한 번**이다. 그런데
 * 버퍼링 동안 재생은 멈추고 목표 시각은 벽시계로 계속 흐르므로, 보정하고 나면 오히려 더
 * 뒤처진다. 그래서 1.5초 뒤에 또 걸리고, 또 끊긴다 — 되먹임이다. 신고된 "1~3초마다
 * 끊긴다" 가 이 주기(1.5초, 한 틱 걸러 3.0초)와 그대로 맞는다.
 *
 * 두 가지를 막는다. **버퍼링·시작 전·끝남 상태에서는 손대지 않고**(그때 `getCurrentTime`
 * 은 아직 못 믿을 값이다), 한 번 보정했으면 **자리 잡을 시간을 준다.** 진짜로 어긋난
 * 경우에는 이 시간 뒤에 어차피 다시 걸리므로 맞춰지는 건 늦어질 뿐 안 되는 게 아니다. */
const WEB_SEEK_COOLDOWN_MS = 6000;
let webLastSeekAt = 0;

function ytPlayerState() {
  try { return Number(ytPlayer?.getPlayerState?.()); } catch { return null; }
}

function mayCorrectNow(state) {
  if (Date.now() - webLastSeekAt < WEB_SEEK_COOLDOWN_MS) return false;
  // -1 시작 전 · 3 버퍼링 · 0 끝남. 셋 다 위치를 못 믿는 구간이다.
  if (state === -1 || state === 0 || state === 3) return false;
  return true;
}

/* ── OS에 "이건 음악이다" 라고 알린다 (MediaSession) ──
 *
 * **이걸 한 번도 안 쓰고 있었다.** 저장소 전체에 `mediaSession` 이 0건이었다.
 *
 * 그게 왜 문제냐면, 브라우저·OS 입장에서 이 화면은 **소리 나는 이유를 알 수 없는 페이지**다.
 * 탭으로 열어 두면 "소리 나는 탭" 이라 대체로 봐주는데, PWA 로 설치해서 홈 화면으로
 * 나가면 눈에 보이는 탭도 없고 미디어 알림도 없으니 재워도 되는 것으로 보인다.
 * **PWA 에서만 백그라운드가 안 되던 게 이것으로 설명된다.**
 *
 * 여기서 곡 정보를 알려 주면 잠금화면·알림창에 재생 카드가 뜨고, 그게 곧 "이 앱은
 * 지금 음악을 틀고 있다" 는 신호가 된다. 덤으로 이어폰 버튼과 잠금화면 조작이 붙는다.
 *
 * **이걸로 아이폰까지 되는 건 아니다.** iOS 는 설치형 웹앱을 더 강하게 재우고, 우리는
 * 소리를 숨긴 유튜브 iframe 으로 내고 있어서 한계가 있다. 안드로이드에서 크게 나아지는
 * 것을 노린 것이고, 안 되는 기기가 있으면 그건 이 한 겹으로는 못 넘는다. */
/* **선언을 쓰는 곳보다 먼저 둔다.** `let` 은 끌어올려지지 않으므로, 이 파일이 위에서
 * 아래로 실행되는 도중에 `syncMediaSession()` 이 불리면 선언 줄을 아직 안 지나
 * `ReferenceError` 가 난다. 지금 호출부는 전부 아래에 있어 우연히 무사하지만,
 * 이 저장소에서 같은 함정을 이미 두 번 밟았다. 순서로 막아 둔다. */
let mediaSessionKey = '';

function syncMediaSession() {
  if (!('mediaSession' in navigator)) return;
  const session = navigator.mediaSession;
  const state = store.get();
  const track = state.current?.track;

  if (!webOn || !track) {
    session.metadata = null;
    session.playbackState = 'none';
    return;
  }

  const key = `${trackKey(track)}:${clock.paused || clock.stopped || webLocalPaused ? 0 : 1}`;
  if (mediaSessionKey === key) return;      // 프레임마다 새 객체를 만들 이유가 없다
  mediaSessionKey = key;

  try {
    const art = artUrl(track);
    session.metadata = new MediaMetadata({
      title: trackTitle(track),
      artist: track.artist || '',
      album: '마참뮤직',
      artwork: art ? [{ src: art, sizes: '480x360', type: 'image/jpeg' }] : [],
    });
    session.playbackState = clock.paused || clock.stopped || webLocalPaused ? 'paused' : 'playing';
  } catch { /* 브라우저마다 지원이 다르다. 실패해도 재생에는 지장이 없다. */ }
}


function bindMediaSessionActions() {
  if (!('mediaSession' in navigator)) return;
  /* **내 소리만 건드린다.** 잠금화면 버튼이 서버의 재생을 흔들면 같이 듣는 사람들의
   * 곡이 남의 주머니 속에서 멈춘다. 여기서는 이 브라우저의 소리만 껐다 켠다. */
  const set = (action, handler) => {
    try { navigator.mediaSession.setActionHandler(action, handler); } catch { /* 미지원 */ }
  };
  set('play', () => {
    webLocalPaused = false;
    if (!syncDirect(true)) { try { ytPlayer?.playVideo?.(); scWidget?.play?.(); } catch {} }
  });
  set('pause', () => {
    webLocalPaused = true;
    directActive?.audio.pause();
    try { ytPlayer?.pauseVideo?.(); scWidget?.pause?.(); } catch {}
    navigator.mediaSession.playbackState = 'paused';
  });
  // 되감기·건너뛰기는 봇의 위치를 따라가는 구조라 뜻이 없다. 안 붙인다.
  set('previoustrack', null);
  set('nexttrack', null);
}

function startWebLoop() {
  webLastSeekAt = 0;
  clearInterval(webTimer);
  webTimer = setInterval(webTick, 1500);
}

/** 이 곡을 어느 플레이어로 틀지. 못 트는 곡이면 `null`. */
function webSourceOf(track) {
  if (!track) return null;
  const provider = String(track.provider || '');
  if (provider.startsWith('YouTube')) {
    return track.contentId ? { kind: 'yt', key: track.contentId } : null;
  }
  if (provider === 'SoundCloud') {
    // 위젯은 영상 ID 가 아니라 **트랙 주소**를 받는다. 주소가 없으면 못 튼다.
    const url = track.sourceUrl || track.url || '';
    return url.startsWith('http') ? { kind: 'sc', key: url } : null;
  }
  return null;
}

/** 곡이 바뀌거나 일시정지가 바뀌면 부른다. force면 위치까지 다시 맞춘다. */
function syncWebNow(force) {
  if (!webOn) return;
  if (syncDirect(force)) return;
  const state = store.get();
  const current = state.current;
  const next = webSourceOf(current?.track);

  if (!current) {
    stopVideoQuietly();
    setWebNote('재생 중인 곡이 없어요. 봇이 곡을 틀면 바로 따라갈게요.');
    return;
  }
  if (!next) {
    stopVideoQuietly();
    setWebNote('이 곡은 웹에서 재생할 수 없어요. Discord로 들어 주세요.');
    return;
  }
  // 필요한 플레이어가 아직 안 붙었으면 붙이고 나서 다시 부른다.
  if (next.kind === 'yt' && !ytReady) { ensureYouTube(); return; }
  if (next.kind === 'sc' && !window.SC?.Widget) { ensureSoundCloud(); return; }

  setWebNote(directFallbackNote());
  // 곡이 바뀌면 유튜브가 자막 모듈을 다시 올린다. 설정을 매번 다시 건다.
  applyVideoCaptions();
  const paused = !!state.player?.isPaused || webLocalPaused || clock.stopped;
  const position = webTargetPosition();
  const changed = force || !webSource || webSource.kind !== next.kind || webSource.key !== next.key;

  if (changed) {
    // **다른 제공자로 넘어갈 때 이전 플레이어를 반드시 멈춘다.** 안 그러면 두 곡이 겹쳐 들린다.
    if (webSource && webSource.kind !== next.kind) stopVideoQuietly();
    webSource = next;
    if (next.kind === 'yt') {
      try {
        // 곡이 방금 시작했으면 **0초부터** 튼다. 절대 시각 기준이라 몇 ms 뒤처져 있어도
        // `startSeconds` 에 그 값을 넣으면 도입부가 잘려서 "끊긴 것처럼" 들린다 (§31).
        /* **라이브는 시작 지점을 주지 않는다** (§40). 라이브에는 "몇 초 지점" 이 없고
         * 유튜브가 알아서 맨 끝(지금 방송 중인 자리)에 붙는다. 계산한 위치를 억지로 넣으면
         * 한참 전 구간으로 되감기거나 아예 안 붙는다. */
        if (currentIsLive()) {
          ytPlayer.loadVideoById({ videoId: next.key });
        } else {
          const from = position < WEB_START_SNAP ? 0 : position;
          ytPlayer.loadVideoById({ videoId: next.key, startSeconds: from });
        }
        ytPlayer.setVolume(webVolume);
        if (paused) setTimeout(() => { try { ytPlayer.pauseVideo(); } catch { /* 무시 */ } }, 500);
        webPreloaded = null;
      } catch { /* 다음 틱에서 다시 시도한다 */ }
    } else {
      mountSoundCloud(next.key, position, paused);
    }
    return;
  }
  try {
    if (next.kind === 'yt') {
      if (paused) ytPlayer.pauseVideo();
      else ytPlayer.playVideo();
    } else if (scReady) {
      if (paused) scWidget.pause();
      else scWidget.play();
    }
  } catch { /* 무시 */ }
}

/** 켠 김에 준비만 해 둔다. 실패해도 토글은 살려 둔다 — 다른 제공자는 멀쩡할 수 있다. */
function ensureYouTube() {
  loadYouTubeApi().then(createYtPlayer).then(() => syncWebNow(true)).catch((error) => {
    setWebNote(`${error.message || '유튜브 플레이어를 불러오지 못했어요.'} 이 곡은 Discord로 들어 주세요.`);
  });
}

function ensureSoundCloud() {
  loadSoundCloudApi().then(() => syncWebNow(true)).catch((error) => {
    setWebNote(`${error.message || '사운드클라우드 플레이어를 불러오지 못했어요.'} 이 곡은 Discord로 들어 주세요.`);
  });
}

function stopVideoQuietly() {
  webSource = null;
  try { ytPlayer?.stopVideo?.(); } catch { /* 무시 */ }
  try { scWidget?.pause?.(); } catch { /* 무시 */ }
  const host = document.getElementById('macham-sc');
  if (host) host.textContent = '';   // iframe 을 떼야 소리가 완전히 멎는다
  scWidget = null;
  scReady = false;
}

/** 지금 위치를 강제로 맞춘다. 싱크 보정을 바꿨을 때 즉시 반영하려고 쓴다. */
function seekWebTo(seconds) {
  if (webOn && directActive) { directActive.audio.currentTime = seconds; return; }
  if (!webOn || !webSource) return;
  try {
    if (webSource.kind === 'yt' && ytReady) ytPlayer.seekTo(seconds, true);
    else if (webSource.kind === 'sc' && scReady) scWidget.seekTo(seconds * 1000);
  } catch { /* 무시 */ }
}

/* 곡이 바뀔 때 소리가 끊기는 걸 막는다 (§31 최우선).
 *
 * 유튜브 플레이어는 `loadVideoById` 로 갈아 끼우는데, 그 사이 몇 초가 무음이다.
 * 곡이 실제로 끝난 **뒤에** 서버 이벤트를 받고 나서야 로드하면 그 공백이 그대로 들린다.
 *
 * **아직 안 된다.** 이 함수는 다음 곡 키를 적어 두기만 하고 실제로 미리 받아 두지 않는다.
 * 주석에 적혀 있던 `cueVideoById` 호출은 저장소 어디에도 없다 — 즉 곡 사이 공백을
 * 막는다는 이 설명은 지금까지 거짓이었다.
 *
 * 그리고 그 방법으로는 못 고친다. 유튜브 플레이어가 **하나뿐**이라, 거기에 다음 곡을
 * cue 하는 순간 지금 곡이 내려간다. 진짜로 하려면 숨은 플레이어를 하나 더 두고
 * 곡이 바뀔 때 둘을 바꿔 끼워야 한다(이중 버퍼). 그건 별도 작업이라 여기서는
 * **사실만 바로잡아 둔다** — 다음 사람이 이 주석을 믿고 고쳤다고 생각하면 안 된다.
 */
let webPreloaded = null;   // 미리 준비해 둔 다음 곡 키

function preloadNext() {
  if (!webOn || !ytReady || !ytPlayer) return;
  const state = store.get();
  const next = webSourceOf(state.next?.track);
  // 유튜브끼리일 때만 의미가 있다. 제공자가 바뀌면 어차피 플레이어를 갈아야 한다.
  if (!next || next.kind !== 'yt' || next.key === webPreloaded) return;
  const startAt = parseUtc(state.schedule?.nextStartUtc);
  if (!startAt) return;
  const left = startAt + clock.skew - Date.now();
  // 너무 일찍 cue 하면 지금 곡이 끊긴다. 끝나기 직전에만 준비한다.
  if (left > WEB_PRELOAD_LEAD || left < 0) return;
  webPreloaded = next.key;
}

const WEB_PRELOAD_LEAD = 8000;  // 다음 곡을 준비하기 시작하는 시점 (ms)

/** 매 프레임 맞추면 소리가 튄다. 2초 이상 벌어졌을 때만 조용히 옮긴다. */
function webTick() {
  if (webOn && syncDirect()) { syncMediaSession(); return; }
  if (!webOn || !webSource) return;
  // 봇이 음성에서 빠졌는데 웹만 계속 트는 상태를 막는다 (§36).
  // 리모컨은 멈춰 있는데 내 브라우저에서만 노래가 나오면 상황이 전혀 안 읽힌다.
  if (clock.stopped || webLocalPaused) {
    try { ytPlayer?.pauseVideo?.(); } catch { /* 무시 */ }
    try { scWidget?.pause?.(); } catch { /* 무시 */ }
    return;
  }
  preloadNext();
  if (store.get().player?.isPaused) return;
  const there = webTargetPosition();

  if (webSource.kind === 'yt') {
    if (!ytReady || !ytPlayer) return;
    let here = 0;
    try { here = Number(ytPlayer.getCurrentTime()) || 0; } catch { return; }
    // 라이브는 맞출 기준이 없다. 되감으면 오히려 방송에서 멀어진다 (§40).
    if (currentIsLive()) return;
    if (Math.abs(there - here) > WEB_SYNC_GAP && mayCorrectNow(ytPlayerState())) {
      try { ytPlayer.seekTo(there, true); ytPlayer.playVideo(); } catch { /* 무시 */ }
      webLastSeekAt = Date.now();
    }
    return;
  }
  if (!scReady || !scWidget) return;
  // 위젯은 위치를 콜백으로만 준다. 밀리초 단위라 초로 바꿔서 본다.
  try {
    scWidget.getPosition((ms) => {
      const here = Number(ms) / 1000;
      if (!Number.isFinite(here)) return;
      // 라이브는 맞출 기준이 없다. 되감으면 오히려 방송에서 멀어진다 (§40).
      if (currentIsLive()) return;
      if (Math.abs(there - here) > WEB_SYNC_GAP && mayCorrectNow(null)) {
        try { scWidget.seekTo(there * 1000); scWidget.play(); } catch { /* 무시 */ }
        webLastSeekAt = Date.now();
      }
    });
  } catch { /* 무시 */ }
}

const WEB_ERRORS = {
  2: '영상 주소가 이상해서 웹에서 못 틀어요.',
  5: '이 브라우저에서 재생할 수 없는 영상이에요.',
  100: '영상이 삭제됐거나 비공개예요.',
  101: '이 곡은 다른 사이트에서의 재생이 막혀 있어요. Discord로 들어 주세요.',
  150: '이 곡은 다른 사이트에서의 재생이 막혀 있어요. Discord로 들어 주세요.',
};

/* 이 안내는 **한 번도 뜬 적이 없었다.**
 *
 * 첫 줄이 `webVideoId = null;` 이었는데 그런 이름은 저장소 어디에도 선언돼 있지 않다.
 * 이 파일은 `<script type="module">` 로 실려서 늘 strict mode 이고, strict mode 에서
 * 선언 안 된 이름에 대입하면 `ReferenceError` 다. 그래서 임베드가 막힌 영상을 만나면
 * 아래 `setWebNote` 까지 오지도 못하고 예외가 났다 — 사람 눈에는 **아무 설명 없이 조용히
 * 안 나오는 곡**으로 보였다.
 *
 * 지울 수 있었던 이유: 그 변수를 읽는 곳이 한 군데도 없다. 지금 곡이 무엇인지는
 * `webSource` 가 들고 있다. */
function onWebError(code) {
  // 토글은 켜 둔 채로 다음 곡을 기다린다. 곡 하나 때문에 기능을 꺼버리면 더 헷갈린다.
  setWebNote(`${WEB_ERRORS[code] || '이 곡은 웹에서 재생할 수 없어요.'} 다음 곡부터 다시 따라갈게요.`);
}

function setWebNote(text) {
  if (!el.webNote) return;
  el.webNote.textContent = text || '';
  el.webNote.hidden = !text;
}

function syncWebUi() {
  if (!el.webBtn) return;
  el.webBtn.setAttribute('aria-pressed', String(webOn));
  el.webBtn.classList.toggle('btn--primary', webOn);
  el.webBtn.textContent = webOn ? '🔊 웹에서 듣는 중' : '🔊 웹에서 듣기';
  el.webVolWrap.hidden = !webOn;
  el.directBtn.hidden = !webOn || !store.get().stream?.enabled;
  el.directBtn.disabled = videoJoined;
  el.directBtn.setAttribute('aria-pressed', String(directWanted));
  el.directBtn.textContent = directWanted ? '🔊 직접 받기 켜짐' : '🔊 직접 받기';
  el.directRetry.hidden = !directAllowed() || !directSlots.some((slot) => slot.id === store.get().current?.id && slot.blocked);
  syncDirectUi(true);
  if (el.webSync) el.webSync.hidden = !webOn;
  if (!webOn) setWebNote(webBlocked || '');
}

/** 자동 재생이 켜져 있는가.
 *
 * **판정이 한 군데여야 한다.** 예전엔 그리는 쪽은 `!== false`(모르면 켜짐), 누르는 쪽은
 * `!!`(모르면 꺼짐)를 써서 서로 반대였다. 값이 아직 안 온 상태에서 누르면 켜져 보이는
 * 버튼이 "켰어요" 토스트를 띄우고 아무것도 안 바뀌는, 딱 어색한 동작이 나왔다.
 */
function autoplayIsOn(player) {
  return (player || {}).autoplayEnabled !== false;
}

/* ── 진행바 드래그 ── */

let seeking = false;

/** 곡이 끝나기 직전인가 (§31). 서버가 정한 값(`seekLockoutMs`)을 그대로 쓴다. */
function seekLocked() {
  const lockMs = store.get().schedule?.seekLockoutMs ?? 0;
  if (!lockMs || !clock.duration) return false;
  return (clock.duration - clock.position()) * 1000 <= lockMs;
}

function seekLockNote() {
  const seconds = Math.round((store.get().schedule?.seekLockoutMs || 0) / 1000);
  return `곡이 끝나기 ${seconds}초 전부터는 위치를 못 옮겨요. 다음 곡으로 넘어가는 중이라서요.`;
}

function bindSeek() {
  const ratioAt = (clientX) => {
    const rect = el.seekTrack.getBoundingClientRect();
    return Math.min(1, Math.max(0, (clientX - rect.left) / Math.max(1, rect.width)));
  };
  const preview = (ratio) => {
    el.seekFill.style.width = `${ratio * 100}%`;
    el.seekKnob.style.left = `${ratio * 100}%`;
    el.timeNow.textContent = fmtTime(ratio * clock.duration);
  };

  el.seekTrack.addEventListener('pointerdown', (event) => {
    if (el.seekTrack.getAttribute('aria-disabled') === 'true') { toast(lockReason('seek'), 'warn'); return; }
    if (!clock.duration) return;
    // 끝나기 직전에는 못 움직인다 (§31). 그 이동이 반영되기 전에 다음 곡으로 넘어가서
    // 웹만 엉뚱한 지점에 남고 봇은 다음 곡을 트는 상태가 된다.
    if (seekLocked()) { toast(seekLockNote(), 'warn'); return; }
    seeking = true;
    el.seekTrack.dataset.drag = '1';
    el.seekTrack.setPointerCapture(event.pointerId);
    preview(ratioAt(event.clientX));
  });
  el.seekTrack.addEventListener('pointermove', (event) => { if (seeking) preview(ratioAt(event.clientX)); });
  const finish = (event) => {
    if (!seeking) return;
    seeking = false;
    delete el.seekTrack.dataset.drag;
    const seconds = ratioAt(event.clientX) * clock.duration;
    clock.seekLocal(seconds);
    control('seek', seconds);
  };
  el.seekTrack.addEventListener('pointerup', finish);
  el.seekTrack.addEventListener('pointercancel', () => { seeking = false; delete el.seekTrack.dataset.drag; });

  el.seekTrack.addEventListener('keydown', (event) => {
    if (el.seekTrack.getAttribute('aria-disabled') === 'true') return;
    const step = event.shiftKey ? 30 : 5;
    let target = null;
    if (event.key === 'ArrowRight') target = clock.position() + step;
    else if (event.key === 'ArrowLeft') target = clock.position() - step;
    else if (event.key === 'Home') target = 0;
    else if (event.key === 'End') target = Math.max(0, clock.duration - 2);
    if (target === null) return;
    event.preventDefault();
    target = Math.min(clock.duration, Math.max(0, target));
    clock.seekLocal(target);
    control('seek', target);
  });
}

/* ── 지금 재생 ── */

function renderNow(state) {
  const current = state.current;
  const player = state.player || {};
  const online = player.botOnline !== false;
  const connected = !!player.voiceChannelId;

  if (!current) {
    // src 를 지우면 브라우저가 alt 텍스트를 그대로 그려서 깨진 이미지처럼 보인다.
    // 자리표시 SVG를 넣고 alt 는 비워 스크린리더에도 잡히지 않게 한다.
    el.nowArt.setAttribute('src', ART_PLACEHOLDER);
    el.nowArt.setAttribute('alt', '');
    el.nowArt.classList.add('now__art--idle');
    put(clear(el.nowEyebrow), h('span', { class: 'dot dot--offline' }), online ? '대기 중' : '봇 오프라인');
    el.nowTitle.firstElementChild.textContent = online ? '재생 중인 곡이 없어요' : '봇이 꺼져 있어요';
    /* **꺼져 있는데 "음성 채널에 들어오면" 이라고 하지 않는다.**
     *
     * 봇 프로세스가 죽으면 `voiceChannelId` 도 당연히 비므로 `connected` 가 false 가 되고,
     * 그러면 제목은 "봇이 꺼져 있어요" 인데 밑줄은 "봇이 음성 채널에 들어오면 재생할 수
     * 있어요" 였다 — 할 수 없는 다음 단계를 시키고, 제목과 다른 원인을 암시한다.
     * 원인이 셋(꺼짐·안 들어옴·비었음)이니 문구도 셋이어야 한다. */
    let idleHint;
    if (!online) idleHint = '봇이 다시 켜지면 이어서 들을 수 있어요.';
    else if (!connected) idleHint = '봇이 음성 채널에 들어오면 재생할 수 있어요.';
    else idleHint = '검색해서 첫 곡을 담아 보세요.';
    put(clear(el.nowBy), idleHint);
    el.timeNow.textContent = '0:00';
    el.timeEnd.textContent = '0:00';
    el.seekFill.style.width = '0%';
    el.seekKnob.style.left = '0%';
    artColor('');
  } else {
    const art = artUrl(current.track);
    el.nowArt.setAttribute('alt', '앨범 아트');
    el.nowArt.classList.remove('now__art--idle');
    if (el.nowArt.getAttribute('src') !== art) {
      el.nowArt.setAttribute('src', art);
      artColor(art).then(readVizColors);
    }
    put(clear(el.nowEyebrow),
      h('span', { class: clock.stopped ? 'dot dot--offline' : player.isPaused ? 'dot dot--idle' : 'dot dot--listening' }),
      clock.stopped ? '멈춤 · 봇이 음성 채널에 없어요' : player.isPaused ? '일시정지' : '재생 중');
    const title = trackTitle(current.track);
    if (el.nowTitle.firstElementChild.textContent !== title) el.nowTitle.firstElementChild.textContent = title;
    // 원본 링크 (§34). 주소를 모르는 곡에서는 숨긴다 — 눌러도 아무 데도 안 가는 버튼이 제일 나쁘다.
    const nowUrl = trackUrl(current.track);
    el.nowLink.hidden = !nowUrl;
    if (nowUrl) el.nowLink.href = nowUrl;
    put(clear(el.nowBy),
      current.track?.artist ? h('span', null, current.track.artist) : null,
      current.track?.artist ? h('span', { class: 'row__sub' }, '·') : null,
      h('span', null, '신청 '),
      personButton(current.requestedByUserId, current.requestedByDisplay || '알 수 없음'),
      current.requestedByUserId && String(current.requestedByUserId) === String(state.user?.id)
        ? h('span', { class: 'chip chip--accent' }, '내 곡') : null);
    el.timeEnd.textContent = currentIsLive(current.track)
      ? 'LIVE'
      : fmtTime(current.durationSeconds || trackSeconds(current.track));
  }

  // 지금 재생 중인 곡은 제일 궁금한 곡이라 툴팁이 아니라 카드에 바로 보여준다 (§10.4).
  // 서버가 `current.score` 를 안 실어 주는 동안에는 대기열에 있던 시절의 점수를 쓴다.
  const nowScore = scoreForCurrent(current);
  clear(el.nowVoters);
  if (current) el.nowVoters.appendChild(nowVoteButtons(current));
  /* 지금 곡의 점수도 대기열 줄과 **같은 모양**으로 보여준다.
   * 대기열에 있을 때는 계산식과 총점이 보이다가 재생이 시작되는 순간 사라졌는데,
   * 정작 이 곡이 몇 점인지 제일 궁금한 때가 지금이다. 순서를 바꾸지 않는다는 것만
   * 아래 한 줄로 밝힌다 — 점수만 보이면 이걸로 순서가 바뀌는 줄 안다. */
  if (nowScore) {
    const scoreBox = h('div', { class: 'score nowscore' });
    el.nowVoters.appendChild(scoreBox);
    renderScore(scoreBox, nowScore, state.queueMode);
    scoreBox.appendChild(h('span', { class: 'hint nowscore__note' }, '나가고 있는 곡이라 순서는 안 바뀌어요'));
  }

  // 아래 명단은 사람이 고른 대로. 접어 뒀으면 버튼 줄만 남는다.
  if (nowScore && voterList(nowScore).length && nowVotersOpen()) {
    el.nowVoters.appendChild(voterPanel(nowScore));
  }
  el.nowVoters.hidden = !current;

  el.playBtn.textContent = player.isPaused ? '▶' : '⏸';
  el.playBtn.setAttribute('aria-label', player.isPaused ? '재생' : '일시정지');
  // 봇이 음성에 없으면 **멈춤으로 확실히 보여준다** (§36). 진행바가 혼자 가면
  // 재생 중인 줄 알고 왜 소리가 안 나는지 찾게 된다.
  el.nowCard.classList.toggle('now--stopped', !!clock.stopped);

  /* **어떤 반복인지 눈으로 알 수 있어야 한다.**
   *
   * 예전에는 세 상태가 사실상 구분되지 않았다. 끔과 대기열반복이 **같은 글자**(🔁)라
   * 옅은 배경색 하나로만 갈렸고, 대기열과 한곡은 🔁/🔂 인데 이 둘은 38px 버튼에서
   * 거의 같아 보인다. 상태 이름은 툴팁에만 있어서 **손가락으로 쓰는 화면에서는 볼 방법이
   * 없었다** — 누르기 전에는 지금 뭐가 켜져 있는지 알 수 없었다.
   *
   * 글자는 🔁 하나로 두고 상태는 CSS 가 그린다(`data-repeat`): 끔은 흐리게 + 빗금,
   * 한곡은 모서리에 `1`. 그림만으로 못 읽는 사람을 위해 `aria-label` 에도 같은 말을 넣는다 —
   * 툴팁(`data-tip`)은 마우스가 있어야 보이므로 그것만 믿으면 안 된다. */
  const repeat = String(player.repeatMode || 'off').toLowerCase();
  const repeatWord = repeat === 'off' ? '반복 끔' : repeat === 'track' ? '한 곡 반복' : '대기열 반복';

  /* **반복이 켜져 있으면 자동 재생은 아예 안 돈다.**
   *
   * 서버가 그렇게 정해 놨다 — `should_seed_autoplay` 와 `should_fill_preview` 가 둘 다 첫 줄에서
   * `repeat_mode != Off` 면 곧장 돌아간다. 곡을 새로 고르지도, 다음 곡을 미리 잡아 두지도 않는다.
   *
   * 그런데 **설정 자체는 여전히 켜짐**이라 버튼도 켜진 얼굴이었다. 그래서 '자동 재생 켜 뒀는데
   * 왜 곡이 안 붙지' 의 답이 화면 어디에도 없었다 — 두 버튼은 나란히 붙어 있으면서 서로를 모르는
   * 척했다. 양쪽에 다 적는다. 반복 쪽에는 '자동 재생이 쉰다', 자동 재생 쪽에는 '반복이 잡고 있다'. */
  const autoplayOn = autoplayIsOn(player);
  const autoplayHeld = autoplayOn && repeat !== 'off';

  el.repeatBtn.setAttribute('aria-pressed', String(repeat !== 'off'));
  el.repeatBtn.setAttribute('data-repeat', repeat);
  el.repeatBtn.textContent = '🔁';
  el.repeatBtn.setAttribute('data-tip', autoplayHeld ? `${repeatWord} · 자동 재생은 쉬어요` : repeatWord);
  el.repeatBtn.setAttribute('aria-label', autoplayHeld ? `${repeatWord} · 자동 재생은 쉬는 중` : repeatWord);
  el.shuffleBtn.setAttribute('aria-pressed', String(!!player.shuffleEnabled));

  /* **끌고 있는 동안만 손을 뗀다 — 포커스가 남아 있다고 계속 손을 떼면 안 된다.**
   *
   * 예전 조건은 `document.activeElement !== el.volume` 이었다. 그런데 슬라이더는 한 번
   * 누르면 **놓은 뒤에도 포커스가 남는다.** 그래서 볼륨을 한 번 만진 사람의 화면은
   * 그때부터 서버 값을 영영 안 따라갔다 — 남이 볼륨을 바꿔도, 서버가 상·하한으로
   * 잘라도 숫자가 옛날 값에 멈춰 있었다. 처음 들어왔을 때 값이 아직 안 온 경우에도
   * 만들 때 박아 둔 `100%` 가 그대로 남았다.
   *
   * 실제로 손이 닿아 있는 동안(`volumeDragging`)만 비켜 준다. */
  if (Number.isFinite(player.effectiveVolume) && !volumeDragging) {
    el.volume.min = String(player.minVolume ?? state.settings?.minVolume ?? 0);
    el.volume.max = String(player.maxVolume ?? state.settings?.maxVolume ?? 200);
    el.volume.value = String(player.effectiveVolume);
    el.volumeLabel.textContent = `${player.effectiveVolume}%`;
  }

  // 자동 재생 토글 (§24.3) — `autoplayOn`·`autoplayHeld` 는 반복 버튼과 같이 위에서 구했다.
  el.autoplayBtn.setAttribute('aria-pressed', String(autoplayOn));
  // 색만으로 구분하면 흑백·고대비 화면에서 켜짐/꺼짐이 같아 보인다. 아이콘도 바꾼다.
  el.autoplayBtn.textContent = autoplayOn ? '📻' : '🚫';

  /* 세 번째 상태(`held`). `aria-pressed` 는 **켜짐 그대로 둔다** — 설정은 진짜 켜져 있고 누르면
   * 꺼진다. 거짓이 아니다. 다만 그것만 보면 '지금 돌고 있다' 로 읽히므로, 생김새(`data-autoplay`)와
   * 이름표가 쉬는 중임을 따로 말한다. 이름표까지 손대는 이유는 툴팁은 마우스가 있어야 보이기 때문이다. */
  el.autoplayBtn.setAttribute('data-autoplay', autoplayOn ? (autoplayHeld ? 'held' : 'on') : 'off');
  el.autoplayBtn.setAttribute('aria-label', autoplayHeld
    ? `자동 재생 켜짐 · ${repeatWord} 때문에 지금은 쉬는 중`
    : autoplayOn ? '자동 재생 켜짐' : '자동 재생 꺼짐');

  /* 시트가 열려 있는데 반복이 바뀌면 시트 맨 위 안내도 같이 바뀌어야 한다. 시트는 `loadSeeds()`
   * (통신이다) 때만 다시 그려져서, 반복만 바뀐 경우에는 옛 안내가 그대로 남는다.
   *
   * 매번 부르지는 않는다 — 시트를 통째로 비우고 다시 그리는 일이라 스크롤과 포커스가 날아간다.
   * 상태가 실제로 바뀐 순간에만 한 번 부른다. */
  const heldKey = autoplayHeld ? repeat : 'off';
  if (autoplaySheet && heldKey !== autoplayHeldKey) renderAutoplaySheet();
  autoplayHeldKey = heldKey;

  /* 봇이 음성에 없다고 무조건 잠그지 않는다.
   *
   * 서버가 `봇이 음성 채널에 있어야만 조작` 을 끄면 "봇 없이도 리모컨을 쓰겠다"는 뜻이다.
   * 그런데 화면이 그 설정을 몰라서 `!connected` 만 보고 잠가 버렸고, 그래서 설정을 꺼도
   * 아무것도 안 풀렸다. 서버 판정(`same_voice_satisfied`)과 같은 기준을 화면도 쓴다.
   *
   * 봇 프로세스가 꺼져 있으면(`!online`) 그때는 어느 설정이든 조작이 닿을 곳이 없다. */
  const needsVoice = store.get().settings?.requireVoiceForPlayback !== false;
  const offline = !online || (needsVoice && !connected);
  const offlineReason = !online ? '봇이 꺼져 있어요' : '봇이 음성 채널에 없어요';
  for (const [node, key] of [[el.playBtn, 'playback'], [el.restartBtn, 'seek'],
    [el.repeatBtn, 'playback'], [el.shuffleBtn, 'queueEdit']]) {
    setLock(node, offline || !can(key), offline ? offlineReason : lockReason(key));
  }
  /* 🎬 도 여기서 같이 다시 계산한다 (§39).
   *
   * **이게 없으면 버튼이 낡은 채로 굳는다.** 잠금을 정하는 `syncVideoUi` 는 같이보기
   * 상태가 바뀔 때만 불렸다. 그래서 화면을 연 뒤에 봇이 음성에 들어오거나 내가 그 채널로
   * 들어가도 옆의 재생 버튼들만 풀리고 🎬 는 잠긴 채 남았다 — 새로고침해야 풀렸다.
   *
   * 위 반복문에 끼워 넣지 않는 이유: 🎬 는 조건이 다르다. **이미 도는 판에는 권한 없이도
   * 합류할 수 있어야** 하고(그래야 "초대는 뜨는데 수락하면 403" 이 안 난다), 봇이 음성에
   * 없어도 눌러야 한다. 그 판단은 `syncVideoUi` 가 들고 있다. */
  syncVideoUi();
  /* 자동 재생만 음성 연결을 안 따진다. 저장되는 설정이라 봇이 음성에 없을 때야말로
   * 켜 두려는 값이다 — 여기서 `offline` 을 그대로 쓰면 "재생 중인 곡이 없을 때
   * 아무리 눌러도 안 켜짐"이 된다. 봇 프로세스가 꺼져 있으면 저장 자체가 안 되니 그때만 잠근다. */
  const autoplayOffline = !online;
  setLock(el.autoplayBtn, autoplayOffline || !canAutoplay(),
    autoplayOffline ? offlineReason : lockReason('autoplay'));
  if (!autoplayOffline && canAutoplay()) {
    el.autoplayBtn.setAttribute('data-tip', autoplayHeld
      ? `${repeatWord}이 켜져 있어서 자동 재생은 쉬고 있어요 · 반복을 끄면 다시 골라 와요`
      : autoplayOn
        ? '자동 재생이 켜져 있어요 · 대기열이 비면 알아서 골라 와요'
        : '자동 재생이 꺼져 있어요 · 대기열이 비면 조용해져요');
  }
  renderSkipButton(offline, offlineReason);
  renderNextRow(state);
  renderNextOptions(state);
  /* 잠기는 이유가 셋인데 메시지를 하나로 뭉치면 안 된다. 권한은 멀쩡한데 길이를 모르는 곡이면
   * `lockReason` 이 마지막 분기까지 내려가 "이 서버의 멤버여야 눌러요" 라는 엉뚱한 말을 한다
   * (일시정지는 되는데 위치 이동만 안 되는 것처럼 보여서 두 배로 헷갈린다). 사유별로 갈라 준다. */
  const seekLock = offline ? offlineReason
    : !can('seek') ? lockReason('seek')
    : !clock.duration ? '길이를 알 수 없는 곡이라 위치를 옮길 수 없어요'
    : '';
  setLock(el.seekTrack, !!seekLock, seekLock);
  el.volume.disabled = offline || !can('volume');
  el.volumeWrap.setAttribute('data-tip', el.volume.disabled
    ? (offline ? offlineReason : lockReason('volume'))
    : '서버 볼륨이에요. 바꾸면 Discord로 듣는 모든 사람에게 같이 적용돼요');
  el.volumeWrap.classList.toggle('is-locked', el.volume.disabled);

  // 곡이 바뀌면 스크린리더에 알리고, 내 신청곡이면 알림도 띄운다
  const id = current?.id || null;
  const changed = id !== lastCurrentId;
  if (changed) {
    lastCurrentId = id;
    if (current) {
      el.live.textContent = `지금 재생: ${trackTitle(current.track)} · 신청 ${current.requestedByDisplay || ''}`;
      if (String(current.requestedByUserId || '') === String(state.user?.id || '')) {
        pushNotify('song', { title: '내 신청곡이 시작됐어요', body: trackTitle(current.track), icon: artUrl(current.track) });
      }
      if (lyricsOpen) loadLyrics();
    }
    /* 자동 재생 시트의 "최근 튼 곡" 은 `loadSeeds()` 가 받아 온 사본이다. 서버는 곡이
     * 바뀌어도 `autoplay` 이벤트를 쏘지 않으므로(설정이 바뀔 때만 쏜다), 여기서 안 받으면
     * 시트를 열어 둔 내내 페이지를 연 순간의 "지금 나오는 곡" 이 그대로 남는다. */
    if (autoplaySheet) loadSeeds();
  }
  // 웹에서 듣기는 봇을 따라간다. 곡이 바뀌면 위치까지 다시 맞춘다.
  syncWebNow(changed);
  scheduleViz();
  marquee.scan(el.nowCard);
  // 곡·일시정지 상태가 바뀌면 잠금화면 카드도 같이 맞춘다.
  syncMediaSession();
}

function renderProgress() {
  const position = clock.position();
  const duration = clock.duration;
  if (!seeking) {
    const ratio = duration > 0 ? Math.min(1, position / duration) : 0;
    el.seekFill.style.width = `${ratio * 100}%`;
    el.seekKnob.style.left = `${ratio * 100}%`;
    el.timeNow.textContent = fmtTime(position);
    el.seekTrack.setAttribute('aria-valuemax', String(Math.round(duration)));
    el.seekTrack.setAttribute('aria-valuenow', String(Math.round(position)));
    el.seekTrack.setAttribute('aria-valuetext', `${fmtTime(position)} / ${fmtTime(duration)}`);
  }
  highlightLyrics(position);
}

/* ── 비주얼라이저 (장식용) ──
 * 오디오 스트림이 없다. positionSeconds + 곡 cache_key 시드로 결정론적인 파형을 그린다.
 * 서버 부담 0. 숨은 탭에서는 멈추고, 일시정지면 가라앉는다.
 */
const VIZ_BARS = 56;
let vizPhase = [];
let vizFreq = [];
let vizLevel = new Float32Array(VIZ_BARS);
let vizSeedKey = '';
let vizColors = ['#8b5cf6', '#9d74f8'];
let vizRaf = 0;

function mulberry32(seed) {
  let a = seed >>> 0;
  return () => {
    a = (a + 0x6d2b79f5) >>> 0;
    let t = Math.imul(a ^ (a >>> 15), 1 | a);
    t = (t + Math.imul(t ^ (t >>> 7), 61 | t)) ^ t;
    return ((t ^ (t >>> 14)) >>> 0) / 4294967296;
  };
}

function hashString(text) {
  let hash = 2166136261;
  for (let i = 0; i < text.length; i += 1) {
    hash ^= text.charCodeAt(i);
    hash = Math.imul(hash, 16777619);
  }
  return hash >>> 0;
}

function seedViz(key) {
  if (key === vizSeedKey) return;
  vizSeedKey = key;
  const random = mulberry32(hashString(key || 'idle'));
  vizPhase = Array.from({ length: VIZ_BARS }, () => random() * Math.PI * 2);
  vizFreq = Array.from({ length: VIZ_BARS }, () => 0.6 + random() * 3.4);
}

function readVizColors() {
  const style = getComputedStyle(document.documentElement);
  vizColors = [
    style.getPropertyValue('--art-1').trim() || '#8b5cf6',
    style.getPropertyValue('--art-2').trim() || '#9d74f8',
  ];
}

function drawViz() {
  vizRaf = 0;
  const canvas = el.viz;
  if (!canvas || !canvas.isConnected) return;
  const state = store.get();
  seedViz(trackKey(state.current?.track) || 'idle');

  const dpr = Math.min(2, window.devicePixelRatio || 1);
  const width = canvas.clientWidth;
  const height = canvas.clientHeight;
  /* 캔버스가 아직(또는 영영) 0×0 이다.
   *
   * **여기서 `scheduleViz()` 를 바로 부르면 안 된다.** 수다 배치는 `.viz` 를
   * `display:none` 으로 감춰서(`portal.css`) 폭이 영원히 0 이다. 그러면 아무것도 그리지
   * 않는 프레임을 초당 60번 영원히 돈다 — 배터리만 먹고 화면에는 아무 일도 없다.
   *
   * 잠깐 뒤에 다시 본다. 배치가 바뀌어 다시 보이게 되면 그때 크기가 잡히고, 계속 숨어
   * 있으면 4배 느리게 헛돌 뿐이다. 어차피 배치 전환·곡 변경 때 따로 깨워 준다. */
  if (!width || !height) { setTimeout(scheduleViz, 250); return; }
  if (canvas.width !== Math.round(width * dpr) || canvas.height !== Math.round(height * dpr)) {
    canvas.width = Math.round(width * dpr);
    canvas.height = Math.round(height * dpr);
  }
  const g = canvas.getContext('2d');
  g.setTransform(dpr, 0, 0, dpr, 0, 0);
  g.clearRect(0, 0, width, height);

  const playing = state.current && !state.player?.isPaused;
  const position = clock.position();
  const beat = 0.55 + 0.45 * Math.sin(position * 3.1);
  const gradient = g.createLinearGradient(0, height, 0, 0);
  gradient.addColorStop(0, vizColors[0]);
  gradient.addColorStop(1, vizColors[1]);
  g.fillStyle = gradient;

  const gap = 2;
  const barWidth = Math.max(1.5, (width - gap * (VIZ_BARS - 1)) / VIZ_BARS);

  for (let i = 0; i < VIZ_BARS; i += 1) {
    const edge = Math.sin((i / (VIZ_BARS - 1)) * Math.PI);      // 가장자리는 낮게
    const wave = Math.abs(Math.sin(position * vizFreq[i] + vizPhase[i]));
    const target = playing ? (0.14 + wave * 0.8 * beat) * (0.35 + edge * 0.65) : 0.06 + edge * 0.04;
    vizLevel[i] += (target - vizLevel[i]) * (playing ? 0.22 : 0.06);
    const barHeight = Math.max(2, vizLevel[i] * height);
    const x = i * (barWidth + gap);
    g.globalAlpha = 0.35 + vizLevel[i] * 0.65;
    roundRect(g, x, height - barHeight, barWidth, barHeight, Math.min(barWidth / 2, 2));
    g.fill();
  }
  g.globalAlpha = 1;

  // 멈춰 있고 파형도 다 가라앉았으면 루프를 끊는다. 재생이 시작되면 renderNow가 다시 깨운다.
  if (!playing) {
    let settled = true;
    for (let i = 0; i < VIZ_BARS; i += 1) {
      if (Math.abs(vizLevel[i] - (0.06 + Math.sin((i / (VIZ_BARS - 1)) * Math.PI) * 0.04)) > 0.004) { settled = false; break; }
    }
    if (settled) return;
  }
  scheduleViz();
}

function roundRect(g, x, y, w, hh, r) {
  g.beginPath();
  if (g.roundRect) { g.roundRect(x, y, w, hh, r); return; }
  g.moveTo(x, y + hh);
  g.lineTo(x, y + r);
  g.quadraticCurveTo(x, y, x + r, y);
  g.lineTo(x + w - r, y);
  g.quadraticCurveTo(x + w, y, x + w, y + r);
  g.lineTo(x + w, y + hh);
  g.closePath();
}

function scheduleViz() {
  if (vizRaf || document.hidden || prefersReduced()) return;
  vizRaf = requestAnimationFrame(drawViz);
}

/* ── 가사 ── */

let lyricsOpen = prefGet('lyricsOpen') === '1';
let lyricsFull = false;
let lyricsLines = [];
let lyricsActive = -1;

function toggleLyrics() {
  lyricsOpen = !lyricsOpen;
  prefSet('lyricsOpen', lyricsOpen ? '1' : '0');
  el.lyricsToggle.setAttribute('aria-expanded', String(lyricsOpen));
  el.lyricsToggle.classList.toggle('btn--primary', lyricsOpen);
  if (panelMode()) {
    // 패널형에서는 가사도 하나의 패널이다. 여닫기 = 패널 추가/닫기.
    if (lyricsOpen) addDockPanel('lyrics');
    else if (openPanels().has('lyrics')) closeDockPanel('lyrics');
  } else {
    el.lyricsBox.hidden = !lyricsOpen;
  }
  if (lyricsOpen) loadLyrics();
}

async function loadLyrics() {
  if (!store.get().current) {
    clear(el.lyricsView).appendChild(emptyState('🎤', '재생 중인 곡이 없어요', null));
    return;
  }
  clear(el.lyricsView).appendChild(h('div', { class: 'hint' }, '가사를 찾는 중이에요…'));
  try {
    const data = await api('/lyrics');
    store.patch({ lyrics: data });
    renderLyrics();
  } catch (error) {
    clear(el.lyricsView).appendChild(emptyState('🎤', '가사를 못 찾았어요', error.message));
  }
}

function renderLyrics() {
  const lyrics = store.get().lyrics;
  clear(el.lyricsView);
  lyricsLines = [];
  lyricsActive = -1;
  if (!lyrics || (!lyrics.plainText && !(lyrics.syncedLines || []).length)) {
    el.lyricsView.appendChild(emptyState('🎤', '이 곡의 가사를 못 찾았어요', null));
    return;
  }
  const synced = lyrics.syncedLines || [];
  if (!lyricsFull && synced.length) {
    for (const line of synced) {
      const node = h('div', { class: 'lyrics__line' }, line.text || ' ');
      node.__ms = line.startMs;
      lyricsLines.push(node);
      el.lyricsView.appendChild(node);
    }
    highlightLyrics(clock.position());
  } else {
    el.lyricsView.appendChild(h('div', { class: 'lyrics__plain' },
      lyrics.plainText || synced.map((line) => line.text).join('\n')));
  }
}

function highlightLyrics(position) {
  if (!lyricsOpen || !lyricsLines.length) return;
  const ms = position * 1000;
  let active = -1;
  for (let i = 0; i < lyricsLines.length; i += 1) {
    if (lyricsLines[i].__ms <= ms) active = i; else break;
  }
  if (active === lyricsActive) return;
  lyricsActive = active;
  lyricsLines.forEach((node, index) => {
    node.classList.toggle('lyrics__line--on', index === active);
    node.classList.toggle('lyrics__line--near', Math.abs(index - active) === 1);
  });
  if (active >= 0 && !document.hidden) scrollLyricLineIntoView(lyricsLines[active]);
}

/* 가사 한 줄을 **자기 상자 안에서만** 따라간다.
 *
 * 예전에는 `scrollIntoView({ block: 'center' })` 였는데, 그건 스크롤 가능한 **조상 전부**를
 * 움직인다. 2단 배치는 `.portal__grid` 가 유일한 바깥 스크롤러라(`portal.css` 의
 * `:root[data-layout="two"] .portal__grid { overflow-y: auto }`) 가사 한 줄이 바뀔 때마다
 * 스테이지와 레일이 통째로 위아래로 밀렸다 — "페이지가 튄다" 가 그것이다.
 *
 * 그래서 **누구를 스크롤할지 코드가 정한다.** 배치마다 스크롤 주체가 달라도(3단은
 * `.lyrics__view`, 패널은 `.dk-body`) 같은 규칙 하나로 맞는다.
 *
 * `.portal__grid` 에서 멈추는 것이 이 함수의 핵심이다. 거기까지 올라갔다는 것은
 * "가사 상자가 스스로 넘치지 않는다" 는 뜻이고, 그때는 **아무것도 안 하는 것이 맞다** —
 * 페이지를 움직여 봐야 사용자가 보고 있던 다른 것이 같이 밀릴 뿐이다. */
function scrollLyricLineIntoView(line) {
  const smooth = !prefersReduced();
  for (let node = line.parentElement; node && node !== document.body; node = node.parentElement) {
    if (node.classList.contains('portal__grid')) return;
    // 1px 여유 — 소수점 레이아웃에서 넘치지 않는 상자가 넘친 것으로 잡히는 것을 막는다.
    if (node.scrollHeight - node.clientHeight <= 1) continue;
    /* `offsetTop` 을 쓰지 않는다 — 그건 `offsetParent` 기준이라 여기서 고른 상자와
     * 다를 수 있다. 화면 좌표 차이는 누가 `position` 을 갖고 있든 항상 맞는다. */
    const line_ = line.getBoundingClientRect();
    const box = node.getBoundingClientRect();
    const target = node.scrollTop + (line_.top - box.top) - (node.clientHeight - line_.height) / 2;
    node.scrollTo({ top: Math.max(0, target), behavior: smooth ? 'smooth' : 'auto' });
    return;
  }
}

/* ═══════════════════════ 우측 탭 ═══════════════════════ */

let activeSideTab = localStorage.getItem(LS.sideTab) || 'chat';

function buildSide() {
  el.sideTabs = SIDE_TABS.map((tab) => {
    const badge = h('span', { class: 'badge', hidden: true }, '0');
    const node = h('button', {
      class: 'tab', type: 'button', role: 'tab', id: `sidetab-${tab.id}`,
      'aria-selected': String(tab.id === activeSideTab), dataset: { side: tab.id },
      tip: tab.label,
      onClick: () => openSide(tab.id),
    }, h('span', { 'aria-hidden': 'true' }, tab.icon), h('span', null, tab.label), badge);
    node.__badge = badge;
    return node;
  });
  bindTablistKeys(el.sideTabs, (node) => openSide(node.dataset.side));

  // 제안은 탭이 아니라 헤더 버튼 + 모달이다 (§11). 알맹이는 여기서 한 번만 만들어 두고 모달이 빌려 쓴다.
  el.suggestPane = buildSuggestPane();

  el.sidePanes = {
    chat: buildChatPane(),
    members: buildMembersPane(),
    recent: buildRecentPane(),
    audit: buildAuditPane(),
  };
  for (const [id, pane] of Object.entries(el.sidePanes)) pane.hidden = id !== activeSideTab;

  el.sideBody = h('div', { class: 'side__body', 'data-testid': 'tab-body' }, ...Object.values(el.sidePanes));
  return h('div', { class: 'pane' },
    h('div', { class: 'pane__tabs', role: 'tablist', 'aria-label': '우측 패널' }, el.sideTabs),
    el.sideBody);
}

function openSide(id) {
  activeSideTab = id;
  try { localStorage.setItem(LS.sideTab, id); } catch { /* 시크릿 모드 */ }
  if (panelMode()) { focusDockPanel(id); return; }

  for (const tab of el.sideTabs) tab.setAttribute('aria-selected', String(tab.dataset.side === id));
  for (const [key, pane] of Object.entries(el.sidePanes)) pane.hidden = key !== id;

  if (narrowScreen()) document.body.dataset.pane = 'side';
  else if (drawerActive()) openDrawer(true);

  if (id === 'chat') markChatRead();
  if (id === 'audit') loadAudit();
  syncMobileTabs();
  marquee.scan(el.side);
}

function openDrawer(open) {
  el.side.dataset.open = open ? '1' : '0';
  el.drawerBtn?.setAttribute('aria-expanded', String(!!open));
  syncScrim();
}

/** 좌우 어느 쪽이든 열려 있으면 뒷막이 하나만 깔린다. */
function syncScrim() {
  const open = el.side?.dataset.open === '1' || el.rail?.dataset.open === '1';
  if (open && !el.scrim) {
    el.scrim = h('div', {
      class: 'side-scrim',
      onClick: () => { openDrawer(false); openRailDrawer(false); },
    });
    document.body.appendChild(el.scrim);
  } else if (!open && el.scrim) {
    el.scrim.remove();
    el.scrim = null;
  }
}

/* ── 채팅 ── */

function buildChatPane() {
  el.chatLog = h('div', { class: 'chat__log', 'data-testid': 'chat-messages', role: 'log', 'aria-label': '채팅' });
  el.chatJump = h('button', {
    class: 'btn btn--sm btn--primary', type: 'button', hidden: true,
    style: { position: 'absolute', left: '50%', top: '-38px', transform: 'translateX(-50%)' },
    onClick: () => { scrollChatToEnd(true); markChatRead(); },
  }, '새 메시지 ↓');

  el.chatInput = h('textarea', {
    class: 'field', 'data-testid': 'chat-input', maxlength: '2000', rows: '1',
    placeholder: '메시지 입력 — @이름, #곡 이름',
    onInput: () => { autoGrow(el.chatInput); updateAutocomplete(); },
    onKeydown: onChatKeydown,
    onFocus: markChatRead,
  });

  el.chatSend = bindAct(h('button', {
    class: 'btn btn--primary', type: 'button', 'data-testid': 'chat-send', tip: '보내기', 'data-tip-key': 'Enter',
  }, '보내기'), sendChat);

  el.chatReply = h('div', { class: 'compose__reply', hidden: true });
  el.ac = h('div', { class: 'ac', hidden: true, role: 'listbox' });
  el.chatHint = h('div', { class: 'compose__hint' },
    h('span', null, 'Enter 전송 · Shift+Enter 줄바꿈'),
    h('span', null, '@ 이름 · # 곡 제목'));

  el.compose = h('div', { class: 'compose' },
    el.chatJump,
    el.ac,
    el.chatReply,
    h('div', { class: 'compose__box' }, el.chatInput, el.chatSend),
    el.chatHint);

  el.chatLog.addEventListener('scroll', () => {
    if (nearChatEnd()) { el.chatJump.hidden = true; markChatRead(); }
  });

  return h('div', { class: 'tabpane chat', role: 'tabpanel', 'aria-labelledby': 'sidetab-chat' }, el.chatLog, el.compose);
}

/** 입력이 길어지면 늘어난다. 다만 손잡이로 정해 둔 높이보다 작아지지는 않는다. */
function autoGrow(node) {
  const floor = Number(layoutSizes().chat?.compose) || 36;
  node.style.height = 'auto';
  node.style.height = `${Math.min(260, Math.max(floor, node.scrollHeight))}px`;
}

function nearChatEnd() {
  return el.chatLog.scrollHeight - el.chatLog.scrollTop - el.chatLog.clientHeight < 80;
}

function scrollChatToEnd(smooth) {
  el.chatLog.scrollTo({ top: el.chatLog.scrollHeight, behavior: smooth && !prefersReduced() ? 'smooth' : 'auto' });
}

function renderChat(state) {
  const settings = state.settings || {};
  if (settings.chatEnabled === false) {
    list.reset(el.chatLog);
    el.chatLog.appendChild(emptyState('💬', '채팅이 꺼져 있어요', '서버 관리자가 다시 켤 수 있어요.'));
    setLock(el.chatSend, true, '서버 관리자가 채팅을 껐어요.');
    el.chatInput.disabled = true;
    return;
  }
  const messages = state.chat;
  const stick = nearChatEnd();

  if (!messages.length) {
    list.reset(el.chatLog);
    el.chatLog.appendChild(state.coldAt ? emptyState('💬', '아직 대화가 없어요', '첫 메시지를 남겨 보세요.') : skeletonRows(3));
  } else {
    list(el.chatLog, messages, (message) => message.id, createMessage,
      (node, message, index) => updateMessage(node, message, messages[index - 1]));
  }

  const locked = !can('chat');
  setLock(el.chatSend, locked, lockReason('chat'));
  el.chatInput.disabled = locked;
  el.chatInput.placeholder = locked ? lockReason('chat') : '메시지 입력 — @이름, #곡 이름';

  if (stick) scrollChatToEnd(false);
  else if (messages.length) el.chatJump.hidden = false;
  updateUnreadBadges();
}

function createMessage(message) {
  const node = h('article', { class: 'msg', dataset: { id: message.id } });
  node.__parts = {
    ava: personAvatar(message.userId, message.displayName, message.avatarUrl),
    main: h('div', { class: 'msg__col' }),
    tools: h('div', { class: 'msg__tools' }),
  };
  node.append(node.__parts.ava, node.__parts.main, node.__parts.tools);
  bindContextTarget(node, () => (node.__message ? messageMenu(node.__message) : null));
  return node;
}

function updateMessage(node, message, previous) {
  const state = store.get();
  const grouped = previous
    && String(previous.userId) === String(message.userId)
    && !message.replyTo
    && parseUtc(message.createdUtc) - parseUtc(previous.createdUtc) < 5 * 60 * 1000;

  const reactSig = (message.reactions || []).map((r) => `${r.emoji}:${r.count}:${r.reactedByMe ? 1 : 0}`).join(',');
  const sig = [message.id, message.content, message.deletedUtc || '', message.editedUtc || '', reactSig, grouped ? 1 : 0].join('|');
  // 반응 하나 눌렀다고 전체를 다시 그리지 않는다 — 바뀐 노드만 갱신한다
  if (node.__sig === sig) return;
  node.__sig = sig;
  node.__message = message;

  const mine = String(message.userId) === String(state.user?.id);
  const mentioned = (message.mentions || []).some((id) => String(id) === String(state.user?.id));
  node.className = `msg ${grouped ? 'msg--run' : 'msg--first'}${mentioned ? ' msg--mention' : ''}`;

  const p = node.__parts;
  const wantGutter = grouped;
  const isGutter = p.ava.classList.contains('msg__gutter');
  if (wantGutter !== isGutter) {
    const next = wantGutter
      ? h('div', { class: 'msg__gutter' }, fmtClock(message.createdUtc))
      : personAvatar(message.userId, message.displayName, message.avatarUrl);
    p.ava.replaceWith(next);
    p.ava = next;
  } else if (wantGutter) {
    p.ava.textContent = fmtClock(message.createdUtc);
  }

  clear(p.main);
  if (message.replyTo) {
    p.main.appendChild(h('button', {
      class: 'quote', type: 'button', tip: '답장한 원문으로 이동해요',
      onClick: () => jumpToMessage(message.replyTo.id),
    }, h('b', null, message.replyTo.displayName || '알 수 없음'), h('span', null, message.replyTo.preview || '삭제된 메시지')));
  }
  if (!grouped) {
    p.main.appendChild(h('div', { class: 'msg__head' },
      personButton(message.userId, message.displayName || '알 수 없음'),
      h('time', { class: 'msg__time', datetime: message.createdUtc || '', tip: fmtAgo(message.createdUtc) }, fmtClock(message.createdUtc))));
  }

  if (message.deletedUtc) {
    p.main.appendChild(h('div', { class: 'msg__body msg__body--gone' }, '삭제된 메시지'));
  } else {
    p.main.appendChild(renderMessageBody(message));
    p.main.appendChild(renderReactions(message));
  }

  clear(p.tools);
  if (!message.deletedUtc) {
    const react = bindAct(h('button', { class: 'iconbtn', type: 'button', tip: '반응 남기기', 'aria-label': '반응 남기기' }, '🙂'),
      (event) => openEmojiPicker(message.id, event.currentTarget));
    setLock(react, !can('chat'), lockReason('chat'));

    const reply = bindAct(h('button', { class: 'iconbtn', type: 'button', tip: '답장', 'aria-label': '답장' }, '↩'),
      () => setReply(message));
    setLock(reply, !can('chat'), lockReason('chat'));

    p.tools.append(react, reply);
    if (mine || can('chatDelete')) {
      p.tools.appendChild(bindAct(h('button', { class: 'iconbtn iconbtn--danger', type: 'button', tip: '삭제', 'aria-label': '삭제' }, '🗑'),
        async () => {
          if (await confirmSheet({ title: '메시지를 지울까요', desc: message.content?.slice(0, 80), danger: true, confirmText: '삭제' })) {
            call(() => api('/chat/delete', { body: { messageId: message.id } }));
          }
        }));
    }
  }
}

/** 이 서버에서 리모컨을 써 본 사람들의 표시 이름 — 멘션 하이라이트 판정에 쓴다. */
function knownNames() {
  const state = store.get();
  const names = new Set();
  for (const member of state.members) if (member.displayName) names.add(member.displayName.toLowerCase());
  for (const message of state.chat) if (message.displayName) names.add(message.displayName.toLowerCase());
  for (const item of state.queue) if (item.requestedByDisplay) names.add(item.requestedByDisplay.toLowerCase());
  return names;
}

/** @멘션과 #노래태그를 노드로 바꾼다. 문자열 연결이 아니라 노드 생성이라 XSS가 없다.
 *  이름과 곡 제목에는 공백이 들어가므로 '가장 긴 것부터' 맞춰본다. */
function renderMessageBody(message) {
  const body = h('div', { class: 'msg__body' });
  const text = escapeText(message.content || '');
  const names = (message.mentionNames || []).length
    ? new Set(message.mentionNames.map((name) => String(name).toLowerCase()))
    : knownNames();
  const tags = (message.tags || []).map((tag) => ({ tag, title: trackTitle(tag.track) }))
    .sort((a, b) => b.title.length - a.title.length);
  const nameList = [...names].sort((a, b) => b.length - a.length);

  let buffer = '';
  const flush = () => { if (buffer) { body.appendChild(document.createTextNode(buffer)); buffer = ''; } };

  let i = 0;
  while (i < text.length) {
    const char = text[i];
    const rest = text.slice(i + 1).toLowerCase();
    if (char === '#') {
      const hit = tags.find((row) => row.title && rest.startsWith(row.title.toLowerCase()));
      if (hit) { flush(); body.appendChild(tagChip(hit.tag)); i += 1 + hit.title.length; continue; }
    }
    if (char === '@') {
      const hit = nameList.find((name) => name && rest.startsWith(name));
      if (hit) {
        flush();
        body.appendChild(h('span', { class: 'msg__mention' }, `@${text.slice(i + 1, i + 1 + hit.length)}`));
        i += 1 + hit.length;
        continue;
      }
    }
    buffer += char;
    i += 1;
  }
  flush();
  if (message.editedUtc) body.appendChild(h('span', { class: 'msg__time' }, ' (수정됨)'));
  return body;
}

function tagChip(tag) {
  const chip = bindAct(h('button', { class: 'tagchip', type: 'button', tip: '이 곡을 대기열에 담기' },
    h('span', { 'aria-hidden': 'true' }, '♪'), h('span', null, trackTitle(tag.track))), () => enqueue(tag.track));
  setLock(chip, !can('search'), lockReason('search'));
  return chip;
}

function renderReactions(message) {
  const wrap = h('div', { class: 'reacts' });
  for (const reaction of message.reactions || []) {
    const who = (reaction.users || []).map((user) => user.displayName).filter(Boolean).slice(0, 8).join(', ');
    const button = bindAct(h('button', {
      class: 'react', type: 'button', 'aria-pressed': String(!!reaction.reactedByMe),
      tip: who ? `${who} 님이 눌렀어요` : `${reaction.emoji} ${reaction.count}`,
    }, h('span', null, reaction.emoji), h('span', null, String(reaction.count))),
      () => call(() => api('/chat/reaction', { body: { messageId: message.id, emoji: reaction.emoji } })));
    setLock(button, !can('chat'), lockReason('chat'));
    wrap.appendChild(button);
  }
  if (!message.deletedUtc) {
    const add = bindAct(h('button', { class: 'react react--add', type: 'button', tip: '반응 고르기', 'aria-label': '반응 고르기' }, '＋'),
      (event) => openEmojiPicker(message.id, event.currentTarget));
    setLock(add, !can('chat'), lockReason('chat'));
    wrap.appendChild(add);
  }
  return wrap;
}

function openEmojiPicker(messageId, anchor) {
  const picker = h('div', {
    class: 'pop',
    style: { display: 'grid', gridTemplateColumns: 'repeat(6, 1fr)', gap: '2px' },
  }, ...QUICK_EMOJI.map((emoji) => h('button', {
    class: 'iconbtn', type: 'button', 'aria-label': emoji,
    onClick: () => { picker.remove(); call(() => api('/chat/reaction', { body: { messageId, emoji } })); },
  }, emoji)));

  document.body.appendChild(picker);
  const rect = anchor.getBoundingClientRect();
  const box = picker.getBoundingClientRect();
  picker.style.left = `${Math.max(8, Math.min(rect.left - box.width / 2, window.innerWidth - box.width - 8))}px`;
  picker.style.top = `${Math.max(8, rect.top - box.height - 6)}px`;
  picker.querySelector('button')?.focus();

  const close = (event) => {
    if (picker.contains(event.target)) return;
    picker.remove();
    document.removeEventListener('pointerdown', close, true);
  };
  setTimeout(() => document.addEventListener('pointerdown', close, true), 0);
}

function setReply(message) {
  replyTo = { id: message.id, displayName: message.displayName, preview: (message.content || '').slice(0, 80) };
  clear(el.chatReply).append(
    h('span', null, `${replyTo.displayName}에게 답장: ${replyTo.preview}`),
    h('button', { class: 'iconbtn', type: 'button', tip: '답장 취소', 'aria-label': '답장 취소', onClick: clearReply }, '✕'));
  el.chatReply.hidden = false;
  el.chatInput.focus();
}

function clearReply() {
  replyTo = null;
  el.chatReply.hidden = true;
}

function jumpToMessage(messageId) {
  const node = el.chatLog.querySelector(`[data-id="${CSS.escape(String(messageId))}"]`);
  if (!node) { toast('원문이 오래돼서 화면에 없어요.', 'warn'); return; }
  flashNode(node);
}

function onChatKeydown(event) {
  if (acState && ['ArrowDown', 'ArrowUp', 'Enter', 'Tab', 'Escape'].includes(event.key)) {
    if (event.key === 'Escape') { closeAutocomplete(); return; }
    if (event.key === 'ArrowDown' || event.key === 'ArrowUp') {
      event.preventDefault();
      acState.index = (acState.index + (event.key === 'ArrowDown' ? 1 : -1) + acState.items.length) % acState.items.length;
      paintAutocomplete();
      return;
    }
    event.preventDefault();
    applyAutocomplete(acState.items[acState.index]);
    return;
  }
  if (event.key === 'Enter' && !event.shiftKey) { event.preventDefault(); sendChat(); }
  if (event.key === 'Escape' && replyTo) clearReply();
}

async function sendChat() {
  const content = el.chatInput.value.trim();
  if (!content) return;
  const tags = collectTags(content);
  const payload = { content, replyToMessageId: replyTo?.id || null, tags };
  el.chatInput.value = '';
  autoGrow(el.chatInput);
  clearReply();
  closeAutocomplete();
  try {
    await api('/chat', { body: payload });
    scrollChatToEnd(true);
  } catch (error) {
    el.chatInput.value = content;   // 실패하면 쓴 글을 돌려준다
    toast(error.message, 'danger');
  }
}

/** #제목 토큰을 대기열·최근에서 실제 트랙으로 묶어 보낸다. 제목의 공백까지 맞춰본다. */
function collectTags(content) {
  const state = store.get();
  const pool = [
    ...state.queue.map((item) => item.track),
    ...state.recent.map((row) => row.track || row),
    state.current?.track,
  ].filter(Boolean).map((track) => ({ track, title: trackTitle(track) }))
    .sort((a, b) => b.title.length - a.title.length);

  const tags = [];
  for (let i = 0; i < content.length; i += 1) {
    if (content[i] !== '#') continue;
    const rest = content.slice(i + 1).toLowerCase();
    const hit = pool.find((row) => row.title && rest.startsWith(row.title.toLowerCase()));
    if (!hit) continue;
    const key = trackKey(hit.track);
    if (!tags.some((tag) => tag.cacheKey === key)) tags.push({ cacheKey: key, track: hit.track });
    i += hit.title.length;
  }
  return tags;
}

/* ── 자동완성 (@멘션 / #노래태그) ── */

function updateAutocomplete() {
  const value = el.chatInput.value;
  const caret = el.chatInput.selectionStart ?? value.length;
  const before = value.slice(0, caret);
  const match = /([@#])([^\s@#]*)$/.exec(before);
  if (!match) { closeAutocomplete(); return; }

  const [, kind, needle] = match;
  const lower = needle.toLowerCase();
  const state = store.get();
  let items = [];

  if (kind === '@') {
    const seen = new Set();
    const people = [...state.members, ...state.chat.map((m) => ({ userId: m.userId, displayName: m.displayName, avatarUrl: m.avatarUrl }))];
    for (const person of people) {
      const name = person.displayName || '';
      if (!name || seen.has(String(person.userId))) continue;
      if (lower && !name.toLowerCase().includes(lower)) continue;
      seen.add(String(person.userId));
      items.push({ kind, text: name, label: name, icon: person.avatarUrl, sub: '멤버' });
      if (items.length >= 8) break;
    }
  } else {
    const pool = [...state.queue.map((item) => item.track), ...state.recent.map((row) => row.track || row)];
    const seen = new Set();
    for (const track of pool) {
      const title = trackTitle(track);
      if (!title || seen.has(trackKey(track))) continue;
      if (lower && !title.toLowerCase().includes(lower)) continue;
      seen.add(trackKey(track));
      items.push({ kind, text: title, label: title, icon: artUrl(track), sub: track.artist || track.provider || '' });
      if (items.length >= 8) break;
    }
  }

  if (!items.length) { closeAutocomplete(); return; }
  acState = { kind, from: caret - needle.length - 1, to: caret, items, index: 0 };
  paintAutocomplete();
}

function paintAutocomplete() {
  clear(el.ac);
  acState.items.forEach((item, index) => {
    el.ac.appendChild(h('button', {
      class: 'ac__item', type: 'button', role: 'option', 'aria-selected': String(index === acState.index),
      onMousedown: (event) => { event.preventDefault(); applyAutocomplete(item); },
    },
      item.icon ? h('img', { class: 'ava ava--sm', src: item.icon, alt: '' }) : h('span', null, acState.kind),
      h('span', null, item.label),
      item.sub ? h('span', { class: 'row__sub', style: { marginLeft: 'auto' } }, item.sub) : null));
  });
  el.ac.hidden = false;
}

function applyAutocomplete(item) {
  if (!item || !acState) return;
  const value = el.chatInput.value;
  const inserted = `${acState.kind}${item.text} `;
  el.chatInput.value = value.slice(0, acState.from) + inserted + value.slice(acState.to);
  const caret = acState.from + inserted.length;
  el.chatInput.setSelectionRange(caret, caret);
  closeAutocomplete();
  el.chatInput.focus();
  autoGrow(el.chatInput);
}

function closeAutocomplete() {
  acState = null;
  el.ac.hidden = true;
}

/* ── 미읽음 ── */

function markChatRead() {
  const messages = store.get().chat;
  if (messages.length) lastReadId = messages[messages.length - 1].id;
  unread = 0;
  updateUnreadBadges();
}

function updateUnreadBadges() {
  const tab = el.sideTabs.find((node) => node.dataset.side === 'chat');
  if (tab) {
    tab.__badge.textContent = unread > 99 ? '99+' : String(unread);
    tab.__badge.hidden = unread === 0;
  }
  el.drawerBadge.textContent = unread > 99 ? '99+' : String(unread);
  el.drawerBadge.hidden = unread === 0;
  const mobile = el.mobileTabs?.find((node) => node.dataset.pane === 'side');
  if (mobile) { mobile.__badge.textContent = String(unread); mobile.__badge.hidden = unread === 0; }
  // 알림을 껐으면 탭 제목 숫자도 안 띄운다 (§16 B3)
  notify.badge(titleBadgeOn() ? unread : 0);
}

/** 채팅이 **지금 실제로 눈앞에 있는가.**
 *
 * 예전 판정은 `activeSideTab === 'chat' && !hidden` 이었고, 배치를 전혀 몰랐다.
 * 그래서 양쪽으로 틀렸다.
 *
 * ① **드로어가 닫혀 있는데 '읽고 있다'고 쳤다.** 집중 배치는 폭과 무관하게 항상,
 *    3단은 1280px 미만, 2단은 981px 미만, DJ·수다도 좁아지면 사이드가 화면 밖으로
 *    빠진다. 그런데 채팅 pane 자체는 `hidden` 이 아니라서 `active === true` 가 됐다.
 *    결과: 미읽음이 안 오르고, 헤더 배지도 안 뜨고, **나를 부른 멘션 토스트조차
 *    안 떴다.** 닫힌 문 뒤로 대화가 다 지나갔다.
 *
 * ② **패널 배치에서는 채팅이 눈앞인데 배지가 쌓였다.** 도크 탭을 눌러도
 *    `activateDockPanel` 은 `activeSideTab` 을 갱신하지 않는다. 지난 세션 값이
 *    `audit` 이면 채팅을 보고 있어도 미읽음이 계속 올랐다.
 *
 * `offsetParent` 로 퉁칠 수 없다 — 드로어는 `position: fixed` 라 열려 있어도
 * `offsetParent` 가 `null` 이다. 그래서 배치별로 정직하게 나눠 본다. */
function chatIsOnScreen() {
  if (document.hidden) return false;
  const pane = el.sidePanes?.chat;
  if (!pane || pane.hidden) return false;
  // 패널 배치: 활성 탭 여부가 곧 `pane.hidden` 이다. `activeSideTab` 은 안 따라온다.
  if (panelMode()) return true;
  if (activeSideTab !== 'chat') return false;
  // 사이드가 드로어로 빠지는 구간이면 **열려 있어야** 보이는 것이다.
  if (drawerActive()) return el.side?.dataset.open === '1';
  return true;
}

function onChatArrived(message) {
  const state = store.get();
  const mine = String(message.userId) === String(state.user?.id);
  const active = chatIsOnScreen();
  if (!mine && !active) {
    unread += 1;
    updateUnreadBadges();
  }
  const mentioned = (message.mentions || []).some((id) => String(id) === String(state.user?.id));
  if (mentioned && !mine) {
    pushNotify('mention', { title: `${message.displayName}님이 불렀어요`, body: message.content, icon: message.avatarUrl });
    if (!active) toast(`${message.displayName}님이 나를 불렀어요`, 'info');
  }
  // 내 메시지에 답장이 달렸을 때도 알려 준다 (§16 B3의 종류 3번)
  const repliedToMe = message.replyTo && state.chat.some((row) => row.id === message.replyTo.id
    && String(row.userId) === String(state.user?.id));
  if (repliedToMe && !mine && !mentioned) {
    pushNotify('reply', { title: `${message.displayName}님이 답장했어요`, body: message.content, icon: message.avatarUrl });
  }
}

/* ── 멤버 ── */

function buildMembersPane() {
  el.memberBody = h('div', { class: 'scroll', style: { flex: '1', minHeight: '0' } });
  return h('div', { class: 'tabpane', role: 'tabpanel', 'aria-labelledby': 'sidetab-members' }, el.memberBody);
}

function renderMembers(state) {
  clear(el.memberBody);
  const intents = state.intentStatus || {};
  if (intents.members === false) {
    el.memberBody.appendChild(h('div', { class: 'banner banner--warn' },
      h('span', { class: 'banner__icon' }, '⚠'),
      h('div', { class: 'banner__text' }, '멤버 목록 권한(Server Members Intent)이 꺼져 있어서 전체 목록은 못 보여드려요. 지금 듣거나 보고 있는 사람만 나와요.')));
  }

  const presence = state.presence || {};
  const bot = presence.bot || null;
  const listening = new Set((presence.listening || []).map(String));
  const otherVoice = new Set((presence.inOtherVoice || []).map(String));
  const viewing = new Set((presence.viewing || []).map(String));
  const online = presence.online || {};

  // 봇이 음성에 없으면 '이 채널에서 듣는 중'은 있을 수 없다. 서버가 실수로 채워 보내도 여기서 막는다.
  const botInVoice = bot ? !!bot.inVoice : true;
  if (!botInVoice) listening.clear();

  if (bot && bot.inGuild !== false) {
    el.memberBody.appendChild(h('div', { class: 'mnote' }, botInVoice
      ? `봇은 지금 ${bot.voiceChannelName ? `'${bot.voiceChannelName}'` : '음성 채널'}에 있어요.`
      : '봇이 음성 채널에 없어서 같이 듣는 사람도 없어요.'));
  }

  const buckets = { listening: [], otherVoice: [], viewing: [], online: [], offline: [] };
  const members = state.members.length ? state.members : synthesizeMembers(state, listening, otherVoice, viewing);
  for (const member of members) {
    const id = String(member.userId ?? member.id);
    const status = online[id] || 'offline';
    if (listening.has(id)) buckets.listening.push({ member, status: 'listening' });
    else if (otherVoice.has(id)) buckets.otherVoice.push({ member, status: 'othervoice' });
    else if (viewing.has(id)) buckets.viewing.push({ member, status: 'viewing' });
    else if (status !== 'offline') buckets.online.push({ member, status });
    else buckets.offline.push({ member, status: 'offline' });
  }

  const groups = [
    ['listening', '🎧 이 채널에서 듣는 중', buckets.listening],
    ['otherVoice', '🔈 다른 채널에 있어요', buckets.otherVoice],
    ['viewing', '🖥 리모컨 보는 중', buckets.viewing],
    ['online', '🟢 온라인', buckets.online],
    ['offline', '⚪ 오프라인', buckets.offline],
  ];
  let any = false;
  for (const [key, title, rows] of groups) {
    if (!rows.length) continue;
    if (key === 'online' && intents.presences === false) continue;
    any = true;
    const group = h('div', { class: 'mgroup' },
      h('div', { class: 'mgroup__title' }, title, h('span', { class: 'count' }, String(rows.length))));
    for (const row of rows) group.appendChild(memberRow(row.member, row.status));
    el.memberBody.appendChild(group);
  }
  if (!any) el.memberBody.appendChild(emptyState('👥', '표시할 멤버가 없어요', null));
}

/** 멤버 목록 인텐트가 꺼져 있어도 접속 중인 사람은 보여준다. */
function synthesizeMembers(state, listening, otherVoice, viewing) {
  const map = new Map();
  const add = (id, name, avatarUrl) => {
    if (!id || map.has(String(id))) return;
    map.set(String(id), { userId: id, displayName: name || `사용자 ${String(id).slice(-4)}`, avatarUrl });
  };
  for (const message of state.chat) add(message.userId, message.displayName, message.avatarUrl);
  for (const item of state.queue) add(item.requestedByUserId, item.requestedByDisplay);
  if (state.current) add(state.current.requestedByUserId, state.current.requestedByDisplay);
  add(state.user?.id, state.user?.displayName, state.user?.avatarUrl);
  for (const id of [...listening, ...otherVoice, ...viewing]) add(id, null, null);
  return [...map.values()];
}

const STATUS_TIP = {
  listening: '봇과 같은 음성 채널에 있어요',
  othervoice: '다른 음성 채널에 있어요',
  viewing: '리모컨을 보고 있어요',
  online: '디스코드에 접속해 있어요',
  idle: '자리를 비웠어요',
  dnd: '다른 용무 중이에요',
  offline: '지금은 접속해 있지 않아요',
};

function memberRow(member, status) {
  const id = String(member.userId ?? member.id);
  const name = member.displayName || '알 수 없음';
  const row = h('div', { class: `member member--${status}` },
    personAvatar(id, name, member.avatarUrl, 'sm'),
    h('span', { class: `dot dot--${status}`, tip: STATUS_TIP[status] || '접속 상태예요' }),
    h('span', { class: 'member__name' }, personButton(id, name)),
    // 같이보기 중인 사람에게 표를 붙인다 (§39). 누가 보고 있는지 알아야 합류할 마음이 든다.
    ((store.get().watch?.watchers) || []).map(String).includes(id)
      ? h('span', { class: 'chip chip--accent', tip: '지금 영상으로 같이 보고 있어요' }, '🎬') : null,
    member.tier && member.tier !== 'member'
      ? h('span', { class: `tier tier--${member.tier}`, tip: TIERS[member.tier]?.desc || '' }, TIERS[member.tier]?.icon || '') : null);

  if (can('suspend') && id !== String(store.get().user?.id)) {
    row.appendChild(h('div', { class: 'member__acts' },
      bindAct(h('button', { class: 'iconbtn iconbtn--danger', type: 'button', tip: '이 사람의 조작을 잠시 막아요', 'aria-label': '정지' }, '⛔'),
        () => openSuspendSheet(member))));
  }
  bindContextTarget(row, () => personMenu(id, name));
  return row;
}

async function openSuspendSheet(member) {
  let scope = 'chat';
  let minutes = 30;
  const reason = h('input', { class: 'field', placeholder: '사유 (선택)' });

  const scopeRow = h('div', { class: 'lib__seg', style: { padding: '0' } },
    ...Object.entries(SCOPE_LABELS).map(([id, label]) => h('button', {
      class: 'seg', type: 'button', 'aria-pressed': String(id === scope), dataset: { seg: id },
      onClick: (event) => {
        scope = id;
        for (const node of scopeRow.children) node.setAttribute('aria-pressed', String(node.dataset.seg === id));
        event.preventDefault();
      },
    }, label)));

  const durationRow = h('div', { class: 'lib__seg', style: { padding: '0' } },
    ...[[5, '5분'], [30, '30분'], [180, '3시간'], [0, '무기한']].map(([value, label]) => h('button', {
      class: 'seg', type: 'button', 'aria-pressed': String(value === minutes), dataset: { seg: String(value) },
      onClick: () => {
        minutes = value;
        for (const node of durationRow.children) node.setAttribute('aria-pressed', String(Number(node.dataset.seg) === value));
      },
    }, label)));

  const ok = await sheet({
    title: `${member.displayName} 정지`,
    desc: '기능별로, 정해진 기간 동안만 막아요. 언제든 풀 수 있어요.',
    body: h('div', { style: { display: 'grid', gap: 'var(--sp-4)' } },
      h('div', null, h('div', { class: 'hint' }, '무엇을 막을지'), scopeRow),
      h('div', null, h('div', { class: 'hint' }, '얼마나'), durationRow),
      reason),
    danger: true,
    dismissValue: false,
    actions: [{ label: '취소', kind: 'ghost', value: false }, { label: '정지', kind: 'danger', value: true }],
  }).result;

  if (!ok) return;
  await call(() => api('/suspensions', {
    body: { userId: member.userId ?? member.id, scope, minutes, reason: reason.value.trim() || null },
  }), `${member.displayName}님을 정지했어요.`);
}

/* ── 제안 ── */

function buildSuggestPane() {
  el.suggestBody = h('div', { class: 'scroll', style: { flex: '1', minHeight: '0' } });
  const title = h('input', { class: 'field', placeholder: '제안 한 줄 요약', maxlength: '80' });
  const body = h('textarea', { class: 'field', placeholder: '어떻게 바뀌면 좋을지 적어 주세요.', maxlength: '1000' });
  const submit = bindAct(h('button', { class: 'btn btn--primary', type: 'button', tip: '제안 올리기' }, '올리기'), async () => {
    if (!title.value.trim()) { title.focus(); return; }
    const result = await call(() => api('/suggestions', { body: { title: title.value.trim(), body: body.value.trim() } }), '제안을 올렸어요.');
    if (result) { title.value = ''; body.value = ''; loadSuggestions(); }
  });
  el.suggestForm = h('div', { class: 'filterbar', style: { display: 'grid', gap: 'var(--sp-2)' } },
    title, body, h('div', { style: { textAlign: 'right' } }, submit));
  el.suggestSubmit = submit;

  return h('div', { class: 'tabpane sugpane' }, el.suggestForm, el.suggestBody);
}

/** 자주 쓰는 기능이 아니라 탭 자리가 아깝다. 헤더 버튼 → 모달로 연다 (§11). */
let suggestModalOpen = false;

function openSuggestModal() {
  suggestUnread = false;
  suggestModalOpen = true;
  el.suggestDot.hidden = true;
  loadSuggestions();
  const handle = sheet({
    title: '💡 제안',
    desc: '불편한 걸 적어 두면 반영될 수도 있어요. 다른 사람 제안에 공감할 수도 있고요.',
    wide: true,
    body: el.suggestPane,
    dismissValue: false,
    actions: [{ label: '닫기', kind: 'primary', value: false }],
  });
  handle.result.then(() => { suggestModalOpen = false; });
}

async function loadSuggestions() {
  clear(el.suggestBody).appendChild(skeletonRows(3));
  try {
    const data = await api('/suggestions');
    store.patch({ suggestions: data?.items || [] });
  } catch (error) {
    clear(el.suggestBody).appendChild(emptyState('💡', '제안을 못 불러왔어요', error.message));
  }
}

const SUGGEST_STATUS = {
  open: ['접수됨', 'chip'],
  reviewing: ['검토 중', 'chip chip--info'],
  planned: ['반영 예정', 'chip chip--accent'],
  done: ['반영됨', 'chip chip--ok'],
  declined: ['보류', 'chip chip--warn'],
};

function renderSuggestions(state) {
  setLock(el.suggestSubmit, !can('suggest'), lockReason('suggest'));
  clear(el.suggestBody);
  const items = [...state.suggestions].sort((a, b) => (b.votes || 0) - (a.votes || 0) || parseUtc(b.createdUtc) - parseUtc(a.createdUtc));
  if (!items.length) {
    el.suggestBody.appendChild(emptyState('💡', '아직 제안이 없어요', '불편한 걸 적어두면 반영될 수도 있어요.'));
    return;
  }
  for (const item of items) {
    const [label, chipClass] = SUGGEST_STATUS[item.status] || SUGGEST_STATUS.open;
    const voteBtn = bindAct(h('button', {
      class: 'vote', type: 'button', 'aria-pressed': String(!!item.votedByMe), tip: '공감',
    }, `👍 ${item.votes || 0}`), () => call(async () => {
      await api('/suggestions/vote', { body: { suggestionId: item.id } });
      loadSuggestions();
    }));
    setLock(voteBtn, !can('suggest'), lockReason('suggest'));

    const statusBtn = can('suggestStatus')
      ? bindAct(h('button', { class: 'iconbtn', type: 'button', tip: '상태 바꾸기', 'aria-label': '상태 바꾸기' }, '⋯'),
        () => openStatusSheet(item))
      : null;

    el.suggestBody.appendChild(h('article', { class: 'sug' },
      h('div', { class: 'sug__head' },
        h('span', { class: chipClass }, label),
        h('h3', { class: 'sug__title' }, item.title)),
      item.body ? h('p', { class: 'sug__body' }, item.body) : null,
      h('div', { class: 'sug__foot' },
        personAvatar(item.userId, item.displayName, item.avatarUrl, 'sm'),
        personButton(item.userId, item.displayName || '알 수 없음'),
        h('span', null, fmtDate(item.createdUtc)),
        h('span', { class: 'grow' }),
        voteBtn, statusBtn),
      item.statusNote ? h('p', { class: 'hint' }, `관리자: ${item.statusNote}`) : null));
  }
}

async function openStatusSheet(item) {
  let picked = item.status || 'open';
  const note = h('input', { class: 'field', placeholder: '한 줄 메모 (선택)', value: item.statusNote || '' });
  const row = h('div', { class: 'lib__seg', style: { padding: '0', flexWrap: 'wrap' } },
    ...Object.entries(SUGGEST_STATUS).map(([id, [label]]) => h('button', {
      class: 'seg', type: 'button', 'aria-pressed': String(id === picked), dataset: { seg: id },
      onClick: () => { picked = id; for (const node of row.children) node.setAttribute('aria-pressed', String(node.dataset.seg === id)); },
    }, label)));

  const ok = await sheet({
    title: '제안 상태', desc: item.title, body: h('div', { style: { display: 'grid', gap: 'var(--sp-3)' } }, row, note),
    dismissValue: false,
    actions: [{ label: '취소', kind: 'ghost', value: false }, { label: '저장', kind: 'primary', value: true }],
  }).result;
  if (!ok) return;
  await call(async () => {
    await api('/suggestions/status', { body: { suggestionId: item.id, status: picked, note: note.value.trim() || null } });
    loadSuggestions();
  }, '상태를 바꿨어요.');
}

/* ── 최근 ── */

function buildRecentPane() {
  el.recentBody = h('div', { class: 'scroll', style: { flex: '1', minHeight: '0', padding: '0 var(--sp-2) var(--sp-3)' } });
  el.recentAll = bindAct(h('button', { class: 'btn btn--sm', type: 'button', tip: '최근 목록을 한 번에 대기열로' }, '한번에 다시 담기'),
    async () => {
      const tracks = store.get().recent.slice(0, 20).map((row) => row.track || row);
      if (!tracks.length) return;
      const ok = await confirmSheet({ title: `${tracks.length}곡을 담을까요`, desc: '최근 재생한 곡을 순서대로 대기열에 넣어요.', confirmText: '담기' });
      if (!ok) return;
      let done = 0;
      for (const track of tracks) {
        try { await api('/queue', { body: { track } }); done += 1; } catch { /* 중복·한도는 건너뛴다 */ }
      }
      toast(done ? `${done}곡을 담았어요.` : '담긴 곡이 없어요. 이미 대기열에 있거나 한도에 걸렸어요.', done ? 'ok' : 'warn');
    });
  return h('div', { class: 'tabpane', role: 'tabpanel', 'aria-labelledby': 'sidetab-recent' },
    h('div', { class: 'filterbar', style: { display: 'flex', justifyContent: 'flex-end' } }, el.recentAll),
    el.recentBody);
}

function renderRecent(state) {
  setLock(el.recentAll, !canBulk(), lockReason('bulkEnqueue'));
  clear(el.recentBody);
  if (!state.recent.length) {
    el.recentBody.appendChild(emptyState('🕘', '최근 재생 기록이 없어요', null));
    return;
  }
  for (const row of state.recent) {
    const track = row.track || row;
    el.recentBody.appendChild(trackRow(track, 'recent',
      [fmtAgo(row.playedUtc), row.requestedByDisplay].filter(Boolean).join(' · ')));
  }
  marquee.scan(el.recentBody);
}

/* ── 활동 로그 ── */

/* ── 활동 로그 (§13) ──
 * 사람이 읽는 피드다. `settings.update` 같은 기계용 액션명과 전후값 JSON은 관리 콘솔 몫이다.
 * 문장(text)은 서버가 완성해서 내려준다 — 클라이언트가 액션명을 문장으로 바꾸는 로직을 갖지 않는다.
 */

/* **이 설정은 한 번도 저장된 적이 없었다.**
 *
 * 화면은 `["song","playlist"]` 같은 JSON 배열을 보냈는데 서버는 `song,playlist` 처럼
 * 콤마로 이은 값만 받는다. 그래서 칩을 누를 때마다 저장이 400 으로 튕겼다. 운영 DB 에
 * 이 키의 행이 **0개**인 것으로 확인했다. 더 나쁜 건, 이 API 는 키 하나가 틀리면
 * **묶음 전체를 거절**하는데 화면은 여러 설정을 0.3초 동안 모아 한 번에 보낸다 —
 * 로그 필터를 만지는 동안 같이 실려 간 다른 설정까지 함께 날아갔다.
 *
 * 서버 형식에 맞춘다. 저장된 적이 없으니 옮겨야 할 옛 값도 없다. 다만 예전 형식이
 * 어딘가 남아 있어도 조용히 읽히도록 둘 다 받아 준다. */
function parseAuditFilter(raw) {
  if (!raw || raw === 'none') return null;
  // 저장된 적은 없지만, 어딘가 남아 있어도 조용히 읽히게 옛 형식도 받는다.
  if (raw.startsWith('[')) {
    try { const p = JSON.parse(raw); return Array.isArray(p) ? p : null; } catch { return null; }
  }
  return raw.split(',').map((k) => k.trim()).filter(Boolean);
}

function auditKinds() {
  const parsed = parseAuditFilter(prefGet('auditFilter'));
  const list_ = parsed ? parsed.filter((key) => AUDIT_KINDS[key]) : null;
  /* 하나도 안 남으면 기본값으로 돌아간다. **보이는 동작은 예전 그대로다** — 이번에 고친
   * 것은 저장이 되느냐뿐이다. 빈 목록을 그대로 서버에 넘기면 `kinds=` 가 빈 값이 되는데,
   * 서버는 그걸 "분류를 안 골랐다" 로 읽어 오히려 전부 보여 준다. 뜻이 뒤집힌다. */
  return list_ && list_.length ? list_ : AUDIT_DEFAULT.slice();
}

function toggleAuditKind(key) {
  const current = new Set(auditKinds());
  if (current.has(key)) current.delete(key); else current.add(key);
  const next = [...current];
  // 서버가 받는 형식(콤마로 이은 분류 이름)으로 보낸다.
  prefSet('auditFilter', (next.length ? next : AUDIT_DEFAULT).join(','));
  store.patch({ audit: [] });
  syncAuditChips();
  loadAudit(true);
}

function buildAuditPane() {
  el.auditChips = h('div', { class: 'chiprow', role: 'group', 'aria-label': '로그 분류' },
    ...Object.entries(AUDIT_KINDS).map(([key, meta]) => h('button', {
      class: 'chipbtn', type: 'button', dataset: { kind: key },
      'aria-pressed': 'false',
      tip: `${meta.label} 기록을 보여줄지 정해요`,
      onClick: () => toggleAuditKind(key),
    }, `${meta.icon} ${meta.label}`)));

  el.auditFilter = h('input', {
    class: 'field', type: 'search', 'data-testid': 'audit-filter', placeholder: '사람 · 곡 제목으로 거르기',
    onInput: debounce(() => { auditQuery = el.auditFilter.value.trim().toLowerCase(); renderAudit(store.get()); }, 140),
  });
  el.auditHidden = h('button', {
    class: 'audit__more', type: 'button', hidden: true,
    tip: '켜지 않은 분류에 몇 줄이 숨어 있는지 알려드려요',
    onClick: () => {
      prefSet('auditFilter', Object.keys(AUDIT_KINDS).join(','));
      store.patch({ audit: [] });
      syncAuditChips();
      loadAudit(true);
    },
  });
  el.auditBody = h('div', { class: 'scroll', style: { flex: '1', minHeight: '0' } });
  syncAuditChips();

  return h('div', { class: 'tabpane', role: 'tabpanel', 'aria-labelledby': 'sidetab-audit' },
    h('div', { class: 'filterbar' }, el.auditFilter, el.auditChips, el.auditHidden),
    el.auditBody);
}

function syncAuditChips() {
  if (!el.auditChips) return;
  const on = new Set(auditKinds());
  for (const chip of el.auditChips.children) {
    chip.setAttribute('aria-pressed', String(on.has(chip.dataset.kind)));
  }
}

async function loadAudit(force) {
  if (!force && store.get().audit.length) return;
  clear(el.auditBody).appendChild(skeletonRows(4));
  try {
    const data = await api(`/audit?kinds=${encodeURIComponent(auditKinds().join(','))}`);
    store.patch({ audit: data?.entries || data || [] });
    if (Number.isFinite(data?.hiddenCount) && data.hiddenCount > 0) {
      el.auditHidden.textContent = `+ ${data.hiddenCount}개 더 (안 켠 분류에 있어요)`;
      el.auditHidden.hidden = false;
    } else {
      el.auditHidden.hidden = true;
    }
  } catch (error) {
    clear(el.auditBody).appendChild(emptyState('📜', '활동 로그를 못 불러왔어요', error.message));
  }
}

/** 서버가 아직 text 를 안 주면 예전 모양이라도 읽히게 최소한만 만든다. */
function auditText(entry) {
  if (entry.text) return entry.text;
  const who = entry.actorName || entry.displayName || '시스템';
  return `${who}님 · ${entry.action || '알 수 없는 동작'}`;
}

function renderAudit(state) {
  clear(el.auditBody);
  const on = new Set(auditKinds());
  const rows = state.audit.filter((entry) => {
    if (entry.kind && !on.has(entry.kind)) return false;
    if (!auditQuery) return true;
    return [auditText(entry), entry.actorName, entry.displayName, entry.trackTitle]
      .join(' ').toLowerCase().includes(auditQuery);
  });

  if (!rows.length) {
    el.auditBody.appendChild(emptyState('📜',
      auditQuery ? '조건에 맞는 기록이 없어요' : '아직 기록이 없어요',
      auditQuery ? '다른 단어로 찾아 보세요.' : '위 칩을 눌러 보고 싶은 분류를 골라 보세요.'));
    return;
  }

  for (const entry of rows) {
    const kind = AUDIT_KINDS[entry.kind] || { icon: '·', label: '기타' };
    const merged = Number(entry.mergedCount) || 0;
    const row = h('div', { class: `logrow${entry.success === false ? ' logrow--fail' : ''}` },
      h('time', { datetime: entry.createdUtc || '', tip: fmtAgo(entry.createdUtc) }, fmtClock(entry.createdUtc)),
      h('div', { class: 'logrow__main' },
        h('span', { class: 'logrow__kind', 'aria-hidden': 'true', tip: kind.label }, kind.icon),
        auditLine(entry, merged)));
    el.auditBody.appendChild(row);
  }
}

/** 서버 문장은 곡 제목을 `**아이브 - I AM**` 처럼 굵게 표시하라고 표시해 온다(models.rs `audit_text`).
 *  그걸 텍스트 노드로 그대로 붙이면 화면에 별표가 나온다. innerHTML은 안 쓰므로 여기서 직접 자른다.
 *  짝이 안 맞는 `**` 는 원문 그대로 둔다 — 제목에 별표가 들어 있을 수도 있다. */
function markdownBold(text) {
  const source = String(text || '');
  const nodes = [];
  let index = 0;
  for (;;) {
    const open = source.indexOf('**', index);
    if (open < 0) break;
    const close = source.indexOf('**', open + 2);
    if (close < 0) break;
    if (open > index) nodes.push(document.createTextNode(source.slice(index, open)));
    nodes.push(h('b', null, source.slice(open + 2, close)));
    index = close + 2;
  }
  if (index < source.length) nodes.push(document.createTextNode(source.slice(index)));
  return nodes.length ? nodes : [document.createTextNode(source)];
}

/** 합쳐진 줄은 펼칠 수 있어야 한다. 숫자만 보여주면 "뭘 넣은 거지?"가 남는다 (§13.3). */
function auditLine(entry, merged) {
  const text = auditText(entry);
  const actor = entry.actorId
    ? frag(personButton(entry.actorId, entry.actorName || '알 수 없음'), document.createTextNode(' '))
    : null;
  const bodyText = entry.actorId && entry.actorName && text.startsWith(entry.actorName)
    ? text.slice(entry.actorName.length)
    : text;

  /* **못 튼 곡은 이유를 같이 말한다.**
   *
   * 예전에는 제목만 나갔다. 그래서 듣던 사람에게는 곡이 아무 이유 없이 사라지는 것으로
   * 보였고, '문제' 칩을 눌러도 볼 것이 없었다. 서버가 사람 말 한 문장으로 접어서 주므로
   * (`AuditEntry::feed_item`) 그대로 붙이면 된다 — 원문은 관리 콘솔이 따로 본다.
   */
  const reason = entry.failureReason
    ? h('span', { class: 'logrow__why' }, ` — ${entry.failureReason}`)
    : null;

  /* 한 문장으로는 "왜 그런지" 까지 안 된다. 원문을 접어 두고 눌러서 보게 한다 —
   * 서버가 호스트 경로를 지우고 보낸다(`AuditFeedItem.failure_detail`).
   * 아래 합쳐진 줄 펼치기와 **같은 관용구**를 쓴다: 버튼 하나 + aria-expanded + hidden. */
  let detail = null;
  let detailToggle = null;
  if (entry.failureDetail && entry.failureDetail !== entry.failureReason) {
    detail = h('div', { class: 'logrow__items', hidden: true },
      h('div', { class: 'logrow__raw' }, entry.failureDetail));
    detailToggle = h('button', {
      class: 'logrow__toggle', type: 'button', 'aria-expanded': 'false',
      tip: '도구가 남긴 원문을 봐요',
      onClick: () => {
        detail.hidden = !detail.hidden;
        detailToggle.setAttribute('aria-expanded', String(!detail.hidden));
        detailToggle.textContent = detail.hidden ? '▸ 자세히' : '▾ 접기';
      },
    }, '▸ 자세히');
  }

  /* 합쳐진 줄의 항목은 서버가 `mergedItems` 라는 이름으로, **문자열 배열**로 준다
   * (`AuditFeedItem.merged_items`). 예전에는 `entry.items` 를 읽고 각 항목을 객체 취급했다 —
   * 이름도 모양도 어긋나서 **펼치기가 한 번도 뜬 적이 없다.** */
  const merges = entry.mergedItems || [];
  if (merged <= 1 || !merges.length) {
    return h('div', { class: 'logrow__text' }, actor, h('span', null, ...markdownBold(bodyText)), reason, detailToggle, detail);
  }

  const items = h('div', { class: 'logrow__items', hidden: true },
    ...merges.map((row) => h('div', { class: 'row__sub' }, `· ${row}`)));
  const toggle = h('button', {
    class: 'logrow__toggle', type: 'button', 'aria-expanded': 'false',
    tip: '무엇이 담겼는지 펼쳐 봐요',
    onClick: () => {
      items.hidden = !items.hidden;
      toggle.setAttribute('aria-expanded', String(!items.hidden));
      toggle.textContent = items.hidden ? `▸ ${merged}곡 보기` : '▾ 접기';
    },
  }, `▸ ${merged}곡 보기`);

  return h('div', { class: 'logrow__text' }, actor, h('span', null, ...markdownBold(bodyText)), reason, detailToggle, detail, toggle, items);
}

/* ═══════════════════════ 모바일 하단 탭바 ═══════════════════════ */

function buildMobileTabs() {
  const defs = [
    { id: 'search', icon: '🔎', label: '검색', pane: 'rail', rail: 'search' },
    { id: 'queue', icon: '📋', label: '대기열', pane: 'rail', rail: 'queue' },
    { id: 'now', icon: '▶', label: '재생', pane: 'stage' },
    { id: 'chat', icon: '💬', label: '채팅', pane: 'side', side: 'chat' },
    { id: 'more', icon: '⋯', label: '더보기', pane: 'side' },
  ];
  el.mobileTabs = defs.map((def) => {
    const badge = h('span', { class: 'badge', hidden: true }, '0');
    const node = h('button', {
      class: 'mtab', type: 'button', role: 'tab', dataset: { pane: def.pane, tab: def.id },
      'aria-selected': 'false',
      onClick: () => {
        if (def.id === 'more') { openMoreSheet(); return; }
        document.body.dataset.pane = def.pane;
        if (def.rail) setRailTab(def.rail);
        if (def.side) openSide(def.side);
        syncMobileTabs();
      },
    }, h('em', { 'aria-hidden': 'true' }, def.icon), def.label, badge);
    node.__badge = badge;
    node.__def = def;
    return node;
  });
  // `더보기` 는 시트를 여는 항목이라 화살표로 지나가되 열지는 않는다.
  bindTablistKeys(el.mobileTabs, (node) => { if (node.__def.id !== 'more') node.click(); });
  el.mtabs = h('nav', { class: 'mtabs', role: 'tablist', 'aria-label': '화면 전환' }, el.mobileTabs);
  return el.mtabs;
}

function syncMobileTabs() {
  const pane = document.body.dataset.pane;
  for (const node of el.mobileTabs) {
    const def = node.__def;
    const on = def.pane === pane
      && (!def.rail || def.rail === activeRailTab)
      && (!def.side || def.side === activeSideTab);
    node.setAttribute('aria-selected', String(on));
  }
}

async function openMoreSheet() {
  let handle = null;
  const railExtra = [
    { id: 'rail:charts', icon: '📈', label: '차트' },
    { id: 'rail:library', icon: '📚', label: '보관함' },
  ];
  const body = h('div', { style: { display: 'grid', gap: 'var(--sp-1)' } },
    ...railExtra.map((tab) => h('button', {
      class: 'dd__item', type: 'button', tip: `${tab.label} 화면으로 가요`,
      onClick: () => handle?.close(tab.id),
    }, h('span', null, tab.icon), h('span', null, tab.label))),
    ...SIDE_TABS.filter((tab) => tab.id !== 'chat').map((tab) => h('button', {
      class: 'dd__item', type: 'button', tip: `${tab.label} 화면으로 가요`,
      onClick: () => handle?.close(tab.id),
    }, h('span', null, tab.icon), h('span', null, tab.label))),
    h('button', {
      class: 'dd__item', type: 'button', tip: '제안 게시판을 열어요',
      onClick: () => handle?.close('modal:suggest'),
    }, h('span', null, '💡'), h('span', null, '제안')),
    h('button', {
      class: 'dd__item', type: 'button', tip: '내 기록을 봐요',
      onClick: () => handle?.close('modal:stats'),
    }, h('span', null, '📊'), h('span', null, '내 기록')),
    // 자동 재생 설정은 대기열 위 막대에도 있지만, 좁은 화면에서는 대기열 탭까지 가야 보인다.
    // 여기 한 줄을 더 두는 값이 그 왕복보다 싸다.
    h('button', {
      class: 'dd__item', type: 'button', tip: '자동 재생이 무엇을 근거로 고르는지 보고 바꿔요',
      onClick: () => handle?.close('modal:autoplay'),
    }, h('span', null, '📻'), h('span', null, '자동 재생')));

  handle = sheet({ title: '더 보기', body, dismissValue: null, actions: [] });
  const id = await handle.result;
  if (!id) return;
  if (id === 'modal:suggest') { openSuggestModal(); return; }
  if (id === 'modal:stats') { openStatsModal(null); return; }
  if (id === 'modal:autoplay') { openAutoplaySheet(); return; }
  if (id.startsWith('rail:')) {
    document.body.dataset.pane = 'rail';
    setRailTab(id.slice(5));
    syncMobileTabs();
    return;
  }
  document.body.dataset.pane = 'side';
  openSide(id);
  syncMobileTabs();
}

/* ═══════════════════════ 시트들 ═══════════════════════ */

function openModeSheet() {
  const current = store.get().queueMode;
  const points = votePoints();
  // 배점이 설정으로 바뀌었으면 설명도 같이 바뀌어야 한다 (§10.1)
  const formulaOf = (id) => (id === 'score'
    ? `📌 로 올린 곡 → (대기×${points.wait} + 👍×${points.like} + ⭐×${points.superLike} + 👎×${points.dislike}) 높은 순 → 신청 순`
    : MODES[id].formula);

  sheet({
    title: '왜 이 순서인가요',
    desc: '지금 이 서버는 아래 방식으로 순서를 정해요. 바꾸는 건 서버 관리자만 할 수 있어요.',
    wide: true,
    body: h('div', null,
      h('div', { class: 'modecmp' }, ...Object.entries(MODES).map(([id, mode]) => h('div', {
        class: 'modecmp__card', dataset: { active: id === current ? '1' : '0' },
      },
        h('h3', null, h('span', { 'aria-hidden': 'true' }, mode.icon), mode.label,
          id === current ? h('span', { class: 'chip chip--accent' }, '지금 이 방식') : null),
        h('p', null, mode.desc),
        h('code', null, formulaOf(id))))),
      h('div', { class: 'modecmp__note' },
        h('h3', null, '동점이면 어떻게 되나요'),
        h('p', null, '관리자가 맨 앞으로 올린 곡이 언제나 먼저 나가요. 그다음은 점수가 높은 순, 점수까지 같으면 먼저 신청한 곡이 앞이에요.'),
        h('h3', null, '순서가 저절로 움직여요'),
        h('p', null, `지금 이 서버는 ${sortPeriodSeconds()}초마다 순서를 다시 정해요. 대기열이 길어지면 주기가 더 늘어나요. 대기열 헤더의 숫자가 다음 재정렬까지 남은 초예요.`))),
    actions: can('sortMode')
      ? [{ label: '닫기', kind: 'ghost', value: false },
        { label: '관리 콘솔에서 바꾸기', kind: 'primary', value: 'admin', autofocus: true }]
      : [{ label: '닫기', kind: 'primary', value: false, autofocus: true }],
  }).result.then((value) => {
    if (value === 'admin') location.href = `/music/guilds/${ctx.guildId}/admin#queue`;
  });
}

function openPermissionSheet() {
  const state = store.get();
  const tier = TIERS[state.tier] || TIERS.member;
  const entries = state.permissions?.entries || fallbackEntries();
  const allowed = entries.filter((entry) => entry.allowed);
  const denied = entries.filter((entry) => !entry.allowed);

  // §23.3 마지막 문단: "'내 권한' 화면의 '할 수 없는 것' 목록에도 같은 이유와 대상을 붙여요.
  // 거기가 이 정보를 가장 차분하게 읽을 수 있는 자리예요." 서버는 이미 allowedCount /
  // allowedRoleNames 를 주고 있으니 클라가 붙이기만 하면 된다.
  const rowOf = (entry) => h('div', { class: `perm__row${entry.allowed ? '' : ' perm__row--no'}` },
    h('span', { 'aria-hidden': 'true' }, entry.allowed ? '✅' : '❌'),
    h('span', { class: 'label' }, entry.label || PERM_LABELS[entry.key] || entry.key),
    h('span', { class: 'why' },
      entry.ruleLabel || RULE_LABELS[entry.rule] || '',
      Array.isArray(entry.roleNames) && entry.roleNames.length ? ` (${entry.roleNames.join(', ')})` : '',
      entry.viaAdmin ? h('em', null, ' ← 관리자라 통과') : null,
      entry.reason && !entry.allowed ? ` · ${entry.reason}` : '',
      !entry.allowed && whoCan(entry) ? h('span', { class: 'perm__who' }, ` · ${whoCan(entry)}`) : null));

  const body = h('div', null,
    state.suspension ? h('div', { class: 'banner banner--danger', style: { borderRadius: 'var(--r-md)', marginBottom: 'var(--sp-4)' } },
      h('span', { class: 'banner__icon' }, '⛔'),
      h('div', { class: 'banner__text' },
        h('b', null, `${SCOPE_LABELS[state.suspension.scope] || '전체'} 정지 중`),
        document.createTextNode(` · ${suspensionRemain(state.suspension)}`),
        state.suspension.reason ? h('div', { class: 'hint' }, `사유: ${state.suspension.reason}`) : null)) : null,
    h('div', { class: 'perm__tier' },
      h('span', { class: 'big', 'aria-hidden': 'true' }, tier.icon),
      h('div', null, h('strong', null, tier.label), h('p', null, tier.desc))),
    allowed.length ? h('div', { class: 'perm__group' }, h('h3', null, '할 수 있는 것'), ...allowed.map(rowOf)) : null,
    denied.length ? h('div', { class: 'perm__group' }, h('h3', null, '할 수 없는 것'), ...denied.map(rowOf)) : null);

  sheet({
    title: '내 권한', body,
    actions: can('console')
      ? [{ label: '닫기', kind: 'ghost', value: false }, { label: '서버 관리 콘솔 열기 →', kind: 'primary', value: 'admin', autofocus: true }]
      : [{ label: '닫기', kind: 'primary', value: false, autofocus: true }],
  }).result.then((value) => {
    if (value === 'admin') location.href = `/music/guilds/${ctx.guildId}/admin`;
  });
}

/** 서버가 entries를 안 주면 can 맵으로라도 화면을 채운다. */
function fallbackEntries() {
  const permissions = store.get().permissions?.can || {};
  return Object.keys(PERM_LABELS).map((key) => ({
    key, label: PERM_LABELS[key], allowed: !!permissions[key], rule: null, ruleLabel: '',
  }));
}

/* ═══════════════════════ 배너 ═══════════════════════ */

function renderBanners(state) {
  clear(el.banners);
  el.portal.dataset.conn = state.conn;

  // 업데이트로 끊기는 건 사고가 아니다. 빨간 배너 대신 "곧 돌아와요" 를 띄운다.
  if (state.conn === 'restarting') {
    el.banners.appendChild(h('div', { class: 'banner banner--info', role: 'status' },
      h('span', { class: 'banner__icon' }, '🛠'),
      h('div', { class: 'banner__text' },
        state.restartNote || '업데이트 중이에요. 몇 초 뒤에 자동으로 다시 연결돼요.'),
      h('span', { class: 'spinner', 'aria-hidden': 'true' })));
  } else if (state.conn === 'reconnecting' || state.conn === 'down') {
    el.banners.appendChild(h('div', { class: `banner banner--${state.conn === 'down' ? 'danger' : 'warn'}`, role: 'status' },
      h('span', { class: 'banner__icon' }, state.conn === 'down' ? '⛔' : '⏳'),
      h('div', { class: 'banner__text' }, state.conn === 'down'
        ? '연결이 끊겼어요. 지금은 조작이 막혀요. 새로고침하면 다시 붙어요.'
        : '실시간 갱신이 끊겼어요. 다시 붙는 중이라 화면이 잠깐 옛날 것일 수 있어요.'),
      state.conn === 'down'
        ? h('button', { class: 'btn btn--sm', type: 'button', onClick: () => location.reload() }, '새로고침')
        : null));
  }

  // 봇이 이 서버에 아예 없으면 접속 요약이 아니라 배너로 크게 알린다
  const bot = state.presence?.bot;
  if (bot && bot.inGuild === false) {
    el.banners.appendChild(h('div', { class: 'banner banner--danger', role: 'status' },
      h('span', { class: 'banner__icon' }, '🤖'),
      h('div', { class: 'banner__text' },
        h('b', null, '봇이 이 서버에 없어요'),
        document.createTextNode(' · 봇을 다시 초대해야 재생과 대기열이 움직여요. 지금은 보기만 돼요.'))));
  }

  if (state.tier === 'viewer') {
    el.banners.appendChild(h('div', { class: 'banner banner--warn' },
      h('span', { class: 'banner__icon' }, '👀'),
      h('div', { class: 'banner__text' },
        h('b', null, '읽기 전용'),
        document.createTextNode(` · ${state.viewerReason || '이 서버에서 조작 권한이 없어요. 보기는 그대로 돼요.'}`))));
  }

  if (state.suspension) {
    el.banners.appendChild(h('div', { class: 'banner banner--danger' },
      h('span', { class: 'banner__icon' }, '⛔'),
      h('div', { class: 'banner__text' },
        h('b', null, `${SCOPE_LABELS[state.suspension.scope] || '전체'} 정지 중`),
        document.createTextNode(` · ${suspensionRemain(state.suspension)}`),
        state.suspension.reason ? document.createTextNode(` · ${state.suspension.reason}`) : null)));
  }

  if (state.intentStatus && state.intentStatus.presences === false && state.tier !== 'member') {
    el.banners.appendChild(h('div', { class: 'banner banner--info' },
      h('span', { class: 'banner__icon' }, 'ℹ'),
      h('div', { class: 'banner__text' }, '온라인 상태 권한(Presence Intent)이 꺼져 있어서 접속 상태 일부가 안 보여요.')));
  }
}

/* 새 버전 안내 — buildId가 다르면 알린다 */
let versionNagged = false;
function checkVersion(state) {
  if (versionNagged || !state.buildId || !ctx.buildId) return;
  if (state.buildId === ctx.buildId) return;
  versionNagged = true;
  confirmSheet({
    title: '새 버전이 올라왔어요',
    desc: '지금 보고 있는 화면은 이전 버전이에요. 새로고침하면 최신 화면으로 바뀌어요.',
    confirmText: '새로고침', cancelText: '나중에',
  }).then((ok) => { if (ok) location.reload(); });
}

/* 패치노트 (§30).
 *
 * 원본은 `docs/CHANGELOG.md` 하나고 exe 에 같이 들어 있다. 화면용으로 옮겨 적지 않는다 —
 * 두 벌이 되면 결국 화면 쪽이 낡는다.
 *
 * 마크다운은 여기서 아주 좁게만 해석한다. 범용 파서를 넣으면 그만큼 XSS 면이 넓어지는데,
 * 우리가 쓰는 문법은 제목·목록·표·코드·굵게가 전부다. **HTML 은 통째로 이스케이프**하고
 * 그 위에 우리가 아는 문법만 되살린다.
 */
function mdEscape(s) {
  return s.replace(/[&<>"]/g, (c) => ({ '&': '&amp;', '<': '&lt;', '>': '&gt;', '"': '&quot;' }[c]));
}

/* 한 덩이(문단·칸·항목) 안의 문법.
 *
 * **이스케이프가 먼저다.** 그래서 아래 정규식이 만나는 것은 이미 안전한 텍스트고,
 * `"` 도 `<` 도 남아 있지 않다. 링크 주소에 따옴표를 넣어 속성을 깨는 길이 막힌다. */
function mdInline(s) {
  return mdEscape(s)
    .replace(/`([^`]+)`/g, '<code>$1</code>')
    /* 링크는 `http(s)://` 로 시작할 때만 산다. `javascript:` 는 애초에 매치가 안 된다 —
     * 스킴을 검사해서 거르는 것이 아니라 **허용된 것만 문법으로 인정**하는 쪽이다. */
    /* 링크 글자 수에 상한이 있다. `[^\]]+` 를 열어 두면 `]` 가 없는 입력에서 시작점마다
     * 끝까지 되짚어 **길이의 제곱**으로 늘어난다(`[` 32000개에 293ms, 2000개엔 1.4ms).
     * 패치노트는 우리가 쓰는 글이라 실제로 그럴 일은 없지만, 상한 하나로 없앨 수 있는
     * 위험을 남겨 둘 이유가 없다. 200자 넘는 링크 글자는 어차피 링크가 아니다. */
    .replace(/\[([^\]]{1,200})\]\((https?:\/\/[^\s)]{1,500})\)/g,
      '<a href="$2" target="_blank" rel="noopener noreferrer">$1</a>')
    .replace(/\*\*([^*]+)\*\*/g, '<strong>$1</strong>')
    // 굵게를 먼저 처리한 뒤라 남은 홑 `*` 만 기울임이 된다.
    .replace(/(^|[^*])\*([^*\n]+)\*(?!\*)/g, '$1<em>$2</em>');
}

/** 패치노트 마크다운 → HTML (§30).
 *
 * 원본은 `docs/CHANGELOG.md` 하나고 exe 에 같이 들어 있다. 화면용으로 옮겨 적지 않는다 —
 * 두 벌이 되면 결국 화면 쪽이 낡는다.
 *
 * **줄 단위가 아니라 덩이 단위로 읽는다.** 예전 파서는 한 줄씩 처리해서
 * `<p>` 를 줄마다 만들었는데, 우리 패치노트는 문장을 80자에서 접기 때문에
 * **`**굵게**` 가 줄을 넘어가는 곳이 311군데**였고 그게 전부 열린 채로 남아 화면에
 * `**` 가 그대로 찍혔다. "패치노트가 제대로 안 보인다" 의 정체가 이것이다.
 * 이어지는 줄을 먼저 한 문단으로 합치고 나서 문법을 해석하면 자연히 풀린다.
 *
 * 같은 이유로 표는 **여러 줄을 한 표로** 모으고(예전엔 줄마다 `<table>` 이 하나씩
 * 생겼다), `>` 인용문은 아예 규칙이 없어서 `&gt;` 글자로 나왔다.
 *
 * 범용 파서는 여전히 안 쓴다. HTML 은 통째로 이스케이프하고 우리가 쓰는 문법만 되살린다. */
function renderMarkdown(text, depth = 0) {
  /* 인용문은 안쪽을 다시 이 함수로 읽는다. 그래서 `> > > > …` 가 그대로 재귀 깊이가 되고,
   * 8000겹을 넣으면 **스택이 넘쳐 패치노트가 통째로 안 뜬다**(직접 재 봤다).
   * 우리가 쓰는 글이라 그럴 일은 없지만, 두 줄로 막을 수 있는 것을 남겨 둘 이유가 없다.
   * 한계에 닿으면 더 파고들지 않고 남은 것을 글자 그대로 보여 준다 — 내용은 안 잃는다. */
  const MAX_DEPTH = 4;
  const lines = String(text).split('\n').map((l) => l.replace(/\r$/, ''));
  const out = [];
  let i = 0;

  const isBlank = (l) => !l.trim();
  const isHr = (l) => /^\s*(?:-{3,}|\*{3,}|_{3,})\s*$/.test(l);
  const isHead = (l) => /^#{1,4}\s+/.test(l);
  const isItem = (l) => /^\s*[-*]\s+/.test(l);
  const isRow = (l) => l.trim().startsWith('|') && l.includes('|');
  const isQuote = (l) => /^\s*>\s?/.test(l);
  /* 문단이 여기서 끊긴다. 다른 덩이의 시작 줄은 문단에 딸려 들어오면 안 된다. */
  const breaksParagraph = (l) =>
    isBlank(l) || isHr(l) || isHead(l) || isItem(l) || isRow(l) || isQuote(l) || l.startsWith('```');

  while (i < lines.length) {
    const line = lines[i];

    if (isBlank(line)) { i += 1; continue; }

    if (line.startsWith('```')) {
      i += 1;
      const code = [];
      while (i < lines.length && !lines[i].startsWith('```')) { code.push(mdEscape(lines[i])); i += 1; }
      i += 1;  // 닫는 울타리. 없으면 끝까지 코드로 본다 — 원문 그대로 보여주는 편이 안전하다.
      out.push(`<pre><code>${code.join('\n')}</code></pre>`);
      continue;
    }

    const heading = line.match(/^(#{1,4})\s+(.*)$/);
    if (heading) {
      out.push(`<h${heading[1].length}>${mdInline(heading[2])}</h${heading[1].length}>`);
      i += 1;
      continue;
    }

    // 수평선을 목록보다 먼저 본다 — `* * *` 는 목록 규칙에도 걸린다.
    if (isHr(line)) { out.push('<hr>'); i += 1; continue; }

    if (isItem(line)) {
      const items = [];
      while (i < lines.length && isItem(lines[i])) {
        const parts = [lines[i].replace(/^\s*[-*]\s+/, '')];
        i += 1;
        // 들여쓴 다음 줄은 같은 항목이 이어지는 것이다.
        while (i < lines.length && !isBlank(lines[i]) && !breaksParagraph(lines[i])) {
          parts.push(lines[i].trim());
          i += 1;
        }
        items.push(`<li>${mdInline(parts.join(' '))}</li>`);
      }
      out.push(`<ul>${items.join('')}</ul>`);
      continue;
    }

    if (isRow(line)) {
      const rows = [];
      while (i < lines.length && isRow(lines[i])) { rows.push(lines[i]); i += 1; }
      const cells = (l) => l.split('|').slice(1, -1).map((c) => c.trim());
      // 둘째 줄이 정렬 줄이면 첫 줄은 머리글이다.
      const hasHead = rows.length > 1 && /^\s*\|[\s:|-]+\|\s*$/.test(rows[1]);
      const body = rows
        .filter((l) => !/^\s*\|[\s:|-]+\|\s*$/.test(l))
        .map((l, index) => {
          const tag = hasHead && index === 0 ? 'th' : 'td';
          return `<tr>${cells(l).map((c) => `<${tag}>${mdInline(c)}</${tag}>`).join('')}</tr>`;
        });
      out.push(`<table class="md__t">${body.join('')}</table>`);
      continue;
    }

    if (isQuote(line)) {
      const inner = [];
      while (i < lines.length && (isQuote(lines[i]) || (inner.length && !isBlank(lines[i]) && !breaksParagraph(lines[i])))) {
        inner.push(lines[i].replace(/^\s*>\s?/, ''));
        i += 1;
      }
      // 인용문 안도 같은 규칙으로 읽는다 — 목록이나 굵게가 들어 있을 수 있다.
      const body = depth >= MAX_DEPTH
        ? `<p>${mdInline(inner.join(' '))}</p>`
        : renderMarkdown(inner.join('\n'), depth + 1);
      out.push(`<blockquote>${body}</blockquote>`);
      continue;
    }

    const para = [line];
    i += 1;
    while (i < lines.length && !breaksParagraph(lines[i])) { para.push(lines[i]); i += 1; }
    out.push(`<p>${mdInline(para.join(' '))}</p>`);
  }

  return out.join('\n');
}

/** `## v4.42 — 2026-08-17` 한 줄에서 버전과 날짜를 뗀다. 못 읽으면 통째로 제목이다. */
function releaseTitle(heading) {
  const m = heading.match(/^\s*(\S+)\s*[—–-]\s*(.+)$/);
  return m ? { version: m[1], date: m[2].trim() } : { version: heading.trim(), date: '' };
}

/** 패치노트를 버전별 카드로 나눈다 (§30).
 *
 * 48개가 한 두루마리로 이어져 있으면 "지금 어느 버전을 읽고 있는지" 를 알 수 없다.
 * `##` 를 경계로 잘라 각각을 카드로 만들고, 머리글을 스크롤에 붙여 둔다(CSS `sticky`).
 *
 * `---` 는 버리는 게 맞다 — 카드 경계가 그 역할을 이미 한다. 남겨 두면 카드마다
 * 밑줄이 하나씩 더 생긴다. */
function renderChangelog(markdown, currentBuild) {
  const lines = String(markdown).split('\n');
  const head = [];
  const releases = [];
  let cur = null;

  for (const raw of lines) {
    const line = raw.replace(/\r$/, '');
    const m = line.match(/^##\s+(.*)$/);
    if (m) {
      cur = { heading: m[1], body: [] };
      releases.push(cur);
      continue;
    }
    if (!cur) { head.push(line); continue; }
    // 카드 안의 구분선은 버린다. 카드 경계가 그 일을 한다.
    if (/^\s*(?:-{3,}|\*{3,}|_{3,})\s*$/.test(line)) continue;
    cur.body.push(line);
  }

  const cards = releases.map((rel) => {
    const { version, date } = releaseTitle(rel.heading);
    const here = currentBuild && version === currentBuild;
    return [
      `<section class="rel${here ? ' rel--here' : ''}">`,
      '<header class="rel__head">',
      `<span class="rel__ver">${mdEscape(version)}</span>`,
      date ? `<span class="rel__date">${mdEscape(date)}</span>` : '',
      here ? '<span class="rel__now">지금 이 버전</span>' : '',
      '</header>',
      `<div class="rel__body">${renderMarkdown(rel.body.join('\n'))}</div>`,
      '</section>',
    ].join('');
  });

  return renderMarkdown(head.join('\n')) + cards.join('');
}

let changelogCache = null;

async function openChangelog() {
  if (!changelogCache) {
    try {
      changelogCache = await api('/music/api/changelog');
    } catch {
      toast('패치노트를 불러오지 못했어요.', 'warn');
      return;
    }
  }
  const body = h('div', { class: 'md md--rel' });
  body.innerHTML = renderChangelog(changelogCache.markdown || '', ctx.buildId || '');
  // 읽었다고 표시한다. 다음 접속 때 같은 버전이면 안 띄운다.
  try { localStorage.setItem(LS.seenChangelog, ctx.buildId || ''); } catch { /* 시크릿 모드 */ }
  sheet({
    title: '패치노트',
    desc: changelogCache.latest ? `최신: ${changelogCache.latest}` : null,
    wide: true,
    body,
    actions: [{ label: '닫기', kind: 'ghost' }],
  });
}

/** 새 버전으로 처음 들어왔으면 무엇이 바뀌었는지 한 번 보여준다 (§30). */
function maybeShowChangelog() {
  if (!ctx.buildId) return;
  let seen = null;
  try { seen = localStorage.getItem(LS.seenChangelog); } catch { /* 시크릿 모드 */ }
  // 처음 쓰는 사람에게는 안 띄운다 — 첫인상이 변경 목록이면 곤란하다.
  if (!seen) {
    try { localStorage.setItem(LS.seenChangelog, ctx.buildId); } catch { /* 무시 */ }
    return;
  }
  if (seen === ctx.buildId) return;
  openChangelog();
}

/* ═══════════════════════ 프로필 / 헤더 렌더 ═══════════════════════ */

function renderProfile() {
  const state = store.get();
  const tier = TIERS[state.tier] || TIERS.member;

  clear(el.meBtn).append(
    avatar(state.user?.avatarUrl, state.user?.displayName),
    h('strong', null, state.user?.displayName || '나'),
    h('span', { class: `tier tier--${state.tier}` }, tier.icon),
    h('span', { class: 'hdr__caret' }, '▾'));

  clear(el.meHead).append(
    avatar(state.user?.avatarUrl, state.user?.displayName, 'lg'),
    h('div', null,
      h('strong', null, state.user?.displayName || '나'),
      h('span', { class: `tier tier--${state.tier}` }, `${tier.icon} ${tier.label}`)));

  setLock(el.consoleBtn, !can('console'), lockReason('console'));
  // 주소가 아직 안 왔으면 링크를 아예 안 보여준다. 갈 데를 모르는 링크를 눌러
  // 제자리로 돌아오는 것보다, 잠깐 안 보이는 쪽이 덜 헷갈린다.
  const opsUrl = (state.permissions?.entries || []).find((row) => row.key === 'ops')?.url;
  if (opsUrl) el.opsLink.href = opsUrl;
  el.opsLink.hidden = !can('ops') || !opsUrl;
  el.ownerLink.hidden = !can('ops');
  renderNotifyBox();
  syncLayoutOptions();

  // 마참 점수는 프로필에서도 조용히 보여준다 (§22.4). 등수는 매기지 않는다.
  if (Number.isFinite(myScore)) {
    el.meHead.appendChild(h('span', {
      class: 'chip chip--accent machamscore',
      tip: '받은 좋아요·슈퍼 좋아요와 재생 기록이 쌓인 점수예요. 대기열 순서에는 영향이 없어요',
    }, `마참 점수 ${myScore}`));
  }
}

function renderGuild(state) {
  put(clear(el.guildBtn),
    state.guild?.iconUrl ? h('img', { src: state.guild.iconUrl, alt: '' }) : null,
    h('span', null, state.guild?.name || '서버'),
    h('span', { class: 'hdr__caret' }, '▾'));

  clear(el.guildMenu);
  const guilds = state.guilds || [];
  if (!guilds.length) {
    el.guildMenu.appendChild(h('div', { class: 'hint', style: { padding: 'var(--sp-3)' } }, '다른 서버가 없어요.'));
    return;
  }
  for (const guild of guilds) {
    el.guildMenu.appendChild(h('a', {
      class: 'dd__item', role: 'menuitem', 'data-testid': 'guild-card',
      href: `/music/guilds/${guild.id}`,
      'aria-current': String(String(guild.id) === String(ctx.guildId)),
    },
      guild.iconUrl ? h('img', { class: 'ava ava--sm', src: guild.iconUrl, alt: '' }) : h('span', null, '🎵'),
      h('span', null, guild.name)));
  }
}

function renderPresenceSummary(state) {
  const presence = state.presence || {};
  const bot = presence.bot || null;
  const viewing = presence.viewingCount ?? (presence.viewing || []).length;
  const viewChip = h('span', { class: 'pcount pcount--view' },
    h('span', { 'aria-hidden': 'true' }, '🖥'), '보는중 ', h('b', null, String(viewing)));

  // 봇이 음성에 없으면 '듣는중 0'은 거짓말에 가깝다. 왜 0인지를 그대로 말해 준다.
  if (bot && bot.inGuild === false) {
    clear(el.presenceBtn).append(h('span', { class: 'pcount pcount--off' }, '🤖 봇이 서버에 없어요'), viewChip);
    el.presenceBtn.setAttribute('aria-label', `봇이 서버에 없어요. 리모컨 ${viewing}명`);
    el.presenceBtn.setAttribute('data-tip', '봇을 다시 초대해야 재생할 수 있어요.');
    return;
  }
  if (bot && bot.inVoice === false) {
    clear(el.presenceBtn).append(h('span', { class: 'pcount pcount--off' }, '🎧 봇이 음성 채널에 없어요'), viewChip);
    el.presenceBtn.setAttribute('aria-label', `봇이 음성 채널에 없어요. 리모컨 ${viewing}명`);
    el.presenceBtn.setAttribute('data-tip', '봇을 음성 채널로 부르면 같이 들을 수 있어요.');
    return;
  }

  const listening = bot && Number.isFinite(bot.listenerCount)
    ? bot.listenerCount
    : (presence.listeningCount ?? (presence.listening || []).length);
  clear(el.presenceBtn).append(
    h('span', { class: 'pcount pcount--listen' }, h('span', { 'aria-hidden': 'true' }, '🎧'), '듣는중 ', h('b', null, String(listening))),
    viewChip);
  el.presenceBtn.setAttribute('aria-label', `음성채널 ${listening}명, 리모컨 ${viewing}명`);
  el.presenceBtn.setAttribute('data-tip', bot?.voiceChannelName
    ? `'${bot.voiceChannelName}' 채널에서 ${listening}명이 같이 듣고 있어요`
    : '지금 누가 듣고 있는지 보기');
}

/* 서버 승인 (§26.2) — 봇 주인 전용.
 *
 * 봇 초대는 Discord 쪽이라 막을 수 없다. 그래서 **쓰는 것**을 승인제로 돌린다.
 * 이 화면이 그 결정을 내리는 유일한 자리다.
 */
async function loadApprovals() {
  // 봇 주인이 아니면 API 가 403 을 준다. 조용히 접는다 — 있지도 않은 메뉴를 깜빡이면 안 된다.
  if (ctx.tier !== 'owner') return null;
  try {
    const data = await api('/music/api/owner/guilds');
    const guilds = Array.isArray(data?.guilds) ? data.guilds : [];
    const pending = guilds.filter((row) => row.status === 'pending').length;
    if (el.approvalBtn) {
      el.approvalBtn.hidden = false;
      el.approvalCount.hidden = pending === 0;
      el.approvalCount.textContent = String(pending);
    }
    return guilds;
  } catch {
    return null;
  }
}

async function openApprovalSheet() {
  const guilds = await loadApprovals();
  if (!guilds) { toast('서버 목록을 불러오지 못했어요.', 'warn'); return; }

  const decide = async (guildId, status, label) => {
    const result = await call(() => api('/music/api/owner/guilds/decide', {
      body: { guildId, status },
    }));
    if (!result) return;
    toast(`${label} 처리했어요.`, 'ok');
    document.querySelectorAll('.sheet-back').forEach((back) => back.remove());
    openApprovalSheet();
  };

  const row = (guild) => {
    const pending = guild.status === 'pending';
    const blocked = guild.status === 'blocked';
    // 이미 나간 서버는 승인해도 소용없다. 그 사실을 먼저 말한다.
    const gone = guild.botInGuild === false;
    return h('div', { class: `apr apr--${guild.status}` },
      h('div', { class: 'apr__main' },
        h('div', { class: 'apr__name' }, guild.name || `서버 ${guild.guildId}`),
        h('div', { class: 'apr__sub' },
          guild.statusLabel,
          ' · ',
          fmtAgo(guild.requestedUtc),
          gone ? ' · 봇이 이미 나간 서버예요' : '')),
      h('div', { class: 'apr__acts' },
        pending || blocked
          ? bindAct(h('button', { class: 'btn btn--sm btn--primary', type: 'button', tip: '이 서버가 봇을 쓸 수 있게 해요' }, '승인'),
            () => decide(guild.guildId, 'approved', '승인'))
          : null,
        !blocked
          ? bindAct(h('button', { class: 'btn btn--sm btn--danger', type: 'button', tip: '이 서버에서 봇을 못 쓰게 막아요' }, '차단'),
            () => decide(guild.guildId, 'blocked', '차단'))
          : null));
  };

  const pending = guilds.filter((g) => g.status === 'pending');
  const rest = guilds.filter((g) => g.status !== 'pending');

  sheet({
    title: '서버 승인',
    desc: '봇을 초대한 서버예요. 승인해야 명령어와 리모컨이 열려요.',
    wide: true,
    body: h('div', { class: 'aprlist' },
      pending.length
        ? frag(h('div', { class: 'who__title' }, '⏳ 승인 대기', h('span', { class: 'count' }, String(pending.length))),
          ...pending.map(row))
        : h('p', { class: 'hint' }, '기다리는 서버가 없어요.'),
      rest.length
        ? frag(h('div', { class: 'who__title' }, '📋 나머지', h('span', { class: 'count' }, String(rest.length))),
          ...rest.map(row))
        : null),
    actions: [{ label: '닫기', kind: 'ghost' }],
  });
}

/* 듣는중·보는중을 누르면 뜨는 창 (§28).
 *
 * 전에는 옆 패널을 여는 게 전부였다. **집중·패널 배치에서는 그 패널이 아예 없어서**
 * 눌러도 아무 일이 안 일어났다. 어느 배치에서든 뜨도록 창으로 바꾼다.
 *
 * 옆 패널의 멤버 목록과 같은 데이터를 쓴다 — 두 벌로 만들면 한쪽만 고치게 된다.
 */
function whoBuckets(state) {
  const presence = state.presence || {};
  const bot = presence.bot || null;
  const listening = new Set((presence.listening || []).map(String));
  const otherVoice = new Set((presence.inOtherVoice || []).map(String));
  const viewing = new Set((presence.viewing || []).map(String));
  // 봇이 음성에 없으면 '이 채널에서 듣는 중'은 있을 수 없다.
  if (bot && bot.inVoice === false) listening.clear();

  const members = state.members.length
    ? state.members
    : synthesizeMembers(state, listening, otherVoice, viewing);
  const pick = (ids) => members.filter((member) => ids.has(String(member.userId ?? member.id)));
  return { bot, listening: pick(listening), otherVoice: pick(otherVoice), viewing: pick(viewing) };
}

function openWhoSheet() {
  const state = store.get();
  const { bot, listening, otherVoice, viewing } = whoBuckets(state);

  const group = (icon, title, rows, empty) => h('div', { class: 'who__group' },
    h('div', { class: 'who__title' },
      h('span', { 'aria-hidden': 'true' }, icon), title,
      h('span', { class: 'count' }, String(rows.length))),
    rows.length
      ? h('div', { class: 'who__rows' }, ...rows.map((member) => memberRow(member, 'listening')))
      : h('p', { class: 'hint' }, empty));

  const note = !bot || bot.inGuild === false
    ? '봇이 이 서버에 없어요. 다시 초대해야 재생할 수 있어요.'
    : bot.inVoice === false
      ? '봇이 음성 채널에 없어서 같이 듣는 사람도 없어요. 봇을 부르면 바로 채워져요.'
      : bot.voiceChannelName
        ? `봇은 지금 '${bot.voiceChannelName}' 채널에 있어요.`
        : '봇은 지금 음성 채널에 있어요.';

  sheet({
    title: '지금 누가 있나요',
    desc: note,
    wide: true,
    body: h('div', { class: 'who' },
      group('🎧', '이 채널에서 듣는 중', listening, '아직 아무도 없어요.'),
      // 다른 채널에 있는 사람은 "부르면 올 수 있는 사람"이라 같이 보여준다.
      otherVoice.length ? group('🔈', '다른 음성 채널에 있어요', otherVoice, '') : null,
      group('🖥', '리모컨 보는 중', viewing, '지금은 아무도 안 보고 있어요.')),
    actions: [{ label: '닫기', kind: 'ghost', autofocus: true }],
  });
}

/* ═══════════════════════ 우클릭 메뉴 (§24.1) ═══════════════════════
 * 대상마다 따로 구현하면 동작이 미묘하게 달라지고 툴팁·키보드 처리가 빠진다.
 * 그래서 **컴포넌트 하나**로 만들고 대상마다 항목 배열만 넘긴다.
 *
 * 규칙
 *  - Ctrl / Alt / Shift + 우클릭이면 브라우저 기본 메뉴를 그대로 띄운다(preventDefault 안 한다).
 *  - 모바일은 롱프레스 500ms.
 *  - 항목은 7개 이하. 넘으면 하위 메뉴(▸)로 접는다.
 *  - **지금은 못 하지만 언젠가 될 일**은 숨기지 않고 비활성 + 이유. 뭐가 있는지는 알아야 한다.
 *    (예: `내가 신청한 곡이라 투표 불가` — 곡이 바뀌면 풀린다)
 *  - **등급 때문에 영영 안 될 일**은 아예 안 그린다. 잠긴 채로 자리만 차지하면 소음이다.
 *    (예: 일반 멤버에게 `차단 목록에 넣기`) 서버도 같은 등급에서 막는다.
 *    단 `viewer` 는 역할이 아니라 **정지 상태**라 여기 해당하지 않는다 — 잠긴 채로 보여 준다.
 */

/* 자동 접기는 **마지막 안전장치**다. 어느 줄을 접을지는 메뉴를 만드는 쪽이 직접 정한다
 * (`trackMenu` 참고) — 길이만 보고 자르면 자주 쓰는 것과 안 쓰는 것이 뒤섞여 잘린다. */
const MENU_MAX = 7;
let openMenu = null;

function closeContextMenu() {
  if (!openMenu) return;
  openMenu.node.remove();
  document.removeEventListener('pointerdown', openMenu.onOutside, true);
  document.removeEventListener('keydown', openMenu.onKey, true);
  window.removeEventListener('scroll', closeContextMenu, true);
  openMenu.restore?.();
  openMenu = null;
}

/**
 * items: [{ icon, label, hint, danger, disabled, reason, onPick, children }]
 * where: { x, y } 또는 { anchor }
 */
function openContextMenu(items, where) {
  closeContextMenu();
  if (!items || !items.length) return;

  let rows = items;
  if (items.length > MENU_MAX) {
    /* 넘치는 줄을 `더 보기` 로 접는다. **접히는 것 안에 이미 `더 보기` 가 있으면 펴서 합친다** —
     * 안 그러면 `더 보기 ▸ 더 보기 ▸ 항목` 이 되어, 두 번 들어가야 나오는 줄이 생긴다. */
    const rest = items.slice(MENU_MAX - 1).flatMap((item) => (
      item.children && item.label === '더 보기' ? item.children : [item]
    ));
    rows = items.slice(0, MENU_MAX - 1).concat([{ icon: '⋯', label: '더 보기', children: rest }]);
  }

  const node = h('div', { class: 'pop pop--menu ctxmenu', role: 'menu' });
  for (const item of rows) node.appendChild(menuRow(item, node));
  document.body.appendChild(node);
  placePopover(node, where);

  const previous = document.activeElement;
  const onOutside = (event) => { if (!node.contains(event.target)) closeContextMenu(); };
  const onKey = (event) => {
    if (event.key === 'Escape') { event.stopPropagation(); closeContextMenu(); return; }
    if (event.key !== 'ArrowDown' && event.key !== 'ArrowUp') return;
    event.preventDefault();
    const buttons = [...node.querySelectorAll('button:not([aria-disabled="true"])')];
    if (!buttons.length) return;
    const index = buttons.indexOf(document.activeElement);
    const next = event.key === 'ArrowDown' ? index + 1 : index - 1;
    buttons[(next + buttons.length) % buttons.length].focus();
  };

  openMenu = {
    node, onOutside, onKey,
    restore: () => { if (previous && previous.isConnected) previous.focus?.(); },
  };
  setTimeout(() => {
    document.addEventListener('pointerdown', onOutside, true);
    document.addEventListener('keydown', onKey, true);
    window.addEventListener('scroll', closeContextMenu, true);
  }, 0);
  node.querySelector('button:not([aria-disabled="true"])')?.focus();
}

function menuRow(item, menu) {
  if (item.children) {
    const sub = h('div', { class: 'ctxmenu__sub', hidden: true },
      ...item.children.map((child) => menuRow(child, menu)));
    const button = h('button', {
      class: 'dd__item', type: 'button', role: 'menuitem', 'aria-expanded': 'false',
      tip: '하위 메뉴를 펼쳐요',
      onClick: () => {
        sub.hidden = !sub.hidden;
        button.setAttribute('aria-expanded', String(!sub.hidden));
      },
    }, h('span', null, item.icon || '▸'), h('span', { class: 'dd__grow' }, item.label), h('span', null, '▸'));
    return h('div', null, button, sub);
  }

  const button = h('button', {
    class: ['dd__item', item.danger && 'dd__item--danger'],
    type: 'button', role: 'menuitem',
    tip: item.tip || (item.disabled ? item.reason : ''),
    onClick: () => {
      if (button.getAttribute('aria-disabled') === 'true') {
        toast(item.reason || '지금은 할 수 없어요.', 'warn');
        return;
      }
      closeContextMenu();
      item.onPick?.();
    },
  },
    h('span', null, item.icon || '·'),
    h('span', { class: 'dd__grow' }, item.label),
    item.hint ? h('span', { class: 'dd__hint' }, item.hint) : null);
  if (item.disabled) setLock(button, true, item.reason || '지금은 할 수 없어요');
  return button;
}

function placePopover(node, where) {
  const box = node.getBoundingClientRect();
  let left;
  let top;
  if (where && where.anchor) {
    const rect = where.anchor.getBoundingClientRect();
    left = rect.left;
    top = rect.bottom + 4;
  } else {
    left = (where && where.x) || 0;
    top = (where && where.y) || 0;
  }
  node.style.left = `${Math.max(8, Math.min(left, window.innerWidth - box.width - 8))}px`;
  node.style.top = `${Math.max(8, Math.min(top, window.innerHeight - box.height - 8))}px`;
}

/** 우클릭 · 롱프레스 · Shift+F10 을 한 번에 붙인다.
 *
 *  **메뉴를 열기로 했으면 전파를 반드시 끊는다.** `.person` 버튼은 `.qitem`·`.msg` 안에 들어 있어서,
 *  안 끊으면 이벤트가 조상까지 올라가 조상 핸들러의 `openContextMenu` 가 맨 앞에서
 *  `closeContextMenu()` 를 부르고 방금 뜬 사람 메뉴를 곡/메시지 메뉴로 갈아치운다.
 *  그 결과 §24.1의 "사람" 메뉴가 멤버 탭 말고는 어디서도 안 열렸다. */
function bindContextTarget(node, build) {
  node.addEventListener('contextmenu', (event) => {
    // 브라우저 기본 메뉴(링크 복사·이미지 저장)를 뺏으면 안 된다
    if (event.ctrlKey || event.altKey || event.shiftKey || event.metaKey) return;
    const items = build(event);
    if (!items || !items.length) return;
    event.preventDefault();
    event.stopPropagation();
    openContextMenu(items, { x: event.clientX, y: event.clientY });
  });

  let timer = 0;
  let startX = 0;
  let startY = 0;
  // iOS 사파리는 길게 누르면 **글자 선택 말풍선**을 먼저 띄워서 메뉴를 덮는다.
  // 여기 붙는 요소는 어차피 조작 대상이라 글자를 끌어 선택할 일이 없다.
  node.style.webkitUserSelect = 'none';
  node.style.userSelect = 'none';
  node.style.webkitTouchCallout = 'none';

  node.addEventListener('pointerdown', (event) => {
    if (event.pointerType !== 'touch') return;
    startX = event.clientX;
    startY = event.clientY;
    clearTimeout(timer);
    timer = setTimeout(() => {
      const items = build(event);
      if (!items || !items.length) return;
      // 롱프레스는 조상 타이머도 같이 돌고 있다. 안쪽이 이겼다는 표시를 남겨 조상이 덮어쓰지 않게 한다.
      if (event.__mmLongPressTaken) return;
      event.__mmLongPressTaken = true;
      // 눌린 게 먹혔다는 신호. 손가락은 커서가 없어서 이게 없으면 메뉴가 갑자기 튀어나온 것처럼 느껴진다.
      try { navigator.vibrate?.(12); } catch { /* 지원 안 하면 그만 */ }
      openContextMenu(items, { x: startX, y: startY });
    }, 500);
  }, { passive: true });
  const cancel = (event) => {
    if (event && event.clientX !== undefined
      && Math.abs(event.clientX - startX) + Math.abs(event.clientY - startY) < 8
      && event.type === 'pointermove') return;
    clearTimeout(timer);
  };
  node.addEventListener('pointerup', cancel, { passive: true });
  node.addEventListener('pointermove', cancel, { passive: true });
  node.addEventListener('pointercancel', cancel, { passive: true });

  node.addEventListener('keydown', (event) => {
    if (event.key !== 'ContextMenu' && !(event.key === 'F10' && event.shiftKey)) return;
    const items = build(event);
    if (!items || !items.length) return;
    event.preventDefault();
    event.stopPropagation();
    openContextMenu(items, { anchor: event.currentTarget });
  });
}

/* ── 대상별 메뉴 ── */

/* 우클릭 메뉴 (§24.1).
 *
 * **열한 줄짜리 목록이었다.** `MENU_MAX` 가 여섯 줄에서 잘라 나머지를 `더 보기` 로
 * 접어 주긴 했는데, 자르는 자리가 **배열 순서**라 자주 쓰는 것과 안 쓰는 것이
 * 뒤섞인 채로 잘렸다. 그래서 두 가지를 바꾼다.
 *
 * ① **묶는다.** 복사류는 `📋 복사` 밑으로, 어쩌다 한 번 쓰는 것은 `⋯ 더 보기` 밑으로
 *    내가 직접 내린다. 접히는 자리를 길이가 정하게 두지 않는다.
 * ② **등급 때문에 영영 못 누르는 줄은 아예 안 그린다.** 잠금 표시는 "지금은 안 되지만
 *    이유를 알면 될 수도 있는 것"에만 값어치가 있다. 일반 멤버에게 `차단 목록에 넣기` 는
 *    영원히 안 되는 일이라, 잠긴 채로 자리만 차지하면 그냥 소음이다. 반대로
 *    `내가 신청한 곡에는 투표 불가` 같은 건 곡이 바뀌면 풀리므로 잠긴 채로 남긴다.
 */
function trackMenu(track, opts = {}) {
  if (!track) return null;
  const itemId = opts.itemId;
  const item = opts.item;
  const mine = !!item?.isMine;
  const voteReason = mine ? '내가 신청한 곡에는 투표할 수 없어요' : lockReason('vote');
  const url = trackUrl(track);
  const title = String(track.title || '').trim();
  const artist = String(track.artist || '').trim();
  /* **`viewer` 를 `member` 와 같이 묶으면 안 된다.**
   *
   * `viewer` 는 역할이 아니라 상태다 — 전체 정지를 당하면 누구든 여기로 내려온다.
   * 풀리면 원래대로 돌아오므로 "영영 안 될 일" 이 아니고, 그래서 이유와 함께 잠긴 채로
   * 보여 줘야 왜 안 되는지 배울 수 있다. 반면 일반 멤버에게 관리자 항목은 **역할이
   * 바뀌지 않는 한 영영 안 되는 일**이라 잠긴 줄로 남기면 소음일 뿐이다. */
  const memberOnly = tierOf() === 'member';

  const items = [
    { icon: '＋', label: '대기열에 담기', disabled: !can('search'), reason: lockReason('search'), onPick: () => enqueue(track) },
    { icon: '🔖', label: '보관함에 담기', disabled: !can('library'), reason: lockReason('library'), onPick: () => toggleSaved(track, true) },
  ];

  // 지금 이 자리에서만 뜻이 있는 것을 위쪽에 둔다 — 여기까지가 "자주 쓰는 것"이다.
  if (opts.source === 'now') {
    items.push({ icon: '⏭', label: '스킵', disabled: !canSkipNow(), reason: lockReason('skip'), onPick: doSkip });
    items.push({ icon: '🎤', label: '가사 보기', onPick: () => { if (!lyricsOpen) toggleLyrics(); } });
  } else if (opts.source === 'next' && !itemId) {
    /* 자동 재생이 골라 둔 후보줄. `🎲 후보 다시 뽑기` 는 버튼으로 밖에 나와 있고,
     * **이 곡 하나만 찍어서 그만 보는 것**은 여기에 둔다. 둘은 다른 일이다 —
     * 하나는 취향을 남기지 않고, 하나는 7일짜리 기록을 남긴다. */
    items.push({
      icon: '🚫', label: '이 곡은 당분간 그만',
      tip: '7일 동안 자동 재생에서 안 뽑아요',
      disabled: !canAutoplay(), reason: lockReason('autoplay'),
      onPick: rejectPreviewTrack,
    });
  } else if (opts.source === 'option') {
    /* 다음 곡 후보 셋 (§8.6). 왼쪽 클릭이 하는 일을 메뉴에도 둔다 — 우클릭으로 연
     * 사람이 메뉴를 닫고 다시 왼쪽 클릭하러 가야 하면 그건 메뉴가 아니다.
     *
     * **대기열 항목처럼 다루면 안 된다.** 이 곡들은 아직 대기열에 없는 후보라
     * `맨 앞으로 올리기`·`대기열에서 빼기` 는 가리킬 대상이 없다. 그래서 `itemId` 를
     * 넘기지 않고 이 갈래로 따로 온다. */
    items.push({
      icon: '●', label: '이 곡으로 정하기',
      tip: '다음에 이 곡이 나가요',
      disabled: !opts.optionId || !!opts.picked || !canAutoplay(),
      reason: opts.picked ? '이미 이 곡으로 정해져 있어요' : lockReason('autoplay'),
      onPick: () => pickNextOption(opts.optionId),
    });
  } else if (itemId) {
    if (!memberOnly) {
      items.push({
        icon: '📌', label: '맨 앞으로 올리기',
        disabled: !can('queueEdit'), reason: lockReason('queueEdit'),
        onPick: () => call(() => api('/queue/action', { body: { action: 'togglePin', itemId } })),
      });
    }
    items.push({
      icon: '✕', label: '대기열에서 빼기', danger: true,
      disabled: !(mine ? can('queueEdit') || can('search') : can('queueEdit')), reason: lockReason('queueEdit'),
      onPick: () => call(() => api('/queue/action', { body: { action: 'remove', itemId } }), '대기열에서 뺐어요.'),
    });
  }

  /* **표를 던질 대상이 없으면 투표 묶음을 안 만든다.**
   *
   * 투표는 대기열 항목(`itemId`)에 붙는다. 검색 결과·다음 곡 후보·남의 기록처럼
   * 아직 담기지 않은 곡에는 가리킬 대상이 없어서, 열어 보면 **세 줄이 전부 잠긴
   * 빈 서랍**이었다. 이 파일 첫머리에 적어 둔 규칙이 그것이다 — 영영 안 되는 일을
   * 잠긴 줄로 남기면 소음일 뿐이다. 담고 나면 그 줄에서 투표할 수 있다. */
  if (itemId) items.push({
    icon: '👍',
    label: '투표',
    children: [
      { icon: '👍', label: '좋아요', disabled: !itemId || !can('vote') || mine, reason: voteReason, onPick: () => vote(itemId, 'like') },
      { icon: '⭐', label: '슈퍼 좋아요', disabled: !itemId || !can('vote') || mine, reason: voteReason, onPick: () => vote(itemId, 'superLike') },
      { icon: '👎', label: '싫어요', disabled: !itemId || !can('vote') || mine, reason: voteReason, onPick: () => vote(itemId, 'dislike') },
    ],
  });

  /* **제목을 복사할 방법이 없었다.** 링크만 복사할 수 있어서, 곡 이름을 다른 데
   * 옮겨 적으려면 화면을 보고 손으로 다시 쳐야 했다 — 게다가 긴 제목은 잘려 있어서
   * 그대로 옮겨 적는 것조차 안 됐다. */
  // 제목이 없으면 줄에는 `trackTitle()` 이 대신 그려 주는 것을 복사한다 — 화면에
  // 보이는 글자와 복사되는 글자가 어긋나면 안 된다.
  const copyTitle = title || trackTitle(track);
  const copy = copyTitle
    ? [{ icon: '🅣', label: '제목 복사', onPick: () => copyText(copyTitle, '제목을 복사했어요.') }]
    : [];
  if (artist) copy.push({ icon: '🅐', label: '아티스트 복사', onPick: () => copyText(artist, '아티스트를 복사했어요.') });
  if (copyTitle && artist) copy.push({ icon: '📝', label: '제목 + 아티스트 복사', onPick: () => copyText(`${artist} - ${copyTitle}`, '복사했어요.') });
  if (url) copy.push({ icon: '🔗', label: '링크 복사', onPick: () => copyText(url, '링크를 복사했어요.') });
  // 복사할 게 하나도 없으면 묶음 자체를 안 만든다 — 열어 보니 빈 서랍이면 안 된다.
  if (copy.length) items.push({ icon: '📋', label: '복사', children: copy });

  const more = [
    { icon: '📃', label: '재생목록에 추가', onPick: () => openPlaylistPicker(track, null) },
    {
      icon: '📻', label: '자동 재생 기준으로 삼기',
      disabled: !seedState || !canAutoplay(), reason: lockReason('autoplay'),
      onPick: () => addSeed(track),
    },
  ];
  if (url) more.push({ icon: '↗', label: '원본에서 열기', onPick: () => window.open(url, '_blank', 'noreferrer') });
  // 등급이 안 되면 영영 못 누른다 — 잠긴 줄로 남기지 않고 뺀다 (위 ②).
  if (!memberOnly) {
    more.push({
      icon: '🚫', label: '차단 목록에 넣기', danger: true,
      disabled: tierOf() === 'viewer', reason: lockReason('queueEdit'),
      onPick: () => openBlacklistSheet(track),
    });
  }
  items.push({ icon: '⋯', label: '더 보기', children: more });

  return items;
}

function trackUrl(track) {
  if (!track) return '';
  if (track.url) return track.url;
  // 서버가 주는 정식 주소. **이걸 안 보면 사운드클라우드는 영영 빈 값**이다 —
  // 그쪽은 ID 로 주소를 만들 수 없어서 sourceUrl 말고는 알 방법이 없다.
  if (track.sourceUrl && /^https?:\/\//.test(track.sourceUrl)) return track.sourceUrl;
  const provider = String(track.provider || '');
  if (provider.startsWith('YouTube') && track.contentId) return `https://www.youtube.com/watch?v=${encodeURIComponent(track.contentId)}`;
  return '';
}

async function copyText(text, okMessage) {
  try {
    await navigator.clipboard.writeText(text);
    toast(okMessage || '복사했어요.', 'ok');
  } catch {
    toast('클립보드에 못 넣었어요. 주소를 직접 복사해 주세요.', 'warn');
  }
}

function personMenu(userId, displayName) {
  const me = String(store.get().user?.id || '');
  const id = String(userId || '');
  return [
    { icon: '📊', label: '기록 보기', onPick: () => openStatsModal(id) },
    {
      icon: '@', label: '멘션하기',
      disabled: !can('chat'), reason: lockReason('chat'),
      onPick: () => {
        openSide('chat');
        el.chatInput.value = `${el.chatInput.value}@${displayName} `.trimStart();
        el.chatInput.focus();
        autoGrow(el.chatInput);
      },
    },
    {
      icon: '🔍', label: '이 사람이 담은 곡만 보기',
      onPick: () => { setRailTab('queue'); highlightRequester(id, displayName); },
    },
    {
      icon: '⛔', label: '정지', danger: true,
      disabled: !can('suspend') || id === me,
      reason: id === me ? '자기를 정지할 수는 없어요' : lockReason('suspend'),
      onPick: () => openSuspendSheet({ userId: id, displayName }),
    },
  ];
}

/** 대기열에서 그 사람 곡만 잠깐 강조한다. 새 화면을 만들 만큼 무거운 기능이 아니다. */
function highlightRequester(userId, displayName) {
  const nodes = [...el.queueList.querySelectorAll('.qitem')]
    .filter((node) => String(node.__item?.requestedByUserId) === String(userId));
  if (!nodes.length) { toast(`${displayName}님이 담은 곡이 지금 대기열에 없어요.`, 'info'); return; }
  for (const node of nodes) { node.classList.remove('flash'); void node.offsetWidth; node.classList.add('flash'); }
  nodes[0].scrollIntoView({ block: 'center', behavior: prefersReduced() ? 'auto' : 'smooth' });
  setTimeout(() => { for (const node of nodes) node.classList.remove('flash'); }, 1600);
  toast(`${displayName}님이 담은 곡 ${nodes.length}개를 표시했어요.`, 'ok');
}

function messageMenu(message) {
  const mine = String(message.userId) === String(store.get().user?.id);
  return [
    { icon: '↩', label: '답장', disabled: !can('chat'), reason: lockReason('chat'), onPick: () => setReply(message) },
    { icon: '🙂', label: '반응 남기기', disabled: !can('chat'), reason: lockReason('chat'), onPick: () => openEmojiPicker(message.id, el.chatLog.querySelector(`[data-id="${CSS.escape(String(message.id))}"]`) || el.chatLog) },
    { icon: '📋', label: '내용 복사', onPick: () => copyText(message.content || '', '메시지를 복사했어요.') },
    {
      icon: '🔗', label: '이 메시지 링크',
      onPick: () => copyText(messageLink(message.id), '메시지 링크를 복사했어요. 채팅을 열어 둔 사람에게 보내면 그 줄로 바로 가요.'),
    },
    {
      icon: '🗑', label: '삭제', danger: true,
      disabled: !(mine || can('chatDelete')), reason: '내 메시지이거나 관리 권한이 있어야 지울 수 있어요',
      onPick: async () => {
        if (await confirmSheet({ title: '메시지를 지울까요', desc: message.content?.slice(0, 80), danger: true, confirmText: '삭제' })) {
          call(() => api('/chat/delete', { body: { messageId: message.id } }));
        }
      },
    },
    {
      icon: '🚩', label: '신고',
      disabled: mine, reason: '내 메시지는 신고할 수 없어요',
      onPick: () => call(() => api('/chat/report', { body: { messageId: message.id } }), '신고했어요. 관리자가 확인할 거예요.'),
    },
  ];
}

/** 메시지 한 줄을 가리키는 링크 (§24.1). 같은 서버 화면을 열면 그 줄로 데려간다. */
function messageLink(messageId) {
  return `${location.origin}${location.pathname}#msg-${encodeURIComponent(String(messageId))}`;
}

/** `#msg-…` 로 들어왔으면 채팅을 열고 그 줄을 잠깐 강조한다. 아직 안 불러온 메시지면 조용히 넘어간다. */
function focusLinkedMessage() {
  const match = /^#msg-(.+)$/.exec(location.hash || '');
  if (!match) return;
  const id = decodeURIComponent(match[1]);
  openSide('chat');
  requestAnimationFrame(() => {
    const node = el.chatLog.querySelector(`[data-id="${CSS.escape(id)}"]`);
    if (node) flashNode(node);
    else toast('그 메시지는 아직 안 불러왔어요. 위로 올려서 더 불러와 주세요.', 'info');
  });
}

/** 형식을 고르게 한다. 셋의 쓰임새가 달라서 이름만 늘어놓으면 뭘 골라야 할지 모른다. */
async function openExportSheet(label, path) {
  const choice = await sheet({
    title: `${label} 내보내기`,
    desc: '어떤 형식으로 받을까요',
    body: h('div', { class: 'hint', style: { display: 'grid', gap: 'var(--sp-1)' } },
      h('div', null, h('strong', null, 'txt'), ' — 사람이 읽기 좋은 목록이에요. 메신저에 붙여 넣기 좋아요.'),
      h('div', null, h('strong', null, 'csv'), ' — 엑셀·구글 시트로 열려요.'),
      h('div', null, h('strong', null, 'json'), ' — 다른 프로그램에 넣을 때 써요.')),
    dismissValue: null,
    actions: [
      { label: '취소', kind: 'ghost', value: null },
      { label: 'txt', kind: 'ghost', value: 'txt' },
      { label: 'csv', kind: 'ghost', value: 'csv' },
      { label: 'json', kind: 'primary', value: 'json' },
    ],
  }).result;
  if (!choice) return;
  await downloadExport(`${path}?format=${choice}`, `export.${choice}`);
}

/** `Content-Disposition` 에서 파일 이름. 한글 이름은 `filename*` 에만 실려 온다. */
function fileNameFrom(disposition) {
  if (!disposition) return null;
  const star = /filename\*=UTF-8''([^;]+)/i.exec(disposition);
  if (star) { try { return decodeURIComponent(star[1]); } catch { /* 아래로 */ } }
  const plain = /filename="?([^";]+)"?/i.exec(disposition);
  return plain ? plain[1] : null;
}

/* **링크를 바로 누르게 하지 않고 먼저 받아 본다.**
 * `<a href download>` 로 곧장 가면 서버가 거절했을 때(대기열이 비었거나 권한이 없거나)
 * 브라우저가 **그 오류 JSON 을 파일로 저장한다.** 사람은 왜 안 됐는지도 모른 채 이상한
 * 파일 하나를 받는다. 받아서 확인하고, 실패면 알림으로 말한다. */
async function downloadExport(path, fallbackName) {
  let response;
  try {
    response = await fetch(path, { credentials: 'same-origin' });
  } catch {
    toast('서버에 닿지 못했어요.', 'danger');
    return;
  }
  if (!response.ok) {
    let message = '파일을 만들지 못했어요.';
    try { message = (await response.json()).error || message; } catch { /* 본문이 JSON 이 아니면 기본 문구 */ }
    toast(message, 'danger');
    return;
  }
  const blob = await response.blob();
  const name = fileNameFrom(response.headers.get('content-disposition')) || fallbackName;
  const url = URL.createObjectURL(blob);
  const link = h('a', { href: url, download: name, style: { display: 'none' } });
  document.body.appendChild(link);
  link.click();
  link.remove();
  // 바로 회수하면 일부 브라우저가 저장을 시작하기도 전에 주소가 사라진다.
  setTimeout(() => URL.revokeObjectURL(url), 2000);
  toast(`${name} 을(를) 받았어요.`, 'ok');
}

/** 지금 대기열을 통째로 재생목록으로 (§12.6). **지금 나오는 곡부터** 담긴다. */
async function saveQueueAsPlaylist() {
  const state = store.get();
  const manager = can('console');
  const today = new Date().toLocaleDateString('ko-KR', { month: 'long', day: 'numeric' });
  const input = h('input', { class: 'field', maxlength: '60', value: `대기열 · ${today}` });
  // 짐작 가능한 곡 수. 서버는 대기열 **전체**를 담으므로 화면이 200곡까지만 들고 있어도 다 들어간다.
  // `queueTotal` 은 서버가 잘라 보냈을 때만 채워진다(평소엔 0). 둘 중 큰 쪽이 실제 곡 수다.
  const count = (state.current ? 1 : 0) + Math.max(queueTotal || 0, (state.queue || []).length);
  const choice = await sheet({
    title: '재생목록으로 저장',
    desc: `지금 곡부터 대기열 ${count}곡을 그대로 담아요. 담은 뒤에 대기열이 바뀌어도 이 재생목록은 그대로예요.`,
    body: input,
    dismissValue: null,
    actions: [
      { label: '취소', kind: 'ghost', value: null },
      // 서버 재생목록은 관리자만 만들 수 있다(서버 판정과 같다). 아니면 버튼을 아예 안 준다.
      manager ? { label: '서버 재생목록으로', kind: 'ghost', value: 'guild' } : null,
      { label: '내 재생목록으로', kind: 'primary', value: 'user', autofocus: true },
    ].filter(Boolean),
  }).result;
  if (!choice) return;
  const name = input.value.trim();
  if (!name) { toast('이름을 넣어 주세요.', 'warn'); return; }
  const result = await call(() => api('/playlists/action', {
    body: { action: 'fromQueue', name, scope: choice },
  }));
  if (!result) return;
  toast(`'${name}' 에 ${result.count}곡을 담았어요.`, 'ok');
  refetchCold();
}

function queueHeadMenu() {
  const manager = tierOf() !== 'member' && tierOf() !== 'viewer';
  const state = store.get();
  const empty = !state.current && !(state.queue || []).length;
  return [
    { icon: '🔀', label: '정렬 방식 보기', onPick: openModeSheet },
    // 대기열이 비면 여기서 나가는 곡을 자동 재생이 고른다. 그 설정으로 가는 길을 대기열 머리에도 둔다.
    { icon: '📻', label: '자동 재생 설정', disabled: !seedState, reason: '이 서버는 아직 자동 재생 설정을 몰라요', onPick: openAutoplaySheet },
    /* 대기열 → 재생목록 · 파일 (§12.6). 비어 있으면 잠근다 — 눌러서 "비어 있어요" 를 듣는 것보다
     * 처음부터 안 되는 이유가 보이는 게 낫다. */
    { icon: '💾', label: '재생목록으로 저장', disabled: empty, reason: '대기열이 비어 있어요', onPick: saveQueueAsPlaylist },
    { icon: '⬇', label: '파일로 내보내기', disabled: empty, reason: '대기열이 비어 있어요', onPick: () => openExportSheet('대기열', `/music/api/guilds/${ctx.guildId}/queue/export`) },
    { icon: '🧹', label: '대기열 비우기', danger: true, disabled: !manager || !can('queueEdit'), reason: lockReason('queueEdit'), onPick: clearQueue },
    { icon: '↻', label: '새로고침', onPick: () => { loadHot().catch(() => {}); toast('대기열을 다시 받아 왔어요.', 'ok'); } },
  ];
}

function backgroundMenu() {
  return [
    { icon: '🎨', label: '테마', children: Object.entries(THEMES).map(([id, meta]) => ({
      icon: '·', label: meta.label, onPick: () => commitTheme(id),
    })) },
    { icon: '▦', label: '화면 배치', children: Object.entries(LAYOUTS).map(([id, def]) => ({
      icon: '·', label: def.label, onPick: () => setLayout(id),
    })) },
    { icon: '📊', label: '내 기록', onPick: () => openStatsModal(null) },
    // 개발자 콘솔 (§33). 기본은 숨김이라 여기서만 켠다.
    {
      icon: '⌨',
      label: consoleOpen ? '개발자 콘솔 닫기' : '개발자 콘솔 열기',
      onPick: () => toggleDevConsole(),
    },
  ];
}

/* ═══════════════════════ 개발자 콘솔 (§33) ═══════════════════════
 *
 * 화면을 다 만들어 두고도 "이 값이 지금 뭐지"를 확인하려면 개발자 도구를 열어야 했다.
 * 여기서 상태를 바로 찍어 보고 명령도 날린다. **기본은 숨김**이고 빈 배경 우클릭으로만 연다.
 *
 * 명령은 한 곳(`DEV_COMMANDS`)에만 적는다. 자동완성·도움말·실행이 전부 이 표를 읽으므로
 * 명령을 추가하면 Tab 완성과 `help` 가 저절로 따라온다 — 세 군데에 나눠 적으면 어긋난다.
 */
let consoleOpen = false;
let devHistory = [];
let devHistoryAt = -1;

/** `get` 이 완성해 주는 경로. 실제로 열려 있는 GET 라우트만 적는다 (remote.rs 기준).
 *  쓰기 경로(`/control`, `/queue/action`, `/autoplay/seeds/remove` 같은 것)는 넣지 않는다 —
 *  Tab 한 번에 서버 상태가 바뀌면 안 된다. 여기 것들은 전부 읽기 전용이다. */
const DEV_GET_PATHS = [
  '/state', '/state/hot', '/state/cold', '/queue', '/settings', '/public',
  '/charts', '/autoplay', '/autoplay/seeds', '/library', '/lyrics', '/search',
  '/audit', '/stats/me', '/chat', '/mention-candidates',
  '/admin/settings', '/admin/roles', '/admin/roleview', '/admin/audit',
  '/admin/diagnostics', '/admin/participants', '/admin/reports',
  '/admin/suggestions', '/admin/suspensions', '/admin/blacklist',
  '/admin/queue-preview', '/admin/preview', '/admin/permission-preview',
];

/** 점으로 이어진 상태 경로를 한 칸씩 완성한다. `player.` 까지 쳤으면 그 아래 키를 준다. */
function completeStatePath(prefix) {
  const state = store.get();
  const cut = String(prefix || '').lastIndexOf('.');
  const base = cut < 0 ? '' : prefix.slice(0, cut);
  const node = base
    ? base.split('.').reduce((acc, key) => (acc == null ? acc : acc[key]), state)
    : state;
  if (node == null || typeof node !== 'object') return [];
  return Object.keys(node).map((key) => (base ? `${base}.${key}` : key));
}

const DEV_COMMANDS = {
  help: { args: '[명령]', desc: '명령 목록을 보여줘요',
    run: (arg) => {
      const spec = arg && DEV_COMMANDS[arg];
      if (spec) return `${arg}${spec.args ? ' ' + spec.args : ''}\n    ${spec.desc}`;
      if (arg) return `모르는 명령이에요. ${Object.keys(DEV_COMMANDS).join(', ')}`;
      return Object.entries(DEV_COMMANDS)
        .map(([name, s]) => `${name}${s.args ? ' ' + s.args : ''}\n    ${s.desc}`).join('\n');
    },
    complete: () => Object.keys(DEV_COMMANDS) },
  state: { args: '[키]', desc: '지금 상태를 찍어요. 키를 주면 그 부분만',
    run: (arg) => {
      const state = store.get();
      const value = arg ? arg.split('.').reduce((acc, k) => (acc == null ? acc : acc[k]), state) : Object.keys(state);
      return JSON.stringify(value, null, 2);
    },
    complete: completeStatePath },
  now: { args: '', desc: '재생 중인 곡과 위치',
    run: () => {
      const s = store.get();
      if (!s.current) return '재생 중인 곡이 없어요.';
      return [
        `곡      ${trackTitle(s.current.track)}`,
        `위치    ${fmtTime(clock.position())} / ${fmtTime(clock.duration)}`,
        `일시정지 ${s.player?.isPaused ? '예' : '아니오'}`,
        `시작시각 ${s.schedule?.startedUtc || '(없음)'}`,
        `보정    개인 ${webOffset.toFixed(1)}초 + 서버 ${(s.schedule?.webSyncOffsetMs || 0) / 1000}초`,
      ].join('\n');
    } },
  sync: { args: '[±초]', desc: '내 싱크 보정을 보거나 바꿔요',
    run: (arg) => {
      if (!arg) return `지금 ${offsetLabel(webOffset)}`;
      const next = Number(arg);
      if (!Number.isFinite(next)) return '숫자를 넣어 주세요. 예: sync -0.3';
      setWebOffset(next);
      return `${offsetLabel(webOffset)} 로 바꿨어요.`;
    } },
  theme: { args: '[이름]', desc: '테마를 바꿔요',
    run: (arg) => {
      if (!arg) return Object.keys(THEMES).join(', ');
      if (!THEMES[arg]) return `모르는 테마예요. ${Object.keys(THEMES).join(', ')}`;
      commitTheme(arg);
      return `${arg} 로 바꿨어요.`;
    },
    complete: () => Object.keys(THEMES) },
  layout: { args: '[이름]', desc: '화면 배치를 바꿔요',
    run: (arg) => {
      if (!arg) return Object.keys(LAYOUTS).join(', ');
      if (!LAYOUTS[arg]) return `모르는 배치예요. ${Object.keys(LAYOUTS).join(', ')}`;
      setLayout(arg);
      return `${arg} 로 바꿨어요.`;
    },
    complete: () => Object.keys(LAYOUTS) },
  perms: { args: '', desc: '내 권한을 전부 찍어요',
    run: () => JSON.stringify(store.get().permissions, null, 2) },
  get: { args: '<경로>', desc: 'API 를 GET 해요. 예: get /state/hot',
    run: async (arg) => {
      if (!arg) return '경로를 주세요. 예: get /state/hot';
      return JSON.stringify(await api(arg), null, 2);
    },
    complete: () => DEV_GET_PATHS },
  clearlog: { args: '', desc: '콘솔 화면을 비워요', run: () => ' clear' },
};

function devComplete(line) {
  const parts = line.split(/\s+/);
  if (parts.length <= 1) {
    return Object.keys(DEV_COMMANDS).filter((name) => name.startsWith(parts[0] || ''));
  }
  const spec = DEV_COMMANDS[parts[0]];
  if (!spec || !spec.complete) return [];
  const prefix = parts[parts.length - 1];
  // **후보를 만들 때 지금 입력값을 넘긴다.** `state player.` 처럼 앞부분이 정해져야
  // 다음 후보를 알 수 있는 명령이 있다. 인자를 안 받는 옛 `complete` 는 그냥 무시한다.
  return spec.complete(prefix).filter((value) => value.startsWith(prefix))
    .map((value) => [...parts.slice(0, -1), value].join(' '));
}

function buildDevConsole() {
  el.devOut = h('pre', { class: 'dev__out', tabindex: '0' });
  el.devHint = h('div', { class: 'dev__hint' });
  el.devIn = h('input', {
    class: 'dev__in', type: 'text', spellcheck: 'false', autocomplete: 'off',
    'aria-label': '개발자 명령', placeholder: 'help · Tab 자동완성 · ↑↓ 이력 · Esc 닫기',
  });

  const print = (text) => {
    if (text === ' clear') { el.devOut.textContent = ''; return; }
    el.devOut.textContent += (el.devOut.textContent ? '\n' : '') + text;
    el.devOut.scrollTop = el.devOut.scrollHeight;
  };

  /* ── 자동완성 ──
   *
   * 예전에는 후보가 둘 이상이면 **목록만 출력하고 입력은 그대로 뒀다.** 파라미터는 거의
   * 항상 후보가 여럿이라, 사용자 입장에서는 "파라미터 자동완성이 아예 안 된다" 였다.
   *
   * readline(bash·zsh)과 게임 콘솔이 오래 다듬어 온 규칙을 그대로 따른다.
   *   Tab        공통 접두사까지 채운다. 더 채울 게 없으면 후보를 띄우고 하나씩 순환한다.
   *   Shift+Tab  반대로 순환한다.
   *   ↑ ↓        후보가 떠 있으면 후보를 옮기고, 아니면 예전처럼 명령 이력을 꺼낸다.
   *   Enter      후보가 떠 있으면 그걸 먼저 확정한다. 한 번 더 눌러야 실행이다.
   *   Esc        후보를 닫는다.
   *
   * 핵심은 **공통 접두사 채우기**다. 후보가 20개라도 한 글자씩은 확실히 나아가야
   * 목록을 눈으로 훑는 대신 계속 타이핑할 수 있다. */
  let acItems = [];       // 지금 떠 있는 후보
  let acAt = -1;          // 그중 고른 것 (-1 이면 아직 안 고름)

  /** 후보들이 공유하는 가장 긴 앞부분. 여기까지는 무조건 채워도 안전하다. */
  const commonPrefix = (list) => list.reduce((acc, value) => {
    let i = 0;
    while (i < acc.length && i < value.length && acc[i] === value[i]) i += 1;
    return acc.slice(0, i);
  }, list[0] || '');

  const paintHint = () => {
    if (!acItems.length) { el.devHint.textContent = ''; el.devHint.removeAttribute('data-open'); return; }
    el.devHint.setAttribute('data-open', '1');
    // 고른 것을 눈에 띄게 — 순환하는데 어디쯤인지 모르면 순환이 의미가 없다.
    el.devHint.textContent = acItems
      .map((value, index) => {
        const tail = value.split(/\s+/).pop();
        return index === acAt ? `[${tail}]` : tail;
      })
      .join('  ') + (acItems.length > 12 ? ` … ${acItems.length}개` : '');
  };

  const closeAc = () => { acItems = []; acAt = -1; paintHint(); };

  /** 지금 입력 기준으로 후보를 다시 계산한다. 고른 위치는 버린다. */
  const refreshAc = () => {
    acItems = el.devIn.value ? devComplete(el.devIn.value).slice(0, 40) : [];
    acAt = -1;
    paintHint();
  };

  const applyAc = (index) => {
    acAt = ((index % acItems.length) + acItems.length) % acItems.length;
    el.devIn.value = acItems[acAt];
    paintHint();
  };

  el.devIn.addEventListener('input', refreshAc);
  el.devIn.addEventListener('keydown', async (event) => {
    if (event.key === 'Tab') {
      // Tab 은 브라우저 기본이 포커스 이동이라 반드시 막는다.
      event.preventDefault();
      if (acItems.length && acAt >= 0) { applyAc(acAt + (event.shiftKey ? -1 : 1)); return; }
      const matches = devComplete(el.devIn.value);
      if (!matches.length) { closeAc(); return; }
      if (matches.length === 1) { el.devIn.value = matches[0] + ' '; closeAc(); return; }
      acItems = matches.slice(0, 40);
      const shared = commonPrefix(matches);
      // 아직 채울 게 남았으면 채우기만 한다. 더 못 채울 때 비로소 순환을 시작한다 —
      // 곧장 첫 후보를 넣어 버리면 사용자가 원하지 않은 값이 입력에 박힌다.
      if (shared.length > el.devIn.value.length) { el.devIn.value = shared; acAt = -1; paintHint(); return; }
      applyAc(event.shiftKey ? -1 : 0);
      return;
    }
    if (event.key === 'Escape') {
      if (acItems.length) { event.preventDefault(); closeAc(); }
      return;
    }
    // 후보가 떠 있으면 방향키는 후보를 옮긴다. 아니면 예전처럼 이력을 꺼낸다.
    if ((event.key === 'ArrowUp' || event.key === 'ArrowDown') && acItems.length) {
      event.preventDefault();
      applyAc((acAt < 0 ? 0 : acAt) + (event.key === 'ArrowDown' ? 1 : -1));
      return;
    }
    // 위/아래로 이전 명령을 꺼낸다. 같은 걸 다시 치게 만들면 콘솔로 쓸 수가 없다.
    if (event.key === 'ArrowUp' || event.key === 'ArrowDown') {
      if (!devHistory.length) return;
      event.preventDefault();
      devHistoryAt = event.key === 'ArrowUp'
        ? Math.min(devHistory.length - 1, devHistoryAt + 1)
        : Math.max(-1, devHistoryAt - 1);
      el.devIn.value = devHistoryAt < 0 ? '' : devHistory[devHistory.length - 1 - devHistoryAt];
      closeAc();
      return;
    }
    // 후보를 고른 상태의 Enter 는 **확정만** 한다. 바로 실행하면 잘못 고른 걸 되돌릴 틈이 없다.
    if (event.key === 'Enter' && acItems.length && acAt >= 0) {
      event.preventDefault();
      el.devIn.value = acItems[acAt] + ' ';
      closeAc();
      return;
    }
    if (event.key !== 'Enter') return;
    const line = el.devIn.value.trim();
    if (!line) return;
    el.devIn.value = '';
    closeAc();
    // 같은 명령을 연달아 치면 이력에 두 번 쌓지 않는다 — ↑ 를 두 번 눌러야 이전 것이 나오면
    // 이력이 아니라 방해물이 된다(readline 의 `ignoredups` 와 같은 이유).
    if (devHistory[devHistory.length - 1] !== line) devHistory.push(line);
    devHistoryAt = -1;
    print(`› ${line}`);
    const [name, ...rest] = line.split(/\s+/);
    const spec = DEV_COMMANDS[name];
    if (!spec) { print(`모르는 명령이에요: ${name} — help 를 쳐 보세요.`); return; }
    try {
      print(String(await spec.run(rest.join(' '))));
    } catch (error) {
      print(`오류: ${error?.message || error}`);
    }
  });

  const bar = h('div', { class: 'dev__bar', tip: '끌어서 옮겨요 · 두 번 누르면 제자리로' },
    h('span', null, '⌨ 개발자 콘솔'),
    h('span', { class: 'queue__spacer' }),
    bindAct(h('button', { class: 'btn btn--sm btn--ghost', type: 'button', tip: '닫아요' }, '✕'),
      () => toggleDevConsole(false)));
  el.devBar = bar;
  el.devBox = h('section', { class: 'dev', hidden: true, role: 'region', 'aria-label': '개발자 콘솔' },
    bar, el.devOut, el.devHint, el.devIn);
  document.body.appendChild(el.devBox);
  makeDevDraggable(bar);
  restoreDevPos();
  restoreDevSize();
  watchDevSize();
}

/* ── 창처럼 끌어서 옮기기 ──
 *
 * 콘솔은 오른쪽 아래에 고정돼 있었다. 그런데 확인하려는 것이 하필 그 자리에 있으면
 * 콘솔을 닫았다 열었다 하는 수밖에 없었다. 진짜 창처럼 옮길 수 있으면 그럴 일이 없다.
 *
 * 자리는 `left/top` 으로 잡는다. 원래 `right/bottom` 고정이라 그대로 두면 끄는 방향과
 * 실제로 움직이는 방향이 반대가 된다. 화면 밖으로 나가면 되돌릴 방법이 없으므로 항상 가둔다.
 */
function makeDevDraggable(handle) {
  let from = null;
  handle.addEventListener('pointerdown', (event) => {
    // 닫기 버튼 위에서 시작한 끌기는 무시한다 — 누르려던 것이지 옮기려던 게 아니다.
    if (event.target.closest('button')) return;
    const rect = el.devBox.getBoundingClientRect();
    from = { dx: event.clientX - rect.left, dy: event.clientY - rect.top };
    handle.setPointerCapture(event.pointerId);
    el.devBox.dataset.drag = '1';
    event.preventDefault();
  });
  handle.addEventListener('pointermove', (event) => {
    if (!from) return;
    placeDev(event.clientX - from.dx, event.clientY - from.dy);
  });
  const end = () => {
    if (!from) return;
    from = null;
    delete el.devBox.dataset.drag;
    const rect = el.devBox.getBoundingClientRect();
    prefSet('devPos', `${Math.round(rect.left)},${Math.round(rect.top)}`);
  };
  handle.addEventListener('pointerup', end);
  handle.addEventListener('pointercancel', end);
  // 제목줄을 두 번 누르면 원래 자리로. 화면 밖으로 보냈을 때의 탈출구다.
  handle.addEventListener('dblclick', () => {
    prefSet('devPos', '');
    prefSet('devSize', '');
    for (const side of ['left', 'top', 'right', 'bottom']) el.devBox.style[side] = '';
    // 크기도 같이 되돌린다. 자리만 돌아오고 크기가 이상하게 남으면 반쯤 고친 셈이다.
    el.devBox.style.width = '';
    el.devBox.style.height = '';
  });
  // 창을 줄이면 콘솔이 화면 밖에 남을 수 있다. 그때마다 다시 가둔다.
  window.addEventListener('resize', () => {
    if (!el.devBox || !el.devBox.style.left) return;
    const rect = el.devBox.getBoundingClientRect();
    placeDev(rect.left, rect.top);
  });
}

/** 화면 안에 가둬서 놓는다. 최소한 제목줄은 늘 잡을 수 있어야 한다. */
function placeDev(x, y) {
  const rect = el.devBox.getBoundingClientRect();
  const maxX = Math.max(0, window.innerWidth - rect.width);
  const maxY = Math.max(0, window.innerHeight - 36);
  // **`right`/`bottom` 을 꺼야 한다.** 기본값이 오른쪽 아래 고정이라, `left`/`top` 만 주면
  // 위아래가 동시에 묶여 박스가 화면 높이만큼 늘어난다(높이를 따로 안 잡았기 때문이다).
  el.devBox.style.right = 'auto';
  el.devBox.style.bottom = 'auto';
  el.devBox.style.left = `${Math.min(Math.max(0, x), maxX)}px`;
  el.devBox.style.top = `${Math.min(Math.max(0, y), maxY)}px`;
}

/* 크기도 창처럼 기억한다.
 *
 * 모서리 끌기는 브라우저가 해 주므로(`resize: both`) 우리는 **결과만 적어 둔다.**
 * 끄는 동안 매번 저장하면 요청이 쏟아지므로 멈춘 뒤에 한 번만 적는다. */
function watchDevSize() {
  if (!window.ResizeObserver || !el.devBox) return;
  let timer = 0;
  new ResizeObserver(() => {
    if (!el.devBox.style.width && !el.devBox.style.height) return;   // 아직 손 안 댐
    clearTimeout(timer);
    timer = setTimeout(() => {
      const rect = el.devBox.getBoundingClientRect();
      prefSet('devSize', `${Math.round(rect.width)},${Math.round(rect.height)}`);
    }, 400);
  }).observe(el.devBox);
}

function restoreDevSize() {
  const saved = String(prefGet('devSize') || '').split(',');
  const w = Number(saved[0]);
  const h = Number(saved[1]);
  if (saved.length !== 2 || !Number.isFinite(w) || !Number.isFinite(h)) return;
  // 저장해 둔 크기가 지금 화면보다 크면 화면에 맞춘다 — 작은 화면으로 옮겨 왔을 때다.
  el.devBox.style.width = `${Math.min(w, window.innerWidth - 24)}px`;
  el.devBox.style.height = `${Math.min(h, window.innerHeight - 24)}px`;
}

function restoreDevPos() {
  const saved = String(prefGet('devPos') || '').split(',');
  const x = Number(saved[0]);
  const y = Number(saved[1]);
  if (Number.isFinite(x) && Number.isFinite(y) && saved.length === 2) placeDev(x, y);
}

function toggleDevConsole(force) {
  if (!el.devBox) buildDevConsole();
  consoleOpen = force === undefined ? !consoleOpen : !!force;
  el.devBox.hidden = !consoleOpen;
  if (consoleOpen) setTimeout(() => el.devIn.focus(), 20);
}

/** 관리자가 곡을 보고 있을 때가 실제로 차단하고 싶어지는 순간이다 (§19.3). */
async function openBlacklistSheet(track) {
  let kind = 'title';
  const pattern = h('input', { class: 'field', value: trackTitle(track), maxlength: '200' });
  const row = h('div', { class: 'lib__seg', style: { padding: '0' } },
    ...[['title', '제목 그대로'], ['channel', '채널·아티스트 단위'], ['link', '링크']].map(([id, label]) =>
      h('button', {
        class: 'seg', type: 'button', 'aria-pressed': String(id === kind), dataset: { seg: id },
        onClick: () => {
          kind = id;
          for (const node of row.children) node.setAttribute('aria-pressed', String(node.dataset.seg === id));
          pattern.value = id === 'channel' ? (track.artist || '') : id === 'link' ? trackUrl(track) : trackTitle(track);
        },
      }, label)));

  const ok = await sheet({
    title: '차단 목록에 넣을까요',
    desc: '여기 걸리는 곡은 이 서버에서 담을 수 없게 돼요.',
    body: h('div', { style: { display: 'grid', gap: 'var(--sp-3)' } }, row, pattern),
    danger: true, dismissValue: false,
    actions: [{ label: '취소', kind: 'ghost', value: false }, { label: '차단하기', kind: 'danger', value: true }],
  }).result;
  if (!ok || !pattern.value.trim()) return;
  await call(() => api('/admin/blacklist', { body: { kind, pattern: pattern.value.trim(), note: null } }),
    '차단 목록에 넣었어요.');
}

/* ═══════════════════════ 사람 카드 (§24.2) ═══════════════════════
 * 닉네임·아바타를 **좌클릭**하면 어디서든 열린다.
 * 데이터는 §22의 stats API 하나로 끝난다 — 새 API를 늘리지 않는다.
 */

/* ── 통계 응답 정규화 (§22.5 · §24.2) ──
 * 서버(`/stats/me`·`/stats/user/{id}`)는 요약을 **`summary` 안에 중첩**해서 주고, 이름도 다르다.
 *   summary.queuedTotal ↔ queued · summary.karma ↔ machamScore
 *   topRequested[].requested ↔ count · topLiked[].liked ↔ count · topLoved[].likesRecv ↔ likes
 * 화면이 평평한 이름만 읽던 동안 타일 4장·비율 막대·목록 숫자가 전부 0 이었다.
 * 여기 한 곳에서 한 모양으로 편다 — 화면 코드가 두 모양을 다 알 필요는 없다.
 */
function normalizeStats(raw) {
  const source = raw || {};
  const summary = source.summary && typeof source.summary === 'object' ? source.summary : source;
  const num = (...values) => {
    for (const value of values) {
      const number = Number(value);
      if (Number.isFinite(number)) return number;
    }
    return null;
  };
  const rows = (list_, countKeys) => (Array.isArray(list_) ? list_ : []).map((row) => {
    const count = num(...countKeys.map((key) => row?.[key]));
    return Object.assign({}, row, {
      count: count ?? 0,
      likes: num(row?.likes, row?.likesRecv) ?? 0,
    });
  });

  return {
    available: source.available !== false,
    message: source.message || '',
    userId: source.userId ?? null,
    queued: num(source.queued, summary.queuedTotal, summary.queued) ?? 0,
    queuedSingle: num(source.queuedSingle, summary.queuedSingle),
    queuedBulk: num(source.queuedBulk, summary.queuedBulk),
    bulkTimes: num(source.bulkTimes, summary.bulkTimes),
    played: num(source.played, summary.played) ?? 0,
    skipped: num(source.skipped, summary.skipped) ?? 0,
    boomtta: num(source.boomtta, summary.boomtta) ?? 0,
    likesRecv: num(source.likesRecv, summary.likesRecv) ?? 0,
    supersRecv: num(source.supersRecv, summary.supersRecv) ?? 0,
    dislikesRecv: num(source.dislikesRecv, summary.dislikesRecv) ?? 0,
    chats: num(source.chats, summary.chats),
    // 서버에서는 `karma` 한 이름으로만 나온다 (remote.rs user_stats_json). 화면 이름은 마참 점수다.
    machamScore: num(source.machamScore, summary.machamScore, summary.karma),
    topRequested: rows(source.topRequested, ['count', 'requested']),
    topLiked: rows(source.topLiked, ['count', 'liked']),
    topLoved: rows(source.topLoved, ['likes', 'likesRecv']),
    // `recent` 는 아직 서버 응답에 없다. 없으면 "최근 담은 곡" 섹션은 통째로 빠진다(0으로 꾸미지 않는다).
    recent: Array.isArray(source.recent) ? source.recent : [],
    daily: Array.isArray(source.daily) ? source.daily : [],
  };
}

/** 통계가 꺼져 있으면 서버는 **HTTP 200 + `{available:false}`** 로 답한다 (§22.6).
 *  404 만 보고 있으면 그 안내가 절대 안 뜨고, 대신 0으로 꾸민 화면이 뜬다 —
 *  "0회 재생"과 "기록을 안 받고 있음"은 완전히 다른 이야기라 서버 주석이 스스로 금지한 동작이다. */
function statsOffNode(stats) {
  return emptyState('📊', '아직 기록을 모으지 않아요',
    (stats && stats.message) || '서버에서 기록 기능이 꺼져 있어요. 관리자가 켜면 여기에 쌓여요.');
}

/** 프로필 드롭다운에 조용히 띄우는 마참 점수 (§22.4). 진입 때 한 번만 물어본다 —
 *  `/state/cold` 에는 이 값이 없고, 서버는 60초 캐시라 이 한 번이 비싸지 않다. 폴링은 안 한다. */
async function loadMyScore() {
  if (Number.isFinite(myScore)) return;
  try {
    const stats = normalizeStats(await api('/stats/me'));
    if (!stats.available || !Number.isFinite(stats.machamScore)) return;
    myScore = stats.machamScore;
    renderProfile();
  } catch { /* 통계를 모르는 서버면 점수 줄을 그냥 안 그린다 */ }
}

function personButton(userId, displayName) {
  const name = displayName || '알 수 없음';
  if (!userId) return h('b', null, name);
  const button = h('button', {
    class: 'person', type: 'button', tip: `${name}님이 어떤 사람인지 봐요`,
    onClick: (event) => { event.stopPropagation(); openPersonCard(userId, name); },
  }, name);
  bindContextTarget(button, () => personMenu(userId, name));
  return button;
}

function personAvatar(userId, displayName, url, size) {
  const node = avatar(url, displayName, size);
  node.classList.add('ava--click');
  node.setAttribute('data-tip', `${displayName || '알 수 없음'}님이 어떤 사람인지 봐요`);
  node.addEventListener('click', (event) => { event.stopPropagation(); openPersonCard(userId, displayName); });
  bindContextTarget(node, () => personMenu(userId, displayName));
  return node;
}

async function openPersonCard(userId, displayName) {
  const me = String(store.get().user?.id || '');
  const isMe = String(userId) === me;
  const body = h('div', { class: 'pcard' }, skeletonRows(3));      // 빈 카드가 떴다 채워지면 깜빡여 보인다

  const handle = sheet({
    title: displayName || '알 수 없음',
    body,
    dismissValue: false,
    actions: [
      { label: '닫기', kind: 'ghost', value: false },
      { label: isMe ? '⚙ 내 설정' : '📊 전체 기록', kind: 'primary', value: 'stats' },
    ],
  });
  handle.result.then((value) => {
    if (value === 'stats' && !isMe) openStatsModal(String(userId));
    else if (value === 'stats') toggleMenu(el.meMenu, el.meBtn);
  });

  let stats = null;
  try {
    stats = normalizeStats(await api(`/stats/user/${encodeURIComponent(userId)}`));
  } catch (error) {
    clear(body).appendChild(emptyState('📊', '기록을 못 불러왔어요',
      error && error.status === 404 ? '이 서버는 아직 기록을 모으지 않아요.' : error.message));
    return;
  }
  if (!body.isConnected) return;
  clear(body);
  if (!stats.available) { body.appendChild(statsOffNode(stats)); return; }
  renderPersonCard(body, userId, displayName, stats, isMe);
}

function renderPersonCard(host, userId, displayName, stats, isMe) {
  const presence = store.get().presence || {};
  const listening = (presence.listening || []).map(String).includes(String(userId));
  const member = store.get().members.find((row) => String(row.userId ?? row.id) === String(userId));
  const tier = TIERS[member?.tier] || null;

  put(host,
    h('div', { class: 'pcard__head' },
      avatar(avatarOf(userId), displayName, 'lg'),
      h('div', null,
        h('strong', null, displayName || '알 수 없음'),
        h('div', { class: 'pcard__tags' },
          tier ? h('span', { class: `tier tier--${member.tier}`, tip: tier.desc }, `${tier.icon} ${tier.label}`) : null,
          listening ? h('span', { class: 'chip chip--ok', tip: '봇과 같은 음성 채널에 있어요' }, '🎧 듣는 중') : null),
        Number.isFinite(stats.machamScore)
          ? h('div', { class: 'pcard__score', tip: '받은 좋아요·슈퍼 좋아요와 재생 기록이 쌓인 점수예요. 순서에는 영향이 없어요' },
            `마참 점수 ${stats.machamScore}`)
          : null)),
    h('div', { class: 'pcard__nums' },
      statTile('담은 곡', stats.queued, '이 사람이 담은 곡 수예요'),
      statTile('재생', stats.played, '끝까지 재생된 곡 수예요'),
      statTile('받은 👍', stats.likesRecv, '이 사람 곡이 받은 좋아요예요')),
    ratioBar(stats),
    recentList('최근 담은 곡', stats.recent.slice(0, 5), (row) => fmtAgo(row.playedUtc || row.addedUtc || row.lastUtc)),
    recentList('자주 담는 곡', stats.topRequested.slice(0, 3), (row) => `${row.count}회`));

  if (isMe) return;
  host.appendChild(h('div', { class: 'pcard__acts' },
    setLock(bindAct(h('button', { class: 'btn btn--sm', type: 'button', tip: '채팅에 이 사람을 불러요' }, '@ 멘션'),
      () => {
        openSide('chat');
        el.chatInput.value = `${el.chatInput.value}@${displayName} `.trimStart();
        el.chatInput.focus();
      }), !can('chat'), lockReason('chat')),
    setLock(bindAct(h('button', { class: 'btn btn--sm btn--danger', type: 'button', tip: '이 사람의 조작을 잠시 막아요' }, '⛔ 정지'),
      () => openSuspendSheet({ userId, displayName })), !can('suspend'), lockReason('suspend'))));
}

function statTile(label, value, tip) {
  return h('div', { class: 'stile', tip }, h('b', null, String(value)), h('span', null, label));
}

/** 끝까지 / 스킵 / 붐따 비율을 막대 하나로. */
function ratioBar(stats) {
  const played = Number(stats.played) || 0;
  const skipped = Number(stats.skipped) || 0;
  const boomtta = Number(stats.boomtta) || 0;
  const total = played + skipped + boomtta;
  if (!total) return null;
  const pct = (value) => Math.round((value / total) * 100);
  return h('div', { class: 'ratio', tip: `끝까지 ${pct(played)}% · 스킵 ${pct(skipped)}% · 붐따 ${pct(boomtta)}%` },
    h('div', { class: 'ratio__bar' },
      played ? h('span', { class: 'ratio__seg ratio__seg--ok', style: { flex: String(played) } }) : null,
      skipped ? h('span', { class: 'ratio__seg ratio__seg--warn', style: { flex: String(skipped) } }) : null,
      boomtta ? h('span', { class: 'ratio__seg ratio__seg--down', style: { flex: String(boomtta) } }) : null),
    h('div', { class: 'hint' }, `끝까지 ${pct(played)}% · 스킵 ${pct(skipped)}%${boomtta ? ` · 붐따 ${pct(boomtta)}%` : ''}`));
}

function recentList(title, rows, sub) {
  if (!rows.length) return null;
  return h('div', { class: 'pcard__list' },
    h('h3', null, title),
    ...rows.map((row) => {
      const track = row.track || row;
      const node = h('div', { class: 'row row--tight', dataset: { mqRow: '1' } },
        artNode(track, 'row__art'),
        h('div', { class: 'row__main' }, mqText(trackTitle(track), 'row__title')),
        h('span', { class: 'row__sub' }, sub(row)));
      bindContextTarget(node, () => trackMenu(track, { source: 'person' }));
      return node;
    }));
}

/* ═══════════════════════ 내 기록 모달 (§22.5) ═══════════════════════ */

async function openStatsModal(userId) {
  const body = h('div', { class: 'stats' }, skeletonRows(4));
  const mine = !userId;
  sheet({
    title: mine ? '📊 내 기록' : '📊 기록',
    desc: mine ? '담은 곡·재생·받은 반응이 여기 쌓여요.' : '받은 것만 보여드려요.',
    wide: true, body, dismissValue: false,
    actions: [{ label: '닫기', kind: 'primary', value: false }],
  });

  let stats = null;
  try {
    stats = normalizeStats(await api(mine ? '/stats/me' : `/stats/user/${encodeURIComponent(userId)}`));
  } catch (error) {
    clear(body).appendChild(emptyState('📊', '기록을 못 불러왔어요',
      error && error.status === 404 ? '이 서버는 아직 기록을 모으지 않아요.' : error.message));
    return;
  }
  if (!body.isConnected) return;
  clear(body);
  if (!stats.available) { body.appendChild(statsOffNode(stats)); return; }
  if (mine && Number.isFinite(stats.machamScore)) { myScore = stats.machamScore; renderProfile(); }
  renderStats(body, stats, mine);
}

function renderStats(host, stats, mine) {
  put(host,
    h('div', { class: 'stats__tiles' },
      statTile('담은 곡', stats.queued, '한 곡씩 담은 것과 한 번에 담은 것을 모두 세요'),
      statTile('재생된 곡', stats.played, '내 곡이 끝까지 재생된 수예요'),
      statTile('받은 좋아요', stats.likesRecv, '내 곡이 받은 좋아요예요'),
      // 마참 점수는 아직 못 받았으면 0으로 꾸미지 않는다 — 0점과 "모름"은 다른 이야기다.
      Number.isFinite(stats.machamScore)
        ? statTile('마참 점수', stats.machamScore, '받은 반응이 쌓인 점수예요. 대기열 순서에는 영향이 없어요')
        : null),
    ratioBar(stats),
    mine && Number.isFinite(stats.queuedSingle) ? h('p', { class: 'hint' },
      `한 곡씩 ${stats.queuedSingle}곡 · 한 번에 ${stats.queuedBulk ?? 0}곡 (${stats.bulkTimes ?? 0}번)`) : null,
    h('p', { class: 'hint' },
      `받은 반응: 👍${stats.likesRecv} ⭐${stats.supersRecv} 👎${stats.dislikesRecv}`),
    recentList('가장 많이 신청한 곡', stats.topRequested.slice(0, 5), (row) => `${row.count}회`),
    mine ? recentList('내가 가장 많이 좋아요한 곡', stats.topLiked.slice(0, 5), (row) => `${row.count}회`) : null,
    recentList('가장 많이 사랑받은 내 곡', stats.topLoved.slice(0, 5), (row) => `👍${row.likes}`),
    dailyChart(stats.daily));
}

/** 30일 꺾은선. 라이브러리 없이 SVG 하나로 그린다 — 서버도 브라우저도 가볍게. */
function dailyChart(daily) {
  if (daily.length < 3) {
    return h('p', { class: 'hint' }, '기록이 쌓이면 여기에 그래프가 나와요.');
  }
  const width = 520;
  const height = 120;
  const max = Math.max(1, ...daily.map((row) => Math.max(row.queued || 0, row.played || 0)));
  const path = (key) => daily.map((row, index) => {
    const x = (index / Math.max(1, daily.length - 1)) * width;
    const y = height - ((row[key] || 0) / max) * (height - 8) - 4;
    return `${index === 0 ? 'M' : 'L'}${x.toFixed(1)} ${y.toFixed(1)}`;
  }).join(' ');

  const svg = h('svg', {
    class: 'sparkline', viewBox: `0 0 ${width} ${height}`, preserveAspectRatio: 'none',
    role: 'img', 'aria-label': `최근 ${daily.length}일 동안 담은 곡과 재생된 곡`,
  },
    h('path', { d: path('queued'), fill: 'none', stroke: 'var(--accent)', 'stroke-width': '2' }),
    h('path', { d: path('played'), fill: 'none', stroke: 'var(--ok)', 'stroke-width': '2' }));

  return h('div', { class: 'stats__chart' },
    h('h3', null, `최근 ${daily.length}일`),
    svg,
    h('div', { class: 'hint' }, '보라 = 담은 곡 · 초록 = 재생된 곡'));
}

/* ═══════════════════════ 차트 (§15) ═══════════════════════
 * "너무 다다다닥"을 피하는 게 이 화면의 요구사항이다. 그래서 2단계로 들어간다.
 * 1단계 분류 카드 6장 → 2단계 그 분류의 차트 목록 → 곡 목록.
 * 뒤로 가기는 ← 버튼과 브라우저 뒤로가기 둘 다 먹는다.
 */

let chartView = { level: 'categories', category: null, chart: null, period: 'month' };
/* 차트 한 장을 받는 데 yt-dlp 가 도느라 몇 초씩 걸린다. 그동안 사람은 뒤로 가거나 다른 차트를
 * 누른다. 응답이 그때 도착해서 그대로 그리면 **보고 있던 화면을 남의 결과가 덮는다.**
 * 요청마다 번호를 매기고, 돌아왔을 때 내가 아직 최신 요청인지 확인한다. */
let chartLoadSeq = 0;

/* **기다리는 동안 화면이 살아 있어야 한다.**
 *
 * 스켈레톤만 깔아 두면 3초 뒤에도 30초 뒤에도 똑같이 생겼다. 차트 한 장을 처음 여는 데는
 * 서버가 yt-dlp 로 목록을 긁어야 해서 오래 걸리고(노래방은 곡마다 원곡을 찾아 더 걸린다),
 * 그동안 **고장인지 도는 중인지 구별할 방법이 없었다.** 그리고 `api()` 에는 기본 시간제한이
 * 없어서, 요청이 한 번 멈추면 스켈레톤이 영영 남았다 — 그게 '아무 반응 없음' 의 정체다.
 *
 * 그래서 둘을 같이 건다. 흐른 시간을 1초마다 고쳐 쓰고, 넘으면 끊어서 실패 화면으로 보낸다.
 * 실패 화면에는 이미 `다시 시도` 가 있다(§`openChart`). */
const CHART_LOAD_TIMEOUT_MS = 90000;   // 클라우드플레어가 100초쯤에 끊는다. 그 전에 우리가 끊어야 안내를 띄울 수 있다

function startChartWait(host, hint) {
  const label = h('span', { class: 'chartwait__label' }, hint);
  const elapsed = h('span', { class: 'chartwait__sec' }, '');
  const line = h('div', { class: 'chartwait' },
    h('span', { class: 'chartwait__dot', 'aria-hidden': 'true' }), label, elapsed);
  host.prepend(line);
  const began = Date.now();
  // `aria-live` 는 안 쓴다 — 1초마다 읽어 주면 방해만 된다. 눈으로 보는 표시다.
  const timer = setInterval(() => {
    const sec = Math.round((Date.now() - began) / 1000);
    elapsed.textContent = ` ${sec}초`;
    // 8초를 넘기면 이유를 알려 준다. 그 전에는 굳이 겁줄 필요가 없다.
    if (sec === 8) label.textContent = '처음 여는 차트는 목록을 새로 긁어와서 더 걸려요';
  }, 1000);
  return () => clearInterval(timer);
}

/** 시간제한이 걸린 차트 요청. 끊기면 `api()` 가 던지는 것과 같은 모양으로 맞춰 준다. */
async function chartApi(path) {
  const controller = new AbortController();
  const timer = setTimeout(() => controller.abort(), CHART_LOAD_TIMEOUT_MS);
  try {
    return await api(path, { signal: controller.signal });
  } catch (error) {
    if (error?.name === 'AbortError') {
      throw new Error(`${Math.round(CHART_LOAD_TIMEOUT_MS / 1000)}초 안에 응답이 없었어요. 잠시 뒤에 다시 눌러 주세요.`);
    }
    throw error;
  } finally {
    clearTimeout(timer);
  }
}

function buildChartsPane() {
  el.chartBack = h('button', {
    class: 'iconbtn', type: 'button', hidden: true, tip: '한 단계 뒤로', 'aria-label': '뒤로',
    onClick: () => chartBack(),
  }, '←');
  el.chartTitle = h('h2', null, '차트');
  el.chartRefresh = bindAct(h('button', {
    class: 'iconbtn', type: 'button', hidden: true,
    tip: '캐시를 무시하고 지금 다시 가져와요', 'aria-label': '차트 새로고침',
  }, '↻'), () => refreshChart());
  el.chartBulk = bindAct(h('button', {
    class: 'btn btn--sm', type: 'button', hidden: true, tip: '이 차트를 통째로 대기열에 담아요',
  }, '전부 담기'), () => enqueueChart());
  el.chartPeriod = h('div', { class: 'lib__seg', hidden: true },
    ...CHART_PERIODS.map(([id, label]) => h('button', {
      class: 'seg', type: 'button', 'aria-pressed': String(id === chartView.period), dataset: { seg: id },
      tip: `${label} 기준으로 순위를 매겨요`,
      onClick: () => {
        chartView.period = id;
        for (const node of el.chartPeriod.children) node.setAttribute('aria-pressed', String(node.dataset.seg === id));
        if (chartView.level === 'tracks') openChart(chartView.chart, true);
      },
    }, label)));

  el.chartBody = h('div', { class: 'scroll charts__body' });
  el.chartsPane = h('div', { class: 'tabpane charts', role: 'tabpanel', 'aria-labelledby': 'railtab-charts' },
    h('div', { class: 'charts__head' }, el.chartBack, el.chartTitle, h('span', { class: 'queue__spacer' }), el.chartBulk, el.chartRefresh),
    el.chartPeriod,
    el.chartBody);
  return el.chartsPane;
}

async function loadCharts() {
  if (chartState) { renderCharts(); return; }
  clear(el.chartBody).appendChild(skeletonRows(4));
  const doneWaiting = startChartWait(el.chartBody, '차트 목록을 불러오는 중이에요');
  try {
    const data = await chartApi('/charts');
    chartState = { categories: data?.categories || [] };
  } catch (error) {
    // 서버가 아직 차트를 모르면 탭을 통째로 숨긴다. 빈 탭이 남아 있는 게 제일 나쁘다.
    if (error && (error.status === 404 || error.status === 501)) {
      chartState = null;
      hideChartsTab();
      return;
    }
    clear(el.chartBody).appendChild(emptyState('📈', '차트를 못 불러왔어요', error.message,
      { label: '다시 시도', onClick: () => loadCharts() }));
    return;
  } finally {
    doneWaiting();
  }
  renderCharts();
}

function hideChartsTab() {
  const tab = (el.railTabs || []).find((node) => node.dataset.rail === 'charts');
  if (tab) tab.hidden = true;
  if (el.railPanes?.charts) el.railPanes.charts.hidden = true;
  if (activeRailTab === 'charts') setRailTab('search');
}

function chartBack() {
  // 진행 중인 차트 로드를 무효로 만든다. 이게 없으면 뒤로 간 뒤에 도착한 응답이
  // 목록 화면 위에 곡을 그려 버린다 (번호를 안 올리면 `token === chartLoadSeq` 라 통과한다).
  chartLoadSeq += 1;
  if (chartView.level === 'tracks') chartView = { ...chartView, level: 'charts', chart: null };
  else chartView = { ...chartView, level: 'categories', category: null };
  renderCharts();
}

function renderCharts() {
  if (!chartState) return;
  clear(el.chartBody);
  const inCategories = chartView.level === 'categories';
  el.chartBack.hidden = inCategories;
  el.chartRefresh.hidden = chartView.level !== 'tracks' || tierOf() === 'member' || tierOf() === 'viewer';
  el.chartBulk.hidden = chartView.level !== 'tracks';
  el.chartPeriod.hidden = !(chartView.level === 'tracks' && chartView.category === 'ours');

  if (inCategories) {
    el.chartTitle.textContent = '차트';
    const cards = chartState.categories.map((category) => {
      const meta = CHART_CATEGORIES[category.key] || { icon: category.icon || '📈', label: category.label, desc: '' };
      return h('button', {
        class: 'chartcat', type: 'button', tip: `${meta.label} 차트를 열어요`,
        onClick: () => { chartView = { ...chartView, level: 'charts', category: category.key }; renderCharts(); },
      },
        h('span', { class: 'chartcat__icon', 'aria-hidden': 'true' }, meta.icon),
        h('strong', null, meta.label),
        h('small', null, meta.desc || `${(category.charts || []).length}개 차트`));
    });
    el.chartBody.appendChild(cards.length
      ? h('div', { class: 'chartcats' }, ...cards)
      : emptyState('📈', '쓸 수 있는 차트가 없어요', '서버 관리자가 관리 콘솔에서 차트를 켤 수 있어요.'));
    return;
  }

  if (chartView.level === 'charts') {
    const category = chartState.categories.find((row) => row.key === chartView.category);
    const meta = CHART_CATEGORIES[chartView.category] || { label: category?.label || '차트' };
    el.chartTitle.textContent = meta.label;
    // 작동하지 않는 차트는 유저 화면에서 뺀다. 눌렀는데 아무 일도 안 일어나는 게 제일 나쁘다 (§15.2)
    const charts = (category?.charts || []).filter((chart) => chart.ok !== false);
    if (!charts.length) {
      el.chartBody.appendChild(emptyState('📈', '이 분류에 쓸 수 있는 차트가 없어요', null));
      return;
    }
    for (const chart of charts) {
      el.chartBody.appendChild(h('button', {
        class: 'row row--btn', type: 'button', tip: `${chart.name} 곡 목록을 열어요`,
        onClick: () => openChart(chart),
      },
        h('span', { class: 'chartcat__icon', 'aria-hidden': 'true' }, meta.icon || '📈'),
        h('div', { class: 'row__main' },
          h('div', { class: 'row__title' }, chart.name),
          h('div', { class: 'row__sub' }, [chart.provider, chart.lastFetchedUtc ? `${fmtAgo(chart.lastFetchedUtc)} 갱신` : null]
            .filter(Boolean).join(' · ')))));
    }
    return;
  }

  renderChartTracks();
}

async function openChart(chart, keepLevel) {
  // 이전 차트의 줄이 남아 있으면 로드에 실패했을 때 남의 숫자가 그려진다.
  chartView = { ...chartView, level: 'tracks', chart, rows: null, tracks: [] };
  const token = ++chartLoadSeq;
  if (!keepLevel) pushChartHistory();
  renderCharts();
  clear(el.chartBody).appendChild(skeletonRows(6));      // yt-dlp가 도는 몇 초 동안 빈 화면이면 고장으로 보인다
  const doneWaiting = startChartWait(el.chartBody, `${chart.name} 을(를) 불러오는 중이에요`);
  try {
    // 서버가 읽는 쿼리 키는 `window` 다 (remote.rs `ChartWindowQuery`). `period` 만 보내면
    // serde 가 조용히 버려서 어느 기간을 눌러도 늘 `month` 가 나온다. 예전 빌드 호환으로 둘 다 보낸다.
    const value = encodeURIComponent(chartView.period);
    const query = chartView.category === 'ours' ? `?window=${value}&period=${value}` : '';
    const data = await chartApi(`/charts/${encodeURIComponent(chart.id)}${query}`);
    // 기다리는 사이에 뒤로 갔거나 다른 차트를 눌렀으면 여기서 끝낸다.
    if (token !== chartLoadSeq) return;
    // 우리 차트는 통계가 붙은 `rows` 와 맨 트랙 배열 `tracks` 를 둘 다 준다.
    // `tracks` 만 읽으면 §15.2b 가 요구한 숫자·계산식이 하나도 안 나온다 (그냥 곡 목록이 된다).
    chartView.rows = Array.isArray(data?.rows) ? data.rows : null;
    chartView.tracks = data?.tracks || [];
    chartView.fetchedUtc = data?.fetchedUtc || null;
  } catch (error) {
    // 실패 화면도 마찬가지다 — 늦게 온 실패가 지금 보고 있는 차트를 지우면 안 된다.
    if (token !== chartLoadSeq) return;
    clear(el.chartBody).appendChild(emptyState(
      '📈', '이 차트를 못 가져왔어요', error.message,
      // 누가 눌러도 된다 — 실패에서 빠져나오는 길은 권한 문제가 아니다.
      { label: '다시 시도', onClick: () => openChart(chart, true) },
    ));
    return;
  } finally {
    doneWaiting();
  }
  renderChartTracks();
}

function pushChartHistory() {
  try {
    history.pushState({ chart: chartView.chart?.id, category: chartView.category }, '', location.href);
  } catch { /* 히스토리를 못 쓰면 ← 버튼만 쓴다 */ }
}

window.addEventListener('popstate', () => {
  if (chartView.level !== 'categories') chartBack();
});

/** 우리 차트 한 줄의 부제 — "42회 재생 · 7명이 신청", "👍284 + ⭐52×2 = 388" (§15.2b).
 *  순위가 왜 그런지 숫자로 보여야 차트가 차트다. 서버가 `loveFormula` 문자열까지 만들어 주므로
 *  계산식은 그걸 그대로 쓴다 — 클라가 가중치를 다시 곱하면 설정을 바꿨을 때 화면이 갈린다. */
function chartRowExtra(row) {
  const extra = [];
  const plays = Number.isFinite(Number(row.playsUser)) ? Number(row.playsUser)
    : (Number.isFinite(Number(row.plays)) ? Number(row.plays) : null);
  if (plays !== null) extra.push(`${plays}회 재생`);
  if (Number.isFinite(Number(row.requesters))) extra.push(`${Number(row.requesters)}명이 신청`);
  if (row.loveFormula) extra.push(String(row.loveFormula));
  else if (Number.isFinite(Number(row.loveScore))) {
    extra.push(`👍${row.likes || 0} + ⭐${row.supers || 0}×${row.superWeight ?? 2} = ${row.loveScore}`);
  }
  return extra;
}

function renderChartTracks() {
  const chart = chartView.chart;
  el.chartTitle.textContent = chart?.name || '차트';
  clear(el.chartBody);
  // 우리 차트면 통계가 붙은 `rows` 를, 바깥 차트면 맨 `tracks` 를 그린다.
  const rows = chartView.rows && chartView.rows.length ? chartView.rows : (chartView.tracks || []);
  if (!rows.length) {
    el.chartBody.appendChild(emptyState('📈', '이 차트에 곡이 없어요', '잠시 뒤에 다시 열어 보세요.'));
    return;
  }

  el.chartBody.appendChild(h('div', { class: 'charts__meta' },
    chartView.fetchedUtc ? h('span', null, `마지막 갱신 ${fmtAgo(chartView.fetchedUtc)}`) : null,
    h('span', { class: 'queue__spacer' }),
    h('span', null, `${rows.length}곡`)));

  el.chartBulk.textContent = `전부 담기 (${rows.length}곡)`;
  setLock(el.chartBulk, !canBulk(), lockReason('bulkEnqueue'));

  rows.forEach((row, index) => {
    const track = row.track || row;
    const extra = chartRowExtra(row);
    const node = trackRow(track, 'chart', extra.length ? extra.join(' · ') : trackSub(track), { rank: index + 1 });
    if (Number.isFinite(Number(row.playsAutoplay)) && Number(row.playsAutoplay) > 0) {
      node.setAttribute('data-tip', `자동재생으로 ${row.playsAutoplay}회 더 나갔어요 (순위에는 안 세요)`);
    }
    el.chartBody.appendChild(node);
  });
  marquee.scan(el.chartBody);
}

async function enqueueChart() {
  const chart = chartView.chart;
  if (!chart) return;
  const shown = chartView.rows && chartView.rows.length ? chartView.rows : (chartView.tracks || []);
  const count = shown.length;
  const ok = await confirmSheet({
    title: `${count}곡을 담을까요`,
    desc: `'${chart.name}'의 곡을 순서대로 대기열에 넣어요. 한 번에 담는 양에는 상한이 있어요.`,
    confirmText: '담기',
  });
  if (!ok) return;
  // 화면에 보이는 기간을 같이 보낸다. 안 보내면 서버가 우리 차트를 늘 `month` 로 담아서
  // 사용자가 본 목록과 담긴 목록이 달라진다 (§15.4).
  // 이 값은 **쿼리 문자열**로 간다 — 서버가 `Query<ChartWindowQuery>` 로 읽고 body 는 안 본다.
  const value = encodeURIComponent(chartView.period);
  const query = chartView.category === 'ours' ? `?window=${value}&period=${value}` : '';
  const result = await call(() => api(`/charts/${encodeURIComponent(chart.id)}/enqueue${query}`, { body: {} }));
  if (!result) return;
  if (result.limited) toast(`대기열 한도까지 ${result.added ?? 0}곡만 담았어요.`, 'warn');
  else toast(`${result.added ?? count}곡을 담았어요.`, 'ok');
}

async function refreshChart() {
  const chart = chartView.chart;
  if (!chart) return;
  const result = await call(() => api(`/charts/${encodeURIComponent(chart.id)}/refresh`, { body: {} }), '차트를 다시 가져왔어요.');
  if (result) openChart(chart, true);
}

/* ═══════════════════════ 데이터 로드 ═══════════════════════ */

async function loadCold() {
  const data = await api('/state/cold');
  // 서버 개인 설정이 최우선이다. 받자마자 거울에 적어 다음 첫 페인트가 안 튀게 한다.
  if (adoptServerPrefs(data.prefs)) applyServerPrefs();
  store.patch({
    searchCfg: data.search || null,
    buildId: data.buildId || ctx.buildId,
    guild: data.guild || null,
    guilds: data.guilds || [],
    user: data.user || ctx.user,
    tier: data.tier || ctx.tier,
    viewerReason: data.viewerReason || null,
    permissions: data.permissions || null,
    intentStatus: data.intentStatus || null,
    settings: data.settings || null,
    suspension: data.suspension || null,
    playlists: data.playlists || [],
    liked: data.liked || [],
    saved: data.saved || [],
    recent: data.recent || [],
    members: data.members || [],
    superLike: data.superLike || null,
    coldAt: Date.now(),
  });
  if (Number.isFinite(data.machamScore)) myScore = data.machamScore;
}

async function loadHot() {
  const data = await api('/state/hot');
  // 카운트다운은 서버 시각 기준으로 센다. 표본 시각으로 시계 차이를 맞춰 둔다.
  noteServerTime(data.sampledAtUtc || data.sortedAt);
  if (data.presence && data.presence.bot !== undefined) lastBotState = data.presence.bot;
  // 대기열이 길면 서버가 앞 200곡만 보낸다 (§18.2)
  queueTotal = Number.isFinite(data.queueTotal) ? data.queueTotal : (data.queue || []).length;
  queueTruncated = !!data.queueTruncated;
  noteSortPeriod(data.sortPeriodSeconds);
  // 여기가 개인화 필드의 원본이다. 이후 브로드캐스트 프레임에 되붙이려고 기억해 둔다 (§10.4).
  notePersonalFields(data.queue || []);
  // 뒤쪽 페이지는 서버가 정한 순서를 모르면 못 이어 붙인다. 전체 로드 때는 깨끗이 버린다.
  queueTail = [];
  store.patch({
    player: data.player || null,
    stream: data.stream || null,
    current: data.current || null,
    queue: data.queue || [],
    queueMode: data.queueMode || data.mode || 'score',
    sortedAt: data.sortedAt || null,
    nextSortAt: data.nextSortAt || null,
    next: data.next || null,
    nextOptions: data.nextOptions || {},
    repeatList: data.repeatList || null,
    skipVote: data.skipVote || null,
    presence: data.presence || store.get().presence,
    hotAt: Date.now(),
  });
  /* 같이보기 판을 여기서 알게 된다 (§39).
   *
   * **진입·새로고침·재연결이 전부 이 경로를 지난다.** 그래서 "이미 켜져 있으면 알려 준다"
   * 는 요구가 초대 이벤트 없이 이 한 줄로 해결된다. 늦게 들어온 사람도 자동으로 받는다. */
  applyWatchState(data.watch || null);
  // 서버가 정한 일정 (§31). 진입·재연결 직후부터 정확히 맞아야 한다.
  store.patch({
    schedule: {
      startedUtc: data.startedUtc ?? null,
      nextStartUtc: data.nextStartUtc ?? null,
      skipLeadMs: Number(data.skipLeadMs) || 0,
      seekLockoutMs: Number(data.seekLockoutMs) || 0,
      webSyncOffsetMs: Number(data.webSyncOffsetMs) || 0,
    },
  });
  clock.sync({
    positionSeconds: data.positionSeconds,
    sampledAtUtc: data.sampledAtUtc,
    startedUtc: data.startedUtc,
    isPaused: data.player?.isPaused,
    // **진입 로드에서도 멈춤 여부를 넘긴다** (§36). 이게 없으면 새로고침 직후에는
    // 봇이 음성에 없어도 진행바가 다시 흐르기 시작한다.
    // 진입 로드도 서버 판정을 쓴다. WS 만 고치면 **새로고침 직후**에 다시 멈춘다.
    stopped: data.player?.stopped ?? (data.player?.voiceConnected === false || !data.current),
    durationSeconds: data.current?.durationSeconds ?? trackSeconds(data.current?.track),
  });
}

async function loadChat() {
  const data = await api('/chat');
  const messages = data?.messages || data || [];
  store.patch({ chat: messages, chatCursor: data?.nextBefore || null });
  markChatRead();
  requestAnimationFrame(() => scrollChatToEnd(false));
}

const refetchCold = debounce(() => { loadCold().catch(() => {}); }, 400);
const refetchHot = debounce(() => { loadHot().catch(() => {}); }, 400);

/* ═══════════════════════ 부팅 ═══════════════════════ */

async function boot() {
  paintTheme(themeChoice());
  buildShell();
  watchMobileTabs();       // 탭바가 생긴 직후부터 높이를 따라간다 (토스트가 그 위에 뜬다)
  tooltip();
  marqueeRows();
  el.railDrawerBtn.hidden = !railDrawerActive();
  // 빈 배경 우클릭 — 테마·배치·내 기록 (§24.1)
  bindContextTarget(el.portal, (event) => (event.target.closest?.(
    '.qitem, .row, .msg, .member, .plcard, .now, .nextrow, .queue__head, button, a, input, textarea, select',
  ) ? null : backgroundMenu()));
  if (panelMode()) mountDock();

  // 초기 그리기 — 데이터가 오기 전에도 뼈대는 보인다
  store.subscribe(['conn', 'tier', 'suspension', 'intentStatus', 'presence'], renderBanners);
  store.subscribe(['user', 'tier', 'permissions'], renderProfile);
  store.subscribe(['guild', 'guilds'], renderGuild);
  store.subscribe(['presence'], renderPresenceSummary);
  // `watch` 도 본다 — 같이보기 표가 붙고 떨어지려면 명단이 바뀔 때 다시 그려야 한다.
  store.subscribe(['presence', 'members', 'intentStatus', 'watch'], renderMembers);
  store.subscribe(['queue', 'queueMode', 'permissions', 'suspension', 'tier', 'conn', 'hotAt', 'settings', 'superLike', 'repeatList'], renderQueue);
  store.subscribe(['current', 'player', 'permissions', 'suspension', 'tier', 'settings', 'conn', 'next', 'nextOptions', 'skipVote', 'stream'], renderNow);
  store.subscribe(['chat', 'chatDelta', 'permissions', 'suspension', 'tier', 'conn', 'settings', 'coldAt'], renderChat);
  store.subscribe(['liked', 'saved', 'playlists', 'permissions', 'suspension', 'tier'], renderLibrary);
  store.subscribe(['recent', 'permissions', 'suspension', 'tier'], renderRecent);
  store.subscribe(['suggestions', 'permissions', 'suspension', 'tier'], renderSuggestions);
  store.subscribe(['audit'], renderAudit);
  store.subscribe(['lyrics'], () => { if (lyricsOpen) renderLyrics(); });
  store.subscribe(['buildId'], checkVersion);
  store.subscribe(['permissions', 'suspension', 'tier'], renderSeeds);
  store.subscribe(['queueMode', 'sortedAt', 'nextSortAt', 'queue'], renderSortTick);
  store.subscribe(['suggestions'], (state) => {
    // 새 제안이 올라오면 헤더 버튼에 점만 찍는다. 숫자까지는 필요 없다 (§11).
    // 모달을 보고 있는 동안에는 점을 켜지 않는다 — 눈앞에 있는 걸 또 알릴 필요가 없다.
    if (suggestModalOpen) { el.suggestDot.hidden = true; return; }
    if (suggestUnread) el.suggestDot.hidden = !state.suggestions.length;
  });

  if (!panelMode()) el.lyricsBox.hidden = !lyricsOpen;
  el.lyricsToggle.setAttribute('aria-expanded', String(lyricsOpen));
  el.lyricsToggle.classList.toggle('btn--primary', lyricsOpen);
  syncWebUi();
  applyVideoSize();
  if (webWanted) armWebResume();

  clock.onTick(renderProgress);
  scheduleViz();
  startSortTick();
  document.addEventListener('visibilitychange', () => {
    if (!document.hidden) { scheduleViz(); marquee.scan(); if (chatIsOnScreen()) markChatRead(); }
  });

  bindShortcuts();
  syncMobileTabs();

  // 진입 로드 — cold/hot/chat 한 번씩. 이후는 WS만.
  try {
    await Promise.all([loadCold(), loadHot(), loadChat()]);
  } catch (error) {
    toast(error.message || '초기 데이터를 못 불러왔어요.', 'danger');
  }
  if (lyricsOpen) loadLyrics();
  loadSeeds();
  loadMyScore();
  // 봇 주인이면 승인 대기 개수를 메뉴에 배지로 붙인다 (§26.2).
  // 대기 중인 서버가 있는데 아무 데도 안 보이면 영영 방치된다.
  loadApprovals();
  // 새 버전으로 처음 들어왔으면 무엇이 바뀌었는지 한 번 알려준다 (§30).
  maybeShowChangelog();
  focusLinkedMessage();
  // 지난번에 보던 탭이 그대로 열려 있으면 그 탭 데이터도 챙긴다.
  // (탭을 다시 누르지 않으면 영영 안 불러오는 구멍이 있었다)
  if (activeRailTab === 'charts') loadCharts();
  if (activeSideTab === 'audit') loadAudit();

  /* 한 번도 배치를 고른 적이 없으면 여기서 물어본다.
   *
   * **여기서 다시 판정한다.** `layoutChosen` 은 모듈이 로드될 때 localStorage 거울만 보고
   * 정해지는데, 서버에 저장된 개인 설정은 그보다 늦게(`loadCold`) 도착한다. 다시 안 보면
   * 데스크톱에서 배치를 골라 둔 사람이 **휴대폰으로 처음 들어올 때** 배치는 제대로 적용되는데
   * 선택 창이 또 뜬다 — 고른 적 없다고 판단하기 때문이다. */
  if (LAYOUTS[prefGet('layout')]) layoutChosen = true;
  if (!layoutChosen) openLayoutSheet();

  connect(ctx.guildId, {
    onResync: () => {
      loadHot().catch(() => {});
      loadCold().catch(() => {});
      loadSeeds();
      /* **다시 붙었으면 듣고 있다고 다시 말해야 한다.**
       *
       * 서버의 "듣는 중" 명단은 WebSocket 수명에 묶여 있다. 소켓이 한 번 끊기면 그 사람을
       * 명단에서 빼는데, 다시 붙어도 아무도 넣어 주지 않아 **0명에 고정**됐다. 그러면
       * 서버가 "아무도 안 듣는다" 고 보고 가상 시각표를 지우고, 그 `stopped` 를 받은
       * 브라우저가 스스로 소리를 끈다. 살리려면 토글을 껐다 켜야 했다.
       *
       * 휴대폰을 백그라운드로 보내면 소켓이 끊기니 이게 "화면 끄면 노래가 멈춘다" 로
       * 나타났는데, 원인은 백그라운드가 아니라 **끊겼다 붙는 것 전부**다 —
       * Wi-Fi ↔ LTE 전환도, 서버 재시작도 똑같이 터진다. */
      if (webOn) reportWebListening(true);
    },
    onRefetch: (what) => {
      if (what === 'library' || what === 'settings' || what === 'permissions') refetchCold();
      // 모달을 열어 둔 채라면 이미 보고 있는 것이다. 점을 다시 켜지 않고 목록만 갱신한다 (§11).
      if (what === 'suggestions') {
        if (suggestModalOpen) loadSuggestions();
        else { suggestUnread = true; el.suggestDot.hidden = false; }
      }
      if (what === 'audit') { store.patch({ audit: [] }); if (activeSideTab === 'audit') loadAudit(true); }
    },
    onChat: onChatArrived,
    onEvent: (type, data) => {
      // core.js 의 `default` 가 모르는 토픽을 여기로 흘려보낸다 (§39).
      if (type === 'watch') applyWatchState(data);
      if (type === 'autoplay') loadSeeds();
      if (type === 'skipvote') store.patch({ skipVote: data && data.need ? data : null });
      if (type === 'charts') { chartState = null; if (activeRailTab === 'charts') loadCharts(); }
      // 서버가 새 로그 한 줄을 실어 보낸다(§13.5). 전체를 다시 부르지 않고 앞에 붙인다.
      // 투표·담기까지 기록 대상이 된 지금 재조회로 돌리면 로그 탭이 열려 있는 내내 요청이 쏟아진다.
      // 탭이 닫혀 있으면 어차피 열 때 불러오므로 그냥 버린다.
      if (type === 'audit' && data && data.entry) {
        if (activeSideTab !== 'audit') return;
        const list = Array.isArray(store.get().audit) ? store.get().audit : [];
        // 합쳐진 줄은 서버가 같은 id 로 다시 보낸다. 있으면 갈아 끼우고 없으면 앞에 붙인다.
        const at = list.findIndex((row) => String(row.id) === String(data.entry.id));
        const next = at >= 0
          ? list.map((row, index) => (index === at ? data.entry : row))
          : [data.entry].concat(list).slice(0, 200);
        store.patch({ audit: next });
      }
    },
    // core.js의 merge()는 계약에 없던 필드를 흘려보낸다. 여기서 원본 payload를 다시 주워 담는다.
    onAny: (type, data) => {
      if (type === 'presence' && data) {
        // core.js가 이미 presence를 {listening,viewing,online}으로 갈아 끼운 뒤라
        // 직전 값에서 bot을 되찾을 수 없다. 마지막으로 본 봇 상태는 따로 들고 있는다.
        if (data.bot !== undefined) lastBotState = data.bot;
        store.patch({
          presence: {
            listening: data.listening || [],
            inOtherVoice: data.inOtherVoice || [],
            viewing: data.viewing || [],
            online: data.online || {},
            listeningCount: data.listeningCount,
            viewingCount: data.viewingCount,
            bot: lastBotState,
          },
        });
      }
      if (type === 'queue.set' && data) {
        noteServerTime(data.sortedAt);
        queueTotal = Number.isFinite(data.queueTotal) ? data.queueTotal : (data.items || []).length;
        queueTruncated = !!data.queueTruncated;
        // 재정렬 주기는 서버가 대기열 길이를 보고 정한다 (§18.2 (3)). 카운트다운·헤더가 이 값을 센다.
        noteSortPeriod(data.sortPeriodSeconds);
        // core.js가 방금 대기열을 통째로 갈아 끼웠다. 개인화 필드(§10.4)와 이미 받아 둔
        // 뒤쪽 페이지(§18.2 (1))를 여기서 되붙인다 — 안 그러면 재정렬마다 둘 다 날아간다.
        store.patch({
          queue: mergeQueueFrame(store.get().queue),
          nextSortAt: data.nextSortAt || null,
          next: data.next !== undefined ? data.next : store.get().next,
          nextOptions: data.nextOptions !== undefined ? data.nextOptions : store.get().nextOptions,
          repeatList: data.repeatList !== undefined ? data.repeatList : store.get().repeatList,
        });
      }
      if (type === 'playback' && data) {
        noteServerTime(data.sampledAtUtc);
        // 곡이 바뀌면 다음 곡도 같이 바뀌고, 스킵 투표는 리셋된다 (§10.5·§14.2)
        if (data.next !== undefined) store.patch({ next: data.next });
        if (data.nextOptions !== undefined) store.patch({ nextOptions: data.nextOptions });
        if (data.repeatList !== undefined) store.patch({ repeatList: data.repeatList });
        if (data.currentId !== undefined && data.currentId !== store.get().current?.id) store.patch({ skipVote: null });
      }
    },
    onDenied: (reason) => {
      store.patch({ tier: 'viewer', viewerReason: reason || '접근 권한이 사라졌어요.' });
      toast(reason || '접근 권한이 사라졌어요. 새로고침해 보세요.', 'danger');
    },
  });

  // 정지 남은 시간 카운트다운. 만료되면 스스로 풀고, 서버 판정은 다음 요청에서 맞춰진다.
  setInterval(() => {
    const suspension = store.get().suspension;
    if (!suspension) return;
    if (suspension.expiresUtc && parseUtc(suspension.expiresUtc) <= Date.now()) {
      store.patch({ suspension: null });
      refetchCold();
      toast('정지가 풀렸어요.', 'ok');
      return;
    }
    renderBanners(store.get());
  }, 30000);
}

/* ── 툴팁 전수 검사 (§20.3) ──
 * 눈으로 세지 말고 자동으로. 콘솔에서 __machamTipAudit() 를 부르면 0이 나와야 한다.
 * 아이콘만 있는 버튼에 설명이 없으면 그건 수수께끼다.
 */
function tipAudit() {
  const all = [...document.querySelectorAll('button,[role=button],a.iconbtn')];
  const visible = (node) => !node.closest('[hidden]') && node.offsetParent !== null;
  const iconOnly = (node) => !node.textContent.trim().replace(/[\p{Emoji}\p{Emoji_Presentation}\s＋✕←↻▸▾▪·]/gu, '');

  const missing = all.filter((node) => visible(node) && iconOnly(node)
    && !node.dataset.tip && !node.getAttribute('aria-label'));
  const ariaOnly = all.filter((node) => visible(node) && !node.dataset.tip && node.getAttribute('aria-label'));
  const nativeTitle = [...document.querySelectorAll('[title]')];

  const report = {
    missing: missing.map((node) => node.className || node.tagName),
    ariaOnly: ariaOnly.map((node) => node.className || node.tagName),
    nativeTitle: nativeTitle.map((node) => node.className || node.tagName),
  };
  console.info('[툴팁 감사] 설명 없는 아이콘 버튼', report.missing.length,
    '· aria-label만 있는 것', report.ariaOnly.length, '· title= 남은 것', report.nativeTitle.length, report);
  return report;
}
window.__machamTipAudit = tipAudit;
/* 가사 따라가기는 **실제 배치 위에서만** 검증된다 — "누가 스크롤하는가" 가 CSS 로 갈리기
 * 때문에 순수 함수 단언으로는 2단에서 페이지가 튀는 것을 잡을 수 없다. 그래서 노출한다. */
window.__machamScrollLyric = scrollLyricLineIntoView;

/* ── 회귀 테스트 (§0) ──
 * 여기서 고친 것들은 전부 "화면이 조용히 거짓말을 하는" 종류라 눈으로는 다시 놓치기 쉽다.
 * 순수 함수로 뽑아 두고 콘솔에서 `__machamSelfTest()` 로 돌린다 — 0 fail 이 나와야 한다.
 * (Node 하니스에서도 같은 함수를 부른다.)
 */
function selfTest() {
  const fails = [];
  const eq = (name, actual, expected) => {
    const a = JSON.stringify(actual);
    const b = JSON.stringify(expected);
    if (a !== b) fails.push(`${name}: ${a} ≠ ${b}`);
  };

  /* §5 — 카운트다운이 `갱신 0` 에 멈추면 안 된다.
   * nextSortAt 은 순서가 실제로 바뀐 길드에만 새로 나가고, 곡이 1~2곡이면 아예 안 나간다.
   * 그러면 기준 시각이 과거에 박히는데, 롤오버가 없으면 화면이 영원히 0을 붙들고 있었다. */
  const now = Date.UTC(2026, 0, 1, 0, 0, 30);
  const at = (ms) => new Date(ms).toISOString();
  const queued = [{ id: 'a' }];
  eq('sortRemain: 지난 기준 시각은 주기만큼 굴러간다',
    sortRemainFrom({ queueMode: 'score', queue: queued, nextSortAt: at(now - 12000) }, now, 5), 3);
  eq('sortRemain: 한 주기를 갓 지난 경계도 0이 아니다',
    sortRemainFrom({ queueMode: 'score', queue: queued, nextSortAt: at(now - 5000) }, now, 5), 5);
  eq('sortRemain: 기준 시각이 바로 지금이면 다음 주기를 센다',
    sortRemainFrom({ queueMode: 'score', queue: queued, nextSortAt: at(now) }, now, 5), 5);
  eq('sortRemain: 미래 기준 시각은 그대로 센다',
    sortRemainFrom({ queueMode: 'score', queue: queued, nextSortAt: at(now + 3200) }, now, 5), 4);
  /* §18.2 (3) — 서버가 15초로 늦췄으면 화면도 15를 세야 한다. 예전에는 9로 잘라서
   * 카운트다운이 9 근처에서 계속 리셋되며 0에 도달하지 못했다. */
  eq('sortRemain: 주기는 서버 값을 따른다 (9 하드클램프 없음)',
    sortRemainFrom({ queueMode: 'score', queue: queued, nextSortAt: at(now + 14500) }, now, 15), 15);
  eq('sortRemain: sortedAt만 있어도 주기로 다음 경계를 만든다',
    sortRemainFrom({ queueMode: 'score', queue: queued, sortedAt: at(now - 11000) }, now, 5), 4);
  eq('sortRemain: fifo면 숨긴다',
    sortRemainFrom({ queueMode: 'fifo', queue: queued, nextSortAt: at(now - 1) }, now, 5), null);
  eq('sortRemain: 대기열이 비면 숨긴다',
    sortRemainFrom({ queueMode: 'score', queue: [], nextSortAt: at(now + 1000) }, now, 5), null);
  eq('sortRemain: 기준이 아예 없으면 숨긴다',
    sortRemainFrom({ queueMode: 'score', queue: queued }, now, 5), null);

  /* §10.1 — 점수표는 `settings.votePoints` 중첩 객체로 온다. 평평한 이름만 읽던 동안
   * 화면은 관리자가 뭘 바꾸든 늘 기본 배점으로 계산식을 그렸다. */
  eq('votePoints: 중첩 votePoints를 읽는다',
    votePointsFrom({ votePoints: { like: 3, dislike: -2, superLike: 5, wait: 2 } }),
    { like: 3, dislike: -2, superLike: 5, wait: 2 });
  eq('votePoints: 0도 값이다 (기본값으로 안 떨어진다)',
    votePointsFrom({ votePoints: { like: 0, dislike: 0, superLike: 0, wait: 0 } }),
    { like: 0, dislike: 0, superLike: 0, wait: 0 });
  eq('votePoints: 평평한 옛 이름도 받아 준다',
    votePointsFrom({ likePoints: 4 }), { like: 4, dislike: -1, superLike: 2, wait: 1 });
  eq('votePoints: 아무것도 없으면 기본 배점',
    votePointsFrom(null), { like: 1, dislike: -1, superLike: 2, wait: 1 });

  /* §10.4 — 계산식은 서버가 만든 것을 쓴다. `= 합계` 꼬리는 우리가 따로 고정한다. */
  eq('serverFormula: 합계 꼬리를 뗀다', serverFormula({ formula: '👍3 + ⭐1×2 = 7' }), '👍3 + ⭐1×2');
  eq('serverFormula: 빈 점수 문장은 안 쓴다', serverFormula({ formula: '아직 점수가 없어요 = 0' }), '');
  eq('serverFormula: 없으면 빈 문자열', serverFormula({}), '');

  /* §10.4 · §18.2 (1) — 브로드캐스트가 비워 보낸 개인화 필드를 되붙인다. */
  queuePersonal.clear();
  notePersonalFields([{ id: 'x', isMine: true, myVote: 'like' }, { id: 'y', isMine: false, myVote: null }]);
  eq('personal: null로 온 필드를 되붙인다',
    applyPersonalFields([{ id: 'x', isMine: null, myVote: null }]),
    [{ id: 'x', isMine: true, myVote: 'like' }]);
  eq('personal: 서버가 채운 값은 안 덮는다',
    applyPersonalFields([{ id: 'x', isMine: false, myVote: null }]),
    [{ id: 'x', isMine: false, myVote: null }]);
  eq('personal: 모르는 항목은 그대로 둔다',
    applyPersonalFields([{ id: 'z', isMine: null, myVote: null }]),
    [{ id: 'z', isMine: null, myVote: null }]);
  notePersonalVote('x', null);
  eq('personal: 투표 취소도 기억한다',
    applyPersonalFields([{ id: 'x', isMine: null, myVote: null }]),
    [{ id: 'x', isMine: true, myVote: null }]);
  // 브로드캐스트 프레임(isMine이 null)은 기억 대상이 아니다 — 그걸 삼키면 내 곡 표시가 지워진다.
  notePersonalFields([{ id: 'x', isMine: null, myVote: null }]);
  eq('personal: 브로드캐스트 프레임은 기억을 덮어쓰지 않는다',
    applyPersonalFields([{ id: 'x', isMine: null, myVote: null }])[0].isMine, true);

  /* §18.2 (1) — 이미 받아 둔 뒤쪽 페이지를 재정렬마다 버리면 스크롤이 튀고 재요청이 폴링이 된다. */
  const savedTotal = queueTotal;
  const savedTail = queueTail;
  queueTotal = 4;
  queueTail = [{ id: 'c' }, { id: 'd' }];
  eq('tail: 앞 200곡 뒤로 이어 붙인다',
    keepQueueTail([{ id: 'a' }, { id: 'b' }]).map((item) => item.id), ['a', 'b', 'c', 'd']);
  queueTail = [{ id: 'b' }, { id: 'c' }];
  eq('tail: 앞쪽으로 올라온 항목은 중복으로 안 남긴다',
    keepQueueTail([{ id: 'a' }, { id: 'b' }]).map((item) => item.id), ['a', 'b', 'c']);
  queueTotal = 2;
  queueTail = [{ id: 'c' }, { id: 'd' }];
  eq('tail: 전체 곡 수보다 많이 들고 있지 않는다',
    keepQueueTail([{ id: 'a' }, { id: 'b' }]).map((item) => item.id), ['a', 'b']);
  queueTotal = savedTotal;
  queueTail = savedTail;

  /* §15.2b — 우리 차트는 숫자가 나와야 차트다. `tracks` 만 읽으면 그냥 곡 목록이다. */
  eq('chartRow: playsUser·requesters·loveFormula를 그대로 쓴다',
    chartRowExtra({ playsUser: 42, requesters: 7, loveFormula: '👍284 + ⭐52×2 = 388' }),
    ['42회 재생', '7명이 신청', '👍284 + ⭐52×2 = 388']);
  eq('chartRow: 통계가 없는 바깥 차트는 빈 배열', chartRowExtra({ title: '아무거나' }), []);

  /* §13.3 — 서버 문장의 `**굵게**` 표시가 화면에 별표로 나오면 안 된다. */
  eq('markdown: 굵게 표시를 노드로 만든다',
    markdownBold('민수님이 **아이브 - I AM** 을 담았어요').map((node) => `${node.nodeName}|${node.textContent}`),
    ['#text|민수님이 ', 'B|아이브 - I AM', '#text| 을 담았어요']);
  eq('markdown: 짝이 안 맞으면 원문 그대로',
    markdownBold('별표 ** 하나').map((node) => node.textContent), ['별표 ** 하나']);

  /* §22.5 · §24.2 — 통계 응답 모양이 어느 쪽이든 화면은 같은 숫자를 읽어야 한다. */
  const nested = normalizeStats({
    available: true,
    summary: { queuedTotal: 128, played: 96, skipped: 4, boomtta: 1, likesRecv: 340, supersRecv: 12, dislikesRecv: 2, karma: 512 },
    topRequested: [{ requested: 12 }],
    topLiked: [{ liked: 9 }],
    topLoved: [{ likesRecv: 30 }],
  });
  eq('stats: summary.queuedTotal → queued', nested.queued, 128);
  eq('stats: summary.karma → machamScore', nested.machamScore, 512);
  eq('stats: 비율 막대의 세 값', [nested.played, nested.skipped, nested.boomtta], [96, 4, 1]);
  eq('stats: topRequested.requested → count', nested.topRequested[0].count, 12);
  eq('stats: topLiked.liked → count', nested.topLiked[0].count, 9);
  eq('stats: topLoved.likesRecv → likes', nested.topLoved[0].likes, 30);
  eq('stats: 평평한 새 응답도 그대로 읽는다',
    normalizeStats({ available: true, queued: 7, machamScore: 3 }).queued, 7);
  eq('stats: available:false 를 0으로 꾸미지 않는다',
    normalizeStats({ available: false, message: '꺼져 있어요.' }).available, false);
  eq('stats: 점수를 모르면 null (0이 아니다)', normalizeStats({ available: true }).machamScore, null);

  /* §10.7 — 지금 곡의 투표 버튼에 붙는 숫자는 **사람 수**여야 한다.
   * 예전에는 배점이 붙어 있어서, 아무도 안 눌렀는데 `👍 1` 이 떠 있었다.
   * 배점과 사람 수가 우연히 같은 값일 때가 많아 눈으로는 좀처럼 안 잡힌다. */
  // `myVote: 'dislike'` 로 둔다 — 싫어요를 안 쓰는 서버에서도 **내가 눌러 둔 표**는
  // 뗄 수 있게 버튼이 남으므로, 서버 설정과 무관하게 세 개가 다 나온다.
  const voteRow = nowVoteButtons({
    id: 'selftest', myVote: 'dislike', isMine: false,
    score: { likeCount: 3, superLikeCount: 0, dislikeCount: 2, likeBy: ['1'], dislikeBy: ['2'] },
  });
  const countOf = (kind) =>
    voteRow.querySelector(`[data-vote-kind="${kind}"] .vote__count`)?.textContent;
  eq('지금 곡 투표: 숫자는 누른 사람 수다',
    [countOf('like'), countOf('dislike')], ['3', '2']);
  eq('지금 곡 투표: 버튼이 대기열 줄(32px)보다 크다',
    voteRow.querySelector('[data-vote-kind="like"]')?.classList.contains('vote--now'), true);

  /* §10.7 — 내 한 표는 화면에 즉시 보여야 한다.
   * 지금 나오는 곡은 대기열 방송에 안 실려서, 이게 없으면 다음 재생 프레임이 나갈 때까지
   * 숫자가 그대로였다("한참 뒤에 늘어난다"). */
  eq('투표 즉시 반영: 새 표는 +1', bumpScore({ likeCount: 2 }, null, 'like').likeCount, 3);
  eq('투표 즉시 반영: 취소는 −1', bumpScore({ likeCount: 2 }, 'like', null).likeCount, 1);
  const swapped = bumpScore({ likeCount: 2, superLikeCount: 0 }, 'like', 'superLike');
  eq('투표 즉시 반영: 종류를 바꾸면 옛 쪽이 줄고 새 쪽이 는다',
    [swapped.likeCount, swapped.superLikeCount], [1, 1]);
  eq('투표 즉시 반영: 0 아래로는 안 내려간다', bumpScore({ likeCount: 0 }, 'like', null).likeCount, 0);
  // 총점은 서버 공식이 만든다. 여기서 다시 계산하면 잠깐이라도 틀린 총점을 보여준다.
  eq('투표 즉시 반영: 총점과 계산식은 안 건드린다',
    bumpScore({ likeCount: 2, totalScore: 9, formula: '👍2 = 9' }, null, 'like').totalScore, 9);

  /* §9 — 임베드가 막힌 곡은 **이유를 말해 줘야 한다.**
   * 이 함수는 첫 줄의 미선언 대입 때문에 strict mode 에서 통째로 죽어 있었다.
   * 그래서 안내가 한 번도 뜬 적이 없고, 사람 눈에는 이유 없이 조용히 넘어가는 곡이었다.
   * 밖에서는 못 부르는 함수라 여기서 실제로 태워 본다. */
  {
    const kept = el.webNote ? el.webNote.textContent : null;
    let blew = null;
    try { onWebError(150); } catch (error) { blew = String(error && error.message || error); }
    eq('임베드 불가: onWebError 가 안 터진다', blew, null);
    eq('임베드 불가: 안내가 실제로 뜬다',
      !!(el.webNote && !el.webNote.hidden && el.webNote.textContent.includes('막혀 있어요')), true);
    if (el.webNote) setWebNote(kept || '');   // 검사 흔적을 지운다
  }

  /* §39 — 같이보기 판정.
   *
   * 팝업이 두 번 뜨거나, 늦게 들어온 사람이 안내를 못 받거나, 거절한 사람이 영영 못
   * 들어오는 것은 전부 **조용히 어긋나는** 종류다. 화면을 봐서는 못 잡는다. */
  const W = (id, watchers) => ({ on: true, id: String(id), watchers: watchers.map(String) });
  eq('같이보기: 판이 없으면 시작 국면',
    watchPhase({ watch: { on: false }, meId: '1', joined: false, asked: '' }), 'start');
  eq('같이보기: 처음 보는 판이면 물어본다',
    watchPhase({ watch: W(7, ['2']), meId: '1', joined: false, asked: '' }), 'invite');
  eq('같이보기: 이미 답한 판은 다시 안 묻는다',
    watchPhase({ watch: W(7, ['2']), meId: '1', joined: false, asked: '7' }), 'rejoin');
  eq('같이보기: 판이 새로 열리면 다시 묻는다',
    watchPhase({ watch: W(8, ['2']), meId: '1', joined: false, asked: '7' }), 'invite');
  eq('같이보기: 다른 탭이 이미 보고 있으면 안 묻는다',
    watchPhase({ watch: W(7, ['1']), meId: '1', joined: false, asked: '' }), 'rejoin');
  eq('같이보기: 보는 중',
    watchPhase({ watch: W(7, ['1']), meId: '1', joined: true, asked: '7' }), 'watching');
  eq('같이보기: 판이 끝나면 시작 국면으로 돌아온다',
    watchPhase({ watch: { on: false }, meId: '1', joined: true, asked: '7' }), 'start');

  /* 오버레이가 카드 밖으로 새면 다른 패널 위에 유튜브가 떠 버린다. */
  eq('영상 자리: 안 겹치면 null',
    intersectRect({ left: 0, top: 0, right: 10, bottom: 10 }, { left: 20, top: 20, right: 30, bottom: 30 }),
    null);
  eq('영상 자리: 위만 잘린 상자',
    insetPath({ left: 0, top: 0, right: 100, bottom: 100 }, { left: 0, top: 20, right: 100, bottom: 100 }),
    'inset(20px 0px 0px 0px)');
  eq('영상 자리: 안 잘리면 클립 없음',
    insetPath({ left: 0, top: 0, right: 100, bottom: 100 }, { left: 0, top: 0, right: 100, bottom: 100 }),
    'none');

  /* §40 — 라이브 판정.
   *
   * **이 두 줄이 있는 진짜 이유**: 이 함수를 쓰는 코드만 들어가고 정의가 안 들어간 채로
   * 배포된 적이 있다. `node --check` 는 문법만 보므로 못 잡았고, 웹에서 듣기 보정이
   * 매 틱 조용히 터지고 있었다. 여기서 실제로 불러 보면 그때 바로 걸린다. */
  eq('라이브 판정: 라이브면 참', currentIsLive({ isLive: true }), true);
  eq('라이브 판정: 평범한 곡이면 거짓', currentIsLive({ isLive: false }), false);

  /* §15.4 — 열 너비 한계는 **배치마다 다르다.**
   *
   * 예전에는 `key === 'side' && layout === 'two' ? … : …` 삼항이 네 군데에 흩어져 있었다.
   * DJ 를 넣으면서 표로 모았는데, 표를 도입하면서 어느 한 곳을 안 고치면 그 자리만
   * 옛 규칙으로 남는다 — 눈으로는 절대 안 보이는 종류의 어긋남이다. */
  eq('열 한계: DJ 레일은 따로 넓다', limitsFor('dj', 'rail'), { min: 320, max: 900, def: 560 });
  eq('열 한계: 다른 배치의 레일은 공용값', limitsFor('three', 'rail'), SIZE_LIMITS.rail);
  eq('열 한계: 2단 채팅은 기본값이 더 넓다', limitsFor('two', 'side').def, 390);
  eq('열 한계: 2단이 아닌 채팅은 공용값', limitsFor('dj', 'side'), SIZE_LIMITS.side);
  /* 한계가 배치별로 갈리면 **자르기도 같이 갈려야 한다.** 안 그러면 DJ 에서 560 을 넘겨
   * 끌 수 없고(= 손잡이가 또 안 듣는 것처럼 보인다), 3단에서는 900 까지 늘어난다. */
  eq('자르기: DJ 레일은 900 까지 간다', clampSize('dj', 'rail', 880), 880);
  eq('자르기: 3단 레일은 560 에서 멈춘다', clampSize('three', 'rail', 880), 560);
  eq('자르기: DJ 레일 하한도 배치값을 쓴다', clampSize('dj', 'rail', 100), 320);

  /* §30 — 패치노트 렌더러.
   *
   * **제일 값어치 있는 줄은 첫 번째다.** 우리 패치노트는 문장을 80자에서 접기 때문에
   * `**굵게**` 가 줄을 넘어가는 곳이 311군데인데, 줄 단위 파서는 그걸 전부 열린 채로
   * 남겨 화면에 `**` 를 그대로 찍었다. 그게 "패치노트가 제대로 안 보인다" 의 정체다. */
  eq('패치노트: 굵게가 줄을 넘어가도 닫힌다',
    renderMarkdown('앞부분 **여기서\n줄이 바뀐다** 뒷부분'),
    '<p>앞부분 <strong>여기서 줄이 바뀐다</strong> 뒷부분</p>');
  eq('패치노트: 이어지는 줄은 한 문단이다',
    renderMarkdown('첫 줄\n둘째 줄'), '<p>첫 줄 둘째 줄</p>');
  eq('패치노트: 빈 줄이 문단을 가른다',
    renderMarkdown('첫 문단\n\n둘째 문단'), '<p>첫 문단</p>\n<p>둘째 문단</p>');
  /* 예전에는 줄마다 `<table>` 이 하나씩 생겨서 3줄짜리 표가 표 3개가 됐다. */
  eq('패치노트: 표는 한 덩이로 모이고 머리글이 산다',
    renderMarkdown('| 곡 | 수 |\n|---|---|\n| 가 | 1 |\n| 나 | 2 |'),
    '<table class="md__t"><tr><th>곡</th><th>수</th></tr>'
    + '<tr><td>가</td><td>1</td></tr><tr><td>나</td><td>2</td></tr></table>');
  // 인용문은 규칙이 아예 없어서 `&gt;` 글자로 나왔다.
  eq('패치노트: 인용문이 글자가 아니라 인용문이 된다',
    renderMarkdown('> 덧붙이는 말'), '<blockquote><p>덧붙이는 말</p></blockquote>');
  eq('패치노트: 인용문도 여러 줄이 한 문단이다',
    renderMarkdown('> 앞\n> 뒤'), '<blockquote><p>앞 뒤</p></blockquote>');

  /* HTML 은 통째로 이스케이프한다. 이 줄이 깨지면 패치노트가 곧 XSS 통로가 된다. */
  eq('패치노트: 태그는 글자로만 나간다',
    renderMarkdown('<img src=x onerror=alert(1)>'),
    '<p>&lt;img src=x onerror=alert(1)&gt;</p>');
  eq('패치노트: 코드 안의 태그도 글자다',
    renderMarkdown('`<script>`'), '<p><code>&lt;script&gt;</code></p>');
  /* 링크는 `http(s)://` 만 **문법으로 인정**한다. 거르는 게 아니라 인정하지 않는 것이라
   * `javascript:` 는 아예 매치가 안 된다. */
  eq('패치노트: 안전한 링크는 산다',
    renderMarkdown('[예시](https://example.test/a)'),
    '<p><a href="https://example.test/a" target="_blank" rel="noopener noreferrer">예시</a></p>');
  eq('패치노트: javascript 링크는 링크가 안 된다',
    renderMarkdown('[누르지마](javascript:alert(1))'),
    '<p>[누르지마](javascript:alert(1))</p>');

  /* 버전 카드. `##` 를 경계로 잘리고, 지금 쓰는 버전에 표시가 붙는다. */
  const cl = renderChangelog('# 패치노트\n\n## v4.42 — 2026-08-17\n\n내용\n\n---\n\n## v4.41 — 2026-08-16\n\n옛 내용', 'v4.42');
  eq('패치노트: 버전 수만큼 카드가 생긴다', (cl.match(/<section class="rel/g) || []).length, 2);
  eq('패치노트: 지금 버전에만 표시가 붙는다', (cl.match(/rel--here/g) || []).length, 1);
  eq('패치노트: 지금 버전 딱지는 하나다', (cl.match(/rel__now/g) || []).length, 1);
  // 카드 경계가 구분선 역할을 하므로 안쪽 `---` 는 버린다. 안 버리면 카드마다 줄이 하나씩 더 생긴다.
  eq('패치노트: 카드 안의 구분선은 지운다', cl.includes('<hr>'), false);
  eq('패치노트: 버전과 날짜를 갈라 낸다', releaseTitle('v4.42 — 2026-08-17'), { version: 'v4.42', date: '2026-08-17' });
  eq('패치노트: 못 읽는 제목은 통째로 버전이다', releaseTitle('예전 기록'), { version: '예전 기록', date: '' });

  /* 인용문 재귀에 바닥이 있다. 예전에는 `> ` 를 8000겹 넣으면 **스택이 넘쳐 패치노트가
   * 통째로 안 떴다.** 우리가 쓰는 글이라 그럴 일은 없지만, 안 터진다는 것은 못 박아 둔다. */
  let deepOk = true;
  try { renderMarkdown('> '.repeat(200) + '바닥'); } catch { deepOk = false; }
  eq('패치노트: 인용문을 깊게 겹쳐도 안 터진다', deepOk, true);
  // 내용은 잃지 않는다 — 더 파고들지 않을 뿐이다.
  eq('패치노트: 깊어도 글은 남는다', renderMarkdown('> '.repeat(200) + '바닥').includes('바닥'), true);

  console.info(fails.length ? `[자가검사] ${fails.length}건 실패` : '[자가검사] 전부 통과', fails);
  return { fail: fails.length, fails };
}
window.__machamSelfTest = selfTest;

/** 키보드만으로 주요 조작이 가능해야 한다. 입력 중일 때는 가로채지 않는다. */
function bindShortcuts() {
  document.addEventListener('keydown', (event) => {
    const tag = document.activeElement?.tagName;
    if (tag === 'INPUT' || tag === 'TEXTAREA' || tag === 'SELECT') return;
    if (document.activeElement?.isContentEditable) return;
    if (event.metaKey || event.ctrlKey || event.altKey) return;
    /* **시트가 떠 있으면 전역 단축키를 아예 안 받는다.**
     *
     * 안 막으면 "대기열을 비울까요?" 확인창에서 `n`(=no) 을 누르는 순간 **뒤에 있는 곡이
     * 넘어간다.** `c` 는 더 나쁘다 — 배경막은 그대로 둔 채 뒤쪽 채팅 입력창으로 포커스를
     * 옮겨 시트의 포커스 가둠을 통째로 깬다. Space 는 버튼 가드가 있어 살았지만 나머지
     * 다섯 개는 그냥 통과하고 있었다. `core.js` 의 시트 키 핸들러는 Escape·Tab 만 본다. */
    if (document.querySelector('.sheet-back')) return;
    // 버튼/링크에 포커스가 있을 때 Space는 그 버튼을 눌러야 한다. 가로채지 않는다.
    if (event.key === ' ' && (tag === 'BUTTON' || tag === 'A')) return;
    switch (event.key) {
      case ' ': event.preventDefault(); el.playBtn.click(); break;
      case 'n': el.skipBtn.click(); break;
      case '/': event.preventDefault(); setRailTab('search'); el.searchInput.focus(); break;
      case 'l': el.lyricsToggle.click(); break;
      case 'c': openSide('chat'); el.chatInput.focus(); break;
      case 't': el.themeBtn.click(); break;
      default: break;
    }
  });
}

if (document.readyState === 'loading') document.addEventListener('DOMContentLoaded', boot);
else boot();
