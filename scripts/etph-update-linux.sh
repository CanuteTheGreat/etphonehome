#!/bin/sh
# Update the Linux ETPH client in place (the tarball from a release), keeping the old one on any failure.
#
#   sh etph-update-linux.sh [--dest /usr/local/bin/etphonehome] [<tag>]     (default: the latest release)
#
# ETPH has no self-updater; this is what a user does by hand, as one command:
#   download etphonehome-linux-<tag>.tar.gz and SHA256SUMS, refuse unless the hash is listed and matches
#   (and the SHA256SUMS signature is good when gpg and ETPH_SIGNING_KEY=<keys/release-signing.asc> are given),
#   unpack beside the old binary, run the new one (--version must report <tag>), keep the old one as
#   <dest>.previous, swap with a rename, run the installed one again and put the old one back if that fails.
# Config (~/.config/etphonehome/config.toml, --config files) and the adb key (~/.android/adbkey) are never touched.
# Overrides: ETPH_DOWNLOAD_BASE (default https://errant.solutions/download/etphonehome, <base>/<tag>/<file>),
#            ETPH_API (latest-release lookup, default the GitHub API).
set -eu
DEST=/usr/local/bin/etphonehome
TAG=
BASE=${ETPH_DOWNLOAD_BASE:-https://errant.solutions/download/etphonehome}
API=${ETPH_API:-https://api.github.com/repos/CanuteTheGreat/etphonehome}

die() { echo "etph-update: $*" >&2; exit 1; }
safe() { case "$1" in ''|*[!0-9A-Za-z.+_-]*) return 1 ;; esac; }

while [ $# -gt 0 ]; do
	case "$1" in
	--dest) [ $# -ge 2 ] || die "--dest needs a path"; DEST=$2; shift ;;
	v*) TAG=$1 ;;
	*) echo "usage: etph-update-linux.sh [--dest <path of etphonehome>] [<tag>]" >&2; exit 2 ;;
	esac
	shift
done
fetch() { # fetch <url> <file>
	if command -v curl >/dev/null 2>&1; then curl -fsSL --retry 2 -o "$2" "$1"; else wget -q -O "$2" "$1"; fi
}
if [ -z "$TAG" ]; then
	command -v curl >/dev/null 2>&1 && TAG=$(curl -fsSL "$API/releases/latest" | sed -n 's/.*"tag_name": *"\([^"]*\)".*/\1/p') ||
		TAG=$(wget -q -O - "$API/releases/latest" | sed -n 's/.*"tag_name": *"\([^"]*\)".*/\1/p')
	[ -n "$TAG" ] || die "cannot find the latest release (no internet? pass the tag)"
fi
case "$TAG" in v[0-9]*) ;; *) die "not a release tag: $TAG" ;; esac
safe "$TAG" || die "not a release tag: $TAG"
case "$(uname -m)" in
x86_64 | amd64) ARCH= ;;
aarch64 | arm64) ARCH=aarch64- ;;
*) die "no Linux client build for $(uname -m)" ;;
esac
FILE=etphonehome-linux-$ARCH$TAG.tar.gz

DIR=$(dirname "$DEST")
[ -d "$DIR" ] && [ -w "$DIR" ] || die "cannot write to $DIR (run as root, or pass --dest)"
W=$(mktemp -d "$DIR/.etph-update.XXXXXX")
trap 'rm -rf "$W"' EXIT
OLDV=$("$DEST" --version 2>/dev/null || echo "none")

fetch "$BASE/$TAG/SHA256SUMS" "$W/SHA256SUMS" && [ -s "$W/SHA256SUMS" ] || die "cannot download $BASE/$TAG/SHA256SUMS: refusing to install an unverified client (still $OLDV)"
fetch "$BASE/$TAG/$FILE" "$W/$FILE" || die "cannot download $BASE/$TAG/$FILE (still $OLDV)"
want=$(awk -v n="$FILE" '$2 == n || $2 == "*" n { print $1; exit }' "$W/SHA256SUMS")
[ -n "$want" ] || die "$FILE is not listed in the release's SHA256SUMS: not installing (still $OLDV)"
got=$(sha256sum "$W/$FILE" | awk '{ print $1 }')
[ "$want" = "$got" ] || die "$FILE does not match the release's SHA256SUMS (expected $want, got $got): not installing (still $OLDV)"
if [ -n "${ETPH_SIGNING_KEY:-}" ] && command -v gpg >/dev/null 2>&1; then
	fetch "$BASE/$TAG/SHA256SUMS.asc" "$W/SHA256SUMS.asc" || die "cannot download SHA256SUMS.asc (still $OLDV)"
	export GNUPGHOME="$W/gnupg"; mkdir -m 700 "$GNUPGHOME"
	gpg --batch -q --import "$ETPH_SIGNING_KEY" 2>/dev/null || die "cannot import $ETPH_SIGNING_KEY"
	gpg --batch -q --verify "$W/SHA256SUMS.asc" "$W/SHA256SUMS" 2>/dev/null || die "SHA256SUMS signature is not valid: not installing (still $OLDV)"
	echo "etph-update: SHA256SUMS signature ok"
fi

mkdir "$W/x"
tar -C "$W/x" -xzf "$W/$FILE" etphonehome || die "$FILE is not a usable archive: not installing (still $OLDV)"
chmod 755 "$W/x/etphonehome"
NEWV=$("$W/x/etphonehome" --version 2>&1) || die "the new client does not run here ($NEWV): not installing (still $OLDV)"
[ "$NEWV" = "etphonehome ${TAG#v}" ] || die "the downloaded client reports '$NEWV', expected 'etphonehome ${TAG#v}': not installing (still $OLDV)"

[ ! -e "$DEST" ] || cp -p "$DEST" "$DEST.previous"
mv -f "$W/x/etphonehome" "$DEST"
if ! "$DEST" --version >/dev/null 2>&1; then
	if [ -e "$DEST.previous" ]; then mv -f "$DEST.previous" "$DEST"; die "the installed client does not run: put $OLDV back"; fi
	die "the installed client does not run"
fi
echo "etph-update: $OLDV -> $NEWV ($DEST; the old client is kept as $DEST.previous). Config and the adb key were not touched."
