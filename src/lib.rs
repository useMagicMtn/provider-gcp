//! Google Cloud managed chat inference via the Agent Platform OpenAI endpoint.
use anyhow::{Context, Result, bail, ensure};
use google_cloud_auth::credentials::{Builder, CacheableResource, Credentials};
use magicmtn_sdk::{BoxFuture, InferenceBackend, InferenceRequest, InferenceResponse};
use reqwest::Client;
use serde_json::{Value, json};
use std::{sync::Arc, time::Duration};
use tokio::sync::OnceCell;
use url::Url;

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
                .context("GOOGLE_CLOUD_PROJECT is required")?,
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
                .build()?,
            endpoint,
            credentials,
        })
    }

    fn from_env() -> Result<Self> {
        let endpoint = GoogleConfig::from_env()?.endpoint()?;
        let credentials = Builder::default()
            .with_scopes(["https://www.googleapis.com/auth/cloud-platform"])
            .build()
            .map_err(|_| {
                anyhow::anyhow!("could not load Google Application Default Credentials")
            })?;
        Self::new(endpoint, credentials)
    }

    async fn post(&self, body: Value) -> Result<Value> {
        // Request headers each time; Google's credential implementation caches and refreshes tokens.
        let headers = match self.credentials.headers(http::Extensions::new()).await {
            Ok(CacheableResource::New { data, .. }) => data,
            Ok(CacheableResource::NotModified) => bail!("Google credentials returned no headers"),
            Err(_) => bail!("could not obtain Google authentication headers"),
        };
        // No replay of inference requests, including 401, 429, and 5xx responses.
        let response = self
            .client
            .post(self.endpoint.clone())
            .headers(headers)
            .json(&body)
            .send()
            .await
            .context("Google inference service unavailable")?;
        ensure!(
            response.status().is_success(),
            "Google inference returned HTTP {}",
            response.status()
        );
        response
            .json()
            .await
            .context("invalid Google inference response JSON")
    }
}

/// Cloneable provider. Environment configuration and ADC are loaded on first inference,
/// allowing protocol discovery and shutdown without credentials or network access.
#[derive(Clone, Default)]
pub struct GoogleProvider {
    runtime: Arc<OnceCell<Runtime>>,
}

impl GoogleProvider {
    pub fn from_env() -> Self {
        Self::default()
    }

    /// Embed with explicit Google credentials; endpoint routing remains Google-only.
    pub fn new(config: GoogleConfig, credentials: Credentials) -> Result<Self> {
        Ok(Self {
            runtime: Arc::new(OnceCell::new_with(Some(Runtime::new(
                config.endpoint()?,
                credentials,
            )?))),
        })
    }

    async fn infer_inner(&self, request: &InferenceRequest) -> Result<InferenceResponse> {
        let body = chat_body(request)?;
        let runtime = self
            .runtime
            .get_or_try_init(|| async { Runtime::from_env() })
            .await?;
        chat_response(runtime.post(body).await?)
    }
}

impl InferenceBackend for GoogleProvider {
    fn infer<'a>(&'a self, request: &'a InferenceRequest) -> BoxFuture<'a, InferenceResponse> {
        Box::pin(self.infer_inner(request))
    }
}

fn chat_body(request: &InferenceRequest) -> Result<Value> {
    ensure!(
        request.task == "chat",
        "unsupported inference task: {}",
        request.task
    );
    ensure!(
        request
            .model
            .provider
            .as_deref()
            .is_none_or(|p| p == "google"),
        "incorrect inference provider"
    );
    ensure!(
        request.model.version.is_none(),
        "put the serving version in the model name"
    );
    let model = &request.model.model;
    ensure!(
        model
            .split_once('/')
            .is_some_and(|(publisher, name)| !publisher.is_empty()
                && !name.is_empty()
                && !name.contains('/'))
            && model
                .bytes()
                .all(|b| b.is_ascii_alphanumeric() || b"/-_.@".contains(&b)),
        "model must be publisher/model, for example google/gemini-3.8-flash"
    );
    let mut body = if request.model.parameters.is_null() {
        json!({})
    } else {
        request.model.parameters.clone()
    };
    let parameters = body
        .as_object_mut()
        .context("model parameters must be an object")?;
    for key in parameters.keys() {
        ensure!(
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
            "unsupported Google inference parameter: {key}"
        );
    }
    ensure!(
        !(parameters.contains_key("max_tokens")
            && parameters.contains_key("max_completion_tokens")),
        "supply only one of max_tokens and max_completion_tokens"
    );
    ensure!(
        request
            .input
            .as_object()
            .is_some_and(|o| o.keys().all(|k| matches!(k.as_str(), "messages" | "tools"))),
        "chat input must contain only messages and optional tools"
    );
    let input = magicmtn_sdk::chat::normalize_input(&request.input)?;
    let mut messages = input["messages"]
        .as_array()
        .context("chat messages required")?
        .clone();
    ensure!(!messages.is_empty(), "chat messages required");
    for message in &mut messages {
        ensure!(
            matches!(
                message["role"].as_str(),
                Some("system" | "user" | "assistant" | "tool")
            ),
            "unsupported chat role"
        );
        ensure!(
            message["content"].is_string(),
            "only text chat content is supported"
        );
        if message["role"] == "tool" {
            ensure!(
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
                    .context("tool function required")?
                    .remove("index");
            }
        }
    }
    body["model"] = json!(model);
    body["messages"] = json!(messages);
    body["stream"] = json!(false);
    body["n"] = json!(1);
    if let Some(tools) = input.get("tools") {
        let tools = tools.as_array().context("tools must be an array")?;
        for tool in tools {
            ensure!(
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
        output: json!({"message":message,"usage":raw.get("usage").cloned().unwrap_or(json!({})),"finish_reason":choices[0]["finish_reason"]}),
    })
}

#[cfg(test)]
mod tests;
