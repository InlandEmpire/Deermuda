# Fills serve\ (the local mirror of http://tale-of-tales.com/) with the bootstrap files the client needs.
# The three .cgr patches are copied from the client's own Quest3D web cache (it downloaded them the last time it ran
# against the real site), so nothing is downloaded. They are game data: serve\ is git-ignored, keep it that way.
# No admin needed.
# -Dest DIR: fill another folder instead of serve\ (e.g. docker-data\serve for the container).
param([string]$Dest = '')
$ErrorActionPreference = 'Stop'
$root = Split-Path $PSScriptRoot -Parent
if (-not $Dest) { $Dest = Join-Path $root 'serve' }
$dst = Join-Path $Dest 'TheEndlessForest'
$cache = Get-ChildItem "$env:APPDATA\Quest3D" -Directory -Filter 'The Endless Forest 3*' -ErrorAction SilentlyContinue |
    ForEach-Object { Join-Path $_.FullName 'Cache\Web\Tale-of-Tales.com\TheEndlessForest' } |
    Where-Object { Test-Path $_ } | Select-Object -First 1
if (-not $cache) { throw "No Quest3D web cache found under $env:APPDATA\Quest3D. Run the game once against the real site first." }
New-Item -ItemType Directory -Force "$dst\patches", "$dst\register" | Out-Null
foreach ($f in 'patches\WebInterface3.4.cgr', 'patches\WebBasedObjects3.4.cgr', 'News.cgr') {
    $src = Join-Path $cache $f
    if (-not (Test-Path $src)) { throw "missing $src in the client cache" }
    Copy-Item $src (Join-Path $dst $f) -Force
}
# server_ip.txt: where the client sends its DirectPlay enum/connect. 127.0.0.1 works: DirectPlay rewrites it to this
# machine's LAN address, which tef-server listens on. No trailing newline, like the original.
[IO.File]::WriteAllText((Join-Path $dst 'patches\server_ip.txt'), '127.0.0.1')
# ticket.txt: the real file's 5 CRLF lines (event ticket, see docs/PROTOCOL.md), 94 bytes, no trailing newline.
$ticket = Join-Path $dst 'register\ticket.txt'
if (-not (Test-Path $ticket)) {
    $t = Join-Path $cache 'register\ticket.txt'
    if (Test-Path $t) { Copy-Item $t $ticket } else { Write-Warning "no ticket.txt in the cache; logins/festivals may misbehave" }
}
Get-ChildItem $dst -Recurse -File | Select-Object FullName, Length | Format-Table -AutoSize
