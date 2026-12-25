# 강의도구 서버 API·메시지 규약

서버는 **Rust(axum)** 한 벌이다(`server-rs/`). 영상은 MediaMTX(WebRTC), 상호작용 데이터는 WebSocket이 맡는다.
이 문서는 서버가 주고받는 API와 메시지 규약을 설명한다. 코드 구조와 실행 방법은 [../server-rs/README.md](../server-rs/README.md),
개발 기록은 [devlog.md](devlog.md), 이전 파이썬 서버는 [legacy.md](legacy.md)를 본다.

## 구성

```text
server-rs/            # Rust 서버 (코드, 테스트)
server/
├── mediamtx.yml      # MediaMTX 설정(외부 HTTP 인증 → /api/mediamtx/auth)
├── data/lecture.db   # 계정과 수업 기록(SQLite)
└── recordings/ ...   # 실행 중 생기는 파일(녹화, 첨부, 웹훅 설정)
web/                  # 브라우저 화면 (index.html 강사/수강생 공용, replay.html 다시보기). Rust 서버가 빌드 때 포함
```

## 실행

```bash
cargo run --release --manifest-path server-rs/Cargo.toml   # http://localhost:8765 (프로젝트 루트에서)
mediamtx server/mediamtx.yml                                 # 별도 터미널 (brew install mediamtx)
cargo test --manifest-path server-rs/Cargo.toml
```

> `mediamtx.yml`의 `authHTTPAddress` 포트는 서버 포트(`PORT`, 기본 8765)와 같아야 한다. 포트를 바꾸면 둘 다 수정.
> 화면(`web/`)을 고친 뒤에는 서버를 다시 빌드해야 반영된다.

- 계정: 첫 접속 때 서버 PC에서 강의자 계정을 만든다. 수강생은 가입 후 강의자 승인. 아래 "계정과 로그인" 참고.
- 강사 송출: 페이지 상단의 **📷 카메라 / 🖥 화면 공유 / 🪟 창 공유** 버튼 (`getUserMedia`/`getDisplayMedia` → WHIP → MediaMTX). 수강생은 읽기 전용 시청. macOS는 브라우저에 화면 기록 권한 필요.
- 방은 서버가 살아있는 한 유지된다. 새 입장자는 이전 채팅 기록(최대 200개, DM은 당사자만)을 STATE로 받고, 서버 재시작 후엔 DB에서 복원한다.

## 메시지 규약 `{type, payload}`

| type | 보내는 쪽 | 설명 |
|---|---|---|
| DRAW / CLEAR | 강사(DRAW는 허용된 수강생도) | 정규화 좌표(0~1) 판서, 전원에게 전달. DRAW에는 그린 사람 `by`가 메시지 바깥쪽에 붙어, 여러 명이 동시에 그려도 획이 섞이지 않는다 |
| MOVE | 강사 | 판서 개체(글씨·도형·아이콘·펜 획)를 `{oid, dx, dy}`만큼 이동(화면 비율, -1~1). 서버가 TEXT/SHAPE/ICON/DRAW(펜)에 붙여 주는 `oid`로 개체를 가리키며, 보관 중인 판서도 옮겨서 늦게 입장한 사람은 옮겨진 위치를 받는다. 지우개 획에는 `oid`가 없어 옮길 수 없다 |
| SNIPPET | 강사 | 코드 블록 + 복사 버튼 |
| QUIZ_START / QUIZ_END | 강사 | OX 퀴즈 발행/종료 |
| QUIZ_ANSWER | 수강생 | 선택 인덱스, 집계는 강사에게만 QUIZ_RESULT |
| SURVEY_START / SURVEY_END | 강사 | 설문 발행/종료 (익명 옵션), 전원에게 실시간 SURVEY_RESULT 집계 |
| SURVEY_ANSWER | 수강생 | 선택 인덱스. 실명 설문이면 투표 명단을 강사에게만 SURVEY_VOTERS |
| QUESTION / QUESTION_DONE | 수강생 / 강사 | 질문 큐, 답변 완료 체크 |
| CHAT | 모두 | 채팅 메시지 `{name, text}` (500자 제한), 녹화·채팅 로그에 포함 |
| DM | 모두 | 귓속말 `{to, text}` — 발신자·수신자에게만 전달, 채팅 로그에 포함 |
| MEMBERS | 서버 | 입장/퇴장 시 접속자 명단. 한 사람은 한 줄이고, 컴퓨터가 두 대 이상이면 `screens` |
| MY_ANSWER | 서버 | `{kind: quiz/survey, choice}` 내가 다른 화면에서 고른 답. 입장할 때는 STATE의 `myQuiz`·`mySurvey` |
| HAND | 수강생 | 손들기(강사에게만) |
| PEN_REQUEST / PEN_END | 수강생 | 판서 허용 요청 / 요청 취소·판서 끝내기 |
| PEN_GRANT / PEN_DENY / PEN_REVOKE | 강사 | `{name}` 수강생 판서 허용(요청이 없어도 가능, 여러 명 가능) / 거절 / 회수. 허용된 수강생은 DRAW·TEXT·SHAPE·ICON·MOVE를 보낼 수 있고 CLEAR·BOARD_BG는 못 보낸다 |
| PEN_STATE | 서버 | `{drawers, requests, requested}`. 요청 목록(`requests`)은 강사에게만 채워 보낸다. STATE의 `pen`도 같은 모양 |
| REC_START / REC_STOP | 강사 | 상호작용 녹화 시작/종료, 전원에게 REC_STATE 알림. 녹화 중이면 `rec: {file, wall, elapsed}`(기록 파일, 시작 시각, 지난 ms)를 함께 보낸다. 시작할 때 이미 있던 판서·배경은 0초에 기록한다 |

