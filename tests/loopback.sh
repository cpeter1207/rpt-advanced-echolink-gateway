#!/bin/sh
# Both the process driver and directory independently reject host networking.
set -eu
if [ -n "${RPTADV_TEST_PARENT_NETNS:-}" ]; then
    if [ "${1:-}" = --package-smoke ]; then
        shift
        exec python3 tests/worker.py "$@" "$RPT_ADVANCED_LIBDIR" --package-smoke
    fi
    python3 tests/worker.py "$@" "$RPT_ADVANCED_LIBDIR"
    python3 tests/proxy.py "$@" "$RPT_ADVANCED_LIBDIR"
    python3 tests/qso.py "$@" "$RPT_ADVANCED_LIBDIR"
    if [ -n "${RPTADV_TEST_STANDALONE:-}" ]; then
        python3 tests/station.py "$1" "$RPTADV_TEST_STANDALONE"
    fi
    exit 0
fi
RPTADV_TEST_PARENT_NETNS=$(readlink /proc/self/ns/net)
export RPTADV_TEST_PARENT_NETNS
exec unshare --user --map-root-user --net -- \
    sh -ec "ip link set lo up; exec \"\$@\"" sh \
    sh "$0" "$@"
