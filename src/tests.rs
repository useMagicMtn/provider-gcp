use super::*;
use axum::{
    Json, Router,
    http::{HeaderMap, StatusCode},
    routing::post,
};
use google_cloud_auth::credentials::{CredentialsProvider, EntityTag};
use magicmtn_sdk::inference::ModelConfiguration;
use std::sync::atomic::{AtomicUsize, Ordering};

#[derive(Debug)]
struct RotatingCredentials(Arc<AtomicUsize>);

impl CredentialsProvider for RotatingCredentials {
    async fn headers(
        &self,
        _: http::Extensions,
    ) -> std::result::Result<
        CacheableResource<HeaderMap>,
        google_cloud_auth::errors::CredentialsError,
    > {
        let count = self.0.fetch_add(1, Ordering::SeqCst) + 1;
        let mut data = HeaderMap::new();
        data.insert(
            "authorization",
            format!("Bearer test-token-{count}").parse().unwrap(),
        );
        data.insert("x-goog-user-project", "quota-project".parse().unwrap());
        Ok(CacheableResource::New {
            entity_tag: EntityTag::new(),
            data,
        })
    }
    async fn universe_domain(&self) -> Option<String> {
        None
    }
}

fn request() -> InferenceRequest {
    InferenceRequest {
        model: ModelConfiguration {
            model: "google/test-model".into(),
            provider: Some("google".into()),
            version: None,
            parameters: json!({"temperature":0,"max_tokens":128}),
        },
        task: "chat".into(),
        input: json!({"messages":[{"role":"user","content":"Hello"}]}),
    }
}

fn response() -> Value {
    json!({"model":"test-model-resolved","choices":[{"finish_reason":"stop","message":{"role":"assistant","content":"Hello"}}],"usage":{"prompt_tokens":4,"completion_tokens":2,"total_tokens":6}})
}

async fn mock(
    app: Router,
) -> (
    GoogleProvider,
    Arc<AtomicUsize>,
    tokio::task::JoinHandle<()>,
) {
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let endpoint = Url::parse(&format!(
        "http://{}/v1/projects/test/locations/global/endpoints/openapi/chat/completions",
        listener.local_addr().unwrap()
    ))
    .unwrap();
    let count = Arc::new(AtomicUsize::new(0));
    let runtime = Runtime::new(endpoint, RotatingCredentials(count.clone()).into()).unwrap();
    let provider = GoogleProvider {
        runtime: Arc::new(OnceCell::new_with(Some(runtime))),
        ..GoogleProvider::default()
    };
    let server = tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
    (provider, count, server)
}

const PATH: &str = "/v1/projects/test/locations/global/endpoints/openapi/chat/completions";

#[tokio::test]
async fn chat_refreshes_credentials_and_preserves_tools_usage_and_google_metadata() {
    let received = Arc::new(AtomicUsize::new(0));
    let requests = received.clone();
    let app = Router::new().route(PATH, post(move |headers: HeaderMap, Json(body): Json<Value>| {
        let count = requests.fetch_add(1, Ordering::SeqCst) + 1;
        async move {
            assert_eq!(headers["authorization"], format!("Bearer test-token-{count}"));
            assert_eq!(headers["x-goog-user-project"], "quota-project");
            assert_eq!(body["model"], "google/test-model");
            assert_eq!(body["stream"], false);
            assert_eq!(body["n"], 1);
            assert_eq!(body["max_tokens"], 128);
            let call = &body["messages"][1]["tool_calls"][0];
            assert!(call["function"]["arguments"].is_string());
            assert_eq!(call["id"], body["messages"][2]["tool_call_id"]);
            assert!(call["function"].get("index").is_none());
            assert_eq!(call["extra_content"]["google"]["thought_signature"], "opaque-signature");
            assert_eq!(body["tools"][0]["function"]["name"], "pwd");
            let mut result = response();
            result["choices"][0] = json!({"finish_reason":"tool_calls","message":{"role":"assistant","content":null,"tool_calls":[{"id":"native-id","type":"function","function":{"name":"pwd","arguments":"{}"},"extra_content":{"google":{"thought_signature":"next-signature"}}}]}});
            Json(result)
        }
    }));
    let (provider, auth_count, server) = mock(app).await;
    let mut req = request();
    req.input = json!({"messages":[{"role":"user","content":"pwd"},{"role":"assistant","content":null,"tool_calls":[{"function":{"name":"pwd","arguments":{},"index":0},"extra_content":{"google":{"thought_signature":"opaque-signature"}}}]},{"role":"tool","tool_name":"pwd","content":"/tmp"}],"tools":[{"type":"function","function":{"name":"pwd","parameters":{"type":"object","properties":{}}}}]});
    for _ in 0..2 {
        let result = provider.infer(&req).await.unwrap();
        assert_eq!(result.model, "test-model-resolved");
        assert_eq!(result.output["usage"]["total_tokens"], 6);
        assert_eq!(result.output["finish_reason"], "tool_calls");
        assert_eq!(result.output["message"]["tool_calls"][0]["id"], "native-id");
        assert_eq!(
            result.output["message"]["tool_calls"][0]["extra_content"]["google"]["thought_signature"],
            "next-signature"
        );
    }
    assert_eq!(auth_count.load(Ordering::SeqCst), 2);
    assert_eq!(received.load(Ordering::SeqCst), 2);
    server.abort();
}

