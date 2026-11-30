//! Provider-owned diagnostics; upstream text and credential failures are never forwarded.
use magicmtn_sdk::plugin::{ErrorCode, ProviderDiagnostics, ProviderError, ProviderFailure};
use reqwest::{StatusCode, header::HeaderMap};

pub(crate) fn failure(code: ErrorCode, reason: &str, message: &str, action: &str) -> anyhow::Error {
    ProviderFailure {
        error: ProviderError {
            code,
            message: message.into(),
            // Never encourage automatic replay of an inference with an uncertain outcome.
            retryable: false,
        },
        diagnostics: ProviderDiagnostics {
            reason: reason.into(),
            upstream_status: None,
            retry_after_ms: None,
            action: Some(action.into()),
            context: [("operation".into(), "chat".into())].into(),
        },
    }
    .into()
}

pub(crate) fn invalid_request(message: &str) -> anyhow::Error {
    failure(
        ErrorCode::InvalidRequest,
        "request_invalid",
        message,
        "Use task chat, provider google, a publisher/model name, text messages and supported parameters. See the provider usage guide for the request contract.",
    )
}

pub(crate) fn credentials_error(reason: &str) -> anyhow::Error {
    failure(
        ErrorCode::UpstreamUnavailable,
        reason,
        "Google Application Default Credentials could not supply authentication headers",
        "Configure ADC on the provider host; check GOOGLE_APPLICATION_CREDENTIALS or renew local ADC with gcloud auth application-default login. Verify access to the credential service.",
    )
}

pub(crate) fn transport_error(error: reqwest::Error) -> anyhow::Error {
    let (reason, message) = if error.is_timeout() {
        ("request_timeout", "Google inference request timed out")
    } else if error.is_connect() {
        ("connection_failed", "Could not connect to Google inference")
    } else {
        ("transport_failed", "Google inference transport failed")
    };
    failure(
        ErrorCode::UpstreamUnavailable,
        reason,
        message,
        "Check provider host DNS, TLS, network access and Google service health. The request may have executed; check completion before submitting it again.",
    )
}

pub(crate) fn response_error(reason: &str) -> anyhow::Error {
    failure(
        ErrorCode::UpstreamUnavailable,
        reason,
        "Google returned an invalid or oversized chat response",
        "Check that the model supports the managed OpenAI chat endpoint and a single text assistant choice. Reduce the output limit for oversized responses. Check completion before submitting again.",
    )
}

pub(crate) fn http_error(status: StatusCode, headers: &HeaderMap) -> anyhow::Error {
    let (reason, action) = match status.as_u16() {
        400 | 422 => (
            "request_rejected",
            "Check the model's supported parameters, token limits, messages and function tools.",
        ),
        401 => (
            "authentication_rejected",
            "Renew ADC on the provider host and verify the cloud-platform scope and credential configuration.",
        ),
        403 => (
            "access_denied",
            "Check the ADC principal's inference permissions, enabled Vertex AI API, project billing, quota project and model access.",
        ),
        404 => (
            "model_not_found",
            "Check the publisher/model name and its availability in GOOGLE_CLOUD_PROJECT and GOOGLE_CLOUD_LOCATION.",
        ),
        429 => (
            "resource_exhausted",
            "Check project quotas and shared model capacity. Honor Retry-After and use backoff before submitting another request.",
        ),
        500 | 502 | 503 => (
            "service_unavailable",
            "Check Google service health and model capacity; use backoff and check completion before submitting another request.",
        ),
        408 | 504 => (
            "upstream_timeout",
            "Check Google service health and the request's output limit. The request may have executed; check completion before submitting again.",
        ),
        300..=399 => (
            "redirect_rejected",
            "Redirects are disabled. Check project/location configuration and the managed OpenAI endpoint's availability.",
        ),
        _ => (
            "http_rejected",
            "Check the Google HTTP status, model availability and service health before submitting another request.",
        ),
    };
    let mut failure = failure(
        ErrorCode::UpstreamUnavailable,
        reason,
        &format!("Google inference returned HTTP {}", status.as_u16()),
        action,
    )
    .downcast::<ProviderFailure>()
    .expect("failure constructs a ProviderFailure");
    failure.diagnostics.upstream_status = Some(status.as_u16()).filter(|status| *status <= 599);
    failure.diagnostics.retry_after_ms = headers
        .get("retry-after")
        .and_then(|value| value.to_str().ok())
        .filter(|value| !value.is_empty() && value.bytes().all(|b| b.is_ascii_digit()))
        .and_then(|value| value.parse::<u64>().ok())
        .filter(|seconds| *seconds <= 604_800)
        .map(|seconds| seconds * 1000);
    for name in ["x-goog-request-id", "x-request-id"] {
        if let Some(id) = headers
            .get(name)
            .and_then(|value| value.to_str().ok())
            .filter(|value| {
                !value.is_empty()
                    && value.len() <= 128
                    && value
                        .bytes()
                        .all(|b| b.is_ascii_alphanumeric() || b"_-".contains(&b))
            })
        {
            failure
                .diagnostics
                .context
                .insert("request_id".into(), id.into());
            break;
        }
    }
    failure.into()
}
