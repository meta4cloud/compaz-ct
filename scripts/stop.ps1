# Windows: scripts\start.ps1 로 띄운 서버와 MediaMTX를 종료한다.
$run = Join-Path $env:LOCALAPPDATA 'yundo-ct-run'
foreach ($n in @(@('mediamtx', 'mediamtx'), @('server', 'lecture-server'))) {
  $f = Join-Path $run "$($n[0]).pid"
  $p = if (Test-Path $f) { Get-Process -Id ([int](Get-Content $f)) -ErrorAction SilentlyContinue }
  if ($p -and $p.ProcessName -eq $n[1]) { Stop-Process -Id $p.Id; Write-Host "$($n[0]) 종료 (PID $($p.Id))" }
  else { Write-Host "$($n[0]): 실행 중이 아닙니다" }
  Remove-Item $f -ErrorAction SilentlyContinue
}
