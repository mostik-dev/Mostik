#!/usr/bin/env bash
# Installs Mostik's deb or rpm with the system's package manager and checks that the program finds
# all its libraries. Run as root in a throwaway container of the distribution:
#   docker run --rm -v "$PWD:/mostik:ro" debian:12 bash /mostik/scripts/check-package.sh /mostik/<package>
set -euo pipefail

package=$1
case $package in
  *.deb)
    export DEBIAN_FRONTEND=noninteractive
    apt-get update -qq
    apt-get install -y -qq --no-install-recommends "$package" > /dev/null
    ;;
  *.rpm)
    if command -v zypper > /dev/null; then
      zypper --non-interactive --quiet install --no-recommends --allow-unsigned-rpm "$package"
    else
      dnf install -y -q --setopt=install_weak_deps=False "$package"
    fi
    ;;
  *)
    echo "not a deb or rpm: $package" >&2
    exit 2
    ;;
esac

libraries=$(ldd /usr/bin/mostik 2>&1)
if grep -E 'not found' <<< "$libraries"; then
  echo "Mostik lacks libraries after the install" >&2
  exit 1
fi
# The tray's library is opened at run time: ldd does not know of it.
if ! ldconfig -p | grep -qE 'lib(ayatana-)?appindicator3\.so\.1'; then
  echo "no tray library after the install" >&2
  exit 1
fi
for file in applications/Mostik.desktop applications/mostik.desktop icons/hicolor/128x128/apps/mostik.png; do
  if [ ! -f "/usr/share/$file" ]; then
    echo "no /usr/share/$file after the install" >&2
    exit 1
  fi
done
echo "$(. /etc/os-release && echo "$PRETTY_NAME"): ok"
