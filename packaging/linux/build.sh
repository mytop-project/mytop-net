#!/bin/sh
# Packs libonii-net, mytop-net's shared library (mytop-project/tracker#1035, section 7), as a .deb and an .rpm
# named for its ABI (libonii-net0.2), so a breaking release installs beside the old one until nothing needs it.
#
#   sh packaging/linux/build.sh <x86_64|aarch64> <built libonii_net.so> <output folder>
#
# Needs curl, sha256sum, readelf and tar. nfpm is fetched at the version and hash below.
set -eu
here=$(cd "$(dirname "$0")" && pwd)
root=$(cd "$here/../.." && pwd)
ARCH=$1 LIB=$2 OUT=$3
die() { echo "build.sh: $*" >&2; exit 1; }
NFPM_VERSION=2.47.0
NFPM_SHA256_x86_64=0660ca602b2d2d2ae4781a06c692b3eeb9d437ffea05b831d76e41f4a3188783
NFPM_SHA256_aarch64=1c0f5f2999b9a974bfb04fdb0cc3306096de530ac5dbb25d739cc5f5219c919c
case $ARCH in
x86_64) NFPM_ARCH=amd64 NFPM_DL=x86_64 RPM_ARCH=x86_64 DEB_MULTIARCH=x86_64-linux-gnu ;;
aarch64) NFPM_ARCH=arm64 NFPM_DL=arm64 RPM_ARCH=aarch64 DEB_MULTIARCH=aarch64-linux-gnu ;;
*) die "x86_64 or aarch64, not $ARCH" ;;
esac
[ -f "$LIB" ] || die "$LIB is missing"
PKG_VERSION=$(sed -n '/^\[workspace.package\]/,/^\[/{s/^version *= *"\(.*\)"/\1/p}' "$root/Cargo.toml" | head -n1)
case $PKG_VERSION in 0.*) ABI=0.$(echo "$PKG_VERSION" | cut -d. -f2) ;; *) ABI=${PKG_VERSION%%.*} ;; esac
PKG_RELEASE=${PKG_RELEASE:-1}
WORK=$(mktemp -d)
trap 'rm -rf "$WORK"' EXIT
mkdir -p "$OUT" "$WORK/tools" "$WORK/stage/lib" "$WORK/stage/include" "$WORK/pkgfiles"

eval "sum=\$NFPM_SHA256_$ARCH"
curl -fsSL -o "$WORK/tools/nfpm.tar.gz" "https://github.com/goreleaser/nfpm/releases/download/v$NFPM_VERSION/nfpm_${NFPM_VERSION}_Linux_$NFPM_DL.tar.gz"
echo "$sum  $WORK/tools/nfpm.tar.gz" | sha256sum -c - >/dev/null || die "nfpm does not match its pinned hash"
tar -xzf "$WORK/tools/nfpm.tar.gz" -C "$WORK/tools" nfpm

L=$WORK/stage
install -m 755 "$LIB" "$L/lib/libonii-net.so.$ABI"
readelf -d "$L/lib/libonii-net.so.$ABI" | grep -qF "Library soname: [libonii-net.so.$ABI]" ||
    die "$LIB does not carry the soname libonii-net.so.$ABI"
install -m 644 "$root/abi/onii-net.h" "$L/include/onii-net.h"
install -m 644 "$root/LICENSE" "$L/LICENSE"
printf '#!/bin/sh\nldconfig 2>/dev/null || true\n' >"$WORK/pkgfiles/ldconfig.sh"
chmod 755 "$WORK/pkgfiles/ldconfig.sh"
LIB_GLIBC_MIN=$(grep -aoE 'GLIBC_[0-9]+\.[0-9]+(\.[0-9]+)?' "$L/lib/libonii-net.so.$ABI" | sed 's/GLIBC_//' | sort -Vu | tail -n1)
[ -n "$LIB_GLIBC_MIN" ] || LIB_GLIBC_MIN=2.17
STAGE=$L PKGFILES=$WORK/pkgfiles
export NFPM_ARCH PKG_VERSION PKG_RELEASE STAGE PKGFILES ABI DEB_MULTIARCH LIB_GLIBC_MIN
# nfpm does not expand its environment in file paths, so fill the config in.
cp "$here/nfpm-libonii-net.yaml" "$WORK/nfpm.yaml"
for v in NFPM_ARCH PKG_VERSION PKG_RELEASE STAGE PKGFILES ABI DEB_MULTIARCH LIB_GLIBC_MIN; do
    sed -i "s|\${$v}|$(printenv "$v")|g" "$WORK/nfpm.yaml"
done
# shellcheck disable=SC2016
if grep -q '\${' "$WORK/nfpm.yaml"; then die "nfpm-libonii-net.yaml has a variable build.sh does not fill"; fi
FULL=$PKG_VERSION-$PKG_RELEASE
"$WORK/tools/nfpm" package --config "$WORK/nfpm.yaml" --packager deb --target "$OUT/libonii-net${ABI}_${FULL}_$NFPM_ARCH.deb"
"$WORK/tools/nfpm" package --config "$WORK/nfpm.yaml" --packager rpm --target "$OUT/libonii-net$ABI-$FULL.$RPM_ARCH.rpm"
ls -l "$OUT"
