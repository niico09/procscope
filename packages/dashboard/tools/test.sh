#!/bin/sh
# Runs every test of the workspace, or the ones named, also on a Linux machine that has desktop
# development headers.
#
# Blood 0.0.22 compiles the C sources of its packages without inline assembly, but the Linux shell
# of `ui` uses it as soon as it finds the headers of a window system, so `blood test` refuses every
# test that reaches `ui`. Views need no window system: this script gives the compiler a system root
# without those headers and leaves every other setting alone.
#
# Usage, from the workspace root: packages/dashboard/tools/test.sh [blood test arguments]
set -eu

root=$(mktemp -d)
trap 'rm -rf "$root"' EXIT INT TERM
mkdir -p "$root/sys/usr/include" "$root/bin"
for path in /usr/include/*; do
  case "${path##*/}" in
    wayland*|xcb|xkbcommon|dbus*|webgpu|fontconfig|X11) ;;
    *) ln -s "$path" "$root/sys/usr/include/" ;;
  esac
done
for name in lib lib64 bin; do
  if [ -e "/usr/$name" ]; then ln -s "/usr/$name" "$root/sys/usr/$name"; fi
  if [ -e "/$name" ]; then ln -s "/$name" "$root/sys/$name"; fi
done

clang=$(command -v clang)
printf '#!/bin/sh\nexec "%s" --sysroot="%s" "$@"\n' "$clang" "$root/sys" > "$root/bin/clang"
chmod +x "$root/bin/clang"

BLOOD_CC="$root/bin/clang" blood test "$@"
