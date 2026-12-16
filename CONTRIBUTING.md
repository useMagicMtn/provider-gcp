# Contributing

Build with a current stable Rust toolchain and Python 3.11 or later. Use the public [MagicMtn SDK source](https://github.com/useMagicMtn/provider-sdk) at the revision in [SDK_REVISION](SDK_REVISION). For a new sibling checkout, run these commands from this repository:

```sh
jj git clone https://github.com/useMagicMtn/provider-sdk ../provider-sdk
jj -R ../provider-sdk edit "$(cat SDK_REVISION)"
```

Configure Cargo and build:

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

Tests use loopback HTTP, fake credentials, and credential-free RPC. They cover routing, ADC header renewal, chat and tool normalization, Google thought signatures, safe failure diagnostics, response limits, persistent dispatch, and protocol v1/v5 compatibility and v2/v4 broker setup. They also cover GKE Job ownership and lifetime, namespace/network policy checks, mutation failure reconciliation, and native Kubernetes WebSocket exec. Python tests execute the bounded sandbox helper locally, including timeout and process cleanup. They allocate no Google resources.

For live verification, configure ADC as described in the [usage guide](USAGE.md), then test ordinary chat and a function-tool round trip through your SDK host. For sandbox validation, use a dedicated, configured GKE microVM cluster to prepare Canonical, create a short-lived sandbox, run a bounded command, check status and confirm Job/Pod deletion. Record sanitized results separately from local checks.

## Packaging

```sh
./package.sh
```

Build natively for the target platform. The archive at `dist/gcp-<version>-<os>-<arch>.tar.gz` contains `provider`, `package.json`, and the Apache-2.0 `LICENSE` with copyright attribution. The manifest records protocol v4 and the executable's SHA-256 checksum. Archive metadata is normalized so packaging the same binary produces the same archive. Cargo publication is disabled; users install native packages through the MagicMtn Registry.

Verify the generated archive through the SDK's installer:

```sh
cargo test --locked --test protocol packaged_archive_installs_and_discovers_without_credentials -- --ignored
```

The test installs into a temporary provider store, verifies package identity and license preservation, and discovers capabilities without Google credentials or network access. CI runs it on Apple Silicon macOS and x86-64/ARM64 Linux after the regular checks and packaging.

Version tags use `v<version>` matching `Cargo.toml`. The release workflow runs CI on all three platforms, builds and checks the archives, and creates a draft GitHub release with a `SHA256SUMS` file. Review the draft and complete live validation before distributing the release. Registry publication is managed separately from GitHub releases.

Keep the `Cargo.toml`, `Cargo.lock`, and `src/` layout usable by SDK hosts that stage source builds. Publish Registry packages as `gcp` and preserve legacy provider ID `google`, binary name `magicmtn-provider-google`, lazy ADC initialization, and credential-free discovery. Changed release binaries require a new version and digest.

## Provider setup and library integration

`ProviderSetup` validates project, inference location, existing GKE routing, and an optional ADC file reference. It verifies project identity with a read-only Resource Manager `projects.get` call, and stores the project number separately from any credentials. Configuration and verification can check GKE prerequisites but allocate no resources. Keep stable project identity across credential rotation and keep raw credential errors out of diagnostics.

The broker declaration has no required secret fields. Empty credential bundles select ADC; supplied fields form a Google credential document, or one `GOOGLE_CREDENTIALS_JSON` string contains the full document. Supplied data never falls back to ADC. Saved settings use the `MAGICMTN_GOOGLE_` prefix and are delivered by the SDK host; users set them through `magic provider configure`.

The executable accepts broker startup protocols v2/v4 and retains direct ADC protocols v1/v5. Discovery is credential- and network-independent. Runtime credentials and routing are loaded lazily, and tokens refresh through the Google authentication library.

Disable default features for library embedding. `GoogleProvider::new(config, credentials)` accepts explicit `GoogleConfig` routing and Google credentials. `with_gke_config` selects existing GKE resources for embedded use. `from_credential` is the broker entry point. `from_env` retains the legacy direct ADC interface with `GOOGLE_CLOUD_PROJECT`, `GOOGLE_CLOUD_LOCATION`, and the host's ADC chain; it is not used by broker startup.

Build with `cargo build --release --features inference-only` to expose chat and model discovery operations through the executable. The default build exposes inference and GKE sandbox operations.

SDK hosts call `InferenceBackend::list_models()` or the `inference_models_list` RPC operation to refresh model discovery.

## Submitting changes

Open a pull request describing the user-visible behavior, compatibility implications, and checks performed. Use [GitHub issues](https://github.com/useMagicMtn/provider-gcp/issues) for bugs and feature requests and the [security policy](SECURITY.md) for vulnerability reports. Keep credentials, local Cargo configuration, and build artifacts out of contributions. Contributions are provided under the [Apache License 2.0](LICENSE).