#[tokio::test]
async fn http_errors_are_not_replayed_or_echoed() {
    for status in [
        StatusCode::UNAUTHORIZED,
        StatusCode::TOO_MANY_REQUESTS,
        StatusCode::SERVICE_UNAVAILABLE,
        StatusCode::TEMPORARY_REDIRECT,
    ] {
        let app = Router::new().route(
            PATH,
            post(move || async move {
                (
                    status,
                    [
                        ("location", "https://example.com/"),
                        ("retry-after", "12"),
                        ("x-goog-request-id", "request_123"),
                    ],
                    "sensitive upstream response",
                )
            }),
        );
        let (provider, auth_count, server) = mock(app).await;
        let err = provider.infer(&request()).await.unwrap_err();
        let failure = err
            .downcast_ref::<magicmtn_sdk::plugin::ProviderFailure>()
            .unwrap();
        failure.validate().unwrap();
        assert_eq!(failure.diagnostics.upstream_status, Some(status.as_u16()));
        assert_eq!(failure.diagnostics.retry_after_ms, Some(12_000));
        assert_eq!(failure.diagnostics.context["request_id"], "request_123");
        assert!(failure.diagnostics.action.is_some());
        assert!(!failure.error.retryable);
        assert!(
            !serde_json::to_string(failure)
                .unwrap()
                .contains("sensitive")
        );
        assert_eq!(auth_count.load(Ordering::SeqCst), 1);
        server.abort();
    }
}

#[test]
fn global_regional_routing_and_path_injection() {
    for location in ["global", "us-central1"] {
        let url = GoogleConfig {
            project: "test-project".into(),
            location: location.into(),
        }
        .endpoint()
        .unwrap();
        assert_eq!(
            url.host_str().unwrap(),
            if location == "global" {
                "aiplatform.googleapis.com"
            } else {
                "us-central1-aiplatform.googleapis.com"
            }
        );
        assert_eq!(
            url.path(),
            format!(
                "/v1/projects/test-project/locations/{location}/endpoints/openapi/chat/completions"
            )
        );
    }
    for invalid in [
        "",
        "../escape",
        "a/b",
        "evil.example",
        "a?b",
        "a%2fb",
        "a b",
        "-bad",
        "bad-",
    ] {
        assert!(
            GoogleConfig {
                project: invalid.into(),
                location: "global".into()
            }
            .endpoint()
            .is_err()
        );
        assert!(
            GoogleConfig {
                project: "test".into(),
                location: invalid.into()
            }
            .endpoint()
            .is_err()
        );
    }
}

