//! 상호작용 이벤트 녹화(JSONL)와 채팅 웹훅 설정 파일. 채팅·퀴즈 결과는 DB(records.rs)에 남긴다.

use chrono::Local;
use serde_json::{Value, json};
use std::fs::{self, File, OpenOptions};
use std::io::Write;
use std::path::{Path, PathBuf};
use std::time::Instant;

pub const RECORDED_TYPES: &[&str] = &[
    "SHAPE", "ICON", "MOVE", "BOARD_BG", "TEXT", "DRAW", "CLEAR", "SNIPPET", "QUIZ_START", "QUIZ_END", "QUESTION", "QUESTION_DONE", "CHAT",
    "SURVEY_START", "SURVEY_END",
];

/// 방 이름은 파일 경로에 쓰이므로 안전한 문자(영문·숫자·`-_`, 1~64자)만 허용한다.
pub fn safe_room(room_id: &str) -> Option<&str> {
    let ok = (1..=64).contains(&room_id.len())
        && room_id.chars().all(|c| c.is_ascii_alphanumeric() || c == '_' || c == '-');
    ok.then_some(room_id)
}

pub struct Recorder {
    file: File,
    t0: Instant,
    /// 파일 이름과 시작 시각: 수업 중 되돌려 보기가 기록·영상과 시간을 맞추는 데 쓴다
    name: String,
    wall: String,
}

impl Recorder {
    pub fn start(dir: &Path, room_id: &str) -> Option<Recorder> {
        let folder = dir.join(safe_room(room_id)?);
        fs::create_dir_all(&folder).ok()?;
        let now = Local::now();
        let name = format!("{}.jsonl", now.format("%Y%m%d-%H%M%S"));
        let path = folder.join(&name);
        let file = OpenOptions::new().create(true).append(true).open(path).ok()?;
        let mut r = Recorder { file, t0: Instant::now(), name, wall: now.to_rfc3339() };
        r.line(json!({"t": 0, "type": "REC_START", "wall": r.wall}));
        Some(r)
    }

    fn line(&mut self, obj: Value) {
        // 녹화 실패가 강의를 멈추면 안 되므로 쓰기 오류는 무시한다.
        let _ = writeln!(self.file, "{obj}");
        let _ = self.file.flush();
    }

    fn elapsed_ms(&self) -> u64 {
        self.t0.elapsed().as_millis() as u64
    }

    pub fn write(&mut self, type_: &str, payload: &Value, by: &str) {
        if RECORDED_TYPES.contains(&type_) {
            let t = self.elapsed_ms();
            self.line(json!({"t": t, "type": type_, "payload": payload, "by": by}));
        }
    }

    /// 화면에 알려 줄 녹화 정보(파일, 시작 시각, 지금까지 지난 ms)
    pub fn info(&self) -> Value {
        json!({"file": self.name, "wall": self.wall, "elapsed": self.elapsed_ms()})
    }

    pub fn file_name(&self) -> &str {
        &self.name
    }

    /// 끝내고 전체 길이(ms)를 돌려준다
    pub fn stop(mut self) -> u64 {
        let t = self.elapsed_ms();
        self.line(json!({"t": t, "type": "REC_STOP"}));
        t
    }
}

pub fn list_recordings(dir: &Path) -> Vec<Value> {
    let mut found: Vec<(String, String, u64)> = vec![];
    if let Ok(rooms) = fs::read_dir(dir) {
        for room in rooms.flatten() {
            let Ok(files) = fs::read_dir(room.path()) else { continue };
            for f in files.flatten() {
                let name = f.file_name().to_string_lossy().to_string();
                if name.ends_with(".jsonl") {
                    let size = f.metadata().map(|m| m.len()).unwrap_or(0);
                    found.push((room.file_name().to_string_lossy().to_string(), name, size));
                }
            }
        }
    }
    found.sort_by(|a, b| (&b.0, &b.1).cmp(&(&a.0, &a.1))); // 최신(경로 내림차순) 먼저
    found.into_iter().map(|(room, file, size)| json!({"room": room, "file": file, "size": size})).collect()
}

/// 다시보기용 이벤트 파일 경로. 이름 검증을 통과하고 실제로 있을 때만 돌려준다.
pub fn read_recording(dir: &Path, room_id: &str, file: &str) -> Option<PathBuf> {
    let stem = file.strip_suffix(".jsonl")?;
    if stem.is_empty() || !stem.chars().all(|c| c.is_ascii_digit() || c == '-') {
        return None;
    }
    let path = dir.join(safe_room(room_id)?).join(file);
    path.is_file().then_some(path)
}

/// 방별 채팅 웹훅 설정 파일 경로
fn webhook_path(dir: &Path, room_id: &str) -> Option<PathBuf> {
    Some(dir.join(safe_room(room_id)?).join("webhook.json"))
}

/// 웹훅 설정 저장. url이 비어 있으면 설정을 지운다(파일 삭제).
pub fn save_webhook(dir: &Path, room_id: &str, url: &str, format: &str) -> bool {
    let Some(path) = webhook_path(dir, room_id) else { return false };
    if url.is_empty() {
        let _ = fs::remove_file(&path);
        return true;
    }
    if let Some(folder) = path.parent() {
        if fs::create_dir_all(folder).is_err() {
            return false;
        }
    }
    fs::write(&path, json!({"url": url, "format": format}).to_string()).is_ok()
}

/// 저장된 웹훅 설정 읽기. 없거나 형식이 다르면 None.
pub fn load_webhook(dir: &Path, room_id: &str) -> Option<(String, String)> {
    let text = fs::read_to_string(webhook_path(dir, room_id)?).ok()?;
    let v: Value = serde_json::from_str(&text).ok()?;
    let url = v.get("url")?.as_str()?;
    (!url.is_empty()).then(|| (url.to_string(), v.get("format").and_then(Value::as_str).unwrap_or("json").to_string()))
}
