# ETPH on real Windows (GitHub-hosted Windows Server runner): install the
# MSI, then connect to the phone's networking core (standin) on this machine
# through Wintun and use the internet through it.
#
#   e2e.ps1 -Msi <etph-windows-*.msi> -Standin <standin install dir>
#
# The stand-in binds its relay sockets to this machine's real address
# (--bind-address), so its own traffic leaves through the real adapter
# (strong host model) instead of looping into the tunnel's routes.
param([string]$Msi, [string]$Standin, [string]$OldMsi = "")
$ErrorActionPreference = "Continue"
$Token = "WinE2eTok"
$W = Join-Path $env:RUNNER_TEMP "etph-e2e"
New-Item -ItemType Directory -Force -Path $W | Out-Null
$script:Pass = 0; $script:Fail = 0
function Pass($m) { Write-Host "PASS: $m"; $script:Pass++ }
function Fail($m) { Write-Host "FAIL: $m"; $script:Fail++ }
$Exe = "C:\Program Files\ETPH\etphonehome.exe"
$Cfg = "C:\ProgramData\ETPH\config.toml"

# ---- clean slate ----------------------------------------------------------
# The Windows CI VM is persistent. A run that died before its uninstall step leaves ETPH installed (and the
# service / tray / GUI / stand-in running from C:\Program Files\ETPH); every later run then fails the same way:
# the older MSI is refused over the newer product (1603) and the new MSI wants a restart because its files are
# in use (1641), so the red never clears by itself. Remove any leftover install first, the way an uninstall
# would, and install with /norestart so a held file can never reboot the runner.
function Remove-LeftoverEtph {
  Stop-Service ETPH -Force -ErrorAction SilentlyContinue
  foreach ($n in "etph-tray", "etphonehome-gui", "etphonehome", "etph-standin", "standin") { Get-Process $n -ErrorAction SilentlyContinue | Stop-Process -Force -ErrorAction SilentlyContinue }
  $keys = @(Get-ItemProperty "HKLM:\SOFTWARE\Microsoft\Windows\CurrentVersion\Uninstall\*", "HKLM:\SOFTWARE\WOW6432Node\Microsoft\Windows\CurrentVersion\Uninstall\*" -ErrorAction SilentlyContinue | Where-Object { $_.DisplayName -eq "ETPH" })
  foreach ($k in $keys) {
    $q = Start-Process msiexec.exe -ArgumentList "/x $($k.PSChildName) /qn /norestart" -Wait -PassThru
    Write-Host "leftover ETPH $($k.PSChildName) $($k.DisplayVersion): msiexec /x exit $($q.ExitCode)"
  }
  if (Get-Service ETPH -ErrorAction SilentlyContinue) { & sc.exe delete ETPH | Out-Null }
  if (Test-Path "C:\Program Files\ETPH") { Remove-Item "C:\Program Files\ETPH" -Recurse -Force -ErrorAction SilentlyContinue }
  return $keys.Count
}
$left = Remove-LeftoverEtph
if ($left -gt 0) { Write-Host "removed $left leftover ETPH install(s) from an earlier run" }

