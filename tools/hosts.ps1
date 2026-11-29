#Requires -RunAsAdministrator
# Usage: hosts.ps1 on | off
# Adds/removes a hosts entry that points tale-of-tales.com at this machine, so the Endless Forest client
# talks to tef-capture instead of the real site. Only touches lines tagged "# tef-emulator".
param([Parameter(Mandatory)][ValidateSet('on','off')]$Mode)
$hosts = "$env:SystemRoot\System32\drivers\etc\hosts"
$tag = '# tef-emulator'
$lines = @(Get-Content $hosts | Where-Object { $_ -notmatch [regex]::Escape($tag) })
if ($Mode -eq 'on') {
    $lines += "127.0.0.1 tale-of-tales.com $tag"
    $lines += "127.0.0.1 www.tale-of-tales.com $tag"
}
Set-Content -Path $hosts -Value $lines -Encoding ASCII
ipconfig /flushdns | Out-Null
Write-Host "hosts: $Mode. Current tagged entries:"
Get-Content $hosts | Where-Object { $_ -match [regex]::Escape($tag) }
