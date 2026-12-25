use restream_server::{Config, build_app};
use serde_json::{Value, json};
use std::io::Write;

fn cfg(secret: &str) -> Config {
    Config { secret: secret.into(), src_rtsp: "rtsp://127.0.0.1:8554".into(), ffmpeg: "ffmpeg".into() }
}

async fn serve(cfg: Config) -> String {
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = format!("http://{}", listener.local_addr().unwrap());
    tokio::spawn(async move {
        axum::serve(listener, build_app(cfg)).await.ok();
    });
    addr
}

fn authed(req: reqwest::RequestBuilder, secret: &str) -> reqwest::RequestBuilder {
    req.bearer_auth(secret)
}

#[tokio::test]
async fn requires_secret() {
    let base = serve(cfg("s3cret")).await;
    let c = reqwest::Client::new();
    let no_auth = c.get(format!("{base}/api/restream/status")).send().await.unwrap();
    assert_eq!(no_auth.status(), 401);
    let wrong = authed(c.get(format!("{base}/api/restream/status")), "bad").send().await.unwrap();
    assert_eq!(wrong.status(), 401);
    let ok = authed(c.get(format!("{base}/api/restream/status")), "s3cret").send().await.unwrap();
    assert_eq!(ok.status(), 200);
}

#[tokio::test]
async fn validates_body() {
    let base = serve(cfg("k")).await;
    let c = reqwest::Client::new();
    let post = |b: Value| authed(c.post(format!("{base}/api/restream/start")), "k").json(&b);
    for body in [
        json!({"room": "a/b", "dest": "rtmp://x/live", "token": "t"}),
        json!({"room": "r1", "dest": "http://x", "token": "t"}),
        json!({"room": "r1", "dest": "rtmp://a rt", "token": "t"}),
        json!({"room": "r1", "dest": "rtmp://x/live", "token": ""}),
    ] {
        assert_eq!(post(body).send().await.unwrap().status(), 400);
    }
}

/// 오래 도는 가짜 ffmpeg(실행만 확인하면 되는 셸 스크립트)
fn fake_ffmpeg_sleep(dir: &tempfile::TempDir) -> String {
    let path = dir.path().join("fake-ffmpeg");
    let mut f = std::fs::File::create(&path).unwrap();
    writeln!(f, "#!/bin/sh\nsleep 30").unwrap();
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o755)).unwrap();
    }
    path.to_str().unwrap().to_string()
}

#[tokio::test]
async fn start_status_stop() {
    let dir = tempfile::tempdir().unwrap();
    let mut c = cfg("k");
    c.ffmpeg = fake_ffmpeg_sleep(&dir);
    let base = serve(c).await;
    let client = reqwest::Client::new();

    let r = authed(client.post(format!("{base}/api/restream/start")), "k")
        .json(&json!({"room": "r1", "dest": "rtmp://a.rtmp.youtube.com/live2/key", "token": "t.tok"}))
        .send()
        .await
        .unwrap();
    assert_eq!(r.status(), 200);

    // 이미 송출 중이면 409
    let again = authed(client.post(format!("{base}/api/restream/start")), "k")
        .json(&json!({"room": "r1", "dest": "rtmp://x/live", "token": "t"}))
        .send()
        .await
        .unwrap();
    assert_eq!(again.status(), 409);

    let st: Value = authed(client.get(format!("{base}/api/restream/status")), "k").send().await.unwrap().json().await.unwrap();
    assert_eq!(st["streams"]["r1"]["running"], true, "{st}");
    assert!(st["streams"]["r1"].get("dest").is_none(), "상태에 스트림 키가 들어가면 안 됨");

    let r = authed(client.post(format!("{base}/api/restream/stop")), "k").json(&json!({"room": "r1"})).send().await.unwrap();
    assert_eq!(r.status(), 200);
    let st: Value = authed(client.get(format!("{base}/api/restream/status")), "k").send().await.unwrap().json().await.unwrap();
    assert!(st["streams"].get("r1").is_none(), "{st}");
}

#[tokio::test]
async fn dead_ffmpeg_marks_stopped() {
    // 바로 끝나는 ffmpeg → 재시도 후 running=false + lastError 기록
    let mut c = cfg("k");
    c.ffmpeg = "/usr/bin/true".into();
    let base = serve(c).await;
    let client = reqwest::Client::new();
    authed(client.post(format!("{base}/api/restream/start")), "k")
        .json(&json!({"room": "r9", "dest": "rtmp://x/live", "token": "t"}))
        .send()
        .await
        .unwrap();
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(15);
    loop {
        let st: Value = authed(client.get(format!("{base}/api/restream/status")), "k").send().await.unwrap().json().await.unwrap();
        if st["streams"]["r9"]["running"] == false {
            assert!(st["streams"]["r9"]["lastError"].is_string(), "{st}");
            return;
        }
        assert!(std::time::Instant::now() < deadline, "ffmpeg 재시도가 끝나지 않음: {st}");
        tokio::time::sleep(std::time::Duration::from_millis(300)).await;
    }
}