### 계정과 로그인

계정은 SQLite 파일(`DATA_DIR/lecture.db`, 기본 `server/data/`)에 저장한다. 비밀번호는 Argon2id 해시, 파일 권한은 600.

| 경로 | 권한 | 설명 |
|---|---|---|
| `GET /api/setup` | 누구나 | `{needed, here}` 강의자가 아직 없는지, 서버 PC에서 연 화면인지 |
| `POST /api/setup` `{id, name, password}` | 서버 PC(localhost) | 첫 강의자 만들기. 강의자가 이미 있으면 거절 |
| `POST /api/signup` `{id, name, password}` | 누구나 | 가입 신청(승인 대기). 접속 중인 강의자에게 `ACCOUNTS {pending}` |
| `POST /api/login` `{id, password, newPassword?}` | 누구나 | `{token, role, name, id}`. 실패 `code`: `pending`(승인 대기), `blocked`(정지), `change`(임시 비밀번호: `newPassword` 필요). 5회 실패하면 1분 동안 429 |
| `GET /api/me?token=` | 로그인 | `{id, name, role}` |
| `GET /api/accounts?token=` | 강의자 | 수강생 계정 목록 |
| `POST /api/accounts/{id}?token=` `{action}` | 강의자 | `approve` / `reject` / `block` / `unblock` / `reset`(임시 비밀번호 `password`를 돌려줌) |
| `GET /api/recordings?token=&room=` | 로그인 | 녹화 목록. 수강생은 `room`이 꼭 있어야 하고 그 강의실 것만 받는다 |

- 토큰은 `{id, ver, exp}`에 서명한 값이고, 이름·권한은 쓸 때마다 DB에서 읽는다. 정지·초기화·비밀번호 변경은 `ver`를 올려 이전 토큰을 모두 무효로 만들고, 열려 있던 연결에는 `KICKED`를 보낸 뒤 닫는다.
- 송출 서버에 주는 토큰은 계정이 아니라 한 강의실의 실시간 영상 읽기 전용이다.
- 환경변수 `TEACHER_PASSWORD` / `ADMIN_PASSWORD` / `TEACHER_ACCOUNTS`를 정하면 켤 때 그 강의자 계정을 맞춘다(8자 이상). `RESET_STAFF=1`은 강의자 계정만 지워 첫 설정을 다시 하게 한다.

### 수강생 화면 공유

- 수강생 `SHARE_REQUEST` → 강의자 `SHARE_GRANT {name}`(요청한 사람만, 한 번에 한 명) 또는 `SHARE_DENY {name}`. 끝내기는 발표자 `SHARE_END` 또는 강의자 `SHARE_STOP`, 요청 취소는 `SHARE_CANCEL`.
- 서버는 상태가 바뀔 때마다 `SHARE_STATE {presenter, requests, requested}`를 보낸다(`requests`는 강의자에게만, 수강생은 자기 요청 여부 `requested`만). 입장 시 `STATE.share`로도 전달.
- 영상 경로는 `{방}__share`. MediaMTX 인증 훅이 이 경로의 publish를 **지금 발표자인 그 수강생**에게만 허용하고, 강의 영상 경로(`{방}`)는 강의자 전용으로 유지한다. 발표자가 나가면 상태가 정리된다.
- 한계: 허용이 취소돼도 이미 연결된 송출을 서버가 끊지는 못한다(화면이 중지 신호를 받아 스스로 끊는다). 강제 종료는 MediaMTX API 연동이 필요하다.

### 수강생 듀얼 화면과 클립보드

