//! 봇 프로필 소개란(About Me = 애플리케이션 description) 자동 동기화.
//!
//! 디스코드에서 봇 프로필을 누르면 웹 리모컨 주소가 보이게 한다. 기동할 때 한 번,
//! 웹 리모컨 공개 주소(`publicBaseUrl`)로 템플릿을 채워 지금 소개란과 비교하고
//! **다를 때만** `PATCH /applications/@me` 를 보낸다. 포크한 사람도 자기 주소로
//! 저절로 맞춰진다.
//!
//! **사람이 직접 쓴 소개란은 덮어쓰지 않는다.** 바꾸는 경우는 셋뿐이다.
//! 1. 소개란이 비어 있다.
//! 2. 이 봇이 지난번에 쓴 문구(`data/profile-about-applied.txt`)와 같다.
//! 3. 지금 템플릿(또는 기본 템플릿)에 주소만 다른 문구다 — 주소가 바뀐 경우.
//!
//! 끄려면 `botsettings.json` 에 `"profileAboutSync": false`. 문구를 바꾸려면
//! `"profileAboutTemplate"` 에 `{url}` 을 넣은 문장을 적는다.

use crate::app::App;
use std::sync::Arc;
use std::time::Duration;

/// 기본 소개란. `{url}` 자리에 웹 리모컨 공개 주소가 들어간다.
pub const DEFAULT_TEMPLATE: &str = "🎵 음성 채널에서 곡을 틀어 주는 음악봇이에요.\n🎛 웹 리모컨·서버 관리: {url}\n(디스코드로 로그인한 뒤 서버를 고르세요)";

/// 디스코드 소개란 최대 길이(글자 수).
pub const MAX_CHARS: usize = 400;

const APPLIED_FILE: &str = "profile-about-applied.txt";
const API: &str = "https://discord.com/api/v10/applications/@me";
const LIMIT: Duration = Duration::from_secs(20);