#[tokio::test]
async fn rejects_invalid_requests_before_authentication() {
    let provider = GoogleProvider::from_env();
    for key in [
        "stream",
        "model",
        "messages",
        "tools",
        "n",
        "api_key",
        "base_url",
        "extra_body",
        "parallel_tool_calls",
        "unknown",
    ] {
        let mut req = request();
        req.model.parameters = json!({key:true});
        let error = provider.infer(&req).await.unwrap_err().to_string();
        assert!(
            error.contains("unsupported Google inference parameter"),
            "{error}"
        );
    }
    let mut invalid = Vec::new();
    let mut req = request();
    req.task = "embedding".into();
    invalid.push(req);
    let mut req = request();
    req.model.provider = Some("aws".into());
    invalid.push(req);
    let mut req = request();
    req.model.version = Some("v1".into());
    invalid.push(req);
    let mut req = request();
    req.model.model = "no-publisher".into();
    invalid.push(req);
    let mut req = request();
    req.model.parameters = json!({"max_tokens":1,"max_completion_tokens":1});
    invalid.push(req);
    let mut req = request();
    req.input = json!({"messages":[]});
    invalid.push(req);
    let mut req = request();
    req.input["messages"][0]["content"] = json!([{"type":"image_url"}]);
    invalid.push(req);
    let mut req = request();
    req.input["messages"][0]["role"] = json!("invalid");
    invalid.push(req);
    let mut req = request();
    req.input["tools"] = json!([{"type":"web_search"}]);
    invalid.push(req);
    for req in invalid {
        assert!(chat_body(&req).is_err());
    }
    assert!(provider.runtime.get().is_none());
}

#[test]
fn response_validation_and_text_normalization() {
    assert_eq!(
        chat_response(response()).unwrap().output["message"]["content"],
        "Hello"
    );
    for bad in [
        json!({}),
        json!({"model":"m","choices":[]}),
        json!({"model":"m","choices":[{},{}]}),
    ] {
        assert!(chat_response(bad).is_err());
    }
    let mut bad = response();
    bad["choices"][0]["message"]["role"] = json!("user");
    assert!(chat_response(bad).is_err());
    let mut bad = response();
    bad["choices"][0]["message"]["tool_calls"] =
        json!([{"function":{"name":"f","arguments":"bad json"}}]);
    assert!(chat_response(bad).is_err());
}

#[test]
fn untrusted_diagnostic_headers_are_bounded_and_ignored() {
    for (retry, id) in [
        ("604801", "credential/path"),
        ("-1", "Bearer secret"),
        ("18446744073709551615", "prompt: secret"),
        ("Wed, 21 Oct 2015 07:28:00 GMT", ""),
    ] {
        let mut headers = HeaderMap::new();
        headers.insert("retry-after", retry.parse().unwrap());
        headers.insert("x-goog-request-id", id.parse().unwrap());
        let failure = error::http_error(StatusCode::TOO_MANY_REQUESTS, &headers)
            .downcast::<magicmtn_sdk::plugin::ProviderFailure>()
            .unwrap();
        failure.validate().unwrap();
        assert_eq!(failure.diagnostics.reason, "resource_exhausted");
        assert_eq!(failure.diagnostics.retry_after_ms, None);
        assert!(!failure.diagnostics.context.contains_key("request_id"));
    }
}

#[tokio::test]
async fn malformed_and_oversized_responses_have_safe_diagnostics() {
    for (body, reason) in [
        ("secret invalid JSON".to_owned(), "response_json_invalid"),
        (
            json!({"model":"secret","choices":[]}).to_string(),
            "response_contract_invalid",
        ),
        (
            "s".repeat(magicmtn_sdk::plugin::rpc::DEFAULT_MAX_MESSAGE_BYTES as usize + 1),
            "response_too_large",
        ),
    ] {
        let app = Router::new().route(PATH, post(move || async move { body }));
        let (provider, count, server) = mock(app).await;
        let failure = provider
            .infer(&request())
            .await
            .unwrap_err()
            .downcast::<magicmtn_sdk::plugin::ProviderFailure>()
            .unwrap();
        failure.validate().unwrap();
        assert_eq!(failure.diagnostics.reason, reason);
        assert!(!serde_json::to_string(&failure).unwrap().contains("secret"));
        assert!(!failure.error.retryable);
        assert_eq!(count.load(Ordering::SeqCst), 1);
        server.abort();
    }
}