# ---- install --------------------------------------------------------------
# Upgrade path: an older ETPH first, then this one over it.
if ($OldMsi) {
  $p = Start-Process msiexec.exe -ArgumentList "/i `"$OldMsi`" /qn /norestart /l*v `"$W\msi-old.log`"" -Wait -PassThru
  if ($p.ExitCode -eq 0) { Pass "older ETPH installed ($(Split-Path $OldMsi -Leaf))" } else { Get-Content "$W\msi-old.log" -Tail 40 -ErrorAction SilentlyContinue; Fail "older MSI exit $($p.ExitCode)" }
}
$p = Start-Process msiexec.exe -ArgumentList "/i `"$Msi`" /qn /norestart /l*v `"$W\msi.log`"" -Wait -PassThru
if ($p.ExitCode -eq 0) { Pass "msiexec /i $(Split-Path $Msi -Leaf)" } else { Get-Content "$W\msi.log" -Tail 40; Fail "msiexec exit $($p.ExitCode)" }
foreach ($f in "etphonehome.exe", "etph-tray.exe", "etphonehome-gui.exe", "wintun.dll") {
  if (Test-Path "C:\Program Files\ETPH\$f") { Pass "installed $f" } else { Fail "missing $f" }
}
$sig = Get-AuthenticodeSignature "C:\Program Files\ETPH\wintun.dll"
if ($sig.Status -eq "Valid" -and $sig.SignerCertificate.Subject -match "WireGuard") { Pass "wintun.dll signed by WireGuard LLC ($($sig.Status))" } else { Fail "wintun.dll signature: $($sig.Status) $($sig.SignerCertificate.Subject)" }
if ($OldMsi) {
  $n = @(Get-CimInstance Win32_Product -Filter "Name='ETPH'").Count
  if ($n -eq 1) { Pass "upgrade replaced the older ETPH (one product installed)" } else { Fail "$n ETPH products installed after the upgrade" }
}
$svc = Get-Service ETPH -ErrorAction SilentlyContinue
for ($i = 0; $i -lt 20 -and $svc.Status -ne "Running"; $i++) { Start-Sleep 1; $svc = Get-Service ETPH -ErrorAction SilentlyContinue }
if ($svc.Status -eq "Running") { Pass "ETPH service running (LocalSystem)" } else { Fail "service: $($svc.Status)"; Get-Content C:\ProgramData\ETPH\service.log -Tail 30 -ErrorAction SilentlyContinue }
$ap = (Get-ItemProperty "HKLM:\SOFTWARE\Microsoft\Windows\CurrentVersion\App Paths\etphonehome.exe" -ErrorAction SilentlyContinue)."(default)"
if ($ap -eq $Exe) { Pass "App Paths entry for etphonehome.exe" } else { Fail "App Paths: $ap" }
if (Test-Path "C:\ProgramData\Microsoft\Windows\Start Menu\Programs\ETPH\ETPH command prompt.lnk") { Pass "Start menu: ETPH + ETPH command prompt" } else { Fail "Start menu shortcuts"; Get-ChildItem "C:\ProgramData\Microsoft\Windows\Start Menu\Programs" -Recurse -Filter *.lnk | Select-Object -First 20 FullName }
$st = & $Exe ctl status --json 2>&1 | Out-String
if ($st -match '"state":"idle"') { Pass "ctl talks to the service (idle)" } else { Fail "ctl status: $st" }
$usb = & $Exe usb-list --json 2>&1 | Out-String
if ($usb.Trim().StartsWith("[")) { Pass "usb-list enumerates USB through WinUSB/libusb" } else { Fail "usb-list: $usb" }

# ---- the phone ------------------------------------------------------------
$ip = (Get-NetIPConfiguration | Where-Object { $_.IPv4DefaultGateway -ne $null } | Select-Object -First 1).IPv4Address.IPAddress
Write-Host "address for the stand-in's own traffic: $ip"
$sp = Start-Process -FilePath "$Standin\bin\standin.bat" -ArgumentList "--listen 127.0.0.1:9301 --token $Token --require-tls --stats-log --stats-secs 2 --bind-address $ip" `
  -RedirectStandardOutput "$W\standin.log" -RedirectStandardError "$W\standin.err" -PassThru -WindowStyle Hidden
# The stand-in logs to stderr.
for ($i = 0; $i -lt 100; $i++) { if ((Get-Content "$W\standin.err" -Raw -ErrorAction SilentlyContinue) -match "listening on") { break }; Start-Sleep -Milliseconds 300 }

# ---- CLI session (Administrator, as the runner is) ------------------------
$env:ETPH_TOKEN = $Token
$cli = Start-Process -FilePath $Exe -ArgumentList "wifi --host 127.0.0.1 --port 9301 --interface etphcli" `
  -RedirectStandardOutput "$W\cli.out" -RedirectStandardError "$W\cli.log" -PassThru -WindowStyle Hidden
