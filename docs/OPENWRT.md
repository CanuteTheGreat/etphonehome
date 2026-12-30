# ETPH on routers (OpenWrt and GL.iNet)

Use a phone running **Errant Solutions ETPH** as a router's internet
connection (its WAN). Every device behind the router (laptops, a TV, a
second phone) then uses the phone's connection, and to the phone it is all
traffic from one app: no hotspot, no phone VPN, the phone keeps its own
internet.

Works on **official OpenWrt** (24.10 and older with opkg, 25.x with apk) and
on **GL.iNet travel routers** (firmware 4.x is OpenWrt-based; it uses opkg).

## What you need

| | |
|---|---|
| Router | OpenWrt 23.05 or newer (or GL.iNet 4.x), ~4 MB free flash, ~8 MB free RAM |
| CPU | aarch64 (GL.iNet MT3000/MT6000/AX1800/AXT1800 and other ipq60xx/mt798x, RPi 3/4/5), ARMv7 with FPU (ipq40xx, ipq806x, mvebu, mt7623), MIPS 24Kc (ath79: GL-AR750S, AR300M, many TP-Link), MIPSel (ramips MT7621/MT76x8: GL-MT300N, MT1300), x86_64 |
| Phone | Android 8.0+, the ETPH app 0.8.0+ |
| USB | a USB host port on the router and a data cable. No Developer options: the router talks to the phone as a USB accessory (Android Open Accessory, ETPH 0.9.0+ on both ends); phones with *USB debugging* on also work over adb (the client has its own ADB host, no adb package) |

Not supported: ARMv7 routers without an FPU (e.g. Broadcom bcm53xx), MIPS64,
routers with 8 MB of flash or less. Bluetooth is not offered on routers
(OpenWrt rarely has BlueZ).

## Install

