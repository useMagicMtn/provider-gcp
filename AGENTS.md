# Agent development guide

Read [CONTRIBUTING.md](CONTRIBUTING.md) for development and packaging, and [USAGE.md](USAGE.md) for configuration and inference contracts. Use the [Google Rust Guide](https://google.github.io/styleguide/rustguide.html).

## Setup and checks

Copy `.cargo/config.toml.example` to the ignored `.cargo/config.toml` and adjust sibling SDK paths as needed.

```sh
cargo build --locked
cargo fmt --check
cargo test --locked
cargo test --locked --lib --no-default-features
cargo clippy --locked --all-targets -- -D warnings
cargo check --locked --lib --no-default-features
```

Tests use loopback HTTP, fake credentials, and credential-free discovery; they allocate no Google Cloud resources. Use `./package.sh` to verify packaging. Report live validation separately.

## Code map

- `src/lib.rs`: routing, credentials, HTTP transport, chat translation, and `InferenceBackend`.
- `src/main.rs` and `src/rpc.rs`: combined persistent sandbox and inference RPC entry point.
- `src/setup.rs`: explicit project configuration, optional broker credentials, ADC, and read-only project verification.
- `src/sandbox/backend.rs`: SDK sandbox trait adaptation and lazy ADC loading.
- `src/sandbox/gke.rs`: GKE routing, TLS, isolation checks, immutable references, Job lifecycle and native Kubernetes exec.
- `src/sandbox/agent.py`, `src/sandbox/idle.py`: bounded in-sandbox command execution and process cleanup.
- `examples/gke-*.json`: operator-installed RBAC and sandbox network policy.
- `src/tests.rs`: mock HTTP and library contract tests.
- `tests/protocol.rs`: executable protocol and SDK protocol compatibility.
- `package.sh`: native executable archive and checksum manifest.

## Compatibility boundaries

- The product name is Provider for Google Cloud. Use Registry name `gcp` while preserving legacy provider ID `google`, executable `magicmtn-provider-google`, broker protocol v4 with v2 and direct ADC v1/v5 compatibility, task `chat`, and public library interfaces.
- Preserve lazy configuration and ADC initialization. Discovery and shutdown must work without credentials or network access. Stdout belongs to protocol JSON; diagnostics belong on stderr.
- Keep Google-only HTTPS routing, disabled redirects, request deadlines, and no automatic inference replay. Keep credentials on the host; never log tokens, prompts, upstream response bodies, or credential errors.
- Preserve parameter validation, tool-call IDs, thought signatures and other Google metadata, token usage, finish reasons, and text normalization across the SDK boundary.
- Keep the library usable with default features disabled. Keep dependencies and `Cargo.lock` stable unless an update is part of the task.
- Do not commit `.cargo/config.toml`, credentials, `target/`, or `dist/`. Keep Cargo publication disabled. Distribute native packages through the MagicMtn Registry under Apache-2.0 and include `LICENSE` in every archive.

## SDK and failures

Pin the SDK and provider framework together using `SDK_REVISION`. Keep Cargo package metadata and the native archive protocol in sync. Preserve the `Cargo.toml`, `Cargo.lock`, and `src/` source-build layout.

Return validated SDK `ProviderFailure` values with provider-owned reasons and recovery actions. Never forward arbitrary upstream text, URLs, credential paths, prompts or tokens. Bound request IDs and retry delays. Keep inference replay disabled and report live validation separately from mock tests. GKE uses only existing infrastructure and the microvm RuntimeClass. Keep UID preconditions, scoped references, network policy checks, token-free sandbox configuration, literal argv, output bounds and process-group cleanup. Do not replay mutations or exec after uncertain outcomes.

Keep README.md focused on installation, configuration, and use. Put all source builds, SDK setup, tests, library integration, and packaging instructions in CONTRIBUTING.md. Use the credential broker for supplied credentials and preserve keyless ADC without requiring dummy secrets.