`dual.rs`. 화면은 브라우저마다 만든 컴퓨터 번호를 `/ws/{방}?token=&dev=`로 보낸다(영문·숫자 8~64자). 같은 계정이 서로 다른 번호 두 개로 들어오면 역할을 나눈다. 강의자는 나누지 않는다.

- 서버 → `DUAL {screens, role, off}`. `role`은 `video`(먼저 온 컴퓨터) / `chat`(두 번째) / 빈 글자(나누지 않음, 세 번째부터). 새로고침해도 번호로 역할을 되찾는다.
- 수강생 → `DUAL_SWAP`(서로 바꾸기), `DUAL_OFF {off}`(나누지 않기), `CLIP_CLEAR`(클립보드 비우기). 녹화에 남기지 않는다.
- `POST /api/clip/{방}?token=&dev=` — 본문은 글(`text/plain`, 10만 자) 또는 이미지(PNG·JPG·GIF·WebP, 10MB). 같은 계정의 화면에만 `CLIP {clip:{id, dev, at, mime, size, text?}, keep:[id]}`를 보낸다.
- `GET /api/clip/{방}/{id}?token=` — 내용 받기(본인만). 목록 전체는 `CLIPS {clips}`로 온다.
- 메모리에만 두고 사람마다 마지막 5개(합계 20MB)까지 남긴다. 그 사람의 컴퓨터가 모두 나가면 지운다.

### 채팅 파일 첨부

- `POST /api/upload/{room}?token=&name=파일이름` — 본문이 파일 바이트. 방에 입장해 있는 사람만 올릴 수 있고(20MB 이하, 실행 파일 형식 거부), 성공하면 방 전원에게 `CHAT`(`payload.file = {id, name, size}`)이 간다. 파일은 `server/uploads/{room}/{id}/{이름}`(환경변수 `UPLOAD_DIR`)에 저장된다.
- `GET /api/files/{room}/{id}/{이름}?token=` — 내려받기(항상 attachment, `nosniff`). 이미지(png/jpg/gif/webp)만 `&inline=1`로 화면에 직접 표시한다.
- 첨부 기록도 채팅 로그에 `file`로 남아 재입장·재시작 후에 복원된다. 파일은 자동 삭제되지 않는다(보관 기간 정책은 로드맵 단계 5).

채팅은 녹화 여부와 무관하게 DB에 저장되며, `GET /api/chatlog/{room}?token=`으로 강사만 JSONL로 받을 수 있다.

### 수업 기록

`records.rs`. 계정과 같은 DB에 `lessons`·`visits`(출석)·`messages`·`questions`·`polls`·`recordings`·`files`를 둔다. 시각은 1970년부터의 ms.
첫 강의자가 들어오면 수업이 시작되고 마지막 강의자가 나가면 끝난다(10분 안에 돌아오면 이어 쓴다). 서버가 갑자기 꺼지면 마지막으로 살아 있던 시각(30초 간격)에 끝난 것으로 정리한다.
예전 `chatlogs/*/chat.jsonl`, `polls.jsonl`과 녹화 목록은 켤 때 강의실마다 한 번 복사한다(원본 유지).

| 경로 (모두 강의자만) | 설명 |
|---|---|
| `GET /api/lessons/{room}` | `{lessons:[{id, started, ended, students, polls, questions}], old}`. `old`는 수업을 나누기 전 퀴즈·설문 수 |
| `GET /api/lessons/{room}/{id}` | `{attendance, polls, questions}`. `id`가 0이면 수업을 나누기 전의 퀴즈·설문 |
| `GET /api/attendance/{room}` | 모든 수업의 출석. 한 사람이 여러 창으로 들어와도 겹친 시간은 한 번만 센다 |

### 디스코드 → 강의실

`discord.rs`. 봇 토큰 하나로 디스코드 Gateway(v10)에 연결해 두고, 이어 둔 채널의 `MESSAGE_CREATE`를 강의실 `CHAT`으로 보낸다. 이때 payload에 `via:"discord"`와 첨부 링크 `links:[{name, url}]`가 붙는다.
웹훅(`webhook_id`)·봇이 쓴 글은 버리고, 가져온 글은 채팅 웹훅으로 다시 내보내지 않는다.

- `GET /api/discord/{room}?token=` — `{hasToken, state, detail, bot, channels, channel}`(강의자만). `state`: `off` / `connecting` / `ok` / `error`. 토큰은 돌려주지 않는다.
- `POST /api/discord/{room}?token=` `{token?, channel?}` — 봇 토큰 저장(빈 글자면 삭제), 이 강의실의 채널 연결(빈 글자면 해제)

### 채팅 웹훅

