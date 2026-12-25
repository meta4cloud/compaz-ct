//! 수업 기록: 수업·출석, 채팅·귓속말, 질문, 퀴즈·설문 결과, 녹화·첨부 목록. 계정과 같은 DB 파일에 둔다.
//! 시각은 모두 1970년부터의 ms로 저장한다. 기록에 실패해도 수업이 멈추면 안 되므로 쓰기 오류는 무시한다.

use crate::{recorder, rooms::Poll};
use chrono::{DateTime, Local, TimeZone};
use rusqlite::{Connection, OptionalExtension, Params, Row, params};
use serde_json::{Value, json};
use std::{
    fs,
    path::Path,
    sync::{Arc, Mutex, MutexGuard},
};

pub const SCHEMA: &str = "
CREATE TABLE IF NOT EXISTS lessons(
  id INTEGER PRIMARY KEY, room TEXT NOT NULL, started INTEGER NOT NULL, seen INTEGER NOT NULL, ended INTEGER);
CREATE INDEX IF NOT EXISTS lessons_room ON lessons(room, started);
CREATE TABLE IF NOT EXISTS visits(
  id INTEGER PRIMARY KEY, lesson INTEGER NOT NULL, account TEXT NOT NULL, name TEXT NOT NULL, role TEXT NOT NULL,
  joined INTEGER NOT NULL, left INTEGER);
CREATE INDEX IF NOT EXISTS visits_lesson ON visits(lesson);
CREATE TABLE IF NOT EXISTS messages(
  id INTEGER PRIMARY KEY, room TEXT NOT NULL, lesson INTEGER, at INTEGER NOT NULL, name TEXT NOT NULL, body TEXT NOT NULL,
  dm_to TEXT, extra TEXT);
CREATE INDEX IF NOT EXISTS messages_room ON messages(room, id);
CREATE TABLE IF NOT EXISTS questions(
  id INTEGER PRIMARY KEY, room TEXT NOT NULL, lesson INTEGER, at INTEGER NOT NULL, name TEXT NOT NULL, body TEXT NOT NULL, done INTEGER);
CREATE TABLE IF NOT EXISTS polls(
  id INTEGER PRIMARY KEY, room TEXT NOT NULL, lesson INTEGER, at INTEGER NOT NULL, kind TEXT NOT NULL, data TEXT NOT NULL);
CREATE TABLE IF NOT EXISTS recordings(
  room TEXT NOT NULL, file TEXT NOT NULL, lesson INTEGER, started INTEGER NOT NULL, ms INTEGER, PRIMARY KEY(room, file));
CREATE TABLE IF NOT EXISTS files(
  id TEXT PRIMARY KEY, room TEXT NOT NULL, lesson INTEGER, at INTEGER NOT NULL, name TEXT NOT NULL, size INTEGER NOT NULL, by_name TEXT NOT NULL);
CREATE TABLE IF NOT EXISTS discord_links(room TEXT PRIMARY KEY, channel TEXT NOT NULL);";

/// 강의자가 새로고침하거나 잠깐 끊겼다 돌아오면 같은 수업으로 이어 준다
const REJOIN_MS: i64 = 10 * 60 * 1000;

/// 방에 남기는 한마디. `to`가 있으면 귓속말, `extra`는 첨부·디스코드 표시처럼 화면에 함께 보낼 값.
#[derive(Default)]
pub struct Msg<'a> {
    pub name: &'a str,
    pub text: &'a str,
    pub to: Option<&'a str>,
    pub extra: Option<Value>,
}

/// 들어온 사람
pub struct Who<'a> {
    pub id: &'a str,
    pub name: &'a str,
    pub role: &'a str,
}

#[derive(Clone)]
pub struct Records(pub(crate) Arc<Mutex<Connection>>);

pub fn now() -> i64 {
    Local::now().timestamp_millis()
}

fn iso(ms: i64) -> String {
    Local.timestamp_millis_opt(ms).single().map(|t| t.to_rfc3339()).unwrap_or_default()
}

fn parse_iso(v: &Value) -> i64 {
    v.as_str().and_then(|s| DateTime::parse_from_rfc3339(s).ok()).map_or(0, |t| t.timestamp_millis())
}

fn poll_json(kind: &str, poll: &Poll) -> Value {
    let mut v = json!({"kind": kind, "question": poll.question, "options": poll.options, "tally": poll.tally(), "voted": poll.votes.len()});
    // 익명 설문은 사람별 선택을 저장하지 않는다
    if poll.anonymous != Some(true) {
        v["votes"] = poll.voters();
    }
    v
}

