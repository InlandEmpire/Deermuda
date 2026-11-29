# End-to-end check of tef-server against the real Microsoft DirectPlay stack (dpnet.dll), no game needed.
# Two dptest clients (bravo = slot 1, then alpha = slot 2; slot 0 is the server's) connect; alpha registers an item and publishes two values; bravo must
# receive both, relayed by the server, plus the join/leave broadcasts. Everything stays on this machine
# (UDP test port, DirectPlay NAT traversal disabled). No admin needed.
param([int]$Port = 25870)
$ErrorActionPreference = 'Stop'
$root = Split-Path (Split-Path $PSScriptRoot -Parent) -Parent
$dp = Join-Path $root 'target\dptest\dptest.exe'
$srvExe = Join-Path $root 'target\debug\tef-server.exe'
if (-not (Test-Path $dp)) { & (Join-Path $PSScriptRoot 'build.ps1') }
if (-not (Test-Path $srvExe)) { Push-Location $root; cargo build -p tef-server; Pop-Location }
$tmp = Join-Path $root 'target\e2e'; New-Item -ItemType Directory -Force $tmp | Out-Null
# isolated database (never the real one)
Remove-Item "$tmp\e2e.sqlite" -ErrorAction SilentlyContinue
# no game variable table: the relay is tested with raw item ids (the access rules have their own tests)
Set-Content "$tmp\e2e.toml" "[accounts]`ndb = '$tmp\e2e.sqlite'`n[game]`ndir = '$tmp\no-game'" -Encoding ascii
$srv = Start-Process $srvExe -ArgumentList "--config `"$tmp\e2e.toml`" --no-http --udp-port $Port --dump" -RedirectStandardOutput "$tmp\server.txt" -RedirectStandardError "$tmp\server.err" -PassThru -WindowStyle Hidden
try {
    Start-Sleep -Milliseconds 800
    $g1 = 'aa010101010101010101010101010101'
    $v1 = '1200000009000001000a00000001001122334455667788'   # GroupData group 0: item 1 = 1122334455667788
    $v2 = '1200000009000001000a0000000100aabbccddeeff0011'
    $b = Start-Process $dp -ArgumentList "client 127.0.0.1 $Port g:1000000000$g1,sleep:2500,close bravo" -RedirectStandardOutput "$tmp\bravo.txt" -PassThru -WindowStyle Hidden
    Start-Sleep -Milliseconds 800
    & $dp client 127.0.0.1 $Port "sleep:200,g:1000000000$g1,sleep:200,u:$v1,sleep:200,u:$v2,p:000000000c,sleep:300,close" alpha > "$tmp\alpha.txt"
    $b.WaitForExit(10000) | Out-Null
} finally {
    Stop-Process -Id $srv.Id -ErrorAction SilentlyContinue
}
$bravo = Get-Content "$tmp\bravo.txt" -Raw
$alpha = Get-Content "$tmp\alpha.txt" -Raw
$checks = [ordered]@{
    'bravo connected'                    = $bravo -match 'CONNECT_COMPLETE hr=00000000'
    'alpha connected'                    = $alpha -match 'CONNECT_COMPLETE hr=00000000'
    'alpha got slot 2 (PlayerNumber)'    = $alpha -match 'RECV from=00000000 len=13 0800000004020000'
    'alpha got item id 1'                = $alpha -match "1200000002${g1}0100"
    'bravo saw alpha join'               = $bravo -match '05000000070200000001'
    'bravo got first value'              = $bravo -match $v1
    'bravo got second value'             = $bravo -match $v2
    'bravo saw alpha leave'              = $bravo -match '05000000070200000000'
    'server time broadcast'              = $bravo -match 'RECV from=00000000 len=13 0800000010'
    'ping completed (all sends ok)'      = -not ($alpha -match 'SEND_COMPLETE hr=8')
    'both closed cleanly'                = ($alpha -match 'Close hr=00000000') -and ($bravo -match 'Close hr=00000000')
}
$fail = 0
foreach ($k in $checks.Keys) { $ok = $checks[$k]; if (-not $ok) { $fail++ }; '{0,-6} {1}' -f ($(if ($ok) { 'ok' } else { 'FAIL' })), $k }
if ($fail) { Write-Host "$fail check(s) failed; logs in $tmp"; exit 1 } else { Write-Host 'e2e: all checks passed' }
