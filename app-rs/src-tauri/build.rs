fn main() {
    // 여기 적은 기능은 capabilities에서 허락한 창만 부를 수 있다
    let app = tauri_build::AppManifest::new().commands(&["open_server"]);
    tauri_build::try_build(tauri_build::Attributes::new().app_manifest(app)).expect("앱 설정을 확인하세요");
}
