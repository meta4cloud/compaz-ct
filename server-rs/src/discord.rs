//! 디스코드 채널의 글을 강의실 채팅으로 가져온다(디스코드 → 강의실 한 방향).
//! 봇 토큰 하나로 디스코드에 연결해 두고, 강의실마다 정해 둔 채널의 글만 넘긴다. 봇과 웹훅이 쓴 글은 되돌아오지 않게 버린다.

use futures_util::{SinkExt, StreamExt};
use serde_json::{Value, json};
use std::{
    sync::{Mutex, MutexGuard},
    time::Duration,
};
use tokio::sync::watch;
use tokio_tungstenite::{connect_async, tungstenite::Message};

pub const API: &str = "https://discord.com/api/v10";
/// 채널 목록(GUILDS), 채널의 글(GUILD_MESSAGES), 글 내용(MESSAGE_CONTENT)
const INTENTS: u64 = 1 | (1 << 9) | (1 << 15);
const TEXT_MAX: usize = 2000;

#[derive(Clone, Default)]
pub struct Status {
    /// off / connecting / ok / error
    pub state: &'static str,
    pub detail: String,
    pub bot: String,
    /// {id, name, guild, guildId}
    pub channels: Vec<Value>,
}

pub struct Discord {
    status: Mutex<Status>,
    token: watch::Sender<String>,
}

/// 강의실로 넘길 글 한 건
#[derive(Debug, PartialEq)]
pub struct Incoming {
    pub channel: String,
    pub name: String,
    pub text: String,
    pub links: Vec<Value>,
}

