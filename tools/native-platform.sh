#!/bin/sh
# SPDX-License-Identifier: GPL-2.0-or-later
set -eu

inside()
{
    test "$(dpkg --print-architecture)" = "$ECHO_ARCH"
    case "$ECHO_MODE" in
        prepare)
            make prepare-native
            ;;
        verify)
            test -f /workspace/build/sdk/.ready
            # Reject connected containers before running any tests.
            PYTHONPATH=/workspace/tests python3 -B -c "from directory import guard; guard()"
            make platform-verify
            if test "$ECHO_ARCH" = amd64; then make coverage; fi
            ;;
        *) exit 2 ;;
    esac
}

if [ "$1" = inside ]; then
    inside
    exit
fi

mode=$1 arch=$2 image=$3 cache=$4
root=$(CDPATH='' cd -- "$(dirname -- "$0")/.." && pwd)
engine=${ECHO_CONTAINER_ENGINE:-docker}
image_id=$("$engine" image inspect --format '{{.Id}}' "$image")
case "$mode" in
    prepare)
        mkdir -p "$cache"
        network=bridge
        offline=false
        parent_netns=
        ;;
    verify)
        network=none
        offline=true
        parent_netns=$(readlink /proc/self/ns/net)
        ;;
    *) exit 2 ;;
esac
"$engine" run --rm --pull never --network "$network" \
    --label rpt_advanced.test=true --label org.rptadvanced.test.project=rpt-advanced-echolink-gateway \
    --env "RPTADV_QUALITY_IMAGE=$image_id" --env CARGO_HOME=/echo-cargo \
    --env "RPTADV_TEST_PARENT_NETNS=$parent_netns" \
    --env "CARGO_NET_OFFLINE=$offline" --env "ECHO_MODE=$mode" --env "ECHO_ARCH=$arch" \
    --volume "$root:/workspace" --volume "$cache:/echo-cargo" --workdir /workspace \
    "$image_id" sh tools/native-platform.sh inside
