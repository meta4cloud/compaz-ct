//! 송출 서버: 강의 서버의 MediaMTX 영상을 ffmpeg로 끌어와 YouTube Live 등 RTMP로 재송출한다.
//! 강의 서버(lecture-server)가 /api/youtube/* 로 이 서버를 호출하며,
//! 인증은 두 서버가 공유하는 비밀키(RESTREAM_SECRET, Authorization: Bearer)로 한다.
//! 동작: SRC_RTSP/{방}?token=... 을 ffmpeg가 읽어 dest(RTMP)로 밀어넣는다. 자식 ffmpeg가
//! 빨리 죽으면 최대 3번까지 다시 띄우고, 그 이상이면 그 방 송출을 멈춘다.

use axum::{
    Json, Router,
    extract::State,
    http::{HeaderMap, StatusCode},
    response::{IntoResponse, Response},
    routing::{get, post},
};
use serde::Deserialize;
use serde_json::{Value, json};
use std::{
    collections::{HashMap, VecDeque},
    process::Stdio,
    sync::{Arc, Mutex},
    time::{Duration, Instant, SystemTime, UNIX_EPOCH},
};
use tokio::{
    io::{AsyncBufReadExt, BufReader},
    process::Command,
    sync::watch,
};

/// 연속으로 이렇게 빨리 죽으면 재시도를 멈춘다
const MAX_QUICK_FAILS: u32 = 3;
/// 한 번이라도 제대로 나갔으면 더 오래 기다린다(카메라 → 화면 공유로 바꾸는 동안 영상이 잠깐 없어진다)
const MAX_FAILS_AFTER_LIVE: u32 = 30;
/// ffmpeg가 이만큼 버티면 실제로 나가고 있다고 본다
const LIVE_AFTER: Duration = Duration::from_secs(5);
/// 이 시간 안에 끝나면 "빨리 죽음"으로 센다
const QUICK_FAIL: Duration = Duration::from_secs(10);
const RETRY_WAIT: Duration = Duration::from_secs(2);

#[derive(Clone)]
pub struct Config {
    /// 강의 서버와 공유하는 비밀키(필수). 비어 있으면 서버를 켤 수 없다.
    pub secret: String,
    /// 영상 원본 RTSP 주소 앞부분. 예: rtsp://강의서버:8554
    pub src_rtsp: String,
    /// ffmpeg 실행 파일 경로
    pub ffmpeg: String,
}

impl Config {
    pub fn from_env() -> Self {
        let env = |k: &str, d: &str| std::env::var(k).unwrap_or_else(|_| d.into());
        Config {
            secret: env("RESTREAM_SECRET", ""),
            src_rtsp: env("SRC_RTSP", "rtsp://127.0.0.1:8554").trim_end_matches('/').into(),
            ffmpeg: env("FFMPEG", "ffmpeg"),
        }
    }
}

struct JobInfo {
    running: bool,
    /// 실제로 나가고 있는지(running인데 false면 연결하는 중)
    live: bool,
    since: u64,
    last_error: Option<String>,
}

struct Job {
    stop: watch::Sender<bool>,
    info: Arc<Mutex<JobInfo>>,
}

#[derive(Clone)]
pub struct AppState {
    cfg: Arc<Config>,
    streams: Arc<Mutex<HashMap<String, Job>>>,
}

pub fn build_app(cfg: Config) -> Router {
    let state = AppState { cfg: Arc::new(cfg), streams: Arc::default() };
    Router::new()
        .route("/", get(|| async { "restream ok" }))
        .route("/api/restream/start", post(start))
        .route("/api/restream/stop", post(stop))
        .route("/api/restream/status", get(status))
        .with_state(state)
}

// ---------- HTTP ----------

fn api_err(code: StatusCode, msg: &str) -> Response {
    (code, Json(json!({ "detail": msg }))).into_response()
}

/// 비밀키 비교(상수 시간에 가깝게)
fn eq_ct(a: &str, b: &str) -> bool {
    let (a, b) = (a.as_bytes(), b.as_bytes());
    let mut diff = (a.len() ^ b.len()) as u8;
    for i in 0..a.len().max(b.len()) {
        diff |= a.get(i).copied().unwrap_or(0) ^ b.get(i).copied().unwrap_or(0);
    }
    diff == 0
}

