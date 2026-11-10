<p align="center">
  <picture>
    <source media="(prefers-color-scheme: dark)" srcset=".github/assets/logo-dark.svg">
    <img src=".github/assets/logo-light.svg" alt="MagicMtn mountain" width="180" height="180">
  </picture>
</p>

# Provider for Google Cloud

MagicMtn provider for Google Cloud. It currently implements managed, non-streaming text chat through the OpenAI-compatible endpoint of Google's Agent Platform (Vertex AI), including function tools, token usage, and finish reasons. Google tool-call metadata, including thought signatures, is preserved across turns.

This is a private provider for MagicMtn Cloud. It is not published to the public provider registry or offered for installation in open source MagicMtn.

The native Rust executable uses Application Default Credentials and needs no Python or `gcloud` at runtime. It currently provides chat inference only; sandbox execution, deployment management, embeddings, streaming, and multimodal tasks are unsupported. Its protocol identity remains `google`.

## Development

Use Rust with edition 2024 support and a sibling `magicmtn` checkout containing the Rust SDK:

```sh
cp .cargo/config.toml.example .cargo/config.toml
cargo build --locked
cargo test --locked
```

Adjust the ignored Cargo config for your checkout layout. Tests use local mock HTTP and fake credentials; they make no Google Cloud calls.

See [CONTRIBUTING.md](CONTRIBUTING.md) for configuration, inference contracts, packaging, and Cloud release requirements. [AGENTS.md](AGENTS.md) records development commands and compatibility boundaries for coding agents.
