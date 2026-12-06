//! GKE Job lifecycle with microVM isolation and native Kubernetes exec transport.
use crate::error;
use anyhow::Result;
use futures_util::{SinkExt, StreamExt};
use magicmtn_sdk::computer::ComputerAllocation;
use tokio_tungstenite::tungstenite::Message;
use tokio_tungstenite::tungstenite::client::IntoClientRequest;
use tokio_tungstenite::tungstenite::protocol::WebSocketConfig;
use tokio_tungstenite::{Connector, connect_async_tls_with_config};

use base64::Engine;
use base64::engine::general_purpose::{STANDARD, URL_SAFE_NO_PAD};
use google_cloud_auth::credentials::{CacheableResource, Credentials};
use magicmtn_sdk::plugin::{ErrorCode, ProviderFailure};
use magicmtn_sdk::{ExecResult, ProviderSandbox, SandboxState};
use reqwest::{Client, Method};
use rustls::pki_types::pem::PemObject;
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use std::sync::Arc;
use std::time::Duration;
use tokio::time::{Instant, sleep, timeout};

#[cfg(test)]
#[path = "tests.rs"]
mod tests;

const OWNER: &str = "google-gke-microvm-v1";
const RUNTIME: &str = "microvm";
const RESPONSE_LIMIT: usize = 1024 * 1024;
pub(super) const MAX_TTL: u32 = 28_800;
const POLICY: &str = "magicmtn-google-sandboxes";

/// Host-side routing. Google model location and GKE control-plane location are separate.
#[derive(Clone, Debug)]
#[non_exhaustive]
pub struct GkeConfig {
    pub project: String,
    pub location: String,
    pub cluster: String,
    pub namespace: String,
}

pub(super) fn failure(reason: &str, message: &str) -> anyhow::Error {
    let code = match reason {
        "sandbox_operation_unsupported" => ErrorCode::UnsupportedOperation,
        "gke_configuration_missing"
        | "gke_configuration_invalid"
        | "sandbox_template_invalid"
        | "sandbox_allocation_invalid"
        | "sandbox_ttl_invalid"
        | "sandbox_image_invalid"
        | "sandbox_exec_invalid"
        | "sandbox_reference_invalid" => ErrorCode::InvalidRequest,
        _ => ErrorCode::UpstreamUnavailable,
    };
    let mut failure = error::failure(code, reason, message,
        "Check the selected GKE cluster, microVM node capacity, namespace RBAC, image access and sandbox state. Mutations and commands are not replayed; reconcile remote state before retrying.")
        .downcast::<ProviderFailure>().expect("typed failure");
    failure
        .diagnostics
        .context
        .insert("operation".into(), "sandbox".into());
    failure.into()
}

pub(super) fn require(condition: bool, reason: &str, message: &str) -> Result<()> {
    if !condition {
        return Err(failure(reason, message));
    }
    Ok(())
}

fn name(value: &str) -> bool {
    !value.is_empty()
        && value.len() <= 63
        && value
            .bytes()
            .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'-')
        && value.as_bytes()[0].is_ascii_alphanumeric()
        && value.as_bytes()[value.len() - 1].is_ascii_alphanumeric()
}
fn uid(value: &str) -> bool {
    value.len() == 36
        && value != "00000000-0000-0000-0000-000000000000"
        && value.bytes().enumerate().all(|(i, b)| {
            if [8, 13, 18, 23].contains(&i) {
                b == b'-'
            } else {
                b.is_ascii_digit() || (b'a'..=b'f').contains(&b)
            }
        })
}
fn identity(value: &str) -> bool {
    !value.is_empty()
        && value.len() <= 128
        && value
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b"_-".contains(&b))
}
pub(super) fn digest_image(value: &str) -> bool {
    value.split_once("@sha256:").is_some_and(|(repo, hash)| {
        !repo.is_empty()
            && repo.len() <= 512
            && !repo.starts_with(['/', '-'])
            && repo.contains('/')
            && !repo.contains("..")
            && !repo.contains("//")
            && !repo.ends_with('/')
            && repo
                .split('/')
                .skip(1)
                .all(|part| !part.is_empty() && !part.contains(':'))
            && repo
                .bytes()
                .all(|b| b.is_ascii_alphanumeric() || b"/._-:".contains(&b))
            && hash.len() == 64
            && hash
                .bytes()
                .all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b))
    })
}

impl GkeConfig {
    /// Route sandbox operations to an existing regional or zonal GKE cluster.
    pub fn new(
        project: impl Into<String>,
        location: impl Into<String>,
        cluster: impl Into<String>,
        namespace: impl Into<String>,
    ) -> Result<Self> {
        let config = Self {
            project: project.into(),
            location: location.into(),
            cluster: cluster.into(),
            namespace: namespace.into(),
        };
        config.validate()?;
        Ok(config)
    }

