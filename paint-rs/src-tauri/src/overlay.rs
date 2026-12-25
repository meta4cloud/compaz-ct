//! 투명 그림판: 고른 모니터 위에 투명한 창을 띄워, 다른 프로그램 화면 위에 바로 그린다.
//! 그리기 모드에서는 마우스를 이 창이 받고, 클릭 모드에서는 마우스가 아래 프로그램으로 그대로 통과한다.
//! 클릭 모드에서는 창 안의 버튼도 누를 수 없으므로, 어느 프로그램을 쓰고 있든 듣는 전역 단축키로 되돌린다.

use serde::Serialize;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use tauri::{AppHandle, Emitter, Manager, Monitor, WebviewUrl, WebviewWindow, WebviewWindowBuilder};
use tauri_plugin_global_shortcut::{GlobalShortcutExt, ShortcutState};

pub const LABEL: &str = "overlay";
/// 그리기 ↔ 클릭 모드 전환, 투명 그림판 끝내기 (Mac은 Cmd, Windows는 Ctrl)
const KEY_TOGGLE: &str = "CommandOrControl+Shift+D";
const KEY_CLOSE: &str = "CommandOrControl+Shift+X";

/// 지금 그리기 모드인지
#[derive(Default)]
pub struct DrawMode(AtomicBool);

/// 지금 투명 그림판이 있는 모니터 번호
static MONITOR: AtomicUsize = AtomicUsize::new(0);
/// 본 창을 한 번이라도 띄웠는지. 최소화하거나 숨긴 창도 "안 보임"으로 나오므로 보이는지로 판단하면 작업 중인 앱이 꺼질 수 있다.
static MAIN_SHOWN: AtomicBool = AtomicBool::new(false);

#[derive(Serialize, Debug)]
pub struct MonitorInfo {
    pub index: usize,
    pub name: String,
    pub width: u32,
    pub height: u32,
    pub primary: bool,
    /// 모니터 배치 그림용 자리
    pub x: f64,
    pub y: f64,
    pub w: f64,
    pub h: f64,
    /// 투명 그림판이 떠 있는(없으면 마우스가 있는) 모니터
    pub current: bool,
}

fn err(e: impl std::fmt::Display) -> String {
    e.to_string()
}

pub fn monitors(app: &AppHandle) -> Result<Vec<MonitorInfo>, String> {
    let primary = app.primary_monitor().map_err(err)?.map(|m| *m.position());
    let current = if app.get_webview_window(LABEL).is_some() { MONITOR.load(Ordering::SeqCst) } else { monitor_at_cursor(app) };
    Ok(app
        .available_monitors()
        .map_err(err)?
        .iter()
        .enumerate()
        .map(|(index, m)| (index, m, area(m)))
        .map(|(index, m, (x, y, w, h))| MonitorInfo {
            index,
            name: m.name().cloned().unwrap_or_default(),
            width: m.size().width,
            height: m.size().height,
            primary: Some(*m.position()) == primary,
            x,
            y,
            w,
            h,
            current: index == current,
        })
        .collect())
}

/// 창을 모니터에 꽉 차게 맞춘다.
/// macOS는 창의 "현재" 배율로 픽셀을 환산하므로, 배율이 다른 모니터로 옮길 때 픽셀 값을 그대로 주면 크기가 틀어진다.
/// 그래서 그 모니터의 배율로 미리 나눈 논리 좌표를 준다.
#[cfg(target_os = "macos")]
fn fit(w: &WebviewWindow, m: &Monitor) -> tauri::Result<()> {
    let k = m.scale_factor();
    let pos = m.position().to_logical::<f64>(k);
    let size = m.size().to_logical::<f64>(k);
    w.set_position(pos)?;
    w.set_size(size)?;
    w.set_position(pos)?;
    // 메뉴 막대가 있으면 창이 그 아래로 밀려난다. 밀린 만큼 높이를 줄여 화면 밖으로 넘치지 않게 한다.
    let y = w.outer_position()?.to_logical::<f64>(w.scale_factor()?).y;
    let pushed = y - pos.y;
    if pushed > 0.0 && pushed < size.height {
        w.set_size(tauri::LogicalSize::new(size.width, size.height - pushed))?;
    }
    Ok(())
}