for ($i = 0; $i -lt 60; $i++) { if ((Get-Content "$W\cli.log" -Raw -ErrorAction SilentlyContinue) -match "Tethering connection established") { break }; Start-Sleep 1 }
$log = Get-Content "$W\cli.log" -Raw
if ($log -match "Tethering connection established" -and $log -match "TLS handshake complete") { Pass "Wi-Fi session up (cert-pinned TLS 1.3) over Wintun" } else { Write-Host $log; Fail "session" }
# The client waits for the address before it adds routes; give Windows a
# moment to settle the route table too.
for ($i = 0; $i -lt 20; $i++) { if (Find-NetRoute -RemoteIPAddress 1.1.1.1 -ErrorAction SilentlyContinue | Where-Object InterfaceAlias -eq etphcli) { break }; Start-Sleep 1 }
$ad = Get-NetAdapter -Name etphcli -ErrorAction SilentlyContinue
if ($ad -and $ad.InterfaceDescription -match "Wintun|ETPH|etph") { Pass "Wintun adapter etphcli ($($ad.InterfaceDescription))" } else { Fail "adapter: $($ad | Format-List | Out-String)" }
$addr = Get-NetIPAddress -InterfaceAlias etphcli -AddressFamily IPv4 -ErrorAction SilentlyContinue
if ($addr.IPAddress -eq "10.0.0.1") { Pass "etphcli has 10.0.0.1" } else { Fail "etphcli address: $($addr.IPAddress)" }
$r = Find-NetRoute -RemoteIPAddress 1.1.1.1 | Select-Object -First 1
$r2 = Find-NetRoute -RemoteIPAddress 200.1.1.1 | Select-Object -First 1
if ($r.InterfaceAlias -eq "etphcli" -and $r2.InterfaceAlias -eq "etphcli") { Pass "0/1 + 128/1 routes win over the runner's default route" } else { Fail "route lookup: $($r.InterfaceAlias) $($r2.InterfaceAlias)"; route print -4 }
$a6 = $null
for ($i = 0; $i -lt 20; $i++) { $a6 = Get-NetIPAddress -InterfaceAlias etphcli -AddressFamily IPv6 -ErrorAction SilentlyContinue | Where-Object { $_.IPAddress -eq "fd65:7470:6800::1" -and $_.AddressState -eq "Preferred" }; if ($a6) { break }; Start-Sleep 1 }
if ($a6) { Pass "etphcli has the IPv6 tunnel address fd65:7470:6800::1" } else { Fail "etphcli IPv6 address: $((Get-NetIPAddress -InterfaceAlias etphcli -AddressFamily IPv6 -ErrorAction SilentlyContinue | Out-String))" }
$r6 = Find-NetRoute -RemoteIPAddress 2606:4700:4700::1111 -ErrorAction SilentlyContinue | Select-Object -First 1
$r6b = Find-NetRoute -RemoteIPAddress 8606:4700:4700::1111 -ErrorAction SilentlyContinue | Select-Object -First 1
if ($r6.InterfaceAlias -eq "etphcli" -and $r6b.InterfaceAlias -eq "etphcli") { Pass "::/1 + 8000::/1 routes send IPv6 into the tunnel" } else { Fail "IPv6 route lookup: $($r6.InterfaceAlias) $($r6b.InterfaceAlias)"; route print -6 }
& ping.exe -6 -n 3 -w 2000 fd65:7470:6800::2 | Out-Host
if ($LASTEXITCODE -eq 0) { Pass "ICMPv6: pings to the phone (fd65:7470:6800::2) answered over Wintun" } else { Fail "ping6 phone" }
$dns = (Get-DnsClientServerAddress -InterfaceAlias etphcli -AddressFamily IPv4).ServerAddresses
if ($dns -contains "8.8.8.8") { Pass "etphcli DNS = the phone's DNS server" } else { Fail "DNS: $dns" }
$before = (Get-NetAdapterStatistics -Name etphcli).ReceivedBytes
$page = & curl.exe -sS -m 30 https://example.com 2>&1 | Out-String
$after = (Get-NetAdapterStatistics -Name etphcli).ReceivedBytes
if ($page -match "Example Domain") { Pass "HTTPS through the phone" } else { Fail "curl: $page" }
if ($after -gt $before) { Pass "the request crossed etphcli ($before -> $after bytes in)" } else { Fail "no bytes on etphcli ($before -> $after)" }
& curl.exe -sS -m 60 -o "$W\5m" "https://speed.cloudflare.com/__down?bytes=5000000"
if ((Get-Item "$W\5m" -ErrorAction SilentlyContinue).Length -eq 5000000) { Pass "5 MB download through the phone" } else { Fail "5 MB download" }
# A killed client gets no chance to say goodbye; the service path below
# checks the clean disconnect.
Stop-Process -Id $cli.Id -Force
Start-Sleep 3
Remove-Item Env:\ETPH_TOKEN

