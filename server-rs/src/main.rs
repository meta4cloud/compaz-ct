use lecture_server::{accounts::random_bytes, build_app, config::Config};

#[tokio::main]
async fn main() {
    let host = std::env::var("HOST").unwrap_or_else(|_| "127.0.0.1".into());
    let port = std::env::var("PORT").unwrap_or_else(|_| "8765".into());
    let addr = format!("{host}:{port}");
    let mut cfg = Config::from_env();
    if let Err(e) = cfg.open_db() {
        panic!("계정 DB를 열 수 없습니다: {e}");
    }
    let listener = tokio::net::TcpListener::bind(&addr)
        .await
        .unwrap_or_else(|e| panic!("{addr} 에 바인딩할 수 없습니다: {e}"));
    println!("강의도구 서버: http://{addr}");
    if !cfg.accounts.has_staff() {
        println!("강의자 계정이 없습니다. 이 컴퓨터에서 http://localhost:{port} 로 접속해 만드세요.");
    }
    if cfg.restream_url.is_none() {
        embed_restream(&mut cfg).await;
    }
    // 접속한 주소를 알아야 "서버 PC에서만" 되는 기능을 가릴 수 있다
    let app = build_app(cfg).into_make_service_with_connect_info::<std::net::SocketAddr>();
    tokio::select! {
        r = axum::serve(listener, app) => r.expect("서버 오류"),
        _ = stop_signal() => println!("서버를 끕니다."), // 여기서 돌아가야 송출 중인 ffmpeg도 함께 끝난다
    }
}

/// YouTube 송출 서버를 이 프로그램 안에서 함께 켠다. 이 컴퓨터에서만, 켤 때마다 새로 만드는 비밀키로 접속된다.
/// 다른 컴퓨터의 송출 서버를 쓰려면 RESTREAM_URL과 RESTREAM_SECRET을 정한다.
async fn embed_restream(cfg: &mut Config) {
    let mut rs = restream_server::Config::from_env();
    rs.secret = random_bytes::<32>().iter().map(|b| format!("{b:02x}")).collect();
    let bound = async {
        let l = tokio::net::TcpListener::bind("127.0.0.1:0").await?;
        let a = l.local_addr()?;
        std::io::Result::Ok((l, a))
    };
    match bound.await {
        Ok((listener, addr)) => {
            cfg.restream_url = Some(format!("http://{addr}"));
            cfg.restream_secret = rs.secret.clone();
            tokio::spawn(async move { axum::serve(listener, restream_server::build_app(rs)).await });
        }
        Err(e) => eprintln!("YouTube 송출을 준비하지 못했습니다: {e}"),
    }
}

async fn stop_signal() {
    #[cfg(unix)]
    {
        let mut term = tokio::signal::unix::signal(tokio::signal::unix::SignalKind::terminate()).expect("종료 신호");
        tokio::select! { _ = term.recv() => {}, _ = tokio::signal::ctrl_c() => {} }
    }
    #[cfg(not(unix))]
    let _ = tokio::signal::ctrl_c().await;
}