fn authed(st: &AppState, headers: &HeaderMap) -> bool {
    let Some(v) = headers.get("authorization").and_then(|v| v.to_str().ok()) else { return false };
    let Some(tok) = v.strip_prefix("Bearer ") else { return false };
    !tok.is_empty() && eq_ct(tok, &st.cfg.secret)
}

fn valid_room(s: &str) -> bool {
    (1..=64).contains(&s.len()) && s.chars().all(|c| c.is_ascii_alphanumeric() || c == '_' || c == '-')
}

fn valid_dest(s: &str) -> bool {
    (s.starts_with("rtmp://") || s.starts_with("rtmps://")) && s.len() < 400 && !s.chars().any(char::is_whitespace)
}

fn valid_token(s: &str) -> bool {
    !s.is_empty() && s.len() <= 512 && s.chars().all(|c| c.is_ascii_alphanumeric() || "-._=".contains(c))
}

fn now() -> u64 {
    SystemTime::now().duration_since(UNIX_EPOCH).map(|d| d.as_secs()).unwrap_or(0)
}

#[derive(Deserialize)]
struct StartBody {
    room: String,
    dest: String,
    token: String,
}

#[derive(Deserialize)]
struct StopBody {
    room: String,
}

/// ffmpeg 인자: 입력(RTSP/TCP) → H.264+AAC → FLV(RTMP). 단위 테스트 대상.
fn ffmpeg_args(src: &str, dest: &str) -> Vec<String> {
    [
        "-hide_banner",
        "-loglevel",
        "warning",
        "-nostdin",
        "-rtsp_transport",
        "tcp",
        "-i",
        src,
        // 카메라와 화면 공유를 오가도 YouTube로 나가는 크기는 그대로 둔다
        "-vf",
        "scale=1280:720:force_original_aspect_ratio=decrease,pad=1280:720:-1:-1,setsar=1,fps=30",
        "-c:v",
        "libx264",
        "-preset",
        "veryfast",
        "-b:v",
        "2500k",
        "-maxrate",
        "2500k",
        "-bufsize",
        "5000k",
        "-g",
        "60",
        "-pix_fmt",
        "yuv420p",
        "-c:a",
        "aac",
        "-b:a",
        "128k",
        "-max_muxing_queue_size",
        "1024",
        "-f",
        "flv",
        dest,
    ]
    .iter()
    .map(|s| s.to_string())
    .collect()
}

fn source_url(cfg: &Config, room: &str, token: &str) -> String {
    format!("{}/{}?token={}", cfg.src_rtsp, room, token)
}

async fn start(State(st): State<AppState>, headers: HeaderMap, Json(body): Json<StartBody>) -> Response {
    if !authed(&st, &headers) {
        return api_err(StatusCode::UNAUTHORIZED, "Unauthorized");
    }
    if !valid_room(&body.room) {
        return api_err(StatusCode::BAD_REQUEST, "방 이름이 올바르지 않습니다.");
    }
    if !valid_dest(&body.dest) {
        return api_err(StatusCode::BAD_REQUEST, "송출 대상 주소는 rtmp(s):// 여야 합니다.");
    }
    if !valid_token(&body.token) {
        return api_err(StatusCode::BAD_REQUEST, "토큰이 올바르지 않습니다.");
    }
    {
        let map = st.streams.lock().unwrap_or_else(|e| e.into_inner());
        if let Some(job) = map.get(&body.room) {
            if job.info.lock().unwrap_or_else(|e| e.into_inner()).running {
                return api_err(StatusCode::CONFLICT, "이미 송출 중입니다.");
            }
        }
    }
    let (tx, rx) = watch::channel(false);
    let info = Arc::new(Mutex::new(JobInfo { running: true, live: false, since: now(), last_error: None }));
    st.streams.lock().unwrap_or_else(|e| e.into_inner()).insert(body.room.clone(), Job { stop: tx, info: info.clone() });
    let src = source_url(&st.cfg, &body.room, &body.token);
    tokio::spawn(supervise(st.clone(), body.room.clone(), src, body.dest, info, rx));
    Json(json!({ "ok": true, "room": body.room })).into_response()
}

