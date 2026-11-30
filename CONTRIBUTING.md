# Contributing

Build with a current stable Rust toolchain and a sibling `magicmtn` checkout at the revision in [SDK_REVISION](SDK_REVISION). Python 3.11 or later is needed for packaging.

```sh
cp .cargo/config.toml.example .cargo/config.toml
cargo build --locked
```

Adjust the ignored Cargo config for your checkout layout. Keep the SDK and provider-framework patches on the same revision. Update the revision and lockfile together when adopting SDK changes.

## Verification

```sh
cargo fmt --check
cargo test --locked
cargo test --locked --lib --no-default-features
cargo clippy --locked --all-targets -- -D warnings
cargo check --locked --lib --no-default-features
python3 -m unittest discover -s tests -p 'test_*.py'
```

Tests use loopback HTTP, fake credentials, and credential-free RPC. They cover routing, ADC header renewal, chat and tool normalization, Google thought signatures, safe failure diagnostics, response limits, persistent dispatch, and protocol v1/v5 compatibility. They also cover GKE Job ownership and lifetime, namespace/network policy checks, mutation failure reconciliation, and native Kubernetes WebSocket exec. Python tests execute the bounded sandbox helper locally, including timeout and process cleanup. They allocate no Google resources.

For live verification, configure ADC as described in the [usage guide](USAGE.md), then test ordinary chat and a function-tool round trip through your SDK host. For sandbox validation, use a dedicated, configured GKE microVM cluster to prepare Canonical, create a short-lived sandbox, run a bounded command, check status and confirm Job/Pod deletion. Record sanitized results separately from local checks.

## Packaging

```sh
./package.sh
```

Build natively for the target platform. The archive at `dist/google-<version>-<os>-<arch>.tar.gz` contains `provider` and `package.json`. The manifest records protocol v5 and the executable's SHA-256 checksum. Cargo publication is disabled; no license is declared in this repository.

Keep the `Cargo.toml`, `Cargo.lock`, and `src/` layout usable by SDK hosts that stage source builds. Preserve provider ID `google`, binary name `magicmtn-provider-google`, lazy ADC initialization, and credential-free discovery. Changed release binaries require a new version and digest.
