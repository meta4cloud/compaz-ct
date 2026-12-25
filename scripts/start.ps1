# Windows: 강의도구 서버 + MediaMTX를 백그라운드로 실행한다. 종료: scripts\stop.ps1
# 실행: powershell -ExecutionPolicy Bypass -File scripts\start.ps1
# 환경변수(PORT, DATA_DIR 등)는 그대로 서버에 전달된다. 기본 HOST=0.0.0.0(다른 PC 접속 허용).
$ErrorActionPreference = 'Stop'
Set-Location (Split-Path $PSScriptRoot -Parent)
$run = Join-Path $env:LOCALAPPDATA 'yundo-ct-run'   # PID·로그
New-Item -ItemType Directory -Force $run | Out-Null

function Get-Running($name) {
  $f = Join-Path $run "$name.pid"
  if (Test-Path $f) {
    $p = Get-Process -Id ([int](Get-Content $f)) -ErrorAction SilentlyContinue
    if ($p -and $p.ProcessName -eq @{ server = 'lecture-server'; mediamtx = 'mediamtx' }[$name]) { return $p }
  }
}
function Need($cmd, $how) {
  if (-not (Get-Command $cmd -ErrorAction SilentlyContinue)) { Write-Host "$cmd 이(가) 없습니다: $how"; exit 1 }
}
if ((Get-Running server) -or (Get-Running mediamtx)) { Write-Host '이미 실행 중입니다. 먼저 scripts\stop.ps1 을 실행하세요.'; exit 1 }
Need cargo 'https://rustup.rs (Visual Studio C++ Build Tools도 필요합니다)'
Need mediamtx 'https://github.com/bluenviron/mediamtx/releases 에서 받아 PATH에 있는 폴더에 두세요'
$ff = if ($env:FFMPEG) { $env:FFMPEG } else { 'ffmpeg' }
if (-not (Get-Command $ff -ErrorAction SilentlyContinue)) { Write-Host 'ffmpeg가 없어 YouTube 송출만 쓸 수 없습니다: winget install Gyan.FFmpeg' }

# 영상 서버가 다른 PC에 알려 줄 주소. IP가 바뀌어도 켤 때마다 맞춘다(직접 정했으면 그 값을 쓴다)
$ip = Get-NetIPConfiguration | Where-Object { $_.IPv4DefaultGateway -and $_.NetAdapter.Status -eq 'Up' } |
  ForEach-Object { $_.IPv4Address.IPAddress } | Select-Object -First 1
if ($ip -and -not $env:MTX_WEBRTCADDITIONALHOSTS) { $env:MTX_WEBRTCADDITIONALHOSTS = $ip }

Write-Host '서버 빌드 중...'
$ErrorActionPreference = 'Continue'   # cargo는 진행 상황을 오류 출력으로 내보낸다
cargo build --release --manifest-path server-rs/Cargo.toml
if ($LASTEXITCODE -ne 0) { Write-Host '서버 빌드 실패'; exit 1 }
$target = (cargo metadata --no-deps --format-version 1 --manifest-path server-rs/Cargo.toml | ConvertFrom-Json).target_directory
# 화면 그림판. 빌드하지 못해도 강의 서버는 그대로 켠다(버튼만 숨겨진다)
cargo build --release --manifest-path paint-rs/src-tauri/Cargo.toml
if ($LASTEXITCODE -ne 0) { Write-Host '그림판 빌드 실패 - 화면 그림판 버튼 없이 실행합니다' }
$ErrorActionPreference = 'Stop'
if (-not $env:PAINT_APP) { $env:PAINT_APP = Join-Path $target 'release\paint-rs.exe' }
if (-not $env:HOST) { $env:HOST = '0.0.0.0' }
$port = if ($env:PORT) { $env:PORT } else { '8765' }

function Start-Part($name, $exe, $arguments) {
  $o = @{ FilePath = $exe; WindowStyle = 'Hidden'; PassThru = $true
          RedirectStandardOutput = (Join-Path $run "$name.log"); RedirectStandardError = (Join-Path $run "$name.err.log") }
  if ($arguments) { $o.ArgumentList = $arguments }
  (Start-Process @o).Id | Set-Content (Join-Path $run "$name.pid")
  Start-Sleep -Seconds 1
  if (Get-Running $name) { Write-Host "$name 실행 중" } else { Write-Host "$name 시작 실패 - 로그: $run\$name.err.log"; Get-Content (Join-Path $run "$name.err.log") -Tail 5 }
}
Start-Part server (Join-Path $target 'release\lecture-server.exe')   # MediaMTX가 인증 요청을 보내므로 서버를 먼저 띄운다
Start-Part mediamtx (Get-Command mediamtx).Source 'server/mediamtx.yml'

if (-not $ip) { $ip = '<서버IP>' }
Write-Host "접속: http://localhost:$port  (다른 PC: http://${ip}:$port)"
Write-Host "로그: $run"
Write-Host '다른 PC에서 안 열리면 Windows 방화벽에서 lecture-server와 mediamtx를 허용해 주세요.'