async fn stop(State(st): State<AppState>, headers: HeaderMap, Json(body): Json<StopBody>) -> Response {
    if !authed(&st, &headers) {
        return api_err(StatusCode::UNAUTHORIZED, "Unauthorized");
    }
    let stopped = st.streams.lock().unwrap_or_else(|e| e.into_inner()).remove(&body.room);
    if let Some(job) = stopped {
        let _ = job.stop.send(true);
        return Json(json!({ "ok": true, "stopped": true })).into_response();
    }
    Json(json!({ "ok": true, "stopped": false })).into_response()
}

/// 스트림 키가 들어 있는 dest는 상태에 넣지 않는다.
async fn status(State(st): State<AppState>, headers: HeaderMap) -> Response {
    if !authed(&st, &headers) {
        return api_err(StatusCode::UNAUTHORIZED, "Unauthorized");
    }
    let ffmpeg = has_ffmpeg(&st.cfg.ffmpeg).await;
    let map = st.streams.lock().unwrap_or_else(|e| e.into_inner());
    let streams: Value = map
        .iter()
        .map(|(room, job)| {
            let i = job.info.lock().unwrap_or_else(|e| e.into_inner());
            (room.clone(), json!({ "running": i.running, "live": i.live, "since": i.since, "lastError": i.last_error }))
        })
        .collect::<serde_json::Map<_, _>>()
        .into();
    Json(json!({ "ffmpeg": ffmpeg, "os": std::env::consts::OS, "streams": streams })).into_response()
}

// ---------- ffmpeg 감독 ----------

/// ffmpeg를 실행할 수 있는지. 서버를 켠 뒤에 설치해도 알아채도록 물을 때마다 확인한다.
async fn has_ffmpeg(path: &str) -> bool {
    let run = Command::new(path).arg("-version").stdin(Stdio::null()).stdout(Stdio::null()).stderr(Stdio::null()).kill_on_drop(true).status();
    matches!(tokio::time::timeout(Duration::from_secs(5), run).await, Ok(Ok(s)) if s.success())
}

/// ffmpeg가 남긴 말을 사람이 할 일로 바꾼다. 스트림 키와 토큰은 절대 내보내지 않는다.
fn explain(log: &str, secrets: &[&str]) -> String {
    let low = log.to_lowercase();
    let has = |w: &[&str]| w.iter().any(|w| low.contains(w));
    if has(&["404 not found", "no stream is available", "no one is publishing"]) {
        return "강의 영상이 없습니다. 카메라나 화면 공유를 먼저 시작해 주세요.".into();
    }
    if has(&["401 unauthorized", "403 forbidden"]) && has(&["rtsp", "describe"]) {
        return "영상 서버가 송출을 허락하지 않았습니다. 중지했다가 다시 시작해 주세요.".into();
    }
    if has(&["rtsp://"]) && has(&["connection refused"]) {
        return "영상 서버(MediaMTX)에 연결하지 못했습니다. 켜져 있는지 확인해 주세요.".into();
    }
    if has(&["rtmp", "error opening output", "broken pipe", "connection reset"]) {
        return "YouTube에 연결하지 못했습니다. 스트림 키와 인터넷 연결을 확인해 주세요.".into();
    }
    let mut last = log.lines().rev().find(|l| !l.trim().is_empty()).unwrap_or("").to_string();
    for s in secrets.iter().filter(|s| !s.is_empty()) {
        last = last.replace(s, "***");
    }
    if last.is_empty() { "송출 프로그램(ffmpeg)이 멈췄습니다.".into() } else { format!("송출이 멈췄습니다: {}", last.chars().take(200).collect::<String>()) }
}

fn set_err(info: &Mutex<JobInfo>, e: Option<String>) {
    let mut i = info.lock().unwrap_or_else(|e| e.into_inner());
    i.last_error = e;
}