/// 연결이 끝난 이유
enum End {
    /// 다시 연결해 본다
    Retry(&'static str),
    /// 사람이 고쳐야 한다(토큰·봇 설정)
    Fatal(&'static str),
}

impl Discord {
    pub fn new(token: String) -> Self {
        Self { status: Mutex::new(Status { state: "off", ..Default::default() }), token: watch::channel(token).0 }
    }

    fn lock(&self) -> MutexGuard<'_, Status> {
        self.status.lock().unwrap_or_else(|e| e.into_inner())
    }

    pub fn status(&self) -> Status {
        self.lock().clone()
    }

    /// 토큰을 바꾸고 다시 연결한다. 비우면 연결을 끊는다. 같은 토큰을 다시 넣어도 새로 연결한다.
    pub fn set_token(&self, token: String) {
        self.lock().state = if token.is_empty() { "off" } else { "connecting" };
        self.token.send_replace(token);
    }

    /// 서버가 켜져 있는 동안 계속 돈다.
    pub async fn run(&self, http: reqwest::Client, api: String, deliver: impl Fn(Incoming)) {
        let mut rx = self.token.subscribe();
        let mut wait = 1;
        loop {
            let token = rx.borrow_and_update().clone();
            *self.lock() = Status { state: if token.is_empty() { "off" } else { "connecting" }, ..Default::default() };
            if token.is_empty() {
                if rx.changed().await.is_err() {
                    return;
                }
                continue;
            }
            let end = tokio::select! {
                e = self.session(&http, &api, &token, &deliver) => e,
                r = rx.changed() => { if r.is_err() { return } wait = 1; continue }
            };
            if self.lock().state == "ok" {
                wait = 1;
            }
            let (detail, pause) = match end {
                End::Retry(d) => (d, Some(Duration::from_secs(wait))),
                End::Fatal(d) => (d, None),
            };
            {
                let mut s = self.lock();
                s.state = "error";
                s.detail = detail.into();
            }
            wait = (wait * 2).min(60);
            let rest = async {
                match pause {
                    Some(d) => tokio::time::sleep(d).await,
                    None => std::future::pending().await, // 새 토큰을 넣을 때까지 기다린다
                }
            };
            tokio::select! {
                _ = rest => {}
                r = rx.changed() => { if r.is_err() { return } wait = 1 }
            }
        }
    }

    async fn session(&self, http: &reqwest::Client, api: &str, token: &str, deliver: &impl Fn(Incoming)) -> End {
        const OFFLINE: &str = "디스코드에 연결하지 못했습니다. 인터넷 연결을 확인하고 있습니다.";
        const DROPPED: &str = "디스코드 연결이 끊겨 다시 연결하고 있습니다.";
        const BAD_TOKEN: &str = "봇 토큰이 올바르지 않습니다. 디스코드 개발자 페이지에서 다시 만들어 넣어 주세요.";
        let limit = Duration::from_secs(15);
        let res = match http.get(format!("{api}/gateway/bot")).header("Authorization", format!("Bot {token}")).timeout(limit).send().await {
            Ok(r) if r.status().as_u16() == 401 => return End::Fatal(BAD_TOKEN),
            Ok(r) if r.status().is_success() => r.json::<Value>().await.unwrap_or_default(),
            _ => return End::Retry(OFFLINE),
        };
        let Some(url) = res["url"].as_str() else { return End::Retry(OFFLINE) };
        let Ok(Ok((ws, _))) = tokio::time::timeout(limit, connect_async(format!("{}/?v=10&encoding=json", url.trim_end_matches('/')))).await else {
            return End::Retry(OFFLINE);
        };
        let (mut tx, mut rx) = ws.split();
        let mut seq = Value::Null;
        let mut acked = true;
        // 첫 인사(HELLO)가 심장박동 간격을 알려 준다
        let mut beat = tokio::time::interval(Duration::from_secs(40));
        beat.tick().await;
        loop {
            let frame = tokio::select! {
                _ = beat.tick() => {
                    // 지난 심장박동에 답이 없으면 끊어진 연결이다
                    if !acked || tx.send(Message::text(json!({"op": 1, "d": seq}).to_string())).await.is_err() {
                        return End::Retry(DROPPED);
                    }
                    acked = false;
                    continue;
                }
                f = rx.next() => f,
            };
            let text = match frame {
                Some(Ok(Message::Text(t))) => t,
                Some(Ok(Message::Close(c))) => {
                    return match c.map(|c| u16::from(c.code)) {
                        Some(4004) => End::Fatal(BAD_TOKEN),
                        Some(4013 | 4014) => End::Fatal("봇 설정에서 Message Content Intent가 꺼져 있습니다. 디스코드 개발자 페이지의 Bot 메뉴에서 켠 뒤 다시 연결해 주세요."),
                        _ => End::Retry(DROPPED),
                    };
                }
                Some(Ok(_)) => continue,
                _ => return End::Retry(DROPPED),
            };
            let Ok(m) = serde_json::from_str::<Value>(&text) else { continue };
            if !m["s"].is_null() {
                seq = m["s"].clone();
            }
            match m["op"].as_u64() {
                Some(10) => {
                    let every = Duration::from_millis(m["d"]["heartbeat_interval"].as_u64().unwrap_or(40_000).max(1000));
                    beat = tokio::time::interval(every);
                    beat.tick().await;
                    let hello = json!({"op": 2, "d": {"token": token, "intents": INTENTS,
                        "properties": {"os": std::env::consts::OS, "browser": "lecture-server", "device": "lecture-server"}}});
                    if tx.send(Message::text(hello.to_string())).await.is_err() {
                        return End::Retry(DROPPED);
                    }
                }
                Some(11) => acked = true,
                Some(1) if tx.send(Message::text(json!({"op": 1, "d": seq}).to_string())).await.is_err() => return End::Retry(DROPPED),
                Some(7 | 9) => return End::Retry(DROPPED),
                Some(0) => self.event(m["t"].as_str().unwrap_or(""), &m["d"], deliver),
                _ => {}
            }
        }
    }

    fn event(&self, t: &str, d: &Value, deliver: &impl Fn(Incoming)) {
        match t {
            "READY" => {
                let mut s = self.lock();
                s.state = "ok";
                s.detail.clear();
                s.bot = d["user"]["username"].as_str().unwrap_or("").into();
            }
            "GUILD_CREATE" => {
                let mut s = self.lock();
                s.channels.retain(|c| c["guildId"] != d["id"]);
                // 글을 쓸 수 있는 채널: 일반(0), 공지(5)
                let list = d["channels"].as_array().into_iter().flatten().filter(|c| matches!(c["type"].as_u64(), Some(0 | 5)));
                s.channels.extend(list.map(|c| json!({"id": c["id"], "name": c["name"], "guild": d["name"], "guildId": d["id"]})));
            }
            "GUILD_DELETE" => self.lock().channels.retain(|c| c["guildId"] != d["id"]),
            "CHANNEL_CREATE" | "CHANNEL_UPDATE" | "CHANNEL_DELETE" => {
                let mut s = self.lock();
                let guild = s.channels.iter().find(|c| c["guildId"] == d["guild_id"]).map(|c| c["guild"].clone());
                s.channels.retain(|c| c["id"] != d["id"]);
                if t != "CHANNEL_DELETE" && matches!(d["type"].as_u64(), Some(0 | 5)) {
                    s.channels.push(json!({"id": d["id"], "name": d["name"], "guild": guild, "guildId": d["guild_id"]}));
                }
            }
            "MESSAGE_CREATE" => {
                if let Some(m) = parse_message(d) {
                    deliver(m);
                }
            }
            _ => {}
        }
    }
}

/// 디스코드 글 → 강의실 글. 사람이 쓴 일반 글과 답글만 받는다.
pub fn parse_message(d: &Value) -> Option<Incoming> {
    let a = &d["author"];
    if d.get("webhook_id").is_some_and(|w| !w.is_null()) || a["bot"] == json!(true) || !matches!(d["type"].as_u64(), Some(0 | 19)) {
        return None;
    }
    let pick = |v: &Value| v.as_str().map(str::trim).filter(|s| !s.is_empty()).map(str::to_string);
    let shown = |member: &Value, user: &Value| pick(&member["nick"]).or_else(|| pick(&user["global_name"])).or_else(|| pick(&user["username"]));
    let mut text = d["content"].as_str().unwrap_or("").to_string();
    // <@123> 같은 부호를 이름으로 바꾼다
    for m in d["mentions"].as_array().into_iter().flatten() {
        if let (Some(id), Some(name)) = (m["id"].as_str(), shown(&m["member"], m)) {
            text = text.replace(&format!("<@{id}>"), &format!("@{name}")).replace(&format!("<@!{id}>"), &format!("@{name}"));
        }
    }
    let text: String = plain_emoji(&text).chars().take(TEXT_MAX).collect();
    let mut links: Vec<Value> = d["attachments"]
        .as_array()
        .into_iter()
        .flatten()
        .filter(|f| f["url"].as_str().is_some_and(|u| u.starts_with("https://")))
        .map(|f| json!({"name": f["filename"], "url": f["url"]}))
        .collect();
    links.extend(d["sticker_items"].as_array().into_iter().flatten().map(|s| json!({"name": format!("스티커: {}", s["name"].as_str().unwrap_or(""))})));
    if text.trim().is_empty() && links.is_empty() {
        return None;
    }
    let name = shown(&d["member"], a)?.chars().take(40).collect();
    Some(Incoming { channel: d["channel_id"].as_str()?.into(), name, text, links })
}

/// `<:이름:번호>`(서버 전용 이모지)를 `:이름:`으로 바꾼다.
fn plain_emoji(s: &str) -> String {
    let mut out = String::new();
    let mut rest = s;
    while let Some(i) = rest.find('<') {
        out += &rest[..i];
        rest = &rest[i..];
        let emoji = rest.find('>').and_then(|end| {
            let mut p = rest[1..end].split(':');
            let (kind, name, id) = (p.next()?, p.next()?, p.next()?);
            ((kind.is_empty() || kind == "a") && p.next().is_none() && !name.is_empty() && id.chars().all(|c| c.is_ascii_digit())).then_some((name, end))
        });
        match emoji {
            Some((name, end)) => {
                out += &format!(":{name}:");
                rest = &rest[end + 1..];
            }
            None => {
                out.push('<');
                rest = &rest[1..];
            }
        }
    }
    out + rest
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn message_text_and_filters() {
        let base = json!({"type": 0, "channel_id": "9", "content": "안녕 <@5> <:wow:123> a<b", "author": {"username": "kim", "global_name": "김"},
            "mentions": [{"id": "5", "username": "lee", "member": {"nick": "이반장"}}], "attachments": [{"filename": "a.png", "url": "https://cdn.discordapp.com/a.png"}]});
        let m = parse_message(&base).unwrap();
        assert_eq!((m.name.as_str(), m.text.as_str(), m.links.len()), ("김", "안녕 @이반장 :wow: a<b", 1));
        let with = |k: &str, v: Value| {
            let mut b = base.clone();
            b[k] = v;
            parse_message(&b)
        };
        assert!(with("webhook_id", json!("7")).is_none()); // 강의실에서 웹훅으로 보낸 글이 되돌아오지 않는다
        assert!(with("author", json!({"username": "b", "bot": true})).is_none());
        assert!(with("type", json!(7)).is_none()); // 입장 알림 같은 안내
        assert_eq!(with("member", json!({"nick": "별명"})).unwrap().name, "별명");
    }
}
