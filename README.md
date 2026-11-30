<p align="center">
  <picture>
    <source media="(prefers-color-scheme: dark)" srcset=".github/assets/logo-dark.svg">
    <img src=".github/assets/logo-light.svg" alt="MagicMtn logo" width="180" height="180">
  </picture>
</p>

# Provider for Google Cloud

MagicMtn provider for Google Cloud. It implements managed, non-streaming text chat through the OpenAI-compatible endpoint of Google's Agent Platform (Vertex AI), including function tools, token usage, and finish reasons. Google tool-call metadata, including thought signatures, is preserved across turns. It also runs isolated, bounded sandbox commands in GKE microVMs using existing clusters and immutable OCI images.

The native Rust executable uses Application Default Credentials and needs no Python or `gcloud` at runtime. Its protocol identity is `google`; it supports diagnostic protocol v5 and legacy v1.

## Configuration and usage

Configure ADC and project routing on the machine running your MagicMtn SDK host:

```sh
gcloud auth application-default login
export GOOGLE_CLOUD_PROJECT=your-project-id
export GOOGLE_CLOUD_LOCATION=global
```

Use task `chat` with provider `google`, a publisher-qualified model name such as `google/YOUR_MODEL_ID`, and a null model version. For sandbox setup and lifecycle operations, follow [GKE microVM sandboxes](USAGE.md#gke-microvm-sandboxes). See the [usage guide](USAGE.md) for permissions, configuration, inference parameters, library embedding, and recovery guidance.

## Development

Use Rust with edition 2024 support and a sibling `magicmtn` checkout containing the Rust SDK:

```sh
cp .cargo/config.toml.example .cargo/config.toml
cargo build --locked
cargo test --locked
```

Adjust the ignored Cargo config for your checkout layout. Tests use local mock HTTP and fake credentials; they make no Google Cloud calls.

See [CONTRIBUTING.md](CONTRIBUTING.md) for SDK setup, checks, and native packaging.