    pub fn from_env() -> Result<Self> {
        let get = |key| {
            std::env::var(key).map_err(|_| failure("gke_configuration_missing",
            "Set GOOGLE_CLOUD_PROJECT, MAGICMTN_GOOGLE_GKE_LOCATION and MAGICMTN_GOOGLE_GKE_CLUSTER on the provider host"))
        };
        let config = Self {
            project: get("GOOGLE_CLOUD_PROJECT")?,
            location: get("MAGICMTN_GOOGLE_GKE_LOCATION")?,
            cluster: get("MAGICMTN_GOOGLE_GKE_CLUSTER")?,
            namespace: std::env::var("MAGICMTN_GOOGLE_GKE_NAMESPACE")
                .unwrap_or_else(|_| "magicmtn-sandboxes".into()),
        };
        config.validate()?;
        Ok(config)
    }
    fn validate(&self) -> Result<()> {
        require(
            [
                &self.project,
                &self.location,
                &self.cluster,
                &self.namespace,
            ]
            .iter()
            .all(|s| name(s))
                && self.location != "global",
            "gke_configuration_invalid",
            "Use a project ID, regional or zonal GKE location, cluster name and Kubernetes namespace",
        )
    }
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct Reference {
    project: String,
    location: String,
    cluster: String,
    cluster_id: String,
    ca_sha256: String,
    namespace: String,
    namespace_uid: String,
    runtime_uid: String,
    job: String,
    uid: String,
    image: String,
    session: String,
    ttl: u32,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    allocation: Option<ComputerAllocation>,
}
impl Reference {
    fn decode(sandbox: &ProviderSandbox, config: &GkeConfig) -> Result<Self> {
        let result = (|| -> Option<Self> {
            let encoded = sandbox.provider_id.strip_prefix("gke-microvm/v1/")?;
            if encoded.len() > 4096 {
                return None;
            }
            let r: Self = serde_json::from_slice(&URL_SAFE_NO_PAD.decode(encoded).ok()?).ok()?;
            (r.allocation
                .as_ref()
                .is_none_or(|a| super::backend::offering(a).is_ok())
                && digest_image(&r.image)
                && uid(&r.session)
                && (1..=MAX_TTL).contains(&r.ttl)
                && r.job == format!("magicmtn-{}", r.session.replace('-', ""))
                && r.project == config.project
                && r.location == config.location
                && r.cluster == config.cluster
                && r.namespace == config.namespace
                && identity(&r.cluster_id)
                && uid(&r.namespace_uid)
                && uid(&r.runtime_uid)
                && uid(&r.uid)
                && r.job
                    .strip_prefix("magicmtn-")
                    .is_some_and(|s| s.len() == 32 && s.bytes().all(|b| b.is_ascii_hexdigit()))
                && r.ca_sha256.len() == 64
                && r.ca_sha256.bytes().all(|b| b.is_ascii_hexdigit()))
            .then_some(r)
        })();
        result.ok_or_else(|| failure("sandbox_reference_invalid", "Sandbox reference is invalid or belongs to another GKE project, location, cluster or namespace"))
    }
    fn encode(&self) -> Result<String> {
        Ok(format!(
            "gke-microvm/v1/{}",
            URL_SAFE_NO_PAD.encode(serde_json::to_vec(self)?)
        ))
    }
}

pub(super) struct Gke {
    config: GkeConfig,
    credentials: Credentials,
    client: Client,
    endpoint: url::Url,
    tls: Option<Arc<rustls::ClientConfig>>,
    cluster_id: String,
    ca_sha256: String,
    namespace_uid: String,
    runtime_uid: String,
}

async fn headers(credentials: &Credentials) -> Result<http::HeaderMap> {
    match credentials.headers(http::Extensions::new()).await {
        Ok(CacheableResource::New { data, .. }) => Ok(data),
        _ => Err(failure(
            "gke_authentication_failed",
            "Google ADC could not supply GKE authentication headers",
        )),
    }
}

async fn http_json(
    client: &Client,
    credentials: &Credentials,
    method: Method,
    url: url::Url,
    body: Option<Value>,
    missing: bool,
) -> Result<Option<Value>> {
    let service = if url.host_str() == Some("container.googleapis.com") {
        "gke"
    } else {
        "kubernetes"
    };
    let request_method = method.to_string();
    let mut request = client
        .request(method, url)
        .headers(headers(credentials).await?);
    if let Some(body) = body {
        request = request.json(&body);
    }
    let mut response = request.send().await.map_err(|_| {
        failure(
            "gke_transport_failed",
            "GKE request failed; its outcome may be uncertain",
        )
    })?;
    if missing && response.status() == reqwest::StatusCode::NOT_FOUND {
        return Ok(None);
    }
    if !response.status().is_success() {
        let mut e = failure(
            "gke_http_rejected",
            &format!(
                "GKE API returned HTTP {}; reconcile resource state before retrying",
                response.status().as_u16()
            ),
        )
        .downcast::<ProviderFailure>()
        .expect("typed failure");
        e.diagnostics
            .context
            .insert("service".into(), service.into());
        e.diagnostics
            .context
            .insert("request_method".into(), request_method);
        e.diagnostics.upstream_status =
            Some(response.status().as_u16()).filter(|status| *status <= 599);
        e.diagnostics.action = Some(match response.status().as_u16() {
            401|403 => "Check ADC cloud-platform and userinfo.email scopes, the enabled Kubernetes Engine API, container.clusters.get permission and the namespace Kubernetes RBAC bindings.",
            404 => "Check the configured project, GKE location, cluster, namespace and microvm RuntimeClass. Inspect the saved resource before recreating it.",
            409 => "Reconcile the existing Job and its UID, session, image and lifetime. Do not adopt a different resource or replay an uncertain mutation.",
            429 => "Check Google API quotas and GKE capacity. Use backoff and reconcile resource or command state before submitting again.",
            _ => "Check GKE service health, cluster access and resource state. Mutations may have executed; reconcile before submitting them again.",
        }.into());
        return Err(e.into());
    }
    let mut bytes = Vec::new();
    while let Some(chunk) = response
        .chunk()
        .await
        .map_err(|_| failure("gke_response_invalid", "GKE response could not be read"))?
    {
        require(
            chunk.len() <= RESPONSE_LIMIT - bytes.len(),
            "gke_response_too_large",
            "GKE response exceeds the provider limit",
        )?;
        bytes.extend_from_slice(&chunk);
    }
    let value: Value = serde_json::from_slice(&bytes).map_err(|_| {
        failure(
            "gke_response_invalid",
            "GKE returned an invalid JSON response",
        )
    })?;
    require(
        value.is_object(),
        "gke_response_invalid",
        "GKE returned an invalid API object",
    )?;
    Ok(Some(value))
}

impl Gke {
    pub(super) async fn connect(config: GkeConfig, credentials: Credentials) -> Result<Self> {
        config.validate()?;
        let client = Client::builder()
            .timeout(Duration::from_secs(10))
            .redirect(reqwest::redirect::Policy::none())
            .build()
            .map_err(|_| failure("gke_client_failed", "Could not initialize GKE transport"))?;
        let url = format!(
            "https://container.googleapis.com/v1/projects/{}/locations/{}/clusters/{}",
            config.project, config.location, config.cluster
        )
        .parse()
        .expect("validated URL");
        let info = http_json(&client, &credentials, Method::GET, url, None, false)
            .await?
            .expect("required response");
        require(
            info["name"] == config.cluster
                && info["status"] == "RUNNING"
                && info["id"].as_str().is_some_and(identity),
            "gke_cluster_invalid",
            "GKE cluster is not running or its identity is invalid",
        )?;
        require(
            info["networkPolicy"]["enabled"] == true
                || info["networkConfig"]["datapathProvider"] == "ADVANCED_DATAPATH",
            "gke_network_policy_disabled",
            "Enable GKE NetworkPolicy enforcement or Dataplane V2 before using untrusted sandboxes",
        )?;
        let endpoint = info["endpoint"].as_str().unwrap_or("");
        // Only IP endpoints and Google-owned DNS names from the authenticated GKE API are admitted.
        let is_ip = endpoint.parse::<std::net::IpAddr>().is_ok();
        require(
            is_ip
                || (endpoint.ends_with(".gke.goog")
                    && endpoint
                        .bytes()
                        .all(|b| b.is_ascii_alphanumeric() || b".-".contains(&b))),
            "gke_endpoint_invalid",
            "GKE returned an unsupported control-plane endpoint",
        )?;
        let endpoint = if endpoint.contains(':') {
            format!("https://[{endpoint}]/")
        } else {
            format!("https://{endpoint}/")
        };
        let ca = STANDARD
            .decode(
                info["masterAuth"]["clusterCaCertificate"]
                    .as_str()
                    .unwrap_or(""),
            )
            .map_err(|_| failure("gke_certificate_invalid", "GKE cluster CA is invalid"))?;
        require(
            ca.len() <= 16384,
            "gke_certificate_invalid",
            "GKE cluster CA is invalid",
        )?;
        let cert = reqwest::Certificate::from_pem(&ca)
            .map_err(|_| failure("gke_certificate_invalid", "GKE cluster CA is invalid"))?;
        let mut roots = rustls::RootCertStore::empty();
        for certificate in rustls::pki_types::CertificateDer::pem_slice_iter(&ca) {
            roots
                .add(
                    certificate.map_err(|_| {
                        failure("gke_certificate_invalid", "GKE cluster CA is invalid")
                    })?,
                )
                .map_err(|_| failure("gke_certificate_invalid", "GKE cluster CA is invalid"))?;
        }
        require(
            !roots.is_empty(),
            "gke_certificate_invalid",
            "GKE cluster CA is empty",
        )?;
        let tls = rustls::ClientConfig::builder_with_provider(Arc::new(
            rustls::crypto::ring::default_provider(),
        ))
        .with_safe_default_protocol_versions()
        .map_err(|_| failure("gke_certificate_invalid", "Could not configure GKE TLS"))?
        .with_root_certificates(roots)
        .with_no_client_auth();
        let mut api = Self {
            config,
            credentials,
            client: Client::builder()
                .timeout(Duration::from_secs(10))
                .redirect(reqwest::redirect::Policy::none())
                .tls_built_in_root_certs(false)
                .add_root_certificate(cert)
                .build()
                .map_err(|_| failure("gke_client_failed", "Could not configure GKE TLS"))?,
            endpoint: endpoint.parse().expect("validated endpoint"),
            tls: Some(Arc::new(tls)),
            cluster_id: info["id"].as_str().unwrap().into(),
            ca_sha256: Sha256::digest(&ca)
                .iter()
                .map(|b| format!("{b:02x}"))
                .collect(),
            namespace_uid: String::new(),
            runtime_uid: String::new(),
        };
        api.check_environment().await?;
        Ok(api)
    }
    async fn request(
        &self,
        method: Method,
        path: &str,
        body: Option<Value>,
        missing: bool,
    ) -> Result<Option<Value>> {
        http_json(
            &self.client,
            &self.credentials,
            method,
            self.endpoint.join(path).expect("internal path"),
            body,
            missing,
        )
        .await
    }
    async fn check_environment(&mut self) -> Result<()> {
        let ns = self
            .request(
                Method::GET,
                &format!("/api/v1/namespaces/{}", self.config.namespace),
                None,
                false,
            )
            .await?
            .unwrap();
        let runtime = self
            .request(
                Method::GET,
                "/apis/node.k8s.io/v1/runtimeclasses/microvm",
                None,
                false,
            )
            .await?
            .unwrap();
        require(
            ns["metadata"]["name"] == self.config.namespace
                && !ns["metadata"]["deletionTimestamp"].is_string()
                && ns["metadata"]["uid"].as_str().is_some_and(uid)
                && runtime["metadata"]["name"] == RUNTIME
                && runtime["metadata"]["uid"].as_str().is_some_and(uid)
                && runtime["handler"].as_str().is_some_and(|s| !s.is_empty()),
            "gke_environment_invalid",
            "GKE namespace or microVM RuntimeClass is missing, terminating or invalid",
        )?;
        let policies = self
            .request(
                Method::GET,
                &format!(
                    "/apis/networking.k8s.io/v1/namespaces/{}/networkpolicies",
                    self.config.namespace
                ),
                None,
                false,
            )
            .await?
            .unwrap();
        let policy = policies["items"]
            .as_array()
            .filter(|items| items.len() == 1)
            .and_then(|items| items.first());
        require(
            policies["metadata"]["continue"]
                .as_str()
                .is_none_or(str::is_empty)
                && policy.is_some_and(|policy| {
                    policy["metadata"]["name"] == POLICY
                        && policy["metadata"]["namespace"] == self.config.namespace
                        && policy["spec"] == network_policy()["spec"]
                }),
            "gke_network_policy_invalid",
            "Use a dedicated sandbox namespace with only the provider's required NetworkPolicy; additional allow policies can weaken isolation",
        )?;
        self.namespace_uid = ns["metadata"]["uid"].as_str().unwrap().into();
        self.runtime_uid = runtime["metadata"]["uid"].as_str().unwrap().into();
        Ok(())
    }
    pub(super) fn reference(&self, sandbox: &ProviderSandbox) -> Result<Reference> {
        let r = Reference::decode(sandbox, &self.config)?;
        require(
            r.cluster_id == self.cluster_id
                && r.ca_sha256 == self.ca_sha256
                && r.namespace_uid == self.namespace_uid
                && r.runtime_uid == self.runtime_uid,
            "gke_identity_changed",
            "GKE cluster, certificate, namespace or microVM RuntimeClass identity changed",
        )?;
        Ok(r)
    }
    fn jobs(&self) -> String {
        format!("/apis/batch/v1/namespaces/{}/jobs", self.config.namespace)
    }
    fn pods(&self) -> String {
        format!("/api/v1/namespaces/{}/pods", self.config.namespace)
    }
    fn job_path(&self, r: &Reference) -> String {
        format!("{}/{}", self.jobs(), r.job)
    }
    fn owned_job(&self, job: &Value, r: Option<&Reference>) -> Result<()> {
        require(
            job["metadata"]["namespace"] == self.config.namespace
                && job["metadata"]["labels"]["magicmtn.ai/provider"] == OWNER
                && job["metadata"]["uid"].as_str().is_some_and(uid)
                && job["spec"]["template"]["spec"]["runtimeClassName"] == RUNTIME
                && isolated_spec(&job["spec"]["template"]["spec"]),
            "sandbox_ownership_invalid",
            "GKE Job ownership, UID or microVM isolation does not match the saved sandbox",
        )?;
        if let Some(r) = r {
            let expected = job_spec(
                &r.namespace,
                &r.job,
                &r.image,
                &r.session,
                r.ttl,
                r.allocation.as_ref(),
            )?;
            require(
                job["metadata"]["uid"] == r.uid
                    && job["metadata"]["name"] == r.job
                    && subset(&expected, job),
                "sandbox_ownership_invalid",
                "GKE Job identity or resources differ from the saved sandbox",
            )?;
        }
        Ok(())
    }
    pub(super) async fn create(
        &self,
        image: &str,
        session: &str,
        ttl: u32,
    ) -> Result<ProviderSandbox> {
        self.create_computer(image, session, ttl, None).await
    }
    pub(super) async fn create_computer(
        &self,
        image: &str,
        session: &str,
        ttl: u32,
        allocation: Option<&ComputerAllocation>,
    ) -> Result<ProviderSandbox> {
        let job_name = format!("magicmtn-{}", session.replace('-', ""));
        let desired = job_spec(
            &self.config.namespace,
            &job_name,
            image,
            session,
            ttl,
            allocation,
        )?;
        let path = format!("{}/{}", self.jobs(), job_name);
        let job = match self.request(Method::GET, &path, None, true).await? {
            Some(job) => job,
            None => match self
                .request(Method::POST, &self.jobs(), Some(desired.clone()), false)
                .await
            {
                Ok(Some(job)) => job,
                Err(e)
                    if e.downcast_ref::<ProviderFailure>()
                        .is_some_and(|f| f.diagnostics.upstream_status == Some(409)) =>
                {
                    self.request(Method::GET, &path, None, false)
                        .await?
                        .unwrap()
                }
                Err(e) => return Err(e),
                _ => unreachable!(),
            },
        };
        self.owned_job(&job, None)?;
        require(
            subset(&desired, &job)
                && !finished(&job)
                && job["metadata"]["deletionTimestamp"].is_null(),
            "sandbox_configuration_conflict",
            "GKE session already exists with different configuration or has finished",
        )?;
        let r = Reference {
            project: self.config.project.clone(),
            location: self.config.location.clone(),
            cluster: self.config.cluster.clone(),
            cluster_id: self.cluster_id.clone(),
            ca_sha256: self.ca_sha256.clone(),
            namespace: self.config.namespace.clone(),
            namespace_uid: self.namespace_uid.clone(),
            runtime_uid: self.runtime_uid.clone(),
            job: job_name,
            uid: job["metadata"]["uid"].as_str().unwrap().into(),
            image: image.into(),
            session: session.into(),
            ttl,
            allocation: allocation.cloned(),
        };
        let mut metadata = json!({"backend":"gke-microvm","image":image,"session":session,"runtime_class":RUNTIME});
        if let Some(allocation) = allocation {
            metadata["computer_allocation"] = json!(allocation);
        }
        Ok(ProviderSandbox {
            provider_id: r.encode()?,
            status: Some("PENDING".into()),
            create_time_ms: None,
            metadata: Some(metadata),
        })
    }
    pub(super) async fn status(&self, r: &Reference) -> Result<SandboxState> {
        let Some(job) = self
            .request(Method::GET, &self.job_path(r), None, true)
            .await?
        else {
            return Ok(SandboxState::Missing);
        };
        self.owned_job(&job, Some(r))?;
        require(
            job["metadata"]["deletionTimestamp"].is_null(),
            "sandbox_terminating",
            "GKE sandbox is terminating",
        )?;
        if finished(&job) {
            return Ok(SandboxState::Stopped);
        }
        self.ready_pod(r)
            .await?
            .map(|_| SandboxState::Running)
            .ok_or_else(|| {
                failure(
                    "sandbox_not_ready",
                    "GKE microVM sandbox is not ready; check node scheduling and image pull access",
                )
            })
    }
    async fn ready_pod(&self, r: &Reference) -> Result<Option<(String, String)>> {
        let mut url = self.endpoint.join(&self.pods()).expect("internal path");
        url.query_pairs_mut().append_pair(
            "labelSelector",
            &format!("batch.kubernetes.io/controller-uid={}", r.uid),
        );
        let snapshot = http_json(
            &self.client,
            &self.credentials,
            Method::GET,
            url,
            None,
            false,
        )
        .await?
        .unwrap();
        require(
            snapshot["metadata"]["continue"]
                .as_str()
                .is_none_or(str::is_empty),
            "gke_pods_incomplete",
            "GKE returned a partial Pod inventory",
        )?;
        let items = snapshot["items"].as_array().ok_or_else(|| {
            failure(
                "gke_response_invalid",
                "GKE returned an invalid Pod inventory",
            )
        })?;
        let mut ready = None;
        for pod in items {
            let candidate = self.owned_pod(pod, r)?;
            if pod["status"]["phase"] == "Running"
                && pod["metadata"]["deletionTimestamp"].is_null()
                && pod["status"]["containerStatuses"]
                    .as_array()
                    .is_some_and(|s| {
                        s.iter()
                            .any(|s| s["name"] == "sandbox" && s["ready"] == true)
                    })
            {
                require(
                    ready.is_none(),
                    "sandbox_pods_ambiguous",
                    "Multiple GKE sandbox Pods are ready",
                )?;
                ready = Some(candidate);
            }
        }
        Ok(ready)
    }
    fn owned_pod(&self, pod: &Value, r: &Reference) -> Result<(String, String)> {
        require(
            pod["metadata"]["namespace"] == self.config.namespace
                && pod["metadata"]["labels"]["magicmtn.ai/provider"] == OWNER
                && subset(
                    &job_spec(
                        &r.namespace,
                        &r.job,
                        &r.image,
                        &r.session,
                        r.ttl,
                        r.allocation.as_ref(),
                    )?["spec"]["template"]["spec"],
                    &pod["spec"],
                )
                && pod["spec"]["runtimeClassName"] == RUNTIME
                && isolated_spec(&pod["spec"])
                && pod["metadata"]["name"].as_str().is_some_and(name)
                && pod["metadata"]["uid"].as_str().is_some_and(uid)
                && pod["metadata"]["ownerReferences"]
                    .as_array()
                    .is_some_and(|a| {
                        a.iter().any(|o| {
                            o["kind"] == "Job" && o["uid"] == r.uid && o["controller"] == true
                        })
                    }),
            "sandbox_pod_invalid",
            "GKE Pod identity, owner or microVM RuntimeClass changed",
        )?;
        Ok((
            pod["metadata"]["name"].as_str().unwrap().into(),
            pod["metadata"]["uid"].as_str().unwrap().into(),
        ))
    }
    pub(super) async fn wait_ready(&self, r: &Reference) -> Result<String> {
        let deadline = Instant::now() + Duration::from_secs(45);
        loop {
            let job = self
                .request(Method::GET, &self.job_path(r), None, false)
                .await?
                .unwrap();
            self.owned_job(&job, Some(r))?;
            require(
                !finished(&job) && job["metadata"]["deletionTimestamp"].is_null(),
                "sandbox_finished",
                "GKE sandbox finished or is terminating",
            )?;
            if let Some(candidate) = self.ready_pod(r).await? {
                let pod = self
                    .request(
                        Method::GET,
                        &format!("{}/{}", self.pods(), candidate.0),
                        None,
                        false,
                    )
                    .await?
                    .unwrap();
                require(
                    self.owned_pod(&pod, r)? == candidate
                        && pod["metadata"]["deletionTimestamp"].is_null(),
                    "sandbox_pod_changed",
                    "GKE Pod changed before execution",
                )?;
                return Ok(candidate.0);
            }
            require(
                Instant::now() < deadline,
                "sandbox_not_ready",
                "GKE microVM sandbox is not ready; inspect node capacity, image pull access and the Job",
            )?;
            sleep(Duration::from_millis(500)).await;
        }
    }
    pub(super) async fn terminate(&self, r: &Reference) -> Result<()> {
        if let Some(job) = self
            .request(Method::GET, &self.job_path(r), None, true)
            .await?
        {
            self.owned_job(&job, Some(r))?;
            self.request(Method::DELETE, &self.job_path(r), Some(json!({"apiVersion":"v1","kind":"DeleteOptions","propagationPolicy":"Foreground","preconditions":{"uid":r.uid}})), true).await?;
            timeout(Duration::from_secs(30), async {
                while let Some(job) = self.request(Method::GET, &self.job_path(r), None, true).await? {
                    self.owned_job(&job, Some(r))?;
                    sleep(Duration::from_millis(500)).await;
                }
                Ok::<(), anyhow::Error>(())
            }).await.map_err(|_| failure("sandbox_termination_pending", "GKE foreground deletion is still pending; inspect Job finalizers and Pod state before retrying"))??;
        }
        Ok(())
    }
}

fn isolated_spec(spec: &Value) -> bool {
    let empty = |v: &Value| v.is_null() || v.as_array().is_some_and(Vec::is_empty);
    ["hostNetwork", "hostPID", "hostIPC"]
        .iter()
        .all(|key| spec[key] != true)
        && ["volumes", "initContainers", "ephemeralContainers"]
            .iter()
            .all(|key| empty(&spec[key]))
        && spec["containers"].as_array().is_some_and(|containers| {
            containers.len() == 1
                && containers.iter().all(|container| {
                    container["securityContext"]["privileged"] != true
                        && empty(&container["securityContext"]["capabilities"]["add"])
                        && ["env", "envFrom", "volumeMounts", "volumeDevices"]
                            .iter()
                            .all(|key| empty(&container[key]))
                })
        })
}

fn subset(expected: &Value, actual: &Value) -> bool {
    match expected {
        Value::Object(e) => actual.as_object().is_some_and(|a| {
            e.iter()
                .all(|(k, v)| a.get(k).is_some_and(|a| subset(v, a)))
        }),
        Value::Array(e) => actual
            .as_array()
            .is_some_and(|a| e.len() == a.len() && e.iter().zip(a).all(|(e, a)| subset(e, a))),
        _ => expected == actual,
    }
}
fn finished(job: &Value) -> bool {
    job["status"]["conditions"].as_array().is_some_and(|a| {
        a.iter().any(|c| {
            c["status"] == "True"
                && ["Complete", "Failed", "FailureTarget", "SuccessCriteriaMet"]
                    .iter()
                    .any(|v| c["type"] == *v)
        })
    })
}
fn job_spec(
    namespace: &str,
    name: &str,
    image: &str,
    session: &str,
    ttl: u32,
    allocation: Option<&ComputerAllocation>,
) -> Result<Value> {
    let resources = match allocation {
        Some(allocation) => {
            let shape = super::backend::offering(allocation)?;
            let values = json!({"cpu":shape.vcpu.to_string(),"memory":format!("{}Gi",shape.ram_mib/1024),
                "ephemeral-storage":format!("{}Gi",allocation.disk_gib)});
            json!({"requests":values,"limits":values})
        }
        None => {
            json!({"requests":{"cpu":"1","memory":"512Mi"},"limits":{"cpu":"1","memory":"512Mi"}})
        }
    };
    let labels = json!({"magicmtn.ai/provider":OWNER,"magicmtn.ai/session":session});
    Ok(
        json!({"apiVersion":"batch/v1","kind":"Job","metadata":{"name":name,"namespace":namespace,"labels":labels},
        "spec":{"backoffLimit":0,"activeDeadlineSeconds":ttl,"ttlSecondsAfterFinished":300,"template":{"metadata":{"labels":labels},"spec":{
            "runtimeClassName":RUNTIME,"restartPolicy":"Never",
            "dnsPolicy":"None","dnsConfig":{"nameservers":["169.254.169.254"],"options":[{"name":"ndots","value":"1"}]},"automountServiceAccountToken":false,"enableServiceLinks":false,"terminationGracePeriodSeconds":5,
            "nodeSelector":{"sandbox.gke.io/runtime":RUNTIME,"kubernetes.io/arch":"amd64"},
            "securityContext":{"runAsNonRoot":true,"runAsUser":10001,"runAsGroup":10001},
            "containers":[{"name":"sandbox","image":image,"imagePullPolicy":"IfNotPresent","workingDir":"/workspace",
                "command":["python3","-c",include_str!("idle.py")],
                "resources":resources,
                "securityContext":{"capabilities":{"drop":["ALL"]}}}]}}}}),
    )
}
fn network_policy() -> Value {
    // Kubernetes omits empty ingress arrays on reads; policyTypes still denies ingress.
    json!({"spec":{"podSelector":{"matchLabels":{"magicmtn.ai/provider":OWNER}},"policyTypes":["Ingress","Egress"],
        "egress":[{"to":[{"ipBlock":{"cidr":"0.0.0.0/0","except":["10.0.0.0/8","172.16.0.0/12","192.168.0.0/16","169.254.0.0/16","127.0.0.0/8","100.64.0.0/10"]}}]},
            {"to":[{"ipBlock":{"cidr":"169.254.20.10/32"}},{"ipBlock":{"cidr":"169.254.169.254/32"}}],"ports":[{"protocol":"UDP","port":53},{"protocol":"TCP","port":53}]},
            {"to":[{"namespaceSelector":{"matchLabels":{"kubernetes.io/metadata.name":"kube-system"}},"podSelector":{"matchLabels":{"k8s-app":"kube-dns"}}}],"ports":[{"protocol":"UDP","port":53},{"protocol":"TCP","port":53}]}]}})
}
pub(super) fn template(value: &str) -> Result<(&str, &str)> {
    let result = value
        .strip_prefix("image:")
        .or_else(|| value.strip_prefix("gke-microvm:"))
        .and_then(|v| v.rsplit_once('|'))
        .filter(|(image, session)| digest_image(image) && uid(session));
    result.ok_or_else(|| {
        failure(
            "sandbox_template_invalid",
            "Use image:REPOSITORY@sha256:DIGEST|SESSION_UUID with an immutable linux/amd64 image",
        )
    })
}

impl Gke {
    pub(super) async fn execute(&self, pod: &str, body: Value) -> Result<ExecResult> {
        let mut url = self
            .endpoint
            .join(&format!("{}/{pod}/exec", self.pods()))
            .expect("internal URL");
        url.set_scheme(if self.endpoint.scheme() == "https" {
            "wss"
        } else {
            "ws"
        })
        .expect("websocket scheme");
        url.query_pairs_mut()
            .append_pair("container", "sandbox")
            .append_pair("stdin", "true")
            .append_pair("stdout", "true")
            .append_pair("stderr", "true")
            .append_pair("tty", "false")
            .append_pair("command", "python3")
            .append_pair("command", "-c")
            .append_pair("command", include_str!("agent.py"));
        let mut request = url.as_str().into_client_request().map_err(|_| {
            failure(
                "sandbox_exec_invalid",
                "Could not construct Kubernetes exec request",
            )
        })?;
        request
            .headers_mut()
            .extend(headers(&self.credentials).await?);
        request.headers_mut().insert(
            "sec-websocket-protocol",
            "v4.channel.k8s.io".parse().unwrap(),
        );
        let config = WebSocketConfig::default()
            .max_message_size(Some(128 * 1024))
            .max_frame_size(Some(128 * 1024));
        let operation = async {
            let (mut socket, response) = connect_async_tls_with_config(
                request,
                Some(config),
                false,
                self.tls.clone().map(Connector::Rustls),
            )
            .await
            .map_err(|_| {
                failure(
                    "sandbox_exec_transport_failed",
                    "Could not establish Kubernetes exec; reconcile command state before retrying",
                )
            })?;
            require(
                response
                    .headers()
                    .get("sec-websocket-protocol")
                    .is_some_and(|v| v == "v4.channel.k8s.io"),
                "sandbox_exec_protocol_invalid",
                "Kubernetes did not negotiate the required exec channel protocol",
            )?;
            let mut input = vec![0];
            input.extend(serde_json::to_vec(&body)?);
            input.push(b'\n');
            socket
                .send(Message::Binary(input.into()))
                .await
                .map_err(|_| {
                    failure(
                        "sandbox_exec_transport_failed",
                        "Kubernetes exec submission failed; do not replay an uncertain command",
                    )
                })?;
            let mut output = Vec::new();
            let mut stderr_bytes = 0;
            let mut success = false;
            while let Some(frame) = socket.next().await {
                let frame = frame.map_err(|_| {
                    failure(
                        "sandbox_exec_transport_failed",
                        "Kubernetes exec stream failed; the command may have executed",
                    )
                })?;
                match frame {
                    Message::Binary(data) if !data.is_empty() => match data[0] {
                        1 => {
                            require(
                                data.len() - 1 <= 128 * 1024 - output.len(),
                                "sandbox_exec_response_invalid",
                                "Kubernetes exec output exceeds the transport limit",
                            )?;
                            output.extend_from_slice(&data[1..]);
                        }
                        2 => {
                            stderr_bytes += data.len() - 1;
                            require(
                                stderr_bytes <= 16384,
                                "sandbox_exec_response_invalid",
                                "Kubernetes exec stderr exceeds the transport limit",
                            )?;
                        }
                        3 => {
                            let status: Value =
                                serde_json::from_slice(&data[1..]).map_err(|_| {
                                    failure(
                                        "sandbox_exec_response_invalid",
                                        "Kubernetes exec returned invalid completion status",
                                    )
                                })?;
                            require(
                                status["status"] == "Success",
                                "sandbox_exec_agent_failed",
                                "Sandbox Python execution helper failed; verify Python 3, /workspace permissions and command availability",
                            )?;
                            success = true;
                            break;
                        }
                        _ => {
                            return Err(failure(
                                "sandbox_exec_protocol_invalid",
                                "Unexpected Kubernetes exec channel",
                            ));
                        }
                    },
                    Message::Ping(data) => {
                        socket.send(Message::Pong(data)).await.map_err(|_| {
                            failure(
                                "sandbox_exec_transport_failed",
                                "Kubernetes exec connection closed",
                            )
                        })?
                    }
                    Message::Pong(_) => {}
                    Message::Close(_) => break,
                    _ => {
                        return Err(failure(
                            "sandbox_exec_protocol_invalid",
                            "Unexpected Kubernetes exec frame",
                        ));
                    }
                }
            }
            require(
                success,
                "sandbox_exec_outcome_unknown",
                "Kubernetes exec closed without completion; reconcile command state before retrying",
            )?;
            let result: ExecResult = serde_json::from_slice(&output).map_err(|_| {
                failure(
                    "sandbox_exec_response_invalid",
                    "Sandbox execution helper returned an invalid result",
                )
            })?;
            require(
                result.stdout.len() + result.stderr.len()
                    <= body["max_output_bytes"].as_u64().unwrap() as usize,
                "sandbox_exec_response_invalid",
                "Sandbox execution output exceeds the requested limit",
            )?;
            Ok(result)
        };
        timeout(Duration::from_secs(40),operation).await.map_err(|_|failure("sandbox_exec_timeout","Kubernetes exec timed out; the command may have executed, reconcile before retrying"))?
    }
}