#[tokio::test]
async fn connection_failure_does_not_expose_endpoint_or_credentials() {
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let endpoint = Url::parse(&format!(
        "http://{}/secret-project",
        listener.local_addr().unwrap()
    ))
    .unwrap();
    drop(listener);
    let provider = GoogleProvider {
        runtime: Arc::new(OnceCell::new_with(Some(
            Runtime::new(
                endpoint,
                RotatingCredentials(Arc::new(AtomicUsize::new(0))).into(),
            )
            .unwrap(),
        ))),
        ..GoogleProvider::default()
    };
    let failure = provider
        .infer(&request())
        .await
        .unwrap_err()
        .downcast::<magicmtn_sdk::plugin::ProviderFailure>()
        .unwrap();
    failure.validate().unwrap();
    assert_eq!(failure.diagnostics.reason, "connection_failed");
    let wire = serde_json::to_string(&failure).unwrap();
    for secret in ["127.0.0.1", "secret-project", "test-token"] {
        assert!(!wire.contains(secret));
    }
}

#[derive(Debug)]
struct FailedCredentials {
    no_headers: bool,
}

impl CredentialsProvider for FailedCredentials {
    async fn headers(
        &self,
        _: http::Extensions,
    ) -> std::result::Result<
        CacheableResource<HeaderMap>,
        google_cloud_auth::errors::CredentialsError,
    > {
        if self.no_headers {
            Ok(CacheableResource::NotModified)
        } else {
            Err(google_cloud_auth::errors::CredentialsError::new(
                false,
                "secret credential token and path",
                std::io::Error::other("secret credential source"),
            ))
        }
    }
    async fn universe_domain(&self) -> Option<String> {
        None
    }
}

#[tokio::test]
async fn credential_failures_are_typed_and_redacted_before_http() {
    for (no_headers, reason) in [
        (true, "credential_headers_missing"),
        (false, "credential_refresh_failed"),
    ] {
        let provider = GoogleProvider::new(
            GoogleConfig {
                project: "test-project".into(),
                location: "global".into(),
            },
            FailedCredentials { no_headers }.into(),
        )
        .unwrap();
        let failure = provider
            .infer(&request())
            .await
            .unwrap_err()
            .downcast::<magicmtn_sdk::plugin::ProviderFailure>()
            .unwrap();
        failure.validate().unwrap();
        assert_eq!(failure.diagnostics.reason, reason);
        assert!(!serde_json::to_string(&failure).unwrap().contains("secret"));
    }
}

#[test]
fn invalid_explicit_routing_has_actionable_diagnostics() {
    let result = GoogleProvider::new(
        GoogleConfig {
            project: "secret.invalid/path".into(),
            location: "global".into(),
        },
        FailedCredentials { no_headers: false }.into(),
    );
    let failure = result
        .err()
        .unwrap()
        .downcast::<magicmtn_sdk::plugin::ProviderFailure>()
        .unwrap();
    failure.validate().unwrap();
    assert_eq!(failure.diagnostics.reason, "routing_invalid");
    assert!(!serde_json::to_string(&failure).unwrap().contains("secret"));
}

#[test]
fn nonstandard_http_status_cannot_invalidate_diagnostics() {
    let failure = error::http_error(StatusCode::from_u16(700).unwrap(), &HeaderMap::new())
        .downcast::<magicmtn_sdk::plugin::ProviderFailure>()
        .unwrap();
    failure.validate().unwrap();
    assert_eq!(failure.diagnostics.reason, "http_rejected");
    assert_eq!(failure.diagnostics.upstream_status, None);
}

#[test]
fn thinking_usage_is_counted_once_for_host_accounting() {
    for completion in [10, 111] {
        let raw = json!({"usage":{"prompt_tokens":14,"completion_tokens":completion,"completion_tokens_details":{"reasoning_tokens":101},"total_tokens":125,"extra_properties":{"google":{"traffic_type":"ON_DEMAND"}}}});
        let usage = chat_usage(&raw).unwrap();
        assert_eq!(usage["completion_tokens"], 111);
        assert_eq!(usage["total_tokens"], 125);
        assert_eq!(usage["extra_properties"], raw["usage"]["extra_properties"]);
    }
    assert!(chat_usage(&json!({"usage":{"prompt_tokens":14,"completion_tokens":10,"completion_tokens_details":{"reasoning_tokens":101},"total_tokens":999}})).is_err());
}

