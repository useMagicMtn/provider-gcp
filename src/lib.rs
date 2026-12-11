//! Google Cloud managed chat inference via the Agent Platform OpenAI endpoint.
use anyhow::{Context, Result, ensure};
use google_cloud_auth::credentials::{Builder, CacheableResource, Credentials};
use magicmtn_sdk::plugin::ErrorCode;
use magicmtn_sdk::{BoxFuture, InferenceBackend, InferenceRequest, InferenceResponse};
use reqwest::Client;
use serde_json::{Value, json};
use std::{sync::Arc, time::Duration};
use tokio::sync::OnceCell;
use url::Url;

mod catalog;
mod error;
mod sandbox;
mod setup;
use error::{failure, invalid_request};
pub use sandbox::{GkeConfig, capabilities, computer_offerings};
pub use setup::setup_spec;

pub const VERSION: &str = env!("CARGO_PKG_VERSION");

/// Routing is host configuration, never a model parameter or credential.
#[derive(Clone, Debug)]
pub struct GoogleConfig {
    pub project: String,
    pub location: String,
}

impl GoogleConfig {
    pub fn from_env() -> Result<Self> {
        Ok(Self {
            project: std::env::var("GOOGLE_CLOUD_PROJECT")
                .map_err(|_| failure(ErrorCode::InvalidRequest, "project_missing", "GOOGLE_CLOUD_PROJECT is required", "Set GOOGLE_CLOUD_PROJECT on the provider host to the project used for inference."))?,
            location: std::env::var("GOOGLE_CLOUD_LOCATION").unwrap_or_else(|_| "global".into()),
        })
    }

    fn endpoint(&self) -> Result<Url> {
        for (name, value) in [("project", &self.project), ("location", &self.location)] {
            ensure!(
                !value.is_empty()
                    && value
                        .bytes()
                        .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'-')
                    && value.as_bytes()[0].is_ascii_alphanumeric()
                    && value.as_bytes()[value.len() - 1].is_ascii_alphanumeric(),
                "invalid Google Cloud {name}"
            );
        }
        let host = if self.location == "global" {
            "aiplatform.googleapis.com".to_owned()
        } else {
            format!("{}-aiplatform.googleapis.com", self.location)
        };
        Url::parse(&format!(
            "https://{host}/v1/projects/{}/locations/{}/endpoints/openapi/chat/completions",
            self.project, self.location
        ))
        .context("invalid Google Cloud endpoint")
    }
}

struct Runtime {
    client: Client,
    endpoint: Url,
    credentials: Credentials,
}

impl Runtime {
    fn new(endpoint: Url, credentials: Credentials) -> Result<Self> {
        Ok(Self {
            client: Client::builder()
                .timeout(Duration::from_secs(300))
                .redirect(reqwest::redirect::Policy::none())
                .build()
                .map_err(|_| {
                    failure(
                        ErrorCode::Internal,
                        "http_client_initialization_failed",
                        "Could not initialize Google HTTP transport",
                        "Check the provider host's TLS and networking configuration.",
                    )
                })?,
            endpoint,
            credentials,
        })
    }

    fn from_env() -> Result<Self> {
        let endpoint = GoogleConfig::from_env()?.endpoint().map_err(|_| {
            failure(ErrorCode::InvalidRequest, "routing_invalid", "Invalid Google Cloud routing configuration", "Set GOOGLE_CLOUD_PROJECT and GOOGLE_CLOUD_LOCATION to lowercase letters, digits, and internal hyphens; do not use URLs or paths.")
        })?;
        let credentials = Builder::default()
            .with_scopes(["https://www.googleapis.com/auth/cloud-platform"])
            .build()
            .map_err(|_| error::credentials_error("credentials_unavailable"))?;
        Self::new(endpoint, credentials)
    }

    async fn post(&self, body: Value) -> Result<Value> {
        self.request(reqwest::Method::POST, self.endpoint.clone(), Some(body))
            .await
    }

    async fn request(
        &self,
        method: reqwest::Method,
        url: Url,
        body: Option<Value>,
    ) -> Result<Value> {
        // Request headers each time; Google's credential implementation caches and refreshes tokens.
        let headers = match self.credentials.headers(http::Extensions::new()).await {
            Ok(CacheableResource::New { data, .. }) => data,
            Ok(CacheableResource::NotModified) => {
                return Err(error::credentials_error("credential_headers_missing"));
            }
            Err(_) => return Err(error::credentials_error("credential_refresh_failed")),
        };
        // No replay of inference requests, including 401, 429, and 5xx responses.
        let mut request = self.client.request(method, url).headers(headers);
        if let Some(body) = body {
            request = request.json(&body);
        } else {
            request = request.timeout(Duration::from_secs(15));
        }
        let mut response = request.send().await.map_err(error::transport_error)?;
        if !response.status().is_success() {
            return Err(error::http_error(response.status(), response.headers()));
        }
        // Bound buffering even when Content-Length is missing or dishonest.
        let message_limit = magicmtn_sdk::plugin::rpc::MessageLimit::from_env()?.bytes();
        let mut bytes = Vec::new();
        while let Some(chunk) = response.chunk().await.map_err(error::transport_error)? {
            if bytes.len().saturating_add(chunk.len()) as u64 > message_limit {
                return Err(error::response_error("response_too_large"));
            }
            bytes.extend_from_slice(&chunk);
        }
        serde_json::from_slice(&bytes).map_err(|_| error::response_error("response_json_invalid"))
    }
}