#[derive(Debug, PartialEq, Eq)]
pub enum Decision {
    /// 이미 원하는 문구다.
    Same,
    /// 이 문구로 바꾼다.
    Write(String),
    /// 건너뛴다. 이유를 로그에 남긴다.
    Skip(&'static str),
}

/// 공개 주소가 외부에서 열릴 만한 주소인가. 비었거나 이 PC 안에서만 열리는 주소면 아니다.
pub fn is_public_url(url: &str) -> bool {
    let url = url.trim();
    let Some(rest) = url
        .strip_prefix("https://")
        .or_else(|| url.strip_prefix("http://"))
    else {
        return false;
    };
    let host_port = rest.split(['/', '?', '#']).next().unwrap_or("");
    let host = if let Some(v6) = host_port.strip_prefix('[') {
        v6.split(']').next().unwrap_or("")
    } else {
        host_port.split(':').next().unwrap_or("")
    }
    .to_ascii_lowercase();
    !(host.is_empty()
        || host == "localhost"
        || host.ends_with(".localhost")
        || host == "0.0.0.0"
        || host == "::1"
        || host == "::"
        || host.starts_with("127."))
}

pub fn render(template: &str, url: &str) -> String {
    template.replace("{url}", url.trim().trim_end_matches('/'))
}

/// `text` 가 `template` 에 주소만 다르게 넣은 문구인가.
fn matches_template(template: &str, text: &str) -> bool {
    match template.split_once("{url}") {
        Some((head, tail)) if !tail.contains("{url}") => {
            text.len() >= head.len() + tail.len()
                && text.starts_with(head)
                && text.ends_with(tail)
                && !text[head.len()..text.len() - tail.len()].contains(char::is_whitespace)
        }
        _ => text == template,
    }
}

/// 무엇을 할지 정한다. 네트워크 없이 판정만 한다.
///
/// - `current`: 지금 디스코드에 있는 소개란
/// - `last_applied`: 이 봇이 지난번에 쓴 문구(없으면 `None`)
pub fn decide(template: &str, url: &str, current: &str, last_applied: Option<&str>) -> Decision {
    if !is_public_url(url) {
        return Decision::Skip("웹 리모컨 공개 주소가 비었거나 이 PC 안 주소예요");
    }
    let desired = render(template, url);
    if desired.trim().is_empty() {
        return Decision::Skip("템플릿이 비어 있어요");
    }
    if desired.chars().count() > MAX_CHARS {
        return Decision::Skip("템플릿을 채운 문구가 400자를 넘어요");
    }
    if current == desired {
        return Decision::Same;
    }
    let ours = current.trim().is_empty()
        || last_applied.is_some_and(|last| last == current)
        || matches_template(template, current)
        || matches_template(DEFAULT_TEMPLATE, current);
    if ours {
        Decision::Write(desired)
    } else {
        Decision::Skip("사람이 직접 쓴 소개란이라 그대로 둬요")
    }
}

/// 기동 시 한 번 부른다. 실패해도 봇은 그대로 돈다 — 로그만 남긴다.
pub async fn sync(app: Arc<App>) {
    let settings = &app.config.profile_about;
    if !settings.sync {
        return;
    }
    let template = settings
        .template
        .clone()
        .filter(|t| !t.trim().is_empty())
        .unwrap_or_else(|| DEFAULT_TEMPLATE.to_string());
    let url = crate::web::remote::RemoteAuthConfig::load(&app.config.data_root).public_base_url;
    if !is_public_url(&url) {
        app.log.info(
            "Bot",
            "웹 리모컨 공개 주소가 없어서 봇 소개란은 건드리지 않아요.",
        );
        return;
    }
    match tokio::time::timeout(LIMIT, run(&app, &template, &url)).await {
        Ok(Ok(message)) => {
            if let Some(message) = message {
                app.log.info("Bot", &message);
            }
        }
        Ok(Err(error)) => app.log.warn(
            "Bot",
            &format!("봇 소개란 동기화 실패 (다음 시작 때 다시 해요): {error}"),
        ),
        Err(_) => app.log.warn(
            "Bot",
            "봇 소개란 동기화가 너무 오래 걸려서 이번엔 건너뛰어요.",
        ),
    }
}

async fn run(app: &App, template: &str, url: &str) -> Result<Option<String>, String> {
    let client = reqwest::Client::new();
    let auth = format!("Bot {}", app.config.token);
    let response = client
        .get(API)
        .header("Authorization", &auth)
        .send()
        .await
        .map_err(|e| format!("조회 요청 실패: {}", e.without_url()))?;
    if !response.status().is_success() {
        return Err(format!("조회 응답 {}", response.status()));
    }
    let body: serde_json::Value = response
        .json()
        .await
        .map_err(|_| "조회 응답을 읽지 못했어요".to_string())?;
    let current = body
        .get("description")
        .and_then(|v| v.as_str())
        .unwrap_or("")
        .to_string();
    let marker = app.config.data_root.join(APPLIED_FILE);
    let last = std::fs::read_to_string(&marker).ok();
    match decide(template, url, &current, last.as_deref()) {
        Decision::Same => {
            // 사람이 같은 문구를 손으로 넣었어도 이제부터는 봇이 맡는다.
            if last.as_deref() != Some(current.as_str()) {
                let _ = std::fs::write(&marker, &current);
            }
            Ok(None)
        }
        Decision::Skip(reason) => Ok(Some(format!("봇 소개란 동기화 건너뜀: {reason}."))),
        Decision::Write(desired) => {
            let response = client
                .patch(API)
                .header("Authorization", &auth)
                .json(&serde_json::json!({ "description": desired }))
                .send()
                .await
                .map_err(|e| format!("수정 요청 실패: {}", e.without_url()))?;
            if !response.status().is_success() {
                return Err(format!("수정 응답 {}", response.status()));
            }
            let _ = std::fs::write(&marker, &desired);
            Ok(Some(format!(
                "봇 소개란을 웹 리모컨 주소({url})로 맞췄어요."
            )))
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const URL: &str = "https://music.example.com";

    #[test]
    fn local_or_empty_urls_are_skipped() {
        for url in [
            "",
            "   ",
            "http://localhost:8693",
            "http://127.0.0.1:8693/",
            "http://0.0.0.0:8693",
            "http://[::1]:8693",
            "http://app.localhost",
            "music.example.com",
            "ftp://music.example.com",
        ] {
            assert!(!is_public_url(url), "{url}");
            assert!(matches!(
                decide(DEFAULT_TEMPLATE, url, "", None),
                Decision::Skip(_)
            ));
        }
        assert!(is_public_url("https://music.example.com"));
        assert!(is_public_url("http://192.168.0.30:8693"));
    }

    #[test]
    fn empty_description_gets_the_template() {
        let expected = render(DEFAULT_TEMPLATE, URL);
        assert!(expected.contains("https://music.example.com\n"));
        assert_eq!(
            decide(DEFAULT_TEMPLATE, URL, "", None),
            Decision::Write(expected)
        );
        // 끝 슬래시는 떼고 넣는다.
        assert_eq!(
            render(DEFAULT_TEMPLATE, "https://music.example.com/"),
            render(DEFAULT_TEMPLATE, URL)
        );
    }

    #[test]
    fn same_text_does_nothing() {
        let current = render(DEFAULT_TEMPLATE, URL);
        assert_eq!(
            decide(DEFAULT_TEMPLATE, URL, &current, None),
            Decision::Same
        );
    }

    #[test]
    fn old_url_in_our_template_is_replaced() {
        let old = render(DEFAULT_TEMPLATE, "https://old.example.com");
        assert_eq!(
            decide(DEFAULT_TEMPLATE, URL, &old, None),
            Decision::Write(render(DEFAULT_TEMPLATE, URL))
        );
    }

    #[test]
    fn human_written_text_is_kept() {
        let mine = "제가 직접 쓴 소개예요. https://music.example.com";
        assert!(matches!(
            decide(DEFAULT_TEMPLATE, URL, mine, None),
            Decision::Skip(_)
        ));
        // 템플릿 앞뒤는 같아도 가운데에 문장을 끼워 넣었으면 사람 글이다.
        let edited = render(DEFAULT_TEMPLATE, "https://a.example.com 그리고 제 블로그");
        assert!(matches!(
            decide(DEFAULT_TEMPLATE, URL, &edited, None),
            Decision::Skip(_)
        ));
    }

    #[test]
    fn text_we_wrote_last_time_is_replaced_even_with_a_new_template() {
        let custom = "🎶 {url} 에서 곡을 골라요";
        let last = render(DEFAULT_TEMPLATE, URL);
        assert_eq!(
            decide(custom, URL, &last, Some(&last)),
            Decision::Write(render(custom, URL))
        );
        // 지난번에 쓴 것과 다른데 템플릿 꼴도 아니면 그대로 둔다.
        assert!(matches!(
            decide(custom, URL, "사람이 고친 글", Some(&last)),
            Decision::Skip(_)
        ));
    }

    #[test]
    fn template_without_placeholder_and_too_long_text() {
        assert_eq!(
            decide("고정 문구", URL, "", None),
            Decision::Write("고정 문구".into())
        );
        let long = format!("{}{{url}}", "가".repeat(MAX_CHARS));
        assert!(matches!(decide(&long, URL, "", None), Decision::Skip(_)));
        assert!(render(DEFAULT_TEMPLATE, URL).chars().count() <= MAX_CHARS);
    }
}
