#Requires -RunAsAdministrator
# Captures all network packets while The Endless Forest runs, then converts to pcapng.
# Output stays local in ..\captures. Open the .pcapng in Wireshark later, or hand it to Claude.
param([int]$Seconds = 90)

$ErrorActionPreference = 'Stop'
$game = 'C:\Program Files (x86)\Tale of Tales\The Endless Forest 3'
$out  = Join-Path (Split-Path $PSScriptRoot -Parent) 'captures'
New-Item -ItemType Directory -Force $out | Out-Null
$stamp = Get-Date -Format 'yyyyMMdd-HHmmss'
$etl   = Join-Path $out "tef-$stamp.etl"

pktmon stop | Out-Null
pktmon filter remove | Out-Null
Clear-DnsClientCache

# Only keep game-related traffic: UDP/TCP port 2302 (client's UDP port) and the tale-of-tales host.
# (Multiple filters are OR'd.) The game's peer/server IP is also added if you pass -Peer.
pktmon filter add TEFPort -p 2302 | Out-Null
pktmon filter add TEFHost -i 85.93.212.50 | Out-Null
pktmon filter add TEFPeer -i 88.214.57.136 | Out-Null

# --pkt-size 0 = full packets; --file-size caps the log
pktmon start --capture --pkt-size 0 --file-size 256 --file-name $etl | Out-Null
Write-Host "Capturing for $Seconds s. Launching the game; log in / join the forest if it lets you."

$p = Start-Process "$game\ForestViewer.exe" -WorkingDirectory $game -PassThru
Start-Sleep -Seconds $Seconds

Get-Process ForestViewer -ErrorAction SilentlyContinue | Stop-Process -Force
pktmon stop | Out-Null

pktmon etl2pcap $etl --out (Join-Path $out "tef-$stamp.pcapng") | Out-Null
pktmon etl2txt  $etl --hex --out (Join-Path $out "tef-$stamp.txt") | Out-Null
pktmon filter remove | Out-Null
Write-Host "Done. Files in $out"
Get-ChildItem $out | Where-Object Name -like "tef-$stamp*" | Select-Object Name, Length