/// Cloneable provider. Environment configuration and ADC are loaded on first use,
/// allowing protocol discovery and shutdown without credentials or network access.
#[derive(Clone, Default)]
pub struct GoogleProvider {
    runtime: Arc<OnceCell<Runtime>>,
    sandbox_config: Option<GkeConfig>,
    broker: Option<Arc<setup::Broker>>,
    sandbox_credentials: Arc<OnceCell<Credentials>>,
}

impl GoogleProvider {
    pub fn from_env() -> Self {
        Self::default()
    }

    /// Embed with explicit Google credentials; endpoint routing remains Google-only.
    /// GKE credentials must include cloud-platform and userinfo.email OAuth scopes.
    pub fn new(config: GoogleConfig, credentials: Credentials) -> Result<Self> {
        Ok(Self {
            sandbox_credentials: Arc::new(OnceCell::new_with(Some(credentials.clone()))),
            runtime: Arc::new(OnceCell::new_with(Some(Runtime::new(
                config.endpoint().map_err(|_| {
                    failure(
                        ErrorCode::InvalidRequest,
                        "routing_invalid",
                        "Invalid Google Cloud routing configuration",
                        "Use lowercase project and location identifiers, not URLs or paths.",
                    )
                })?,
                credentials,
            )?))),
            ..Self::default()
        })
    }

    /// Select an existing GKE microVM cluster for embedded sandbox operations.
    #[must_use]
    pub fn with_gke_config(mut self, config: GkeConfig) -> Self {
        self.sandbox_config = Some(config);
        self
    }

    async fn runtime(&self) -> Result<&Runtime> {
        self.runtime
            .get_or_try_init(|| async {
                if let Some(broker) = &self.broker {
                    Runtime::new(broker.config()?.endpoint()?, broker.credentials(false)?)
                } else {
                    Runtime::from_env()
                }
            })
            .await
    }

    async fn infer_inner(&self, request: &InferenceRequest) -> Result<InferenceResponse> {
        let body = chat_body(request)?;
        chat_response(self.runtime().await?.post(body).await?)
            .map_err(|_| error::response_error("response_contract_invalid"))
    }
}

impl InferenceBackend for GoogleProvider {
    fn list_models(&self) -> BoxFuture<'_, Vec<magicmtn_sdk::plugin::DiscoveredModel>> {
        Box::pin(async move {
            tokio::time::timeout(std::time::Duration::from_secs(25), self.discover_models())
                .await
                .map_err(|_| catalog::invalid_catalog("catalog_timeout"))?
        })
    }

    fn infer<'a>(&'a self, request: &'a InferenceRequest) -> BoxFuture<'a, InferenceResponse> {
        Box::pin(self.infer_inner(request))
    }
}

macro_rules! ensure_request {
    ($condition:expr, $message:literal $(,)?) => {
        if !$condition {
            return Err(invalid_request($message));
        }
    };
}