/// DB 한 줄 → 화면에 보내는 채팅 모양
fn chat_row(r: &Row) -> rusqlite::Result<Value> {
    let mut v = json!({"ts": iso(r.get(0)?), "name": r.get::<_, String>(1)?, "text": r.get::<_, String>(2)?});
    if let Some(to) = r.get::<_, Option<String>>(3)? {
        v["to"] = json!(to);
    }
    let extra = r.get::<_, Option<String>>(4)?.and_then(|s| serde_json::from_str::<Value>(&s).ok());
    for (k, x) in extra.as_ref().and_then(Value::as_object).into_iter().flatten() {
        v[k.as_str()] = x.clone();
    }
    Ok(v)
}

impl Records {
    fn db(&self) -> MutexGuard<'_, Connection> {
        self.0.lock().unwrap_or_else(|e| e.into_inner())
    }

    fn run(&self, sql: &str, p: impl Params) -> usize {
        self.db().execute(sql, p).unwrap_or_else(|e| {
            eprintln!("기록 저장 실패: {e}");
            0
        })
    }

    /// 한 줄 넣고 그 번호를 돌려준다
    fn add(&self, sql: &str, p: impl Params) -> Option<i64> {
        let c = self.db();
        c.execute(sql, p).inspect_err(|e| eprintln!("기록 저장 실패: {e}")).ok()?;
        Some(c.last_insert_rowid())
    }

    fn rows<T>(&self, sql: &str, p: impl Params, f: impl FnMut(&Row) -> rusqlite::Result<T>) -> Vec<T> {
        let c = self.db();
        let Ok(mut q) = c.prepare(sql) else { return vec![] };
        q.query_map(p, f).map(|r| r.flatten().collect()).unwrap_or_default()
    }

    // ---------- 설정값 ----------

    pub fn setting(&self, key: &str) -> Option<String> {
        self.db().query_row("SELECT value FROM meta WHERE key=?1", [key], |r| r.get(0)).optional().ok().flatten()
    }

    /// 비우면 지운다. 저장하지 못하면 false.
    pub fn set_setting(&self, key: &str, value: &str) -> bool {
        let c = self.db();
        if value.is_empty() {
            c.execute("DELETE FROM meta WHERE key=?1", [key]).is_ok()
        } else {
            c.execute("INSERT INTO meta VALUES(?1,?2) ON CONFLICT(key) DO UPDATE SET value=?2", [key, value]).is_ok()
        }
    }

    pub fn discord_channel(&self, room: &str) -> Option<String> {
        self.db().query_row("SELECT channel FROM discord_links WHERE room=?1", [room], |r| r.get(0)).optional().ok().flatten()
    }

    pub fn discord_rooms(&self, channel: &str) -> Vec<String> {
        self.rows("SELECT room FROM discord_links WHERE channel=?1", [channel], |r| r.get(0))
    }

    pub fn link_discord(&self, room: &str, channel: &str) {
        if channel.is_empty() {
            self.run("DELETE FROM discord_links WHERE room=?1", [room]);
        } else {
            self.run("INSERT INTO discord_links VALUES(?1,?2) ON CONFLICT(room) DO UPDATE SET channel=?2", [room, channel]);
        }
    }

    // ---------- 수업과 출석 ----------

    /// 강의자가 들어와 수업을 시작한다. 방금 끝난 수업이 있으면 이어서 쓴다.
    pub fn open_lesson(&self, room: &str) -> Option<i64> {
        let t = now();
        let last = self
            .db()
            .query_row("SELECT id FROM lessons WHERE room=?1 AND ended>?2 ORDER BY ended DESC LIMIT 1", params![room, t - REJOIN_MS], |r| r.get(0))
            .optional()
            .ok()
            .flatten();
        if let Some(id) = last {
            self.run("UPDATE lessons SET ended=NULL,seen=?2 WHERE id=?1", [id, t]);
            return Some(id);
        }
        self.add("INSERT INTO lessons(room,started,seen) VALUES(?1,?2,?2)", params![room, t])
    }

    /// 강의자가 모두 나갔다. 아직 있는 사람의 출석도 여기서 끝낸다.
    pub fn close_lesson(&self, id: i64) {
        let t = now();
        self.run("UPDATE visits SET left=?2 WHERE lesson=?1 AND left IS NULL", [id, t]);
        self.run("UPDATE lessons SET ended=?2,seen=?2 WHERE id=?1", [id, t]);
    }

    pub fn arrive(&self, lesson: i64, who: &Who) -> Option<i64> {
        self.add("INSERT INTO visits(lesson,account,name,role,joined) VALUES(?1,?2,?3,?4,?5)", params![lesson, who.id, who.name, who.role, now()])
    }

    pub fn leave(&self, visit: i64) {
        self.run("UPDATE visits SET left=?2 WHERE id=?1 AND left IS NULL", [visit, now()]);
    }

    /// 진행 중인 수업이 아직 살아 있다고 남긴다. 서버가 갑자기 꺼졌을 때 끝난 시각을 짐작하는 데 쓴다.
    pub fn tick(&self) {
        self.run("UPDATE lessons SET seen=?1 WHERE ended IS NULL", [now()]);
    }

    /// 지난번에 서버가 갑자기 꺼져 끝나지 않은 수업을 정리한다
    pub fn close_dangling(&self) {
        self.run("UPDATE visits SET left=max(joined,(SELECT seen FROM lessons WHERE id=lesson)) WHERE left IS NULL", []);
        self.run("UPDATE lessons SET ended=seen WHERE ended IS NULL", []);
    }

    // ---------- 남기기 ----------

    pub fn message(&self, room: &str, lesson: Option<i64>, m: &Msg) {
        self.run(
            "INSERT INTO messages(room,lesson,at,name,body,dm_to,extra) VALUES(?1,?2,?3,?4,?5,?6,?7)",
            params![room, lesson, now(), m.name, m.text, m.to, m.extra.as_ref().map(Value::to_string)],
        );
    }

    pub fn question(&self, room: &str, lesson: Option<i64>, name: &str, text: &str) -> Option<i64> {
        self.add("INSERT INTO questions(room,lesson,at,name,body) VALUES(?1,?2,?3,?4,?5)", params![room, lesson, now(), name, text])
    }

    pub fn question_done(&self, room: &str, id: i64) {
        self.run("UPDATE questions SET done=?3 WHERE id=?1 AND room=?2 AND done IS NULL", params![id, room, now()]);
    }

    pub fn poll(&self, room: &str, lesson: Option<i64>, kind: &str, poll: &Poll) {
        self.run(
            "INSERT INTO polls(room,lesson,at,kind,data) VALUES(?1,?2,?3,?4,?5)",
            params![room, lesson, now(), kind, poll_json(kind, poll).to_string()],
        );
    }

    pub fn file(&self, room: &str, lesson: Option<i64>, by: &str, f: &Value) {
        self.run(
            "INSERT OR IGNORE INTO files(id,room,lesson,at,name,size,by_name) VALUES(?1,?2,?3,?4,?5,?6,?7)",
            params![f["id"].as_str(), room, lesson, now(), f["name"].as_str(), f["size"].as_i64(), by],
        );
    }

    pub fn rec_start(&self, room: &str, lesson: Option<i64>, file: &str) {
        self.run("INSERT OR IGNORE INTO recordings(room,file,lesson,started) VALUES(?1,?2,?3,?4)", params![room, file, lesson, now()]);
    }

    pub fn rec_stop(&self, room: &str, file: &str, ms: u64) {
        self.run("UPDATE recordings SET ms=?3 WHERE room=?1 AND file=?2", params![room, file, ms as i64]);
    }

    // ---------- 보기 ----------

    /// 최근 대화(오래된 것부터)
    pub fn recent_chat(&self, room: &str, max: usize) -> Vec<Value> {
        let mut v = self.rows("SELECT at,name,body,dm_to,extra FROM messages WHERE room=?1 ORDER BY id DESC LIMIT ?2", params![room, max as i64], chat_row);
        v.reverse();
        v
    }

    pub fn all_chat(&self, room: &str) -> Vec<Value> {
        self.rows("SELECT at,name,body,dm_to,extra FROM messages WHERE room=?1 ORDER BY id", [room], chat_row)
    }

    fn polls_where(&self, cond: &str, p: impl Params) -> Vec<Value> {
        self.rows(&format!("SELECT at,data FROM polls WHERE {cond} ORDER BY id"), p, |r| {
            let mut v = json!({"ts": iso(r.get(0)?)});
            let data: Value = serde_json::from_str(&r.get::<_, String>(1)?).unwrap_or_default();
            for (k, x) in data.as_object().into_iter().flatten() {
                v[k.as_str()] = x.clone();
            }
            Ok(v)
        })
    }

    pub fn polls(&self, room: &str) -> Vec<Value> {
        self.polls_where("room=?1", [room])
    }

    /// 녹화 길이(ms). 파일 목록에 붙인다.
    pub fn rec_ms(&self) -> std::collections::HashMap<(String, String), i64> {
        self.rows("SELECT room,file,ms FROM recordings WHERE ms IS NOT NULL", [], |r| Ok(((r.get(0)?, r.get(1)?), r.get(2)?))).into_iter().collect()
    }

    /// 한 강의실의 수업 목록(최근 것부터). `old`는 수업을 나누어 저장하기 전의 퀴즈·설문 수.
    pub fn lessons(&self, room: &str) -> Value {
        let list = self.rows(
            "SELECT id,started,ended,
               (SELECT COUNT(DISTINCT account) FROM visits v WHERE v.lesson=l.id AND v.role='student'),
               (SELECT COUNT(*) FROM polls p WHERE p.lesson=l.id),
               (SELECT COUNT(*) FROM questions q WHERE q.lesson=l.id)
             FROM lessons l WHERE room=?1 ORDER BY started DESC LIMIT 500",
            [room],
            |r| {
                Ok(json!({"id": r.get::<_, i64>(0)?, "started": r.get::<_, i64>(1)?, "ended": r.get::<_, Option<i64>>(2)?,
                          "students": r.get::<_, i64>(3)?, "polls": r.get::<_, i64>(4)?, "questions": r.get::<_, i64>(5)?}))
            },
        );
        let old: i64 = self.db().query_row("SELECT COUNT(*) FROM polls WHERE room=?1 AND lesson IS NULL", [room], |r| r.get(0)).unwrap_or(0);
        json!({"lessons": list, "old": old})
    }

    /// 수업 하나의 출석·퀴즈·질문. `lesson`이 0이면 수업을 나누기 전의 퀴즈·설문.
    pub fn lesson(&self, room: &str, lesson: i64) -> Value {
        if lesson == 0 {
            return json!({"attendance": [], "polls": self.polls_where("room=?1 AND lesson IS NULL", [room]), "questions": []});
        }
        let questions = self.rows("SELECT at,name,body,done FROM questions WHERE room=?1 AND lesson=?2 ORDER BY id", params![room, lesson], |r| {
            Ok(json!({"at": r.get::<_, i64>(0)?, "name": r.get::<_, String>(1)?, "text": r.get::<_, String>(2)?, "done": r.get::<_, Option<i64>>(3)?.is_some()}))
        });
        json!({
            "attendance": self.attendance(room, Some(lesson)),
            "polls": self.polls_where("room=?1 AND lesson=?2", params![room, lesson]),
            "questions": questions,
        })
    }

    /// 수강생 출석: 수업마다 한 사람에 한 줄. 같은 사람이 두 창으로 들어와도 겹친 시간은 한 번만 센다.
    pub fn attendance(&self, room: &str, lesson: Option<i64>) -> Vec<Value> {
        struct Seat {
            lesson: i64,
            started: i64,
            id: String,
            name: String,
            first: i64,
            last: i64,
            ms: i64,
            here: bool,
        }
        let t = now();
        let mut out: Vec<Seat> = vec![];
        let visits = self.rows(
            "SELECT l.id,l.started,v.account,v.name,v.joined,v.left FROM visits v JOIN lessons l ON l.id=v.lesson
             WHERE l.room=?1 AND v.role='student' AND (?2 IS NULL OR l.id=?2) ORDER BY l.started,l.id,v.account,v.joined",
            params![room, lesson],
            |r| Ok((r.get::<_, i64>(0)?, r.get::<_, i64>(1)?, r.get::<_, String>(2)?, r.get::<_, String>(3)?, r.get::<_, i64>(4)?, r.get::<_, Option<i64>>(5)?)),
        );
        for (lesson, started, id, name, joined, left) in visits {
            let end = left.unwrap_or(t).max(joined);
            match out.last_mut().filter(|s| s.lesson == lesson && s.id == id) {
                Some(s) => {
                    s.ms += (end - joined.max(s.last)).max(0);
                    s.last = s.last.max(end);
                    s.here |= left.is_none();
                }
                None => out.push(Seat { lesson, started, id, name, first: joined, last: end, ms: end - joined, here: left.is_none() }),
            }
        }
        out.into_iter()
            .map(|s| json!({"lesson": s.lesson, "started": s.started, "id": s.id, "name": s.name, "first": s.first, "last": s.last, "ms": s.ms, "here": s.here}))
            .collect()
    }

    // ---------- 예전 파일 옮기기 ----------

    /// 파일로 남아 있던 채팅·퀴즈·녹화 목록을 DB로 복사한다. 강의실마다 한 번만 하고, 원본 파일은 건드리지 않는다.
    pub fn import(&self, chat_dir: &Path, rec_dir: &Path) -> rusqlite::Result<usize> {
        let mut c = self.db();
        let mut total = 0;
        for room in subdirs(chat_dir) {
            for file in ["chat", "polls"] {
                let key = format!("import:{file}:{room}");
                let done = c.query_row("SELECT 1 FROM meta WHERE key=?1", [&key], |_| Ok(())).optional()?.is_some();
                let Ok(text) = fs::read_to_string(chat_dir.join(&room).join(format!("{file}.jsonl"))) else { continue };
                if done {
                    continue;
                }
                let tx = c.transaction()?;
                for v in text.lines().filter_map(|l| serde_json::from_str::<Value>(l).ok()) {
                    let (at, name) = (parse_iso(&v["ts"]), v["name"].as_str().unwrap_or(""));
                    if file == "polls" {
                        let mut data = v.clone();
                        data.as_object_mut().map(|o| o.shift_remove("ts"));
                        tx.execute("INSERT INTO polls(room,at,kind,data) VALUES(?1,?2,?3,?4)", params![room, at, v["kind"].as_str().unwrap_or("quiz"), data.to_string()])?;
                    } else {
                        let f = v.get("file").filter(|f| f.is_object());
                        tx.execute(
                            "INSERT INTO messages(room,at,name,body,dm_to,extra) VALUES(?1,?2,?3,?4,?5,?6)",
                            params![room, at, name, v["text"].as_str().unwrap_or(""), v["to"].as_str(), f.map(|f| json!({"file": f}).to_string())],
                        )?;
                        if let Some(f) = f {
                            tx.execute(
                                "INSERT OR IGNORE INTO files(id,room,at,name,size,by_name) VALUES(?1,?2,?3,?4,?5,?6)",
                                params![f["id"].as_str().unwrap_or(""), room, at, f["name"].as_str().unwrap_or(""), f["size"].as_i64().unwrap_or(0), name],
                            )?;
                        }
                    }
                    total += 1;
                }
                tx.execute("INSERT INTO meta VALUES(?1,'1')", [&key])?;
                tx.commit()?;
            }
        }
        // 목록에 없거나 길이를 모르는(녹화 중에 꺼진) 녹화는 파일을 읽어 채운다
        for v in recorder::list_recordings(rec_dir) {
            let (room, file) = (v["room"].as_str().unwrap_or(""), v["file"].as_str().unwrap_or(""));
            let known = c.query_row("SELECT 1 FROM recordings WHERE room=?1 AND file=?2 AND ms IS NOT NULL", [room, file], |_| Ok(())).optional()?.is_some();
            let Some(text) = (!known).then(|| fs::read_to_string(rec_dir.join(room).join(file)).ok()).flatten() else { continue };
            let line = |l: Option<&str>| l.and_then(|l| serde_json::from_str::<Value>(l).ok()).unwrap_or_default();
            let started = parse_iso(&line(text.lines().next())["wall"]);
            // 갑자기 꺼졌으면 마지막 줄이 잘렸을 수 있다
            let ms = text.lines().rev().take(3).find_map(|l| line(Some(l))["t"].as_i64()).unwrap_or(0);
            total += c.execute(
                "INSERT INTO recordings(room,file,started,ms) VALUES(?1,?2,?3,?4) ON CONFLICT(room,file) DO UPDATE SET ms=?4",
                params![room, file, started, ms],
            )?;
        }
        Ok(total)
    }
}

fn subdirs(dir: &Path) -> Vec<String> {
    let mut v: Vec<String> = fs::read_dir(dir)
        .map(|d| d.flatten().filter(|e| e.path().is_dir()).map(|e| e.file_name().to_string_lossy().to_string()).collect())
        .unwrap_or_default();
    v.sort();
    v
}
