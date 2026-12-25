//! 이 컴퓨터의 앱 창에서 카메라·화면 공유·클립보드가 되는지 점검한다.
//! 강의 화면에는 앱 기능을 열어 주지 않으므로, 결과는 창 제목으로 넘겨받는다.

use crate::Builder;
use tauri::Manager;

const MARK: &str = "점검|";

const SCRIPT: &str = r#"
(() => {
 if (window.top !== window || window.__lectureCheck) return; window.__lectureCheck = 1;
 const AUTO = __AUTO__, sleep = ms => new Promise(r => setTimeout(r, ms));
 const report = t => { document.title = "점검|" + t; };
 const limit = (p, ms) => Promise.race([p, sleep(ms).then(() => { throw new Error("시간 초과") })]);
 // 받은 영상을 실제로 보내고 받을 수 있는지, 창 안에서 연결 두 개를 이어 확인한다
 async function loop(stream) {
  const a = new RTCPeerConnection(), b = new RTCPeerConnection();
  a.onicecandidate = e => e.candidate && b.addIceCandidate(e.candidate); b.onicecandidate = e => e.candidate && a.addIceCandidate(e.candidate);
  stream.getTracks().forEach(t => a.addTrack(t, stream));
  a.getTransceivers().forEach(t => { if (t.sender.track.kind !== "video" || !t.setCodecPreferences) return;
   const c = RTCRtpSender.getCapabilities("video").codecs, h = c.filter(x => x.mimeType === "video/H264"); if (h.length) t.setCodecPreferences([...h, ...c.filter(x => x.mimeType !== "video/H264")]) });
  await a.setLocalDescription(await a.createOffer()); await b.setRemoteDescription(a.localDescription); await b.setLocalDescription(await b.createAnswer()); await a.setRemoteDescription(b.localDescription);
  let out = "영상을 보내지 못함";
  for (let i = 0; i < 20; i++) { await sleep(300); const s = [...(await b.getStats()).values()], v = s.find(x => x.type === "inbound-rtp" && x.kind === "video");
   if (v && v.framesDecoded > 5) { out = `${v.frameWidth}x${v.frameHeight} ${(s.find(x => x.id === v.codecId) || {}).mimeType || ""}`; break } }
  a.close(); b.close(); return out }
 async function capture(get, ms) {
  if (!navigator.mediaDevices) throw new Error("이 주소에서는 막혀 있음(https 또는 localhost 필요)");
  const s = await limit(get(), ms);
  try { return `${s.getVideoTracks().length ? await loop(s) : "영상 없음"} · 소리 ${s.getAudioTracks().length ? "있음" : "없음"}` } finally { s.getTracks().forEach(t => t.stop()) } }
 const TESTS = {
  "환경": async () => `보안 주소 ${isSecureContext ? "예" : "아니요"} · WebRTC ${window.RTCPeerConnection ? "있음" : "없음"} · H264 ${window.RTCRtpSender && RTCRtpSender.getCapabilities("video").codecs.some(c => c.mimeType === "video/H264") ? "있음" : "없음"}`,
  "카메라": () => capture(() => navigator.mediaDevices.getUserMedia({ video: true, audio: true }), 60000),
  "화면 공유": () => capture(() => { if (!navigator.mediaDevices.getDisplayMedia) throw new Error("기능 없음"); return navigator.mediaDevices.getDisplayMedia({ video: true, audio: true }) }, 90000),
  "클립보드 쓰기": async () => { await limit(navigator.clipboard.writeText("강의도구 점검"), 5000); return "됨" },
  "클립보드 읽기": async () => { const t = await limit(navigator.clipboard.readText(), 15000); return t === "강의도구 점검" ? "됨" : "내용이 다름" },
  "전체 화면": async () => { const d = document.documentElement, f = d.requestFullscreen || d.webkitRequestFullscreen; if (!f) throw new Error("기능 없음"); await limit(Promise.resolve(f.call(d)), 5000); await sleep(800);
   const on = !!(document.fullscreenElement || document.webkitFullscreenElement); if (on) (document.exitFullscreen || document.webkitExitFullscreen).call(document); if (!on) throw new Error("켜지지 않음"); return "됨" } };
 async function run(name, li) {
  li.lastChild.textContent = " 확인 중…"; let t; try { t = "가능: " + await TESTS[name]() } catch (e) { t = "불가: " + (e.name && e.name !== "Error" ? e.name + " " : "") + e.message }
  li.lastChild.textContent = " " + t; report(name + "|" + t); await sleep(300) }
 addEventListener("DOMContentLoaded", async () => {
  const box = document.createElement("div"); box.style.cssText = "position:fixed;left:16px;bottom:16px;z-index:99999;width:min(420px,calc(100vw - 32px));background:#111827;color:#f9fafb;border-radius:14px;padding:14px;font:13px/1.6 system-ui,sans-serif;box-shadow:0 12px 36px rgba(0,0,0,.4)";
  box.innerHTML = "<b>이 컴퓨터에서 되는 기능</b><div>하나씩 눌러 확인하세요. 클립보드 점검은 지금 복사해 둔 내용을 바꿉니다.</div>"; const items = {};
  for (const n in TESTS) { const li = document.createElement("div"), b = document.createElement("button"); b.type = "button"; b.textContent = n; b.style.cssText = "margin-top:6px;padding:4px 10px;border:0;border-radius:8px;background:#2563eb;color:#fff;font:inherit";
   li.append(b, document.createElement("span")); b.onclick = () => run(n, li); box.append(li); items[n] = li }
  document.body.append(box); window.__runCheck = n => items[n].firstChild.click();
  report("준비|" + Object.keys(TESTS).join(","))
 });
})();
"#;

/// 창에 점검 막대를 붙인다. `auto`면 차례로 돌리고 결과를 출력한 뒤 앱을 끝낸다.
pub fn attach(b: Builder<'_>, auto: bool) -> Builder<'_> {
    let queue = std::sync::Mutex::new(std::collections::VecDeque::<String>::new());
    b.initialization_script(SCRIPT.replace("__AUTO__", if auto { "true" } else { "false" })).on_document_title_changed(move |w, title| {
        let Some((name, result)) = title.strip_prefix(MARK).and_then(|t| t.split_once('|')) else { return };
        if !auto {
            return;
        }
        let mut q = queue.lock().unwrap_or_else(|e| e.into_inner());
        if name == "준비" {
            *q = result.split(',').map(String::from).collect();
        } else {
            println!("{name}\t{result}");
        }
        match q.pop_front() {
            Some(next) => drop(w.eval(format!("window.__runCheck({})", serde_json::json!(next)))),
            None => w.app_handle().exit(0),
        }
    })
}