/// Windows의 화면 좌표는 원래 픽셀이라 그대로 준다. 배율이 다른 모니터로 옮기면 창 크기가 자동으로 바뀌므로 옮긴 뒤 한 번 더 맞춘다.
#[cfg(not(target_os = "macos"))]
fn fit(w: &WebviewWindow, m: &Monitor) -> tauri::Result<()> {
    for _ in 0..2 {
        w.set_position(*m.position())?;
        w.set_size(*m.size())?;
    }
    Ok(())
}

/// 투명 그림판을 연다. 이미 열려 있으면 고른 모니터로 옮긴다.
pub fn open(app: &AppHandle, index: usize) -> Result<(), String> {
    let list = app.available_monitors().map_err(err)?;
    let m = list.get(index).ok_or("모니터를 찾을 수 없습니다. 연결 상태를 확인하고 다시 골라 주세요")?;
    let w = match app.get_webview_window(LABEL) {
        Some(w) => w,
        None => {
            // 단축키를 못 쓰면 클릭 모드에서 돌아올 수 없으므로, 창보다 먼저 등록해 본다
            register_keys(app)?;
            WebviewWindowBuilder::new(app, LABEL, WebviewUrl::App("overlay.html".into()))
                .title("투명 그림판")
                .transparent(true)
                .decorations(false)
                .shadow(false)
                .resizable(false)
                .always_on_top(true)
                .visible_on_all_workspaces(true)
                .skip_taskbar(true)
                .visible(false)
                .build()
                .map_err(|e| {
                    unregister_keys(app);
                    err(e)
                })?
        }
    };
    w.show().map_err(err)?;
    fit(&w, m).map_err(err)?;
    MONITOR.store(index, Ordering::SeqCst);
    set_mode(app, true)
}

/// 앱이 실행되었을 때(이미 켜져 있을 때 또 실행한 경우 포함). `--overlay`면 투명 그림판만 띄운다.
/// `--monitor=번호`가 없거나 그 모니터가 없으면 마우스가 있는 모니터에 띄운다.
pub fn launched(app: &AppHandle, args: &[String]) {
    let show_main = |app: &AppHandle| {
        MAIN_SHOWN.store(true, Ordering::SeqCst);
        if let Some(w) = app.get_webview_window("main") {
            let _ = w.show();
            let _ = w.set_focus();
        }
    };
    if !args.iter().any(|a| a == "--overlay") {
        return show_main(app);
    }
    let wanted = args.iter().find_map(|a| a.strip_prefix("--monitor=")?.parse::<usize>().ok());
    let app = app.clone();
    // Windows에서는 이벤트 처리 중에 창을 만들면 멈추므로 따로 돌린다
    tauri::async_runtime::spawn(async move {
        let count = app.available_monitors().map_or(0, |l| l.len());
        let index = wanted.filter(|i| *i < count).unwrap_or_else(|| monitor_at_cursor(&app));
        if let Err(e) = open(&app, index) {
            eprintln!("투명 그림판을 띄우지 못했습니다: {e}");
            return show_main(&app);
        }
        // macOS는 새 창을 Dock·메뉴 막대를 뺀 크기로 줄여 놓는다. 창이 뜬 뒤 한 번 더 맞춰 화면을 꽉 채운다
        std::thread::sleep(std::time::Duration::from_millis(250));
        if let (Some(w), Ok(list)) = (app.get_webview_window(LABEL), app.available_monitors()) {
            let _ = list.get(index).map(|m| fit(&w, m));
        }
    });
}

/// 화면 좌표(배치)에서의 모니터 자리: 왼쪽, 위, 너비, 높이.
/// macOS의 픽셀 좌표는 모니터마다 자기 배율이 곱해져 있어, 배율로 나눈 논리 좌표라야 서로 맞는다. Windows는 픽셀 그대로다.
fn area(m: &Monitor) -> (f64, f64, f64, f64) {
    let k = if cfg!(target_os = "macos") { m.scale_factor() } else { 1.0 };
    let (p, s) = (m.position(), m.size());
    (p.x as f64 / k, p.y as f64 / k, s.width as f64 / k, s.height as f64 / k)
}