# ---- the tray app's service path ------------------------------------------
& $Exe --config $Cfg save-profile ci -t wifi --host 127.0.0.1 --port 9301 --token $Token | Out-Null
if ($LASTEXITCODE -eq 0) { Pass "saved a phone for the service" } else { Fail "save-profile" }
& $Exe ctl connect ci | Out-Null
for ($i = 0; $i -lt 40; $i++) { if ((& $Exe ctl status --json | Out-String) -match '"state":"connected"') { break }; Start-Sleep 1 }
for ($i = 0; $i -lt 20; $i++) { if (Find-NetRoute -RemoteIPAddress 1.1.1.1 -ErrorAction SilentlyContinue | Where-Object InterfaceAlias -eq etph0) { break }; Start-Sleep 1 }
$st = & $Exe ctl status --json | Out-String
if ($st -match '"state":"connected"' -and $st -match '"phone_pro":true') { Pass "service connected (status shows the phone and ETPH Pro)" } else { Fail "service connect: $st"; Get-Content C:\ProgramData\ETPH\service.log -Tail 30 }
$b0 = (Get-NetAdapterStatistics -Name etph0 -ErrorAction SilentlyContinue).ReceivedBytes
$page = & curl.exe -sS -m 30 https://example.com 2>&1 | Out-String
$b1 = (Get-NetAdapterStatistics -Name etph0 -ErrorAction SilentlyContinue).ReceivedBytes
if ($page -match "Example Domain" -and $b1 -gt $b0) { Pass "HTTPS through the service's session (etph0 $b0 -> $b1 bytes in)" } else { Fail "curl via service: $b0 -> $b1 $page" }
& $Exe ctl disconnect | Out-Null
Start-Sleep 3
$st = & $Exe ctl status --json | Out-String
if ($st -match '"state":"idle"') { Pass "ctl disconnect" } else { Fail "disconnect: $st" }
if ((Get-Content "$W\standin.err" -Raw) -match "Desktop requested disconnect") { Pass "the phone saw a clean disconnect" } else { Fail "no clean disconnect on the phone" }

$tray = Start-Process -FilePath "C:\Program Files\ETPH\etph-tray.exe" -PassThru
Start-Sleep 6
if (-not $tray.HasExited) { Pass "tray app starts and stays up"; Stop-Process -Id $tray.Id -Force } else { Fail "tray app exited ($($tray.ExitCode))" }

$env:RUST_BACKTRACE = "1"
$gui = Start-Process -FilePath "C:\Program Files\ETPH\etphonehome-gui.exe" -PassThru -RedirectStandardError "$W\gui-err.log" -RedirectStandardOutput "$W\gui-out.log"
$guiWin = $false
for ($i = 0; $i -lt 20 -and -not $gui.HasExited; $i++) {
  Start-Sleep 1
  $gui.Refresh()
  if ($gui.MainWindowHandle -ne 0) { $guiWin = $true; break }
}
if ($guiWin) { Pass "GUI opens a window (title: $($gui.MainWindowTitle))" }
elseif (-not $gui.HasExited) { Pass "GUI starts and stays up (no top-level window handle seen)" }
else { Fail "GUI exited ($($gui.ExitCode))"; Write-Host "---- GUI stderr/stdout ----"; Get-Content "$W\gui-err.log","$W\gui-out.log" -ErrorAction SilentlyContinue | Select-Object -Last 25 | ForEach-Object { Write-Host $_ } }
if (-not $gui.HasExited) { $gui.Kill() }

# ---- uninstall ------------------------------------------------------------
$p = Start-Process msiexec.exe -ArgumentList "/x `"$Msi`" /qn /norestart /l*v `"$W\msi-x.log`"" -Wait -PassThru
if ($p.ExitCode -eq 0 -and -not (Test-Path "C:\Program Files\ETPH\*.exe") -and -not (Get-Service ETPH -ErrorAction SilentlyContinue)) { Pass "msiexec /x removes files and the service" } else { Fail "uninstall exit $($p.ExitCode); left: $(Get-ChildItem 'C:\Program Files\ETPH' -ErrorAction SilentlyContinue | Select-Object -ExpandProperty Name); service: $((Get-Service ETPH -ErrorAction SilentlyContinue).Status)" }
Stop-Process -Id $sp.Id -Force -ErrorAction SilentlyContinue
# standin.bat's java child outlives cmd.exe; stop it so the job can end.
Get-CimInstance Win32_Process | Where-Object { $_.CommandLine -match "standin" -and $_.Name -match "java" } |
  ForEach-Object { Stop-Process -Id $_.ProcessId -Force -ErrorAction SilentlyContinue }

Write-Host "windows e2e summary: $($script:Pass) passed, $($script:Fail) failed"
if ($script:Fail -gt 0) { exit 1 }
exit 0
