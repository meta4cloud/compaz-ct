use restream_server::{Config, build_app};

#[tokio::main]
async fn main() {
    let cfg = Config::from_env();
    if cfg.secret.is_empty() {
        eprintln!("RESTREAM_SECRET 환경변수가 필요합니다(강의 서버와 같은 값).");
        std::process::exit(1);
    }
    let addr = std::env::var("LISTEN").unwrap_or_else(|_| "0.0.0.0:8790".into());
    let listener = tokio::net::TcpListener::bind(&addr)
        .await
        .unwrap_or_else(|e| panic!("{addr} 에 바인딩할 수 없습니다: {e}"));
    println!("송출 서버: http://{addr}  (원본: {})", cfg.src_rtsp);
    axum::serve(listener, build_app(cfg)).await.expect("서버 오류");
}
