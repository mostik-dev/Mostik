#!/usr/bin/env bash
# Writes PKGBUILD and .SRCINFO of the AUR package mostik-bin for a release.
#   packaging/aur/render.sh <version> <deb> <output directory>
# .SRCINFO is what `makepkg --printsrcinfo` would print; written here because CI runs on Ubuntu.
set -euo pipefail

version=$1 deb=$2 out=$3
here=$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)
[[ $version =~ ^[0-9]+\.[0-9]+\.[0-9]+$ ]] || { echo "not a release version: $version" >&2; exit 2; }
sum=$(sha256sum "$deb" | cut -d' ' -f1)

mkdir -p "$out"
sed -e "s/@VERSION@/$version/" -e "s/@SHA256_DEB@/$sum/" "$here/PKGBUILD" > "$out/PKGBUILD"

(
  # shellcheck source=/dev/null
  source "$out/PKGBUILD"
  field() {
    local value
    for value in "${@:2}"; do printf '\t%s = %s\n' "$1" "$value"; done
  }
  printf 'pkgbase = %s\n' "$pkgname"
  field pkgdesc "$pkgdesc"
  field pkgver "$pkgver"
  field pkgrel "$pkgrel"
  field url "$url"
  field arch "${arch[@]}"
  field license "${license[@]}"
  field depends "${depends[@]}"
  field optdepends "${optdepends[@]}"
  field provides "${provides[@]}"
  field conflicts "${conflicts[@]}"
  field noextract "${noextract[@]}"
  field options "${options[@]}"
  field source "${source[@]}"
  field sha256sums "${sha256sums[@]}"
  printf '\npkgname = %s\n' "$pkgname"
) > "$out/.SRCINFO"
