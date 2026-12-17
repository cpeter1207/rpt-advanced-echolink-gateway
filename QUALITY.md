# Verification

Run focused cases first. Use the maintained labeled launcher, freshly pull
the Intel Debian 13 quality image and record the digest. Clean only labeled
project containers. Before pushing, run make lint static-analysis without
rewriting source. Fast checks run on pushes. Pull requests require make
quality once, make platform-verify on native Debian 13 amd64 and arm64
and make coverage on amd64. Require 100% production line and branch
coverage. Test-only code stays out of production totals.

Warnings are errors. Rustfmt, Clippy, Ruff and generated documentation
must pass. The repository contains no hand-written C or C++ code. Debian
12 is manual only. A release can package only a previously verified main
revision. Keep the controller selected until the separate integration,
withdrawal, restart and rollback gates pass.


The AMD64 platform gate runs the workspace and real loopback suites once
under instrumentation with `make coverage-generate`. Optimized install and
Debian package checks are independent and do not rerun that suite. The
subsequent `make coverage` validates the unchanged strict report and its
source/toolchain/native-provider evidence; it never regenerates coverage.
ARM64 runs the normal suite once and the same optimized package checks.

The native workflow prepares the signed SDK and locked Cargo sources in
a connected container without running tests, then verifies in the same
image with networking disabled and Cargo offline. Both the launcher and
the existing fixture guard require a separate, loopback-only namespace.
