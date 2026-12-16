# 음성 곡 담기 권한(ACL) — 계획

1. 웹 설정 페이지는 이 레포의 서버 관리 콘솔(`console.js`, `/music/guilds/{id}/admin`)이다. 별도 레포가 아니다.
2. `RemoteGuildSettings.voice_request: Option<VoiceRequestAcl>` 추가 — 서버 기본값(전역 따름/허용/거부) + 규칙 목록(역할/사용자 × 허용/거부).
3. 판정(`remote::voice_acl`): 사용자 규칙 → 역할 규칙 → 서버 기본값 → 전역 기본값. 같은 단계 안에서는 거부가 이긴다. 관리자 우회 없음.
4. 전역 기본값은 `GlobalSettings.voice_request_default`(기본 false) — 봇 주인 설정의 「전역 재생 기본값」 카드에서 바꾼다.
5. 음성 요청은 기존 `search` 규칙·승인·정지도 그대로 거친다(그 위에 한 겹 추가).
6. `voice-api-allow.json`: 서버가 UI에서 한 번도 저장하지 않았을 때만 그 서버 사용자들을 「사용자 허용」 규칙으로 읽는다. 콘솔은 그 값을 미리 채워 보여 주고, 저장하면 이관 끝.
7. 콘솔 권한 섹션에 「음성으로 곡 담기」 카드 + 멤버 검색(`/admin/members`) + 미리보기. 저장은 `perms` 섹션 PUT.
8. 음성 비서: 자체 허용 목록 기본을 「음악봇에 위임」으로 바꾸고 최종 판정은 음악봇의 `not_allowed`에 맡긴다.
9. 테스트: 우선순위·전역/서버 기본값·역할·거부 우선·하위 호환. README·패치노트 갱신.
