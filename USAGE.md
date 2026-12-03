# Use the Google Cloud provider

Run managed text chat and function tools from a standalone MagicMtn installation or SDK host. The provider uses host-side Application Default Credentials (ADC).

## Google Cloud configuration

Enable the Vertex AI API (`aiplatform.googleapis.com`) in a billing-enabled project and give the calling principal inference access. Model access, quotas, and location availability must be configured for that project.

For local ADC authentication:

```sh
gcloud auth application-default login
export GOOGLE_CLOUD_PROJECT=your-project-id
export GOOGLE_CLOUD_LOCATION=global
```

Set these variables in the process running the provider and restart the host after configuration changes:

| Variable                         | Purpose                                                                  |
| -------------------------------- | ------------------------------------------------------------------------ |
| `GOOGLE_CLOUD_PROJECT`           | Required Google Cloud project for inference routing.                     |
| `GOOGLE_CLOUD_LOCATION`          | Location; defaults to `global`.                                          |
| `GOOGLE_APPLICATION_CREDENTIALS` | Optional ADC credential file configuration; otherwise use the ADC chain. |

The official `google-cloud-auth` library obtains and refreshes inference credentials with the `cloud-platform` scope. The provider requests authentication headers for each invocation, including ADC quota-project headers. Keep credential files and tokens on the provider host, outside model registrations, RPC payloads, archives, and logs. A fixed access token or Gemini Developer API key is not the authentication interface.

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

## Error handling

Use a MagicMtn SDK host with credential-free protocol v5 support to receive typed `ProviderFailure` diagnostics. They include a stable reason, recovery action, operation, upstream HTTP status, bounded numeric Retry-After delay, and safe request ID when available. Legacy protocol v1 callers receive the same safe error code and message without diagnostics.

Authentication failures identify ADC loading or refresh problems. HTTP failures distinguish invalid requests, authentication, permissions, missing models, capacity or quota exhaustion, service failures, timeouts, and rejected redirects. For Google's status meanings, see [API errors](https://docs.cloud.google.com/gemini-enterprise-agent-platform/reference/models/api-errors).

Requests have a 300-second timeout, redirects are disabled, and inference is never automatically replayed. Failures are marked non-retryable to avoid replaying work with an uncertain outcome; inspect the recovery action and completion state before submitting again. Successful response bodies use the SDK host's configured message budget. Set `[defaults.transport]` or `[provider.google.transport]` with `max_message_bytes` in the server's `magicmtn.toml`, then restart the server. The shared default is 64 MiB; model context windows remain separate token limits. Upstream error bodies, credential errors, tokens, prompts, and endpoint URLs are not forwarded in diagnostics.

## Embed the provider

Library consumers can disable default features and construct `GoogleProvider::new(config, credentials)` with a `GoogleConfig` and `google_cloud_auth::credentials::Credentials`. `GoogleProvider::from_env()` loads configuration and ADC on the first runtime catalog or valid inference request. Provider inspection (`describe`) and shutdown work without credentials or network access.

## GKE microVM sandboxes

Use an existing GKE Standard cluster with a microVM-enabled node pool, NetworkPolicy enforcement or Dataplane V2, and control-plane network access from the provider host. The adapter uses Google's native ADC library and Kubernetes HTTPS/WebSocket APIs; neither `gcloud`, `kubectl`, nor Python is required on the provider host. Python 3 is required inside the sandbox image.

Enable the Kubernetes Engine API (`container.googleapis.com`). Give the ADC principal `container.clusters.get` access to the selected cluster, for example through `roles/container.clusterViewer`. Separately grant the Kubernetes permissions in the RBAC example below. The provider selects existing infrastructure; it does not create clusters, node pools, namespaces or IAM bindings.

Create a node pool following Google's [GKE microVM setup](https://docs.cloud.google.com/kubernetes-engine/docs/how-to/sandbox-pods#enable-microvm). For example, after choosing a machine type that supports nested virtualization:

```sh
gcloud container node-pools create sandbox-microvms \
  --project=YOUR_PROJECT_ID \
  --cluster=YOUR_CLUSTER \
  --location=YOUR_GKE_LOCATION \
  --sandbox=type=microvm \
  --enable-nested-virtualization \
  --machine-type=YOUR_SUPPORTED_MACHINE_TYPE
```

Use an administrator's Kubernetes context to install the [RBAC example](examples/gke-rbac.json) and [sandbox NetworkPolicy](examples/gke-network-policy.json). Replace `REPLACE_WITH_ADC_PRINCIPAL_EMAIL` in both RBAC bindings with the user or impersonated Google service account email used by ADC. If you change the namespace, update it throughout both files and the host configuration.

```sh
kubectl apply -f examples/gke-rbac.json
kubectl apply -f examples/gke-network-policy.json
export GOOGLE_CLOUD_PROJECT=your-project-id
export MAGICMTN_GOOGLE_GKE_LOCATION=us-central1
export MAGICMTN_GOOGLE_GKE_CLUSTER=your-cluster
export MAGICMTN_GOOGLE_GKE_NAMESPACE=magicmtn-sandboxes
```

