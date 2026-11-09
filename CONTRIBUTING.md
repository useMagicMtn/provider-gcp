# Contributing

These instructions are for maintainers of the private Provider for Google Cloud used with MagicMtn Cloud.

## Development setup

Use Rust with edition 2024 support and a sibling `magicmtn` checkout containing its Rust SDK crates. Python 3.11+ is needed only for packaging.

```sh
cp .cargo/config.toml.example .cargo/config.toml
cargo build --locked
```

Adjust the ignored config's SDK paths for your checkout layout. Cloud release builds supply their own SDK patches. Keep `Cargo.lock` committed and update dependencies deliberately.

## Architecture

- `src/lib.rs`: Google-only routing, lazy configuration and credentials, HTTP transport, chat validation and normalization, and the `InferenceBackend` implementation.
- `src/main.rs`: persistent protocol v1 JSON RPC over stdin/stdout, advertising provider `google` and task `chat`.
- `src/tests.rs`: loopback HTTP, rotating fake credentials, routing, chat translation, and error handling.
- `tests/protocol.rs`: executable discovery, dispatch, shutdown, and SDK protocol compatibility.
- `package.sh`: native executable archive and checksum manifest.

Library consumers can disable default features and construct `GoogleProvider::new(config, credentials)`. The `plugin` feature adds the executable and provider framework. `GoogleProvider::from_env()` defers environment and ADC loading until the first valid inference request; discovery and shutdown require neither credentials nor network access.

## Google Cloud configuration

Enable the Vertex AI API (`aiplatform.googleapis.com`) in a billing-enabled project and give the calling principal inference access. Model access, quotas, and location availability must be configured for that project.

For local ADC authentication:

```sh
gcloud auth application-default login
export GOOGLE_CLOUD_PROJECT=your-project-id
export GOOGLE_CLOUD_LOCATION=global
```

Set these variables in the process running the provider and restart the host after configuration changes:

| Variable | Purpose |
| --- | --- |
| `GOOGLE_CLOUD_PROJECT` | Required Google Cloud project for inference routing. |
| `GOOGLE_CLOUD_LOCATION` | Location; defaults to `global`. |
| `GOOGLE_APPLICATION_CREDENTIALS` | Optional ADC credential file configuration; otherwise use the ADC chain. |

The official `google-cloud-auth` library obtains and refreshes credentials with the `cloud-platform` scope. The provider requests authentication headers for each invocation, including ADC quota-project headers. Keep credential files and tokens on the provider host, outside model registrations, RPC payloads, archives, and logs. A fixed access token or Gemini Developer API key is not the authentication interface.

Routing is fixed to Google's public cloud:

```text
global:
https://aiplatform.googleapis.com/v1/projects/PROJECT/locations/global/endpoints/openapi/chat/completions

regional:
https://LOCATION-aiplatform.googleapis.com/v1/projects/PROJECT/locations/LOCATION/endpoints/openapi/chat/completions
```

Project and location accept lowercase ASCII letters, digits, and internal hyphens. They cannot contain URLs or path components. Both are host configuration, never model parameters.

## Inference contract

A model configuration uses provider `google`, a publisher-qualified model name such as `google/YOUR_MODEL_ID`, and a null `version`:

```json
{
  "model": "google/YOUR_MODEL_ID",
  "provider": "google",
  "version": null,
  "parameters": {"temperature": 0, "max_tokens": 1024}
}
```

This is the model configuration within a registration, not a complete registration API request. Select a model supported by the managed `openapi` endpoint in your project and location; Model Garden membership alone does not establish compatibility. Put any serving version in the model name.

The task is `chat`. Input is `{"messages":[...],"tools":[...]}` with optional function tools. Output is `{"message":...,"usage":...,"finish_reason":...}`; the response model is the name reported by Google. Messages use the SDK's text chat convention. Legacy object-valued function arguments and `tool_name` results are normalized to JSON argument strings and matching call IDs. Preserve returned tool-call IDs and Google metadata when sending subsequent turns.

Accepted parameters are `temperature`, `top_p`, `max_tokens`, `max_completion_tokens`, `stop`, `frequency_penalty`, `presence_penalty`, `seed`, `response_format`, `tool_choice`, and `reasoning_effort`. Supply only one token-limit field. Google validates values and model-specific support. Unknown parameters and overrides of identity, messages, tools, streaming, choice count, authentication, or routing are rejected locally.

HTTP requests have a 300-second timeout, redirects are disabled, and inference is never automatically replayed, including after 401, 429, or 5xx responses. Upstream error bodies and credential errors are not echoed to RPC clients. The shared runner returns its sanitized operation error; library callers also receive validation errors and HTTP status codes. Diagnostics belong on stderr; stdout is reserved for protocol JSON.

## Verification

```sh
cargo fmt --check
cargo test --locked
cargo clippy --locked --all-targets -- -D warnings
cargo check --locked --lib --no-default-features
```

Tests require no Google credentials or remote resources. They cover routing, authentication header renewal, tool normalization and metadata, response validation, failure behavior, persistent protocol dispatch, and SDK response decoding. Use `cargo test --locked <test_name>` for focused checks.

Before an inference rollout, verify ADC authentication, ordinary chat, and a function-tool round trip through the built provider and intended Cloud gateway in a development environment. Record the executable digest and sanitized results. Local tests do not establish live model access, network connectivity, or production readiness.

## Packaging and Cloud releases

```sh
./package.sh
```

The maintainer archive is `dist/google-<version>-<os>-<arch>.tar.gz`, containing `provider` and `package.json`. The manifest records protocol version 1 and the executable's SHA-256 checksum. Build natively for the target platform; the script packages `target/release` and does not implement cross-compilation. Cargo publication is disabled. No license is declared for this repository.

Cloud's existing release scripts stage providers using `Cargo.toml`, `Cargo.lock`, and `src/`, supply SDK patches, build Linux ARM64 executables, and discover capabilities without credentials. Preserve that layout, the `magicmtn-provider-google` executable name, protocol identity `google`, and credential-free discovery. No Python runtime is needed in the final image.

**Google is not currently wired into the sibling Cloud release builder or managed credential configuration.** Before its first Cloud rollout, add source staging to `scripts/build-cloud-release.py`, compilation to `images/release/providers.Containerfile`, and catalog generation to `images/release/package-providers.py`. Declare project/location as non-secret configuration and provision ADC on the process that runs inference. Cloud's API-key credential bundle is not an ADC integration. Verify host/gateway credential delivery without embedding credentials in images or forwarding them to sandboxes.

Use the SDK revision intended for the deployment, including `release/magicmtn.rev` where the Cloud release path uses it. Verify the Linux ARM64 artifact, discovered manifest, catalog digest, runtime configuration, and live inference before activation. Cloud's current generic additive release option accepts AWS and Boat, so it cannot add Google without release-tool changes.

Follow the sibling Cloud repository's `images/release/README.md`, `docs/DEPLOY.md`, and `infra/runtime/README.md` for assembly, verification, rollout, and rollback. Preserve the backend and gateway's existing catalogs, older provider binaries, and saved session/connection pins. Any changed production binary needs a new provider version and digest; never overwrite an existing release. Documentation-only changes need no runtime rollout.

## References

- [Google OpenAI compatibility](https://docs.cloud.google.com/gemini-enterprise-agent-platform/models/migrate/openai/overview)
- [Authentication and endpoint configuration](https://docs.cloud.google.com/gemini-enterprise-agent-platform/models/migrate/openai/auth-and-credentials)
- [Rust ADC builder](https://docs.rs/google-cloud-auth/latest/google_cloud_auth/credentials/struct.Builder.html)