방의 **공개 채팅**(DM 제외)을 외부 주소로 POST한다. Discord·Slack 같은 알림 연동용.

- `GET /api/webhook/{room}?token=` — 현재 설정 조회(강의자만). `{url, format}`
- `POST /api/webhook/{room}?token=` `{url, format}` — 설정(강의자만). `url`을 비우면 해제. `format`: `json`(기본) / `discord`(`{content}`) / `slack`(`{text}`)
- 설정은 `server/chatlogs/{room}/webhook.json`에 저장돼 서버 재시작 후 첫 입장 때 복원된다.
- 발송되는 본문(json 형식): `{type:"chat", room, ts, name, text}` + 첨부가 있으면 `file:{id,name,size}`. discord/slack 형식은 `**이름**: 내용` 한 줄.
- 발송은 비동기(5초 제한)이며 실패해도 무시한다. 웹훅 주소는 http(s)만 허용. 강의자가 임의 주소를 넣을 수 있으므로 내부망 주소 노출에 주의(SSRF 성격).

강사 전용 메시지를 수강생이 보내면 ERROR로 거부한다. 늦게 입장하면 STATE로 현재 퀴즈·질문을 받는다.

### YouTube 재송출 (송출 서버)

강의 서버가 송출 서버(`restream-rs/`)를 라이브러리로 품고 `127.0.0.1`의 빈 포트에서 함께 켠다(비밀키는 켤 때마다 무작위). `RESTREAM_URL`과 `RESTREAM_SECRET`을 정하면 대신 그 주소의 송출 서버를 쓴다.

```text
강사 화면 → POST /api/youtube/start (강의 서버) → POST /api/restream/start (송출 서버)
                                                  └ ffmpeg: rtsp://127.0.0.1:8554/{방}?token=... → rtmps://a.rtmps.youtube.com/live2/{키}
```

- `GET /api/youtube/status?token=` — `{enabled, ffmpeg, os, saved, streams:{방:{running, live, since, lastError}}}`(강의자만). `ffmpeg`는 설치 여부, `saved`는 내 키를 저장했는지, `live`는 실제로 나가고 있는지.
- `POST /api/youtube/start?token=` `{room, streamKey?, remember?}` — 송출 시작. 키가 비면 저장한 키를 쓴다. MediaMTX 읽기용 토큰(그 강의실 영상 전용)을 발급해 넘긴다.
- `POST /api/youtube/stop?token=` `{room}` — 송출 중지. `POST /api/youtube/forget?token=` — 저장한 내 키 삭제.
- 환경변수: `FFMPEG`(실행 파일 경로), `SRC_RTSP`(기본 `rtsp://127.0.0.1:8554`), `RESTREAM_URL`·`RESTREAM_SECRET`(다른 컴퓨터의 송출 서버).
- 주의: `lastError`에는 스트림 키와 토큰을 넣지 않는다. YouTube는 지연이 수십 초라 시청 전용이다.

## 한계 / 다음 단계

- 진행 중인 퀴즈·판서는 메모리에 있어 서버를 다시 켜면 사라진다. 서버를 여러 대로 늘리려면 방 상태를 공유하는 방법이 필요하다.
- HTTPS가 없다. 다른 PC에서는 카메라·화면 공유를 시작할 수 없다. 할 일은 [roadmap.md](roadmap.md)에 있다.

## 녹화

두 가지를 따로 저장하고 다시보기에서 합친다.

1. **영상**: MediaMTX가 송출 시작과 동시에 자동 저장한다 (`mediamtx.yml`의 `record`, fmp4, 1시간 단위 분할, 30일 후 삭제).
   다시보기 재생 서버는 포트 9996 (`playback`).
2. **상호작용**: 강사가 화면의 `● 녹화 시작`을 누르면 서버가 판서·코드 스니펫·퀴즈·질문을
   `server/recordings/<방>/<날짜-시간>.jsonl`에 `{t(ms), type, payload, by}`로 기록한다. 강사가 모두 나가면 자동으로 닫힌다.

**다시보기**: `/replay`에서 녹화를 고르면 같은 시각의 영상을 재생 서버에서 찾아 자동으로 맞추고, 재생 시간에 따라 판서를 다시 그린다.
기록에 남긴 시작 시각(`wall`)과 영상 조각의 시작 시각을 비교해 맞춘다. 그 시각에 저장된 영상이 없으면 판서만 보인다.

API: `GET /api/recordings`, `GET /api/recordings/{방}/{파일}`(로그인한 사용자). 방 이름은 영문·숫자·`-_`만 녹화할 수 있다.

녹화 파일은 개인정보(수강생 이름, 질문)를 포함하므로 보관 기간과 접근 권한을 정해야 한다.