GKE location is independent of `GOOGLE_CLOUD_LOCATION`, which remains the inference location. GKE requests both `cloud-platform` and `userinfo.email` OAuth scopes so Kubernetes can identify the principal by email for RBAC. When supplying explicit credentials to the library or configuring host VM access scopes, include both scopes; see [GKE API authentication](https://docs.cloud.google.com/kubernetes-engine/docs/how-to/api-server-authentication). The namespace defaults to `magicmtn-sandboxes`. Keep ADC on the host; sandboxes receive neither ADC credentials nor Kubernetes service-account tokens.

The policy denies incoming connections and outgoing private, loopback and link-local traffic, including metadata HTTP access. It permits public IPv4 destinations and DNS on port 53. Sandbox Pods use Google's VPC DNS resolver at `169.254.169.254` for name resolution; HTTP metadata access on the same address remains blocked. The adapter requires the supplied policy's exact spec, rejects additional policies in the namespace, and verifies that the cluster has policy enforcement enabled. Keep this namespace dedicated to sandboxes. Avoid sidecar injection. Sandboxes always request `runtimeClassName: microvm`; the provider never falls back to regular containers or gVisor.

### Images and lifecycle

Provide an immutable `linux/amd64` OCI image. MagicMtn Canonical includes Python 3 and a writable `/workspace` for UID 10001. Nodes must be able to pull the chosen digest; configure registry pull permissions on the nodes separately. Image preparation validates the reference, platform selection and cluster prerequisites and returns the same digest; it does not build, publish or pull an image. Image availability is observed during Pod startup. Start Pi through a MagicMtn harness session to initialize its managed environment and model gateway configuration.

Create through the SDK with a template in this form, using a new nonzero UUID for each logical session:

```text
image:REGISTRY/REPOSITORY@sha256:DIGEST|SESSION_UUID
```

The explicit `gke-microvm:` prefix accepts the same image and session suffix. Repeating create for an existing matching Job returns its saved identity; a different image or TTL is rejected. Each Job has one sandbox container, no automatic workload restarts, a native lifetime capped at eight hours, and automatic Job cleanup five minutes after completion. Specify a shorter positive lifetime with `create_with_ttl`; the default is eight hours. Stopped sandboxes cannot be resumed.

Keep the complete returned `ProviderSandbox`. Its reference binds the project, location, cluster ID, cluster certificate, namespace UID, RuntimeClass UID and Job UID. Status distinguishes running, stopped and missing resources; pending startup and terminating resources return typed diagnostics. Exec and terminate reject ownership or identity changes. Foreground termination uses a UID precondition and waits up to 30 seconds for Job removal; a timeout reports pending cleanup, not success.

Bounded exec accepts a literal command and at most 32 arguments of 2 KiB each, a timeout up to 30 seconds, and up to 16 KiB of combined stdout/stderr. Serialized command input is limited to 128 KiB. It returns the exit code, elapsed time, timeout and truncation flags. Commands run in `/workspace`; shell expansion only occurs when you explicitly execute a shell. The sandbox helper kills the command's process group on completion or timeout. The provider waits up to 45 seconds for readiness and submits a command once over Kubernetes exec. Allow at least 110 seconds for the host RPC deadline, including cluster discovery and command execution.

SSH, SCP, suspend/resume and local OCI-layout import are not supported or advertised. Shutdown closes only the provider process. No Google mutation, inference or command is automatically replayed; only read-only readiness and deletion polling repeats. After a transport failure, inspect the saved Job and session state before submitting work again.

For embedded use, call `GoogleProvider::new(config, credentials)?.with_gke_config(GkeConfig::new(project, location, cluster, namespace)?)`. It implements both `InferenceBackend` and `SandboxBackend` without default features. Credentials supplied to `new` are reused for GKE operations.

## Model discovery and refresh

Runtime discovery uses the configured Google region and Application Default Credentials to list Google publisher models. It returns Gemini text-chat routes as `google/<model-id>`, filters image, audio, live, embedding, and deprecated entries, and follows bounded pagination. Token limits come from catalog metadata when supplied; entries without limits use a conservative 4,096-token context budget and 1,024-token output budget. Discovery only reads catalog metadata and creates no endpoints or inference requests.

MagicMtn caches the returned catalog per provider connection and refreshes it when the provider or connection changes. After changing model availability externally, request an explicit refresh with `POST /v1/provider-connections/{connection-id}/models/refresh` on your MagicMtn control plane, or `POST /v1/pi/catalog/refresh` on the local service. SDK hosts call `InferenceBackend::list_models()` or the `inference_models_list` RPC operation. Provider inspection with `describe` remains offline and credential-free.

Build with `cargo build --release --features inference-only` to expose chat and model discovery operations through the executable. The default build exposes inference and GKE sandbox operations.
