//! 계정: 내장 DB(SQLite 파일 하나)에 저장한다. 비밀번호는 Argon2id 해시로만 남긴다.
//! 비밀번호가 바뀌거나 계정이 정지되면 `ver`가 올라가 이미 나간 토큰이 모두 무효가 된다.

use argon2::Argon2;
use base64::{Engine, engine::general_purpose::STANDARD};
use rusqlite::{Connection, OptionalExtension, Row, params};
use serde_json::{Value, json};
use std::{
    path::Path,
    sync::{Arc, Mutex, MutexGuard},
};

const SCHEMA: &str = "
CREATE TABLE IF NOT EXISTS meta(key TEXT PRIMARY KEY, value BLOB NOT NULL);
CREATE TABLE IF NOT EXISTS accounts(
  id TEXT PRIMARY KEY,
  name TEXT NOT NULL,
  name_key TEXT NOT NULL UNIQUE,
  pw TEXT NOT NULL,
  role TEXT NOT NULL CHECK(role IN ('student','teacher','admin')),
  status TEXT NOT NULL CHECK(status IN ('pending','active','blocked')),
  temp INTEGER NOT NULL DEFAULT 0,
  ver INTEGER NOT NULL DEFAULT 1,
  created TEXT NOT NULL
);";

/// 승인 대기 계정이 끝없이 쌓이지 않게 하는 한도
const MAX_PENDING: i64 = 300;

#[derive(Clone, Debug, PartialEq)]
pub struct Account {
    pub id: String,
    pub name: String,
    pub role: String,
    pub status: String,
    /// 강의자가 초기화한 임시 비밀번호. 새 비밀번호로 바꿔야 들어올 수 있다.
    pub temp: bool,
    pub ver: i64,
    pw: String,
}

pub struct Accounts(Arc<Mutex<Connection>>);

pub fn random_bytes<const N: usize>() -> [u8; N] {
    let mut b = [0u8; N];
    getrandom::fill(&mut b).expect("운영체제 난수를 얻지 못했습니다");
    b
}

fn derive(password: &str, salt: &[u8]) -> [u8; 32] {
    let mut out = [0u8; 32];
    Argon2::default().hash_password_into(password.as_bytes(), salt, &mut out).expect("고정된 해시 설정은 항상 유효하다");
    out
}

/// 저장 형식: `argon2id$소금$해시`
fn hash(password: &str) -> String {
    let salt = random_bytes::<16>();
    format!("argon2id${}${}", STANDARD.encode(salt), STANDARD.encode(derive(password, &salt)))
}

fn matches(password: &str, stored: &str) -> bool {
    let mut parts = stored.split('$');
    let (Some("argon2id"), Some(salt), Some(want)) = (parts.next(), parts.next(), parts.next()) else { return false };
    let (Ok(salt), Ok(want)) = (STANDARD.decode(salt), STANDARD.decode(want)) else { return false };
    if salt.len() < 8 {
        return false;
    }
    let got = derive(password, &salt);
    got.len() == want.len() && got.iter().zip(&want).fold(0, |d, (a, b)| d | (a ^ b)) == 0
}

fn clean_id(id: &str) -> Result<String, &'static str> {
    let id = id.trim().to_ascii_lowercase();
    let ok = (3..=20).contains(&id.len()) && id.chars().all(|c| c.is_ascii_alphanumeric() || c == '_' || c == '-');
    ok.then_some(id).ok_or("아이디는 영문·숫자 3~20자로 정해 주세요.")
}

/// 이름은 채팅·판서 허용에서 사람을 가리키는 값이라 서로 달라야 한다. 보이지 않는 글자로 흉내 내지 못하게 막는다.
fn clean_name(name: &str) -> Result<(String, String), &'static str> {
    let name = name.split_whitespace().collect::<Vec<_>>().join(" ");
    let ok = (1..=20).contains(&name.chars().count()) && name.chars().all(|c| c.is_alphanumeric() || " -_.()".contains(c));
    if !ok {
        return Err("이름은 한글·영문·숫자 1~20자로 적어 주세요.");
    }
    let key = name.replace(' ', "").to_lowercase();
    Ok((name, key))
}

pub fn check_password(pw: &str) -> Result<(), &'static str> {
    if pw.chars().count() < 8 { Err("비밀번호는 8자 이상으로 정해 주세요.") } else if pw.len() > 200 { Err("비밀번호가 너무 깁니다.") } else { Ok(()) }
}

fn from_row(r: &Row) -> rusqlite::Result<Account> {
    Ok(Account { id: r.get(0)?, name: r.get(1)?, role: r.get(2)?, status: r.get(3)?, temp: r.get(4)?, ver: r.get(5)?, pw: r.get(6)? })
}
const COLS: &str = "id,name,role,status,temp,ver,pw";
const DB_ERR: &str = "계정을 저장하지 못했습니다.";

