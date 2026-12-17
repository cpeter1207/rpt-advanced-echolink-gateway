#!/bin/sh
set -eu
name=rpt-advanced-echolink-gateway
package=$1
test "$(dpkg-deb -f "$package" Package)" = "$name"
test "$(dpkg-deb -f "$package" Version)" = "$(dpkg-parsechangelog -S Version)"
test "$(dpkg-deb -f "$package" Architecture)" = "$(dpkg --print-architecture)"
deps=$(dpkg-deb -f "$package" Depends)
for dependency in \
    'librptadvecholink1 (>= 0.1.0~alpha4-1)' \
    'librptadv-gateway-pcm1 (>= 0.1.0~alpha2-1)' \
    'librptadv-codec-gsm1 (>= 0.1.0~alpha2)' \
    'librptadv-codec-speex1 (>= 0.1.0~alpha2)' \
    'librptadv-jitter-adapter1 (>= 0.1.0~alpha31-1)' \
    'librptadv-control-standalone-adapter1 (>= 0.1.0~alpha31-1)'; do
    printf '%s\n' "$deps" | grep -Fq "$dependency"
done
stage=$(mktemp -d)
trap 'rm -rf "$stage"' EXIT
dpkg-deb -x "$package" "$stage"
sh tests/installed.sh "$stage"
printf "packaged EchoLink worker ELF: "; sha256sum "$stage/usr/libexec/$name"
case " ${DEB_BUILD_OPTIONS:-} " in
    *' nocheck '*) ;;
    *) sh tests/loopback.sh --package-smoke "$stage/usr/libexec/$name" ;;
esac
