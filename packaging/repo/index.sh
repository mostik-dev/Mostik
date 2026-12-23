#!/usr/bin/env bash
# Writes the files of the apt and rpm repositories for a release, signed with the one secret key of
# the GnuPG home.
#   packaging/repo/index.sh <version> <Mostik_linux_amd64.deb> <Mostik_linux_x86_64.rpm> <output directory>
#
# They are the files of a release tagged "repodata" in mostik-dev/packages, next to releases with copies
# of the packages: all have one address to start from, .../releases/download/. The index is at repodata/,
# where dnf and zypper look for it, and the packages at v<version>/. Needs apt-ftparchive (apt-utils) and createrepo_c.
set -euo pipefail

version=$1 deb=$2 rpm=$3 out=$(realpath -m "$4")
here=$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)
work=$(mktemp -d)
trap 'rm -rf "$work"' EXIT

mkdir -p "$out" "$work/v$version"
cp "$deb" "$rpm" "$work/v$version/"
cd "$work"

createrepo_c --quiet --no-database .
gpg --batch --yes --detach-sign --armor repodata/repomd.xml
mv repodata/* "$out/"

mkdir apt
apt-ftparchive packages "v$version" > apt/Packages
apt-ftparchive -o APT::FTPArchive::Release::Origin=Mostik -o APT::FTPArchive::Release::Label=Mostik \
  -o APT::FTPArchive::Release::Suite=repodata -o APT::FTPArchive::Release::Architectures=amd64 \
  release apt > Release
gpg --batch --yes --clearsign --digest-algo SHA512 -o apt/InRelease Release
mv apt/* "$out/"

gpg --batch --armor --export > "$out/mostik.asc"
cp "$here/mostik.sources" "$here/mostik.repo" "$out/"
