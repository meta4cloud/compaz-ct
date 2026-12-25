//! HMAC-SHA256 서명 토큰.
//! 형식: base64url(JSON{id,ver,exp}) + "." + base64url(HMAC(body))

use crate::{accounts::Account, config::Config};
use base64::{Engine, engine::general_purpose::URL_SAFE};
use hmac::{Hmac, KeyInit, Mac};
use serde_json::Value;
use sha2::Sha256;
use std::time::{SystemTime, UNIX_EPOCH};

const TOKEN_TTL: u64 = 60 * 60 * 12;

#[derive(Clone, Debug)]
pub struct Claims {
    pub id: String,
    pub name: String,
    pub role: String,
}

impl Claims {
    /// 강사 권한(강사 또는 관리자)
    pub fn is_staff(&self) -> bool {
        is_staff(&self.role)
    }
}

pub fn is_staff(role: &str) -> bool {
    role == "teacher" || role == "admin"
}

fn now() -> u64 {
    SystemTime::now().duration_since(UNIX_EPOCH).map(|d| d.as_secs()).unwrap_or(0)
}

fn mac(cfg: &Config) -> Hmac<Sha256> {
    Hmac::<Sha256>::new_from_slice(&cfg.secret).expect("HMAC은 모든 키 길이를 허용한다")
}

fn sign(cfg: &Config, claims: Value) -> String {
    let body = URL_SAFE.encode(claims.to_string());
    let mut m = mac(cfg);
    m.update(body.as_bytes());
    format!("{body}.{}", URL_SAFE.encode(m.finalize().into_bytes()))
}

pub fn make_token(cfg: &Config, a: &Account) -> String {
    sign(cfg, serde_json::json!({ "id": a.id, "ver": a.ver, "exp": now() + TOKEN_TTL }))
}

/// 송출 서버(restream-rs)가 한 강의실의 영상을 읽는 데만 쓰는 토큰. 계정이 아니라서 다른 기능에는 쓸 수 없다.
pub fn make_read_token(cfg: &Config, room: &str) -> String {
    sign(cfg, serde_json::json!({ "read": room, "exp": now() + TOKEN_TTL }))
}

pub fn verify_read_token(cfg: &Config, token: &str) -> Option<String> {
    open(cfg, token)?.get("read")?.as_str().map(str::to_string)
}

/// 서명과 만료를 확인하고 내용을 꺼낸다.
fn open(cfg: &Config, token: &str) -> Option<Value> {
    let (body, sig) = token.split_once('.')?;
    let sig = URL_SAFE.decode(sig).ok()?;
    let mut m = mac(cfg);
    m.update(body.as_bytes());
    m.verify_slice(&sig).ok()?; // 상수 시간 비교
    let claims: Value = serde_json::from_slice(&URL_SAFE.decode(body).ok()?).ok()?;
    if claims.get("exp")?.as_f64()? <= now() as f64 {
        return None;
    }
    Some(claims)
}

/// 이름·권한은 토큰이 아니라 DB의 지금 값을 쓴다. 정지되었거나 비밀번호가 바뀐 계정의 토큰은 거절한다.
pub fn verify_token(cfg: &Config, token: &str) -> Option<Claims> {
    let c = open(cfg, token)?;
    let a = cfg.accounts.get(c.get("id")?.as_str()?)?;
    (a.status == "active" && !a.temp && c.get("ver")?.as_i64()? == a.ver).then_some(Claims { id: a.id, name: a.name, role: a.role })
}