fn chat_body(request: &InferenceRequest) -> Result<Value> {
    ensure_request!(
        request.task == "chat",
        "Only the chat inference task is supported"
    );
    ensure_request!(
        request
            .model
            .provider
            .as_deref()
            .is_none_or(|p| matches!(p, "gcp" | "google")),
        "incorrect inference provider"
    );
    ensure_request!(
        request.model.version.is_none(),
        "put the serving version in the model name"
    );
    let model = &request.model.model;
    ensure_request!(
        model
            .split_once('/')
            .is_some_and(|(publisher, name)| !publisher.is_empty()
                && !name.is_empty()
                && !name.contains('/'))
            && model
                .bytes()
                .all(|b| b.is_ascii_alphanumeric() || b"/-_.@".contains(&b)),
        "model must be publisher/model, for example google/YOUR_MODEL_ID"
    );
    let mut body = if request.model.parameters.is_null() {
        json!({})
    } else {
        request.model.parameters.clone()
    };
    let parameters = body
        .as_object_mut()
        .ok_or_else(|| invalid_request("model parameters must be an object"))?;
    for key in parameters.keys() {
        ensure_request!(
            matches!(
                key.as_str(),
                "temperature"
                    | "top_p"
                    | "max_tokens"
                    | "max_completion_tokens"
                    | "stop"
                    | "frequency_penalty"
                    | "presence_penalty"
                    | "seed"
                    | "response_format"
                    | "tool_choice"
                    | "reasoning_effort"
            ),
            "unsupported Google inference parameter; use the parameters listed in the usage guide"
        );
    }
    ensure_request!(
        !(parameters.contains_key("max_tokens")
            && parameters.contains_key("max_completion_tokens")),
        "supply only one of max_tokens and max_completion_tokens"
    );
    ensure_request!(
        request
            .input
            .as_object()
            .is_some_and(|o| o.keys().all(|k| matches!(k.as_str(), "messages" | "tools"))),
        "chat input must contain only messages and optional tools"
    );
    let input = magicmtn_sdk::chat::normalize_input(&request.input).map_err(|_| invalid_request("Invalid chat messages or function tools; provide valid roles, JSON object arguments, and matching tool call IDs"))?;
    let mut messages = input["messages"]
        .as_array()
        .ok_or_else(|| invalid_request("chat messages required"))?
        .clone();
    ensure_request!(!messages.is_empty(), "chat messages required");
    for message in &mut messages {
        ensure_request!(
            matches!(
                message["role"].as_str(),
                Some("system" | "user" | "assistant" | "tool")
            ),
            "unsupported chat role"
        );
        ensure_request!(
            message["content"].is_string(),
            "only text chat content is supported"
        );
        if message["role"] == "tool" {
            ensure_request!(
                message["tool_call_id"]
                    .as_str()
                    .is_some_and(|id| !id.is_empty()),
                "tool result requires a call ID"
            );
        }
        if let Some(calls) = message.get_mut("tool_calls").and_then(Value::as_array_mut) {
            for call in calls {
                call["function"]
                    .as_object_mut()
                    .ok_or_else(|| invalid_request("tool function required"))?
                    .remove("index");
            }
        }
    }
    body["model"] = json!(model);
    body["messages"] = json!(messages);
    body["stream"] = json!(false);
    body["n"] = json!(1);
    if let Some(tools) = input.get("tools") {
        let tools = tools
            .as_array()
            .ok_or_else(|| invalid_request("tools must be an array"))?;
        for tool in tools {
            ensure_request!(
                tool["type"] == "function"
                    && tool["function"]["name"]
                        .as_str()
                        .is_some_and(|n| !n.is_empty())
                    && tool["function"]["parameters"].is_object(),
                "invalid function tool"
            );
        }
        if !tools.is_empty() {
            body["tools"] = json!(tools);
        }
    }
    Ok(body)
}

fn chat_response(raw: Value) -> Result<InferenceResponse> {
    let model = raw["model"]
        .as_str()
        .filter(|s| !s.is_empty())
        .context("inference response model missing")?
        .to_owned();
    let choices = raw["choices"].as_array().context("chat choices required")?;
    ensure!(choices.len() == 1, "exactly one chat choice required");
    let message = magicmtn_sdk::chat::normalize_message(
        &choices[0]["message"],
        &format!(
            "call_{}",
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)?
                .as_nanos()
        ),
    )?;
    ensure!(
        message["role"] == "assistant" && message["content"].is_string(),
        "text assistant response required"
    );
    ensure!(
        choices[0]["finish_reason"].is_string(),
        "chat finish reason required"
    );
    Ok(InferenceResponse {
        model,
        output: json!({"message":message,"usage":chat_usage(&raw)?,"finish_reason":choices[0]["finish_reason"]}),
    })
}

// Google's OpenAI endpoint can report thinking separately from completion_tokens.
// Normalize to the OpenAI convention without counting thinking twice.
fn chat_usage(raw: &Value) -> Result<Value> {
    let mut usage = raw.get("usage").cloned().unwrap_or(json!({}));
    if let Some(reasoning) = usage["completion_tokens_details"]["reasoning_tokens"].as_u64() {
        let input = usage["prompt_tokens"]
            .as_u64()
            .context("input usage missing")?;
        let output = usage["completion_tokens"]
            .as_u64()
            .context("output usage missing")?;
        let total = usage["total_tokens"]
            .as_u64()
            .context("total usage missing")?;
        let base = input.checked_add(output).context("usage overflow")?;
        if base != total {
            ensure!(
                base.checked_add(reasoning) == Some(total),
                "inconsistent Google usage"
            );
            usage["completion_tokens"] =
                json!(output.checked_add(reasoning).context("usage overflow")?);
        }
    }
    Ok(usage)
}

#[cfg(test)]
mod tests;