/// ffmpeg를 띄워 두고, 빨리 죽으면 재시도한다. stop 신호나 연속 실패로 끝난다.
async fn supervise(st: AppState, room: String, src: String, dest: String, info: Arc<Mutex<JobInfo>>, mut stop: watch::Receiver<bool>) {
    let mut fails = 0u32;
    let mut was_live = false;
    loop {
        let began = Instant::now();
        let child = Command::new(&st.cfg.ffmpeg)
            .args(ffmpeg_args(&src, &dest))
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::piped())
            .kill_on_drop(true)
            .spawn();
        let mut child = match child {
            Ok(c) => c,
            Err(e) => {
                set_err(&info, Some(if e.kind() == std::io::ErrorKind::NotFound { "ffmpeg가 설치되어 있지 않습니다.".into() } else { format!("ffmpeg를 실행하지 못했습니다: {e}") }));
                fails += 1;
                if fails >= MAX_QUICK_FAILS || !wait_retry(&mut stop).await {
                    break;
                }
                continue;
            }
        };
        // 오류 출력을 계속 비워 줘야 ffmpeg가 막히지 않는다. 마지막 몇 줄만 남긴다
        let log = child.stderr.take().map(|e| {
            tokio::spawn(async move {
                let (mut tail, mut lines) = (VecDeque::new(), BufReader::new(e).lines());
                while let Ok(Some(l)) = lines.next_line().await {
                    tail.push_back(l);
                    if tail.len() > 20 {
                        tail.pop_front();
                    }
                }
                Vec::from(tail).join("\n")
            })
        });
        let settle = tokio::time::sleep(LIVE_AFTER);
        tokio::pin!(settle);
        let exited = loop {
            tokio::select! {
                _ = stop.changed() => {
                    let _ = child.kill().await;
                    break None;
                }
                _ = &mut settle, if !settle.is_elapsed() => {
                    let mut i = info.lock().unwrap_or_else(|e| e.into_inner());
                    i.live = true;
                    i.last_error = None;
                    drop(i);
                    was_live = true;
                }
                r = child.wait() => {
                    let said = match log {
                        Some(h) => tokio::time::timeout(Duration::from_secs(1), h).await.ok().and_then(Result::ok).unwrap_or_default(),
                        None => String::new(),
                    };
                    break Some(match r {
                        Ok(_) => explain(&said, &[&src, &dest, dest.rsplit('/').next().unwrap_or("")]),
                        Err(e) => format!("ffmpeg 오류: {e}"),
                    });
                }
            }
        };
        info.lock().unwrap_or_else(|e| e.into_inner()).live = false;
        let Some(err) = exited else { break }; // stop 요청으로 끝냄
        fails = if began.elapsed() < QUICK_FAIL { fails + 1 } else { 0 };
        set_err(&info, Some(err));
        if fails >= if was_live { MAX_FAILS_AFTER_LIVE } else { MAX_QUICK_FAILS } || !wait_retry(&mut stop).await {
            break;
        }
    }
    info.lock().unwrap_or_else(|e| e.into_inner()).running = false;
    let _ = room; // 방 항목은 마지막 오류와 함께 status에서 볼 수 있게 남겨 둔다
}

/// 재시도 대기. stop이 오면 false.
async fn wait_retry(stop: &mut watch::Receiver<bool>) -> bool {
    tokio::select! {
        _ = tokio::time::sleep(RETRY_WAIT) => true,
        _ = stop.changed() => false,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reasons_never_show_the_key() {
        let key = "abcd-1234";
        let dest = format!("rtmps://a.rtmps.youtube.com/live2/{key}");
        let src = "rtsp://127.0.0.1:8554/c1?token=t.ok";
        let say = |log: &str| explain(log, &[src, &dest, key]);
        assert!(say(&format!("[in] method DESCRIBE failed: 404 Not Found\n{src}: Server returned 404 Not Found")).contains("먼저 시작"));
        assert!(say(&format!("[out] Error opening output {dest}: Input/output error")).contains("스트림 키"));
        assert!(!say(&format!("strange {dest} and {src} and {key}")).contains(key));
        assert!(!say(&format!("strange {src}")).contains("t.ok"));
    }
}
