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

## Error handling

Use a MagicMtn SDK host with credential-free protocol v5 support to receive typed `ProviderFailure` diagnostics. They include a stable reason, recovery action, operation, upstream HTTP status, bounded numeric Retry-After delay, and safe request ID when available. Legacy protocol v1 callers receive the same safe error code and message without diagnostics.

Authentication failures identify ADC loading or refresh problems. HTTP failures distinguish invalid requests, authentication, permissions, missing models, capacity or quota exhaustion, service failures, timeouts, and rejected redirects. For Google's status meanings, see [API errors](https://docs.cloud.google.com/gemini-enterprise-agent-platform/reference/models/api-errors).

Requests have a 300-second timeout, redirects are disabled, and inference is never automatically replayed. Failures are marked non-retryable to avoid replaying work with an uncertain outcome; inspect the recovery action and completion state before submitting again. Successful response bodies are limited to 16 MiB. Upstream error bodies, credential errors, tokens, prompts, and endpoint URLs are not forwarded in diagnostics.

## Embed the provider

Library consumers can disable default features and construct `GoogleProvider::new(config, credentials)` with a `GoogleConfig` and `google_cloud_auth::credentials::Credentials`. `GoogleProvider::from_env()` loads configuration and ADC on the first valid inference request. Discovery and shutdown work without credentials or network access.