#[tokio::test]
async fn catalog_paginates_with_adc_and_only_returns_text_chat_routes() {
    use axum::{extract::Query, routing::get};
    use std::collections::HashMap;
    let pages = Arc::new(AtomicUsize::new(0));
    let calls = pages.clone();
    let app = Router::new().route("/v1beta1/publishers/google/models", get(move |headers:HeaderMap, Query(query):Query<HashMap<String,String>>| {
        let index=calls.fetch_add(1,Ordering::SeqCst);
        async move {
            assert_eq!(headers["authorization"],format!("Bearer test-token-{}",index+1));
            assert_eq!(headers["x-goog-user-project"],"quota-project");
            assert_eq!(query["pageSize"],"100");
            if index==0 {
                assert!(!query.contains_key("pageToken"));
                Json(json!({"publisherModels":[
                    {"name":"publishers/google/models/gemini-synthetic-chat","displayName":"Synthetic chat","inputTokenLimit":32768,"outputTokenLimit":4096},
                    {"name":"publishers/google/models/gemini-synthetic-image"},
                    {"name":"publishers/google/models/text-embedding-synthetic"},
                    {"name":"publishers/google/models/gemini-synthetic-retired","launchStage":"DEPRECATED"}
                ],"nextPageToken":"page & two"}))
            } else {
                assert_eq!(query["pageToken"],"page & two");
                Json(json!({"publisherModels":[{"name":"publishers/google/models/gemini-synthetic-other"}]}))
            }
        }
    }));
    let (provider, credentials, task) = mock(app).await;
    let models = provider.list_models().await.unwrap();
    assert_eq!(
        models
            .iter()
            .map(|m| m.model.id.as_str())
            .collect::<Vec<_>>(),
        [
            "google/gemini-synthetic-chat",
            "google/gemini-synthetic-other"
        ]
    );
    assert_eq!(models[0].model.context_window, 32768);
    assert_eq!(models[0].model.max_tokens, 4096);
    assert!(models.iter().all(|m| !m.deployment_required));
    assert_eq!(pages.load(Ordering::SeqCst), 2);
    assert_eq!(credentials.load(Ordering::SeqCst), 2);
    task.abort();
}

#[tokio::test]
async fn catalog_rejects_incomplete_duplicate_and_invalid_snapshots() {
    use axum::routing::get;
    for page in [
        json!({"publisherModels":{}}),
        json!({"publisherModels":[{"name":"publishers/google/models/gemini-synthetic","inputTokenLimit":0}]}),
        json!({"publisherModels":[{"name":"publishers/google/models/gemini-synthetic"},{"name":"publishers/google/models/gemini-synthetic"}]}),
        json!({"publisherModels":[],"nextPageToken":"repeated"}),
    ] {
        let app = Router::new().route(
            "/v1beta1/publishers/google/models",
            get(move || {
                let page = page.clone();
                async { Json(page) }
            }),
        );
        let (provider, _, task) = mock(app).await;
        assert!(provider.list_models().await.is_err());
        task.abort();
    }
    let app = Router::new().route(
        "/v1beta1/publishers/google/models",
        get(|| async { (StatusCode::FORBIDDEN, "private-credential") }),
    );
    let (provider, credentials, task) = mock(app).await;
    let error = provider.list_models().await.unwrap_err();
    assert!(!error.to_string().contains("private-credential"));
    assert_eq!(credentials.load(Ordering::SeqCst), 1);
    task.abort();
}

#[test]
fn gcp_and_legacy_google_route_to_the_same_publisher_model() {
    let legacy = request();
    let mut renamed = request();
    renamed.model.provider = Some("gcp".into());
    assert_eq!(chat_body(&legacy).unwrap(), chat_body(&renamed).unwrap());
}
