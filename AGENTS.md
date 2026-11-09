# Agent development guide

Read [CONTRIBUTING.md](CONTRIBUTING.md) for setup, configuration, inference contracts, and Cloud release requirements. Use the [Google Rust Guide](https://google.github.io/styleguide/rustguide.html).

## Setup and checks

Copy `.cargo/config.toml.example` to the ignored `.cargo/config.toml` and adjust sibling SDK paths as needed.

```sh
cargo build --locked
cargo fmt --check
cargo test --locked
cargo clippy --locked --all-targets -- -D warnings
cargo check --locked --lib --no-default-features
```

Tests use loopback HTTP, fake credentials, and credential-free RPC; they allocate no Google Cloud resources. Use `./package.sh` to verify packaging. Report live validation separately.

## Code map

- `src/lib.rs`: routing, credentials, HTTP transport, chat translation, and `InferenceBackend`.
- `src/main.rs`: persistent inference RPC entry point.
- `src/tests.rs`: mock HTTP and library contract tests.
- `tests/protocol.rs`: executable protocol and SDK protocol compatibility.
- `package.sh`: native executable archive and checksum manifest.

## Compatibility boundaries

- The product name is Provider for Google Cloud. Preserve provider ID `google`, executable `magicmtn-provider-google`, protocol version 1, task `chat`, and public library interfaces.
- Preserve lazy configuration and ADC initialization. Discovery and shutdown must work without credentials or network access. Stdout belongs to protocol JSON; diagnostics belong on stderr.
- Keep Google-only HTTPS routing, disabled redirects, request deadlines, and no automatic inference replay. Keep credentials on the host; never log tokens, prompts, upstream response bodies, or credential errors.
- Preserve parameter validation, tool-call IDs, thought signatures and other Google metadata, token usage, finish reasons, and text normalization across the SDK boundary.
- Keep the library usable with default features disabled. Keep dependencies and `Cargo.lock` stable unless an update is part of the task.
- Do not commit `.cargo/config.toml`, credentials, `target/`, or `dist/`. Keep Cargo publication disabled and do not add public registry installation instructions or a license declaration.

## Cloud integration

Review the sibling `cloud` repository before changing packaging, capabilities, configuration, or features. Preserve the `Cargo.toml`, `Cargo.lock`, and `src/` layout so Cloud can stage sources and supply its own SDK patches.

Google is currently absent from Cloud's release builder and managed credential mapping. Follow CONTRIBUTING's first-rollout requirements; do not claim deployability from local tests alone. ADC needs a dedicated host integration, rather than the existing API-key bundle.

Changed production binaries require a new provider version and digest. Preserve older releases, separate backend/gateway catalogs, and saved session/connection pins. Do not broaden a provider cleanup into a production rollout.