impl Accounts {
    pub fn memory() -> Self {
        Self::init(Connection::open_in_memory().expect("메모리 DB")).expect("메모리 DB")
    }

    pub fn open(path: &Path) -> Result<Self, String> {
        if let Some(dir) = path.parent() {
            std::fs::create_dir_all(dir).map_err(|e| e.to_string())?;
        }
        // 비밀번호 해시와 서명 키가 들어 있으므로 이 컴퓨터의 같은 사용자만 읽게 한다
        #[cfg(unix)]
        {
            use std::os::unix::fs::{OpenOptionsExt, PermissionsExt};
            std::fs::OpenOptions::new().create(true).append(true).mode(0o600).open(path).map_err(|e| e.to_string())?;
            std::fs::set_permissions(path, std::fs::Permissions::from_mode(0o600)).map_err(|e| e.to_string())?;
        }
        Self::init(Connection::open(path).map_err(|e| e.to_string())?).map_err(|e| e.to_string())
    }

    fn init(c: Connection) -> rusqlite::Result<Self> {
        c.busy_timeout(std::time::Duration::from_secs(3))?;
        // 글 하나마다 디스크를 기다리지 않게 한다. 갑자기 꺼져도 파일은 깨지지 않는다
        c.execute_batch("PRAGMA journal_mode=WAL; PRAGMA synchronous=NORMAL;")?;
        c.execute_batch(SCHEMA)?;
        c.execute_batch(crate::records::SCHEMA)?;
        Ok(Self(Arc::new(Mutex::new(c))))
    }

    /// 같은 DB 파일의 수업 기록
    pub fn records(&self) -> crate::records::Records {
        crate::records::Records(self.0.clone())
    }