/// 마우스가 있는 모니터 번호. 알 수 없으면 0번.
pub fn monitor_at_cursor(app: &AppHandle) -> usize {
    let (Ok(c), Ok(list)) = (app.cursor_position(), app.available_monitors()) else { return 0 };
    // macOS의 마우스 좌표에는 주 모니터의 배율이 곱해져 있다
    let k = if cfg!(target_os = "macos") { app.primary_monitor().ok().flatten().map_or(1.0, |m| m.scale_factor()) } else { 1.0 };
    list.iter()
        .position(|m| {
            let (x, y, w, h) = area(m);
            (x..x + w).contains(&(c.x / k)) && (y..y + h).contains(&(c.y / k))
        })
        .unwrap_or(0)
}

/// 그리기 모드(true) / 클릭 모드(false)
pub fn set_mode(app: &AppHandle, draw: bool) -> Result<(), String> {
    let w = app.get_webview_window(LABEL).ok_or("투명 그림판이 열려 있지 않습니다")?;
    w.set_ignore_cursor_events(!draw).map_err(err)?;
    if draw {
        let _ = w.set_focus();
    }
    app.state::<DrawMode>().0.store(draw, Ordering::SeqCst);
    app.emit("overlay-mode", draw).map_err(err)
}

pub fn is_draw_mode(app: &AppHandle) -> bool {
    app.state::<DrawMode>().0.load(Ordering::SeqCst)
}

pub fn close(app: &AppHandle) {
    if let Some(w) = app.get_webview_window(LABEL) {
        let _ = w.destroy();
    }
    closed(app);
}

/// 창이 닫힌 뒤 정리. 다른 프로그램이 같은 단축키를 쓸 수 있게 돌려준다.
pub fn closed(app: &AppHandle) {
    unregister_keys(app);
    let _ = app.emit("overlay-closed", ());
    // 투명 그림판만 띄운 경우에는 앱도 끝낸다
    if !MAIN_SHOWN.load(Ordering::SeqCst) {
        app.exit(0);
    }
}

fn register_keys(app: &AppHandle) -> Result<(), String> {
    let gs = app.global_shortcut();
    let busy = |key: &str, e: tauri_plugin_global_shortcut::Error| format!("단축키 {key}를 쓸 수 없습니다. 다른 프로그램이 쓰고 있는지 확인하세요 ({e})");
    gs.on_shortcut(KEY_TOGGLE, |app, _, e| {
        if e.state == ShortcutState::Pressed {
            let _ = set_mode(app, !is_draw_mode(app));
        }
    })
    .map_err(|e| busy(KEY_TOGGLE, e))?;
    gs.on_shortcut(KEY_CLOSE, |app, _, e| {
        if e.state == ShortcutState::Pressed {
            close(app);
        }
    })
    .map_err(|e| {
        unregister_keys(app);
        busy(KEY_CLOSE, e)
    })
}

fn unregister_keys(app: &AppHandle) {
    for key in [KEY_TOGGLE, KEY_CLOSE] {
        if app.global_shortcut().is_registered(key) {
            let _ = app.global_shortcut().unregister(key);
        }
    }
}

// 창을 만드는 명령은 async여야 한다. Windows에서는 동기 명령 안에서 창을 만들면 멈춘다.
#[tauri::command]
pub async fn overlay_monitors(app: AppHandle) -> Result<Vec<MonitorInfo>, String> {
    monitors(&app)
}

#[tauri::command]
pub async fn overlay_open(app: AppHandle, index: usize) -> Result<(), String> {
    open(&app, index)
}

#[tauri::command]
pub async fn overlay_mode(app: AppHandle, draw: bool) -> Result<(), String> {
    set_mode(&app, draw)
}

#[tauri::command]
pub async fn overlay_close(app: AppHandle) {
    close(&app);
}

/// 그린 그림을 PNG로 저장한다. Windows에서는 "항상 위" 창이 저장 창을 가리므로 고르는 동안만 풀어 둔다.
#[tauri::command]
pub fn overlay_save(app: AppHandle, data_url: String, suggested_name: String) -> Result<Option<crate::Saved>, String> {
    let w = app.get_webview_window(LABEL);
    let top = |on| w.as_ref().map(|w| w.set_always_on_top(on));
    top(false);
    let r = crate::save_png_as(data_url, suggested_name);
    top(true);
    r
}
