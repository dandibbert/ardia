# Test builds

`.github/workflows/build-macos.yml` builds and publishes the Ardia Test app. When GitHub's macOS runners
queue for too long, `m1-queue-fallback.mjs` hands the build to the M1 build hub.

Run `scripts/test-signing-cert.sh` once to make the certificate that signs these builds. It prints the
`TEST_SIGNING_P12` and `TEST_SIGNING_P12_PASSWORD` secrets to add. Keep using the same certificate: the update
key is derived from it, and installed test builds trust only that key.

`dandibbert/mac-build-hub` builds older commits too, so it still calls the paths from before the crates were
renamed. `scripts/build-gpui-macos.sh` and `scripts/release/gpui-archive.sh` run `scripts/build/macos.sh` and
`scripts/release/archive.sh`, and the links in `crates/ardia-app/` and `packages/ardiacore/` point at the moved
files. Delete them once the hub's workflow uses the new paths.