    fn db(&self) -> MutexGuard<'_, Connection> {
        self.0.lock().unwrap_or_else(|e| e.into_inner())
    }

    /// 로그인 서명 키. 처음 한 번 무작위로 만들어 저장한다.
    pub fn secret(&self) -> Vec<u8> {
        let c = self.db();
        c.execute("INSERT OR IGNORE INTO meta VALUES('secret',?1)", [random_bytes::<32>().to_vec()]).expect("서명 키를 저장하지 못했습니다");
        c.query_row("SELECT value FROM meta WHERE key='secret'", [], |r| r.get(0)).expect("서명 키를 읽지 못했습니다")
    }

    pub fn get(&self, id: &str) -> Option<Account> {
        self.db().query_row(&format!("SELECT {COLS} FROM accounts WHERE id=?1"), [id], from_row).optional().ok().flatten()
    }

    pub fn has_staff(&self) -> bool {
        self.db().query_row("SELECT EXISTS(SELECT 1 FROM accounts WHERE role<>'student')", [], |r| r.get(0)).unwrap_or(true)
    }

    pub fn pending(&self) -> i64 {
        self.db().query_row("SELECT COUNT(*) FROM accounts WHERE status='pending'", [], |r| r.get(0)).unwrap_or(0)
    }

    fn insert(&self, id: &str, name: &str, pw: &str, role: &str, status: &str, only_first_staff: bool) -> Result<(), &'static str> {
        let (id, (name, key)) = (clean_id(id)?, clean_name(name)?);
        let pw = hash(pw);
        let c = self.db();
        // 확인과 저장을 한 문장으로 해서, 동시에 두 번 눌러도 첫 강의자는 한 명만 만들어진다
        let sql = "INSERT INTO accounts(id,name,name_key,pw,role,status,created) SELECT ?1,?2,?3,?4,?5,?6,?7
                   WHERE NOT ?8 OR NOT EXISTS(SELECT 1 FROM accounts WHERE role<>'student')";
        match c.execute(sql, params![id, name, key, pw, role, status, chrono::Local::now().to_rfc3339(), only_first_staff]) {
            Ok(1) => Ok(()),
            Ok(_) => Err("강의자 계정이 이미 있습니다."),
            Err(e) if e.to_string().contains("name_key") => Err("같은 이름이 이미 있습니다. 이름 뒤에 숫자나 반을 붙여 주세요."),
            Err(e) if e.to_string().contains("accounts.id") => Err("이미 쓰고 있는 아이디입니다."),
            Err(_) => Err(DB_ERR),
        }
    }

    pub fn signup(&self, id: &str, name: &str, pw: &str) -> Result<(), &'static str> {
        check_password(pw)?;
        if self.pending() >= MAX_PENDING {
            return Err("승인을 기다리는 사람이 너무 많습니다. 강의자에게 알려 주세요.");
        }
        self.insert(id, name, pw, "student", "pending", false)
    }

    /// 첫 강의자 계정. 강의자가 한 명도 없을 때만 된다.
    pub fn setup(&self, id: &str, name: &str, pw: &str) -> Result<(), &'static str> {
        check_password(pw)?;
        self.insert(id, name, pw, "teacher", "active", true)
    }

    /// 환경변수로 정한 강의자·관리자. 이미 있으면 비밀번호와 권한을 맞춘다.
    pub fn ensure_staff(&self, id: &str, pw: &str, role: &str) -> Result<(), &'static str> {
        let id = clean_id(id)?;
        match self.get(&id) {
            None => self.insert(&id, &id, pw, role, "active", false),
            Some(a) if a.role == role && a.status == "active" && !a.temp && matches(pw, &a.pw) => Ok(()),
            Some(_) => self
                .db()
                .execute("UPDATE accounts SET pw=?2,role=?3,status='active',temp=0,ver=ver+1 WHERE id=?1", params![id, hash(pw), role])
                .map(|_| ())
                .map_err(|_| DB_ERR),
        }
    }

    /// 아이디·비밀번호 확인. 없는 아이디도 같은 시간이 걸리게 해서 아이디가 있는지 알아내지 못하게 한다.
    pub fn check(&self, id: &str, pw: &str) -> Option<Account> {
        let found = clean_id(id).ok().and_then(|id| self.get(&id));
        match found {
            Some(a) => matches(pw, &a.pw).then_some(a),
            None => {
                derive(pw, b"no-such-account!");
                None
            }
        }
    }

    pub fn set_password(&self, a: &Account, new: &str) -> Result<Account, &'static str> {
        check_password(new)?;
        if matches(new, &a.pw) {
            return Err("지금과 다른 비밀번호로 정해 주세요.");
        }
        let n = self
            .db()
            .execute("UPDATE accounts SET pw=?2,temp=0,ver=ver+1 WHERE id=?1 AND ver=?3 AND status='active'", params![a.id, hash(new), a.ver])
            .map_err(|_| DB_ERR)?;
        if n == 1 { self.get(&a.id).ok_or(DB_ERR) } else { Err("다시 로그인해 주세요.") }
    }

    /// 수강생 관리: approve / reject / block / unblock / reset. reset은 임시 비밀번호를 돌려준다. 강의자 계정에는 쓸 수 없다.
    pub fn manage(&self, id: &str, action: &str) -> Result<Option<String>, &'static str> {
        let run = |sql: &str| self.db().execute(sql, [id]).map_err(|_| DB_ERR);
        let mut temp = None;
        let n = match action {
            "approve" => run("UPDATE accounts SET status='active' WHERE id=?1 AND role='student' AND status='pending'")?,
            "reject" => run("DELETE FROM accounts WHERE id=?1 AND role='student' AND status='pending'")?,
            "block" => run("UPDATE accounts SET status='blocked',ver=ver+1 WHERE id=?1 AND role='student' AND status='active'")?,
            "unblock" => run("UPDATE accounts SET status='active' WHERE id=?1 AND role='student' AND status='blocked'")?,
            "reset" => {
                // 헷갈리는 글자(0·o, 1·l·i)를 뺀 32자에서 고른다
                let pw: String = random_bytes::<10>().iter().map(|b| b"abcdefghjkmnpqrstuvwxyz23456789x"[(b % 32) as usize] as char).collect();
                let n = self
                    .db()
                    .execute("UPDATE accounts SET pw=?2,temp=1,ver=ver+1 WHERE id=?1 AND role='student' AND status='active'", params![id, hash(&pw)])
                    .map_err(|_| DB_ERR)?;
                temp = Some(pw);
                n
            }
            _ => return Err("알 수 없는 동작입니다."),
        };
        if n == 1 { Ok(temp) } else { Err("이미 처리되었거나 없는 계정입니다.") }
    }

    /// 수강생 목록(비밀번호 해시는 내보내지 않는다). 승인 대기가 먼저.
    pub fn list(&self) -> Vec<Value> {
        let c = self.db();
        let Ok(mut q) = c.prepare("SELECT id,name,status,created,temp FROM accounts WHERE role='student' ORDER BY status<>'pending',name") else { return vec![] };
        let rows = q.query_map([], |r| {
            Ok(json!({"id": r.get::<_, String>(0)?, "name": r.get::<_, String>(1)?, "status": r.get::<_, String>(2)?,
                      "created": r.get::<_, String>(3)?, "temp": r.get::<_, bool>(4)?}))
        });
        rows.map(|r| r.flatten().collect()).unwrap_or_default()
    }

    /// 강의자가 비밀번호를 잊었을 때: 강의자 계정을 지워 첫 설정을 다시 하게 한다(수강생 계정은 그대로).
    pub fn remove_staff(&self) {
        let _ = self.db().execute("DELETE FROM accounts WHERE role<>'student'", []);
    }

    /// 시험용: 비밀번호 규칙 없이 바로 쓸 수 있는 계정을 만든다.
    #[doc(hidden)]
    pub fn seed(&self, id: &str, pw: &str, role: &str) {
        let _ = self.insert(id, id, pw, role, "active", false);
    }
}