On the router (SSH), with internet still working through another uplink
(cable, Wi-Fi or the phone's own hotspot):

```sh
wget -O /tmp/etph-install.sh https://errant.solutions/download/etphonehome/v0.9.2/etph-openwrt-install.sh
sh /tmp/etph-install.sh            # --no-adb: Wi-Fi only; --no-luci: no web page
```

It installs `kmod-tun` from the official feeds, then the ETPH package for
your router's architecture and the LuCI page. Nothing else is needed for
USB: the client switches the phone into USB accessory mode itself (usbfs),
or talks to its USB debugging interface when that is on, so neither the adb
package nor an adb server is used. Or by hand: pick
`etph_0.8.0-r1_<arch>.ipk` (opkg) / `etph-0.8.0-r1_<arch>.apk` (apk) and
`luci-app-etph` from the [release](https://errant.solutions/etphonehome/),
then `opkg install ./etph_*.ipk ./luci-app-etph_*.ipk` or
`apk add --allow-untrusted ./etph-*.apk ./luci-app-etph-*.apk`
(`<arch>` = `DISTRIB_ARCH` in `/etc/openwrt_release`).

Package sizes (installed binary): about 2.4-3.1 MB depending on the CPU;
the `.ipk`/`.apk` download is about 1.1-1.5 MB. The exact numbers for each
release are in `sizes.tsv` on the release page.

## Set it up (LuCI)

**Network > Phone uplink** (GL.iNet: open `http://192.168.8.1/cgi-bin/luci`;
GL's own web UI does not show this interface, LuCI does).

**USB cable**
1. LuCI: *Add a phone uplink*, Connection **USB cable** (or **USB when
   plugged in, else Wi-Fi**), **Set up**.
2. Plug the phone into the router and unlock it. The router switches it to
   USB accessory mode and Android asks *Open Errant Solutions ETPH to handle
   Internet sharing for router <name>?* (some phones first ask *Allow
   Errant Solutions ETPH to access ...?*). Tick *Always open Errant Solutions
   ETPH when ... is connected* and tap **OK**: ETPH starts sharing (ETPH Pro
   with *Start when the computer asks* on; otherwise tap **Start** in ETPH,
   any mode). While it waits, LuCI says *Phone found (...) - open ETPH on the
   phone and tap OK*.
3. Older ETPH on the phone, or *USB link: USB debugging (adb) only* in the
   interface's advanced settings: turn on Settings > Developer options >
   *USB debugging*; the phone asks *Allow USB debugging?* once: compare the
   fingerprint with the one the LuCI page shows, tick *Always allow from this
   computer*, tap **Allow**. Samsung phones with **Auto Blocker** on
   (Settings > Security and privacy > Auto Blocker) block USB debugging on the
   cable. The accessory link needs no USB debugging; if the phone shows no
   *Open ETPH ...?* prompt when plugged in, turn Auto Blocker off (it blocks
   "commands by USB cable", which may include accessory mode).

Plugging the phone in starts the uplink right away (hotplug); unplugging
it takes the interface down, and with `auto` the router falls back to the
phone over Wi-Fi. The phone charges from the router's USB port while
plugged in (slowly on low-power ports). Android's own *USB tethering*
(RNDIS/NCM, which OpenWrt can use with `kmod-usb-net-rndis`) is a separate
feature and not needed for ETPH: leave it off. It is an alternative when a
carrier allows tethering, but then the traffic counts as hotspot traffic;
ETPH's traffic is the phone's own.

**Wi-Fi**
1. Join the phone to the router's Wi-Fi (or the router to the phone's
   hotspot).
2. Open ETPH, choose **WiFi**, tap **Start**. The app shows the phone's
   address and a pairing token.
3. LuCI: *Add a phone uplink*, Connection **Wi-Fi**, **Find phone** (or type
   the address), enter the token, **Set up**. The link is TLS 1.3 pinned to
   that token; *Unpair* forgets it.

The first setup asks to restart the router's network once so it loads the
new protocol (all links drop for a few seconds; a repeater re-joins its
upstream Wi-Fi). Say no and reboot later if that is a bad moment. A
repeater with more than one Wi-Fi client network on the same radio (for
example an old one with a wrong password) can fail to re-join after the
restart, because one radio can only follow one channel: disable the client
networks you don't use (Network > Wireless) before setting up. The page then shows the phone's model, the
connection, current speed and data used, with *Reconnect now*, *Unpair*
and *Remove*.

Mobile data must be on: when the phone is on the router's own Wi-Fi, ETPH
sends the router's traffic out over mobile data (never back over that
Wi-Fi, which would loop).

## Set it up (UCI / shell)

```sh
uci set network.phone=interface
uci set network.phone.proto=etph
uci set network.phone.transport=usb          # or: wifi, auto
# uci set network.phone.host=192.168.8.153   # wifi: the phone's address
# uci set network.phone.token=XXXXXXXXXXXXXXXX
# uci set network.phone.metric=10            # optional: route priority (unset = 0)
uci add_list firewall.@zone[1].network=phone # the wan zone: NAT for the LAN
uci commit; /etc/init.d/network restart; /etc/init.d/firewall reload
ifstatus phone
```

Options (the same table, with the matching `etphonehome` flag, is in
`openwrt/uci-cli-map.tsv`; `openwrt/test/uci-map-test.py` checks it against
the scripts and the LuCI form). "-" means no default or no flag.

| UCI option | CLI flag | Default | Values | In LuCI |
|---|---|---|---|---|
| `transport` | subcommand `usb` / `wifi` / `auto` | `usb` | `usb`, `wifi`, `auto` | yes |
| `host` | `--host` | - | phone address | yes (wifi, auto) |
| `port` | `--port` (auto: also `--wifi-port`) | `8888` | port | yes |
| `token` | `$ETPH_TOKEN` (`--token`) | - | pairing token | yes (wifi, auto) |
| `tls` | `--no-tls` when `0` | `1` | `0`, `1` | yes (wifi, auto) |
| `serial` | `--adb-serial` | - | USB serial | yes (usb, auto) |
| `usb_link` | `--usb-link` | `auto` | `auto`, `aoa`, `adb` | yes (usb, auto) |
| `ipaddr` | `--tun-address` | `10.0.0.1/24` | `A.B.C.D/prefix` | yes |
| `peeraddr` | `--tun-peer` | next address | `A.B.C.D` | yes |
| `defaultroute` | - (netifd) | `1` | `0`, `1` | yes |
| `peerdns` | - (netifd) | `1` | `0`, `1` | yes |
| `dns` | - (netifd) | - | IPv4 list | yes |
| `metric` | - (netifd) | `0` | number | yes |
| `loglevel` | - (`RUST_LOG`) | `info` | `error`, `warn`, `info`, `debug` (`trace`) | yes |
| `auto` | - | `1` | `0`, `1` | no |

The script always passes `--reconnect --max-retries 0` (retry forever).
Router-wide: `/etc/config/etph` (`keygen`, default `1`: create the router's
adb key at boot). With `option auto '0'` a usb uplink is started when a
phone is plugged in and stopped when it is unplugged (an `auto` uplink is
started on plug-in, and falls back to Wi-Fi when unplugged).

**`auto` is a router-only transport.** The desktop and Android apps have
profile types usb, wifi and bluetooth only; `auto` (USB when a phone is
plugged in, else Wi-Fi given `host` and `token`) exists only in the
router's UCI/LuCI, because a router has no one to pick a cable or network
each time. **Bluetooth is not a transport on routers** (OpenWrt rarely has
BlueZ); LuCI says so.

**TLS** (`tls`) applies to the Wi-Fi part of `wifi` and `auto` uplinks;
USB links are not TLS (the cable is the link). Turn it off only when the
app's "Require encryption" switch is off.

**DNS**: the phone's DNS server is used unless `peerdns` is `0`; servers in
`dns` are always added, whatever `peerdns` is (LuCI shows the field
always and says so). Lower `metric` wins when several uplinks are up.

Logs: `logread -e etph` (structured `key=value` lines; level via `loglevel`,
see [LOGGING.md](LOGGING.md)).
Status for scripts: `/var/run/etph/<interface>.json`.

## How it works

- `/lib/netifd/proto/etph.sh` starts the client (`etphonehome usb|wifi
  --no-routes ...`) under netifd. The client creates the `etph-<name>` TUN
  device and, each time a session with the phone comes up or ends, runs
  `/lib/netifd/etph-hook`, which reports the link to netifd like pppd's
  ip-up/ip-down. netifd owns the default route (with the interface metric),
  DNS (dnsmasq) and the firewall zone; mwan3 tracks it like any WAN.
- The client keeps running and reconnects by itself (backoff up to a minute);
  plugging a phone into USB (hotplug) or *Reconnect now* makes it retry
  immediately.
- USB: the client finds the phone's ADB interface in sysfs, claims it
  through usbfs, authenticates with the router's RSA key (created once at
  install, `/etc/etph/.android/adbkey`, the same format adb uses) and opens
  a stream to the app's port, exactly what `adb forward` would do, without
  adb. The key directory is kept across sysupgrade, so the phone stays
  paired. A keep-settings sysupgrade drops added packages: reinstall ETPH
  afterwards (the settings are kept).
- The phone's side is the same as for a computer: the app relays the
  router's connections through ordinary phone sockets.

## What is tested

- CI (`CI openwrt.yml`, every change and nightly): builds the
  five CPU families and both package formats, then boots real OpenWrt 24.10
  (opkg) and 25.12 (apk) x86_64 VMs with no internet except through the
  phone's networking core: install, LuCI setup, interface up with the
  phone's route and DNS, HTTPS from the router and from a LAN laptop behind
  it, mwan3 tracking, the LuCI page backend through a real LuCI session,
  automatic reconnect after the phone goes away, *Reconnect now*, the USB
  uplink without a phone (key, fingerprint, clear message), unpair,
  uninstall. The built-in ADB host's protocol (auth, Allow prompt, stream,
  flow control) is tested against a fake adbd in unit tests and against the
  real app's adbd on Android emulators (nightly, over adbd's TCP port).
- Real hardware: GL.iNet GL-AR750S (MIPS 24Kc, OpenWrt 25.12) over Wi-Fi to
  a real phone (Samsung, Android 13). USB on real router hardware: see the
  release notes for its status.
