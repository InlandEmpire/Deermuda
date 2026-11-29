# Checks from a player's PC whether a tef-server is reachable: the login port (TCP) and the game port (UDP 25857).
# Sends one harmless HTTP request and one DirectPlay "is there a server?" query (what the game sends first).
# Usage:  powershell -ExecutionPolicy Bypass -File tools\check-server.ps1 -Server 192.168.1.50   (-HttpPort only for testing; clients need 80)
param(
    [Parameter(Mandatory = $true)][string]$Server,
    [int]$HttpPort = 80,
    [int]$UdpPort = 25857
)

$ok = $true

# 1. login port: any answer from tef-server (a 404 for this path) proves the TCP port is reachable
Write-Host "HTTP  ${Server}:${HttpPort} ... " -NoNewline
try {
    $r = Invoke-WebRequest -UseBasicParsing "http://${Server}:${HttpPort}/TheEndlessForest/" -TimeoutSec 6
    $srv = $r.Headers['Server']
    Write-Host "answered ($($r.StatusCode), server: $srv)"
} catch [System.Net.WebException] {
    $resp = $_.Exception.Response
    if ($resp) {
        $srv = $resp.Headers['Server']
        $tef = $resp.Headers['X-Tef-Server']
        if ($tef -and $srv -ne 'tef-server') { Write-Host "ok (tef-server $tef behind $srv answered $([int]$resp.StatusCode))" -ForegroundColor Green }
        elseif ($srv -eq 'tef-server') { Write-Host "ok (tef-server answered $([int]$resp.StatusCode))" -ForegroundColor Green }
        else { Write-Host "something else answered ($([int]$resp.StatusCode), server: $srv) - not tef-server: wrong port, or nginx doesn't forward /TheEndlessForest/ to it?" -ForegroundColor Yellow; $ok = $false }
    } else {
        Write-Host "NO ANSWER ($($_.Exception.Status))" -ForegroundColor Red
        Write-Host "      port not reachable: server not running, wrong port mapping (-p ${HttpPort}:8080), firewall, or router forward"
        $ok = $false
    }
}

# 2. game port: a DirectPlay 8 enum query for The Endless Forest (same bytes the real client sends)
Write-Host "UDP   ${Server}:${UdpPort} ... " -NoNewline
$hex = '000211ae012142498e59d92f4bbedd8812f8d0b05e'
$query = [byte[]]::new($hex.Length / 2)
for ($i = 0; $i -lt $query.Length; $i++) { $query[$i] = [Convert]::ToByte($hex.Substring($i * 2, 2), 16) }
$udp = New-Object System.Net.Sockets.UdpClient
$udp.Client.ReceiveTimeout = 3000
try {
    [void]$udp.Send($query, $query.Length, $Server, $UdpPort)
    $from = New-Object System.Net.IPEndPoint([System.Net.IPAddress]::Any, 0)
    $answer = $udp.Receive([ref]$from)
    if ($answer.Length -ge 4 -and $answer[0] -eq 0 -and $answer[1] -eq 3 -and $answer[2] -eq 0x11 -and $answer[3] -eq 0xae) {
        Write-Host "ok (game server answered from $from)" -ForegroundColor Green
    } else {
        Write-Host "answered, but not like a DirectPlay host ($($answer.Length) bytes)" -ForegroundColor Yellow
        $ok = $false
    }
} catch {
    Write-Host "NO ANSWER" -ForegroundColor Red
    Write-Host "      UDP ${UdpPort} not reachable: firewall (firewalld) or router forward for UDP, or the server isn't running"
    $ok = $false
} finally {
    $udp.Close()
}

if ($ok) {
    if ($HttpPort -ne 80) {
        Write-Host "Both ports reach tef-server, BUT clients need login on port 80: with ${Server}:${HttpPort} the game's login fails" -ForegroundColor Yellow
        Write-Host "(""Something went wrong"") because its web cache can't store host:port names. Publish -p 80:8080 and patch with just ${Server}."
        exit 1
    }
    Write-Host "Both ports reach tef-server. If the game still doesn't connect, re-apply tef-modder with server ${Server} (no port)."
    exit 0
}
exit 1
