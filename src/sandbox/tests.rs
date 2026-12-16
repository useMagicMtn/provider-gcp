use super::{
    Gke, GkeConfig, OWNER, POLICY, RESPONSE_LIMIT, Reference, job_spec, network_policy, template,
};
use crate::GoogleProvider;
use axum::{
    Json, Router,
    extract::{
        State,
        ws::{Message as WsMessage, WebSocketUpgrade},
    },
    response::{IntoResponse, Response},
    routing::{any, get},
};
use google_cloud_auth::credentials::CacheableResource;
use google_cloud_auth::credentials::{CredentialsProvider, EntityTag};
use magicmtn_sdk::plugin::{ErrorCode, ProviderFailure};
use magicmtn_sdk::{ProviderSandbox, SandboxBackend, SandboxState};
use reqwest::Client;
use serde_json::{Value, json};
use std::sync::Arc;
use std::sync::{
    Mutex,
    atomic::{AtomicUsize, Ordering},
};

const JOB_UID: &str = "11111111-1111-4111-8111-111111111111";
const NS_UID: &str = "22222222-2222-4222-8222-222222222222";
const RT_UID: &str = "33333333-3333-4333-8333-333333333333";
const POD_UID: &str = "44444444-4444-4444-8444-444444444444";
const SESSION: &str = "55555555-5555-4555-8555-555555555555";
fn image() -> String {
    format!("registry.example/canonical@sha256:{}", "a".repeat(64))
}
fn config() -> GkeConfig {
    GkeConfig {
        project: "project".into(),
        location: "us-central1".into(),
        cluster: "cluster".into(),
        namespace: "ns".into(),
    }
}
#[derive(Default)]
struct Fixture {
    job: Option<Value>,
    pod: Option<Value>,
    requests: Vec<(String, String, Option<Value>)>,
    invalid_policy: bool,
    extra_policy: bool,
    post_status: Option<u16>,
    exec_mode: u8,
    exec_calls: usize,
}
#[derive(Debug)]
struct Auth(Arc<AtomicUsize>);
impl CredentialsProvider for Auth {
    async fn headers(
        &self,
        _: http::Extensions,
    ) -> std::result::Result<
        CacheableResource<http::HeaderMap>,
        google_cloud_auth::errors::CredentialsError,
    > {
        let n = self.0.fetch_add(1, Ordering::SeqCst);
        let mut data = http::HeaderMap::new();
        data.insert(
            "authorization",
            format!("Bearer secret-token-{n}").parse().unwrap(),
        );
        Ok(CacheableResource::New {
            entity_tag: EntityTag::new(),
            data,
        })
    }
    async fn universe_domain(&self) -> Option<String> {
        None
    }
}
async fn api(
    State(state): State<Arc<Mutex<Fixture>>>,
    request: axum::extract::Request,
) -> Response {
    assert!(
        request.headers()["authorization"]
            .to_str()
            .unwrap()
            .starts_with("Bearer secret-token-")
    );
    let method = request.method().to_string();
    let path = request.uri().path().to_owned();
    let bytes = axum::body::to_bytes(request.into_body(), RESPONSE_LIMIT)
        .await
        .unwrap();
    let body = (!bytes.is_empty()).then(|| serde_json::from_slice::<Value>(&bytes).unwrap());
    let mut state = state.lock().unwrap();
    state
        .requests
        .push((method.clone(), path.clone(), body.clone()));
    if path == "/api/v1/namespaces/ns" {
        return Json(json!({"metadata":{"name":"ns","uid":NS_UID}})).into_response();
    }
    if path == "/apis/node.k8s.io/v1/runtimeclasses/microvm" {
        return Json(json!({"metadata":{"name":"microvm","uid":RT_UID},"handler":"kata-clh"}))
            .into_response();
    }
    if path.ends_with("/networkpolicies") {
        let mut policy = if state.invalid_policy {
            json!({"spec":{}})
        } else {
            network_policy()
        };
        policy["metadata"] = json!({"name":POLICY,"namespace":"ns"});
        let mut items = vec![policy];
        if state.extra_policy {
            items.push(json!({"metadata":{"name":"allow-all"},"spec":{"egress":[{}]}}));
        }
        return Json(json!({"metadata":{},"items":items})).into_response();
    }
    if path.ends_with("/pods/pod") {
        return state
            .pod
            .clone()
            .map(|p| Json(p).into_response())
            .unwrap_or_else(|| http::StatusCode::NOT_FOUND.into_response());
    }
    if path.ends_with("/pods") {
        return Json(json!({"metadata":{},"items":state.pod.iter().collect::<Vec<_>>()}))
            .into_response();
    }
    if path.contains("/jobs") {
        match method.as_str() {
            "GET" => {
                return state
                    .job
                    .clone()
                    .map(|p| Json(p).into_response())
                    .unwrap_or_else(|| http::StatusCode::NOT_FOUND.into_response());
            }
            "POST" => {
                if let Some(status) = state.post_status {
                    return (
                        http::StatusCode::from_u16(status).unwrap(),
                        "secret-upstream-body",
                    )
                        .into_response();
                }
                let mut job = body.unwrap();
                job["metadata"]["uid"] = json!(JOB_UID);
                state.job = Some(job.clone());
                return Json(job).into_response();
            }
            "DELETE" => {
                assert_eq!(body.unwrap()["preconditions"]["uid"], JOB_UID);
                state.job = None;
                return Json(json!({"status":"Success"})).into_response();
            }
            _ => {}
        }
    }
    http::StatusCode::NOT_FOUND.into_response()
}
async fn websocket(
    State(state): State<Arc<Mutex<Fixture>>>,
    headers: http::HeaderMap,
    ws: WebSocketUpgrade,
) -> Response {
    assert!(
        headers["authorization"]
            .to_str()
            .unwrap()
            .starts_with("Bearer secret-token-")
    );
    ws.protocols(["v4.channel.k8s.io"]).on_upgrade(move |mut socket|async move {
        let Some(Ok(WsMessage::Binary(frame)))=socket.recv().await else {panic!("stdin frame missing")};
        assert_eq!(frame[0],0);let body:Value=serde_json::from_slice(&frame[1..]).unwrap();assert_eq!(body["args"],json!(["literal; $(not-a-shell)"]));
        let mode={let mut state=state.lock().unwrap();state.exec_calls+=1;state.exec_mode};
        if mode==1 {socket.close().await.unwrap();return;}
        let output=json!({"stdout":if mode==2 {"too long"} else {"ok"},"stderr":"","exit_code":0,"elapsed_ms":1,"timed_out":false,"truncated":false});
        let bytes=serde_json::to_vec(&output).unwrap();
        for part in bytes.chunks(17) {let mut frame=vec![1];frame.extend_from_slice(part);socket.send(WsMessage::Binary(frame)).await.unwrap();}
        let mut frame=vec![3];frame.extend_from_slice(br#"{"status":"Success"}"#);socket.send(WsMessage::Binary(frame)).await.unwrap();
    })
}
async fn mock() -> (
    Gke,
    Arc<Mutex<Fixture>>,
    Arc<AtomicUsize>,
    tokio::task::JoinHandle<()>,
) {
    let state = Arc::new(Mutex::new(Fixture::default()));
    let calls = Arc::new(AtomicUsize::new(0));
    let app = Router::new()
        .route("/api/v1/namespaces/ns/pods/pod/exec", get(websocket))
        .route("/*path", any(api))
        .with_state(state.clone());
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let endpoint = format!("http://{}/", listener.local_addr().unwrap())
        .parse()
        .unwrap();
    let server = tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
    (
        Gke {
            config: config(),
            credentials: Auth(calls.clone()).into(),
            client: Client::new(),
            endpoint,
            tls: None,
            cluster_id: "cluster-id".into(),
            ca_sha256: "a".repeat(64),
            namespace_uid: NS_UID.into(),
            runtime_uid: RT_UID.into(),
        },
        state,
        calls,
        server,
    )
}
fn reason(error: anyhow::Error) -> String {
    let f = error.downcast::<ProviderFailure>().unwrap();
    f.validate().unwrap();
    let wire = serde_json::to_string(&f).unwrap();
    assert!(!wire.contains("secret-token"));
    assert!(!wire.contains("secret-upstream-body"));
    assert!(!f.error.retryable);
    assert_eq!(f.diagnostics.context["operation"], "sandbox");
    f.diagnostics.reason
}
fn pod(r: &Reference) -> Value {
    json!({"metadata":{"name":"pod","namespace":"ns","uid":POD_UID,"labels":{"magicmtn.ai/provider":OWNER},"ownerReferences":[{"kind":"Job","uid":r.uid,"controller":true}]},
        "spec":job_spec("ns",&r.job,&r.image,&r.session,r.ttl,r.allocation.as_ref()).unwrap()["spec"]["template"]["spec"],"status":{"phase":"Running","containerStatuses":[{"name":"sandbox","ready":true}]}})
}
#[test]
fn rejects_unscoped_templates_and_invalid_configuration() {
    assert!(template(&format!("image:{}|{SESSION}", image())).is_ok());
    for t in [
        "image:registry/image:latest|bad".to_string(),
        format!("image:{}|00000000-0000-0000-0000-000000000000", image()),
        format!(
            "image:https://evil/image@sha256:{}|{SESSION}",
            "a".repeat(64)
        ),
    ] {
        assert!(template(&t).is_err(), "{t}")
    }
    for value in ["global", "../../escape", "https://evil"] {
        let mut c = config();
        c.location = value.into();
        assert!(c.validate().is_err());
    }
}
#[tokio::test]
async fn lifecycle_is_idempotent_uid_scoped_and_reports_authoritative_state() {
    let (api, state, calls, server) = mock().await;
    let sandbox = api.create(&image(), SESSION, 60).await.unwrap();
    let reference = api.reference(&sandbox).unwrap();
    let again = api.create(&image(), SESSION, 60).await.unwrap();
    assert_eq!(again.provider_id, sandbox.provider_id);
    assert_eq!(
        state
            .lock()
            .unwrap()
            .requests
            .iter()
            .filter(|r| r.0 == "POST")
            .count(),
        1
    );
    assert_eq!(
        reason(api.status(&reference).await.unwrap_err()),
        "sandbox_not_ready"
    );
    state.lock().unwrap().pod = Some(pod(&reference));
    assert_eq!(api.status(&reference).await.unwrap(), SandboxState::Running);
    assert_eq!(api.wait_ready(&reference).await.unwrap(), "pod");
    let job = state.lock().unwrap().job.clone().unwrap();
    let spec = &job["spec"]["template"]["spec"];
    assert_eq!(spec["runtimeClassName"], "microvm");
    assert_eq!(spec["securityContext"]["runAsUser"], 10001);
    assert_eq!(spec["securityContext"]["runAsGroup"], 10001);
    assert_eq!(spec["dnsPolicy"], "None");
    assert_eq!(spec["dnsConfig"]["nameservers"], json!(["169.254.169.254"]));
    assert_eq!(spec["automountServiceAccountToken"], false);
    assert!(spec["containers"][0]["env"].is_null());
    assert_eq!(job["spec"]["activeDeadlineSeconds"], 60);
    assert_eq!(job["spec"]["backoffLimit"], 0);
    assert_eq!(
        reason(api.create(&image(), SESSION, 61).await.unwrap_err()),
        "sandbox_configuration_conflict"
    );
    state.lock().unwrap().job.as_mut().unwrap()["status"] =
        json!({"conditions":[{"type":"Failed","status":"True","reason":"DeadlineExceeded"}]});
    assert_eq!(api.status(&reference).await.unwrap(), SandboxState::Stopped);
    api.terminate(&reference).await.unwrap();
    api.terminate(&reference).await.unwrap();
    assert_eq!(api.status(&reference).await.unwrap(), SandboxState::Missing);
    assert_eq!(
        state
            .lock()
            .unwrap()
            .requests
            .iter()
            .filter(|r| r.0 == "DELETE")
            .count(),
        1
    );
    assert!(calls.load(Ordering::SeqCst) > 10);
    server.abort();
}
#[tokio::test]
async fn rejects_replaced_jobs_foreign_references_and_wrong_runtime_pods() {
    let (api, state, _, server) = mock().await;
    let sandbox = api.create(&image(), SESSION, 60).await.unwrap();
    let mut r = api.reference(&sandbox).unwrap();
    r.namespace = "other".into();
    let mut wrong = sandbox.clone();
    wrong.provider_id = r.encode().unwrap();
    assert_eq!(
        reason(api.reference(&wrong).unwrap_err()),
        "sandbox_reference_invalid"
    );
    r = api.reference(&sandbox).unwrap();
    r.ca_sha256 = "b".repeat(64);
    wrong.provider_id = r.encode().unwrap();
    assert_eq!(
        reason(api.reference(&wrong).unwrap_err()),
        "gke_identity_changed"
    );
    r = api.reference(&sandbox).unwrap();
    let mut p = pod(&r);
    p["spec"]["runtimeClassName"] = json!("gvisor");
    state.lock().unwrap().pod = Some(p);
    assert_eq!(
        reason(api.status(&r).await.unwrap_err()),
        "sandbox_pod_invalid"
    );
    state.lock().unwrap().job.as_mut().unwrap()["metadata"]["uid"] = json!(POD_UID);
    assert_eq!(
        reason(api.terminate(&r).await.unwrap_err()),
        "sandbox_ownership_invalid"
    );
    assert!(
        !state
            .lock()
            .unwrap()
            .requests
            .iter()
            .any(|r| r.0 == "DELETE")
    );
    server.abort();
}
#[tokio::test]
async fn requires_namespace_runtime_and_exact_egress_policy() {
    let (mut api, state, _, server) = mock().await;
    api.check_environment().await.unwrap();
    state.lock().unwrap().invalid_policy = true;
    assert_eq!(
        reason(api.check_environment().await.unwrap_err()),
        "gke_network_policy_invalid"
    );
    server.abort();
}
#[tokio::test]
async fn mutation_failure_is_redacted_and_never_replayed() {
    let (api, state, _, server) = mock().await;
    state.lock().unwrap().post_status = Some(503);
    let e = api.create(&image(), SESSION, 60).await.unwrap_err();
    let f = e.downcast_ref::<ProviderFailure>().unwrap();
    assert_eq!(f.diagnostics.upstream_status, Some(503));
    assert_eq!(reason(e), "gke_http_rejected");
    assert_eq!(
        state
            .lock()
            .unwrap()
            .requests
            .iter()
            .filter(|r| r.0 == "POST")
            .count(),
        1
    );
    server.abort();
}
#[tokio::test]
async fn native_websocket_exec_preserves_argv_and_requires_completion() {
    let (api, state, _, server) = mock().await;
    let body = json!({"command":"echo","args":["literal; $(not-a-shell)"],"timeout_ms":1000,"max_output_bytes":2});
    let result = api.execute("pod", body.clone()).await.unwrap();
    assert_eq!(result.stdout, "ok");
    state.lock().unwrap().exec_mode = 1;
    assert_eq!(
        reason(api.execute("pod", body.clone()).await.unwrap_err()),
        "sandbox_exec_outcome_unknown"
    );
    state.lock().unwrap().exec_mode = 2;
    assert_eq!(
        reason(api.execute("pod", body).await.unwrap_err()),
        "sandbox_exec_response_invalid"
    );
    assert_eq!(state.lock().unwrap().exec_calls, 3);
    server.abort();
}

#[test]
fn operator_network_policy_matches_the_admission_contract() {
    let example: Value =
        serde_json::from_str(include_str!("../../examples/gke-network-policy.json")).unwrap();
    assert_eq!(example["spec"], network_policy()["spec"]);
    assert!(example["spec"].get("ingress").is_none());
    assert!(
        example["spec"]["policyTypes"]
            .as_array()
            .unwrap()
            .contains(&json!("Ingress"))
    );
    assert_eq!(example["metadata"]["name"], POLICY);
}

#[tokio::test]
async fn invalid_exec_is_rejected_before_credentials_or_cluster_discovery() {
    let provider = GoogleProvider::default();
    let sandbox = ProviderSandbox {
        provider_id: "untrusted".into(),
        status: None,
        create_time_ms: None,
        metadata: None,
    };
    let error = provider
        .exec_bounded(&sandbox, "echo", &[], 30_001, 100)
        .await
        .unwrap_err();
    let typed = error.downcast_ref::<ProviderFailure>().unwrap();
    assert_eq!(typed.error.code, ErrorCode::InvalidRequest);
    assert_eq!(reason(error), "sandbox_exec_invalid");
    assert_eq!(
        reason(
            provider
                .create_with_ttl(
                    &format!("image:{}|{SESSION}", image()),
                    0,
                    &magicmtn_sdk::computer::EgressPolicy::Unrestricted
                )
                .await
                .unwrap_err()
        ),
        "sandbox_ttl_invalid"
    );
}

#[tokio::test]
async fn rejects_privilege_and_credential_injection_in_owned_pods() {
    let (api, state, _, server) = mock().await;
    let saved = api.create(&image(), SESSION, 60).await.unwrap();
    let reference = api.reference(&saved).unwrap();
    for (key, value) in [
        ("hostNetwork", json!(true)),
        (
            "volumes",
            json!([{"name":"secret","secret":{"secretName":"token"}}]),
        ),
    ] {
        let mut injected = pod(&reference);
        injected["spec"][key] = value;
        state.lock().unwrap().pod = Some(injected);
        assert_eq!(
            reason(api.status(&reference).await.unwrap_err()),
            "sandbox_pod_invalid"
        );
    }
    let mut injected = pod(&reference);
    injected["spec"]["containers"][0]["envFrom"] = json!([{"secretRef":{"name":"token"}}]);
    state.lock().unwrap().pod = Some(injected);
    assert_eq!(
        reason(api.status(&reference).await.unwrap_err()),
        "sandbox_pod_invalid"
    );
    server.abort();
}

#[tokio::test]
async fn oversized_escaped_input_fails_before_credentials() {
    let provider = GoogleProvider::default();
    let sandbox = ProviderSandbox {
        provider_id: "unused".into(),
        status: None,
        create_time_ms: None,
        metadata: None,
    };
    let args = vec!["\u{1}".repeat(2048); 32];
    assert_eq!(
        reason(
            provider
                .exec_bounded(&sandbox, "echo", &args, 1000, 100)
                .await
                .unwrap_err()
        ),
        "sandbox_exec_invalid"
    );
}

#[tokio::test]
async fn elected_resources_are_pinned_through_create_replay_status_and_cleanup() {
    use magicmtn_sdk::computer::ComputerAllocation;
    for shape in super::super::backend::computer_offerings() {
        let (api, state, _, server) = mock().await;
        let allocation = ComputerAllocation {
            offering_id: shape.id.clone(),
            disk_gib: 20,
        };
        let saved = api
            .create_computer(&image(), SESSION, 60, Some(&allocation))
            .await
            .unwrap();
        let reference = api.reference(&saved).unwrap();
        assert_eq!(reference.allocation, Some(allocation.clone()));
        assert_eq!(
            saved.metadata.as_ref().unwrap()["computer_allocation"],
            json!(allocation)
        );
        let resources = json!({"cpu":shape.vcpu.to_string(),"memory":format!("{}Gi",shape.ram_mib/1024),"ephemeral-storage":"20Gi"});
        {
            let fixture = state.lock().unwrap();
            let container =
                &fixture.job.as_ref().unwrap()["spec"]["template"]["spec"]["containers"][0];
            assert_eq!(container["resources"]["requests"], resources);
            assert_eq!(container["resources"]["limits"], resources);
        }
        let repeated = api
            .create_computer(&image(), SESSION, 60, Some(&allocation))
            .await
            .unwrap();
        assert_eq!(saved.provider_id, repeated.provider_id);
        for other in [
            ComputerAllocation {
                disk_gib: 21,
                ..allocation.clone()
            },
            ComputerAllocation {
                offering_id: if shape.vcpu == 1 {
                    "linux-2cpu-4gib"
                } else {
                    "linux-1cpu-1gib"
                }
                .into(),
                disk_gib: 20,
            },
        ] {
            assert_eq!(
                reason(
                    api.create_computer(&image(), SESSION, 60, Some(&other))
                        .await
                        .unwrap_err()
                ),
                "sandbox_configuration_conflict"
            );
        }
        state.lock().unwrap().pod = Some(pod(&reference));
        assert_eq!(api.status(&reference).await.unwrap(), SandboxState::Running);
        state.lock().unwrap().pod.as_mut().unwrap()["spec"]["containers"][0]["resources"]["limits"]
            ["ephemeral-storage"] = json!("21Gi");
        assert_eq!(
            reason(api.status(&reference).await.unwrap_err()),
            "sandbox_pod_invalid"
        );
        state.lock().unwrap().pod = Some(pod(&reference));
        api.terminate(&reference).await.unwrap();
        assert_eq!(api.status(&reference).await.unwrap(), SandboxState::Missing);
        let posts = state
            .lock()
            .unwrap()
            .requests
            .iter()
            .filter(|(method, _, _)| method == "POST")
            .count();
        assert_eq!(posts, 1);
        server.abort();
    }
}

#[tokio::test]
async fn unsupported_computer_allocations_fail_before_credentials() {
    use magicmtn_sdk::computer::ComputerAllocation;
    let provider = GoogleProvider::default();
    for allocation in [
        ComputerAllocation {
            offering_id: "linux-1cpu-1gib".into(),
            disk_gib: 101,
        },
        ComputerAllocation {
            offering_id: "unknown".into(),
            disk_gib: 10,
        },
    ] {
        let error = provider
            .create_computer(
                &format!("image:{}|{SESSION}", image()),
                60,
                &allocation,
                &magicmtn_sdk::computer::EgressPolicy::Unrestricted,
            )
            .await
            .unwrap_err();
        assert_eq!(reason(error), "sandbox_allocation_invalid");
    }
}
