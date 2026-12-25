# 송출 서버 (restream-rs)

강의 서버의 MediaMTX 영상을 **ffmpeg로 끌어와 YouTube Live 등 RTMP로 재송출**하는 작은 서비스.
전체 설정·사용 절차는 [docs/manual.md](../docs/manual.md) 7장을 본다.
평소에는 강의 서버가 이 코드를 품고 함께 켜므로 따로 실행하지 않아도 된다. 아래는 다른 컴퓨터에서 따로 켤 때의 설명이다.
강의 서버(`server-rs/`)와 분리해 두는 이유: 영상 트랜스코딩 부하를 다른 PC/클라우드로 옮기고,
이 서버가 죽어도 수업(판서·시청)에는 영향이 없게 하기 위해서다.

## 동작

```text
POST /api/restream/start {room, dest, token}
  → ffmpeg -rtsp_transport tcp -i {SRC_RTSP}/{room}?token=... -c:v libx264 -c:a aac -f flv {dest}
```

- `dest`는 `rtmp://` 또는 `rtmps://`로 시작하는 전체 주소(강의 서버가 `rtmps://a.rtmps.youtube.com/live2/{스트림키}`를 만들어 준다).
- 원본 토큰은 강의 서버가 발급한 읽기 전용 토큰(12시간). MediaMTX가 `?token=` 쿼리를 `/api/mediamtx/auth`로 넘겨 검증한다.
- ffmpeg가 빨리 죽으면(10초 이내) 최대 3번(한 번이라도 5초 넘게 나갔으면 30번)까지 다시 띄우고 그 이상이면 멈춘다. 상태는 `/api/restream/status`에서 본다.
- 비디오는 항상 H.264로 다시 인코딩한다(Opus→AAC, 임의 WebRTC 코덱 대응). 트랜스코딩 CPU는 이 서버가 부담한다.

## 실행

```bash
# ffmpeg 설치 필요 (brew install ffmpeg / apt install ffmpeg)
export RESTREAM_SECRET=강의서버와-같은-비밀키     # 필수
export SRC_RTSP=rtsp://강의서버주소:8554          # 강의 서버의 MediaMTX
cargo run --release --manifest-path restream-rs/Cargo.toml   # LISTEN 기본 0.0.0.0:8790
cargo test --manifest-path restream-rs/Cargo.toml
```

강의 서버에는 `RESTREAM_URL=http://이서버:8790` 와 같은 `RESTREAM_SECRET`을 설정한다.
환경변수 `FFMPEG`로 ffmpeg 경로를 바꿀 수 있다.

## API (모두 `Authorization: Bearer {RESTREAM_SECRET}` 필요)

| 경로 | 본문 | 설명 |
|---|---|---|
| `POST /api/restream/start` | `{room, dest, token}` | 송출 시작. 진행 중이면 409. 입력값 검증 후 ffmpeg 실행 |
| `POST /api/restream/stop` | `{room}` | 송출 중지 |
| `GET /api/restream/status` | — | `{ffmpeg, os, streams: {room: {running, live, since, lastError}}}`. dest(스트림 키)는 상태에 넣지 않는다 |

## 네트워크

- 이 서버 → 강의 서버 MediaMTX **8554/tcp** (RTSP)로 닿아야 한다. 방화벽·보안 그룹에서 열어 준다.
- 강의 서버 → 이 서버 **8790/tcp**로 API를 호출한다.
- 두 서버 사이가 공용망이면 HTTPS(리버스 프록시)나 VPN을 권장한다. Bearer 비밀키와 스트림 키가 본문으로 오간다.
