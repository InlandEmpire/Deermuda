#Requires -RunAsAdministrator
# Captures the game client's network packets while it runs (protocol analysis), then converts to pcapng.
# Output stays local in ..\captures. Open the .pcapng in Wireshark later, or hand it to Claude.
param([int]$Seconds = 90)

$ErrorActionPreference = 'Stop'
$game = 'C:\Program Files (x86)\Tale of Tales\The Endless Forest 3'
$out  = Join-Path (Split-Path $PSScriptRoot -Parent) 'captures'
New-Item -ItemType Directory -Force $out | Out-Null
$stamp = Get-Date -Format 'yyyyMMdd-HHmmss'
$etl   = Join-Path $out "deermuda-$stamp.etl"

pktmon stop | Out-Null
pktmon filter remove | Out-Null
Clear-DnsClientCache

# Only keep game-related traffic: UDP/TCP port 2302 (client's UDP port) and the original web and game hosts.
# (Multiple filters are OR'd.) The game's peer/server IP is also added if you pass -Peer.
pktmon filter add DeermudaPort -p 2302 | Out-Null
pktmon filter add DeermudaHost -i 85.93.212.50 | Out-Null
pktmon filter add DeermudaPeer -i 88.214.57.136 | Out-Null

# --pkt-size 0 = full packets; --file-size caps the log
pktmon start --capture --pkt-size 0 --file-size 256 --file-name $etl | Out-Null
Write-Host "Capturing for $Seconds s. Launching the game; log in / join the forest if it lets you."

$p = Start-Process "$game\ForestViewer.exe" -WorkingDirectory $game -PassThru
Start-Sleep -Seconds $Seconds

Get-Process ForestViewer -ErrorAction SilentlyContinue | Stop-Process -Force
pktmon stop | Out-Null

pktmon etl2pcap $etl --out (Join-Path $out "deermuda-$stamp.pcapng") | Out-Null
pktmon etl2txt  $etl --hex --out (Join-Path $out "deermuda-$stamp.txt") | Out-Null
pktmon filter remove | Out-Null
Write-Host "Done. Files in $out"
Get-ChildItem $out | Where-Object Name -like "deermuda-$stamp*" | Select-Object Name, Length
