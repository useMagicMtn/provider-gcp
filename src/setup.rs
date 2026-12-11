//! Explicit project setup with optional broker credentials and keyless ADC.
use std::{collections::BTreeMap, io::Read, sync::Arc};

use anyhow::{Result, ensure};
use google_cloud_auth::credentials::{self, Builder, CacheableResource, Credentials};
use magicmtn_sdk::{
    BoxFuture,
    plugin::{CredentialSpec, CredentialValues},
    provider_setup::{ConfigurationOption, ConfiguredConnection, ProviderSetup, SetupSpec},
};
use serde_json::Value;

use crate::{GkeConfig, GoogleConfig, GoogleProvider, Runtime};

const PREFIX: &str = "MAGICMTN_GOOGLE_";
const LIMIT: usize = 65_536;

fn invalid() -> anyhow::Error {
    crate::error::failure(
        magicmtn_sdk::plugin::ErrorCode::InvalidRequest,
        "configuration_invalid",
        "Invalid Google provider configuration",
        "Configure project, location, and optional GKE settings with magic provider configure gcp. Supply a supported Google credential JSON file or use workload identity.",
    )
}

pub fn setup_spec() -> SetupSpec {
    SetupSpec {
        options: [
            ("project", "Google Cloud project ID or project number", None),
            ("location", "Inference location", Some("global")),
            ("gke_location", "Existing GKE cluster region or zone", None),
            ("gke_cluster", "Existing GKE cluster name", None),
            (
                "gke_namespace",
                "Sandbox Kubernetes namespace",
                Some("magicmtn-sandboxes"),
            ),
            (
                "adc_file",
                "Absolute host path to an ADC or workload federation configuration",
                None,
            ),
        ]
        .into_iter()
        .map(|(name, description, default)| {
            (
                name.into(),
                ConfigurationOption {
                    description: description.into(),
                    default: default.map(str::to_owned),
                },
            )
        })
        .collect(),
    }
}

#[derive(Clone, Default)]
pub(crate) struct Broker {
    settings: BTreeMap<String, String>,
    credential: Option<Arc<Value>>,
}

impl Broker {
    pub(crate) fn config(&self) -> Result<GoogleConfig> {
        let config = GoogleConfig {
            project: self.settings.get("PROJECT").cloned().ok_or_else(invalid)?,
            location: self
                .settings
                .get("LOCATION")
                .cloned()
                .unwrap_or_else(|| "global".into()),
        };
        config.endpoint().map_err(|_| invalid())?;
        Ok(config)
    }

    pub(crate) fn gke(&self) -> Result<GkeConfig> {
        GkeConfig::new(
            self.config()?.project,
            self.settings.get("GKE_LOCATION").ok_or_else(invalid)?,
            self.settings.get("GKE_CLUSTER").ok_or_else(invalid)?,
            self.settings
                .get("GKE_NAMESPACE")
                .map(String::as_str)
                .unwrap_or("magicmtn-sandboxes"),
        )
    }

    fn credential_data(&self) -> Result<Option<Value>> {
        if let Some(data) = &self.credential {
            return Ok(Some(data.as_ref().clone()));
        }
        let Some(path) = self.settings.get("ADC_FILE") else {
            return Ok(None);
        };
        let mut bytes = Vec::new();
        std::fs::File::open(path)
            .map_err(|_| invalid())?
            .take(LIMIT as u64 + 1)
            .read_to_end(&mut bytes)
            .map_err(|_| invalid())?;
        ensure!(bytes.len() <= LIMIT, invalid());
        serde_json::from_slice(&bytes)
            .map(Some)
            .map_err(|_| invalid())
    }

    pub(crate) fn credentials(&self, gke: bool) -> Result<Credentials> {
        let mut scopes = vec!["https://www.googleapis.com/auth/cloud-platform"];
        if gke {
            scopes.push("https://www.googleapis.com/auth/userinfo.email");
        }
        let data = self.credential_data()?;
        let Some(data) = data else {
            return Builder::default()
                .with_scopes(scopes)
                .build()
                .map_err(|_| crate::error::credentials_error("credentials_unavailable"));
        };
        validate_credential(&data)?;
        let result = match data["type"].as_str() {
            Some("authorized_user") => credentials::user_account::Builder::new(data)
                .with_scopes(scopes)
                .build(),
            Some("service_account") => credentials::service_account::Builder::new(data)
                .with_access_specifier(credentials::service_account::AccessSpecifier::from_scopes(
                    scopes,
                ))
                .build(),
            Some("external_account") => credentials::external_account::Builder::new(data)
                .with_scopes(scopes)
                .build(),
            Some("impersonated_service_account") => credentials::impersonated::Builder::new(data)
                .with_scopes(scopes)
                .build(),
            _ => return Err(invalid()),
        };
        result.map_err(|_| invalid())
    }

    fn validate(&self) -> Result<()> {
        if self.settings.contains_key("PROJECT") {
            self.config()?;
        }
        if self.settings.keys().any(|key| key.starts_with("GKE_")) {
            self.gke()?;
        }
        if let Some(path) = self.settings.get("ADC_FILE") {
            ensure!(
                std::path::Path::new(path).is_absolute() && !path.contains('\0'),
                invalid()
            );
        }
        Ok(())
    }
}

fn validate_credential(data: &Value) -> Result<()> {
    ensure!(
        matches!(
            data["type"].as_str(),
            Some(
                "authorized_user"
                    | "service_account"
                    | "external_account"
                    | "impersonated_service_account"
            )
        ),
        invalid()
    );
    ensure!(
        data.get("universe_domain")
            .is_none_or(|v| v == "googleapis.com"),
        invalid()
    );
    for (name, host) in [
        ("token_uri", "oauth2.googleapis.com"),
        ("token_url", "sts.googleapis.com"),
        (
            "service_account_impersonation_url",
            "iamcredentials.googleapis.com",
        ),
    ] {
        if let Some(value) = data.get(name) {
            let url = value
                .as_str()
                .and_then(|value| url::Url::parse(value).ok())
                .ok_or_else(invalid)?;
            ensure!(
                url.scheme() == "https"
                    && url.host_str() == Some(host)
                    && url.port().is_none()
                    && url.username().is_empty()
                    && url.password().is_none()
                    && url.query().is_none()
                    && url.fragment().is_none(),
                invalid()
            );
        }
    }
    ensure!(
        data["credential_source"].get("executable").is_none(),
        invalid()
    );
    if let Some(source) = data.get("source_credentials") {
        validate_credential(source)?;
    }
    Ok(())
}

impl GoogleProvider {
    pub fn credential_spec() -> CredentialSpec {
        CredentialSpec { fields: vec![] }
    }

    /// An empty bundle selects ADC; supplied credential data never falls back to ADC.
    pub fn from_credential(values: CredentialValues) -> Result<Self> {
        Self::from_credential_for_provider(values, "google")
    }

    /// Load broker configuration scoped to the Registry or legacy RPC identity.
    pub fn from_credential_for_provider(values: CredentialValues, provider: &str) -> Result<Self> {
        let prefix = match provider {
            "gcp" => "MAGICMTN_GCP_",
            "google" => PREFIX,
            _ => return Err(invalid()),
        };
        Self::credential_spec().check_values(&values)?;
        let credential = if values.0.is_empty() {
            None
        } else {
            let data = if let Some(raw) = values.0.get("GOOGLE_CREDENTIALS_JSON") {
                ensure!(values.0.len() == 1, invalid());
                serde_json::from_str(raw).map_err(|_| invalid())?
            } else {
                serde_json::to_value(&values.0)?
            };
            validate_credential(&data)?;
            Some(Arc::new(data))
        };
        let mut broker = Broker {
            settings: BTreeMap::new(),
            credential,
        };
        for key in [
            "PROJECT",
            "LOCATION",
            "GKE_LOCATION",
            "GKE_CLUSTER",
            "GKE_NAMESPACE",
            "ADC_FILE",
            "PROJECT_NUMBER",
        ] {
            match std::env::var(format!("{prefix}{key}")) {
                Ok(value) => {
                    broker.settings.insert(key.into(), value);
                }
                Err(std::env::VarError::NotPresent) => {}
                Err(_) => return Err(invalid()),
            }
        }
        broker.validate()?;
        Ok(Self {
            broker: Some(Arc::new(broker)),
            ..Self::default()
        })
    }

    async fn verify_project(
        &self,
        runtime: &Runtime,
        project: &str,
        expected: Option<&str>,
    ) -> Result<String> {
        let credentials = runtime
            .credentials
            .headers(http::Extensions::new())
            .await
            .map_err(|_| crate::error::credentials_error("credential_refresh_failed"))?;
        let CacheableResource::New { data, .. } = credentials else {
            return Err(crate::error::credentials_error(
                "credential_headers_missing",
            ));
        };
        let mut response = runtime
            .client
            .get(runtime.endpoint.clone())
            .headers(data)
            .send()
            .await
            .map_err(crate::error::transport_error)?;
        if !response.status().is_success() {
            return Err(crate::error::http_error(
                response.status(),
                response.headers(),
            ));
        }
        let mut bytes = Vec::new();
        while let Some(chunk) = response
            .chunk()
            .await
            .map_err(crate::error::transport_error)?
        {
            ensure!(bytes.len().saturating_add(chunk.len()) <= LIMIT, invalid());
            bytes.extend_from_slice(&chunk);
        }
        let result: Value = serde_json::from_slice(&bytes).map_err(|_| invalid())?;
        let name = result["name"]
            .as_str()
            .filter(|name| {
                name.strip_prefix("projects/").is_some_and(|number| {
                    !number.is_empty() && number.bytes().all(|c| c.is_ascii_digit())
                })
            })
            .ok_or_else(invalid)?;
        ensure!(
            result["state"] == "ACTIVE"
                && (result["projectId"] == project || name == format!("projects/{project}"))
                && expected.is_none_or(|expected| expected == name),
            invalid()
        );
        Ok(name.into())
    }
}

impl ProviderSetup for GoogleProvider {
    fn configure<'a>(
        &'a self,
        options: &'a BTreeMap<String, String>,
    ) -> BoxFuture<'a, ConfiguredConnection> {
        Box::pin(async move {
            setup_spec()
                .validate_options(options)
                .map_err(|_| invalid())?;
            let mut broker = self.broker.as_ref().ok_or_else(invalid)?.as_ref().clone();
            if broker.credential.is_some() {
                ensure!(!options.contains_key("adc_file"), invalid());
                // Explicit credential rotation replaces a saved host-file source.
                broker.settings.remove("ADC_FILE");
            }
            for (name, value) in options {
                let key = name.to_ascii_uppercase();
                if key == "PROJECT" {
                    ensure!(
                        broker
                            .settings
                            .get("PROJECT")
                            .is_none_or(|old| old == value),
                        invalid()
                    );
                }
                broker.settings.insert(key, value.clone());
            }
            broker.validate()?;
            let provider = Self {
                broker: Some(Arc::new(broker.clone())),
                ..Self::default()
            };
            let config = broker.config()?;
            let runtime = Runtime::new(
                url::Url::parse(&format!(
                    "https://cloudresourcemanager.googleapis.com/v3/projects/{}",
                    config.project
                ))?,
                broker.credentials(false)?,
            )?;
            let account = provider
                .verify_project(
                    &runtime,
                    &config.project,
                    broker.settings.get("PROJECT_NUMBER").map(String::as_str),
                )
                .await?;
            if broker.settings.contains_key("GKE_CLUSTER") {
                provider.verify_gke().await?;
            }
            broker
                .settings
                .insert("PROJECT_NUMBER".into(), account.clone());
            broker
                .settings
                .entry("LOCATION".into())
                .or_insert_with(|| "global".into());
            let connection = ConfiguredConnection {
                account,
                configuration: broker
                    .settings
                    .into_iter()
                    .map(|(key, value)| (format!("{PREFIX}{key}"), value))
                    .collect(),
            };
            connection.validate()?;
            Ok(connection)
        })
    }
    fn verify(&self) -> BoxFuture<'_, String> {
        Box::pin(async move {
            let broker = self.broker.as_ref().ok_or_else(invalid)?;
            let config = broker.config()?;
            let runtime = Runtime::new(
                url::Url::parse(&format!(
                    "https://cloudresourcemanager.googleapis.com/v3/projects/{}",
                    config.project
                ))?,
                broker.credentials(false)?,
            )?;
            let account = self
                .verify_project(
                    &runtime,
                    &config.project,
                    broker.settings.get("PROJECT_NUMBER").map(String::as_str),
                )
                .await?;
            if broker.settings.contains_key("GKE_CLUSTER") {
                self.verify_gke().await?;
            }
            Ok(account)
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use axum::{
        Router,
        http::{HeaderMap, StatusCode},
        routing::get,
    };
    use credentials::{CredentialsProvider, EntityTag};
    use std::sync::atomic::{AtomicUsize, Ordering};

    #[derive(Debug)]
    struct Auth(Arc<AtomicUsize>);
    impl CredentialsProvider for Auth {
        async fn headers(
            &self,
            _: http::Extensions,
        ) -> std::result::Result<
            CacheableResource<HeaderMap>,
            google_cloud_auth::errors::CredentialsError,
        > {
            self.0.fetch_add(1, Ordering::SeqCst);
            let mut data = HeaderMap::new();
            data.insert("authorization", "Bearer fixture-token".parse().unwrap());
            Ok(CacheableResource::New {
                entity_tag: EntityTag::new(),
                data,
            })
        }
        async fn universe_domain(&self) -> Option<String> {
            None
        }
    }

    #[tokio::test]
    async fn project_verification_is_read_only_refreshes_auth_and_pins_project_number() {
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let endpoint = url::Url::parse(&format!(
            "http://{}/v3/projects/test-project",
            listener.local_addr().unwrap()
        ))
        .unwrap();
        let app = Router::new().route("/v3/projects/test-project", get(|headers: HeaderMap| async move {
            assert_eq!(headers["authorization"], "Bearer fixture-token");
            axum::Json(serde_json::json!({"name":"projects/12345","projectId":"test-project","state":"ACTIVE"}))
        }));
        let task = tokio::spawn(async move {
            axum::serve(listener, app).await.unwrap();
        });
        let count = Arc::new(AtomicUsize::new(0));
        let runtime = Runtime::new(endpoint, Auth(count.clone()).into()).unwrap();
        let provider = GoogleProvider::default();
        assert_eq!(
            provider
                .verify_project(&runtime, "test-project", None)
                .await
                .unwrap(),
            "projects/12345"
        );
        assert_eq!(
            provider
                .verify_project(&runtime, "test-project", Some("projects/12345"))
                .await
                .unwrap(),
            "projects/12345"
        );
        assert!(
            provider
                .verify_project(&runtime, "test-project", Some("projects/999"))
                .await
                .is_err()
        );
        assert!(
            provider
                .verify_project(&runtime, "other-project", None)
                .await
                .is_err()
        );
        assert_eq!(count.load(Ordering::SeqCst), 4);
        task.abort();
    }

    #[tokio::test]
    async fn project_verification_rejects_upstream_failures_and_malformed_identities() {
        for (status, body) in [
            (StatusCode::FORBIDDEN, "fixture-token private-key".into()),
            (StatusCode::OK, "not json private-key".into()),
            (StatusCode::OK, serde_json::json!({"name":"projects/12345","projectId":"test-project","state":"DELETE_REQUESTED"}).to_string()),
            (StatusCode::OK, serde_json::json!({"name":"projects/not-a-number","projectId":"test-project","state":"ACTIVE"}).to_string()),
            (StatusCode::OK, "x".repeat(LIMIT+1)),
        ] {
            let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
            let endpoint = url::Url::parse(&format!("http://{}/",listener.local_addr().unwrap())).unwrap();
            let app=Router::new().route("/",get(move || { let body=body.clone(); async move {(status,body)} }));
            let task=tokio::spawn(async move {axum::serve(listener,app).await.unwrap();});
            let runtime=Runtime::new(endpoint,Auth(Arc::default()).into()).unwrap();
            let error=GoogleProvider::default().verify_project(&runtime,"test-project",None).await.unwrap_err();
            assert!(!error.to_string().contains("private-key"));
            assert!(!error.to_string().contains("fixture-token"));
            task.abort();
        }
    }

    #[tokio::test]
    async fn explicit_credentials_are_provider_validated_and_never_fall_back_to_adc() {
        for document in [
            serde_json::json!({"type":"api_key","api_key":"secret"}),
            serde_json::json!({"type":"service_account","token_uri":"https://evil.invalid/token"}),
            serde_json::json!({"type":"external_account","token_url":"https://sts.googleapis.com/v1/token","credential_source":{"executable":{"command":"untrusted"}}}),
        ] {
            let values =
                CredentialValues([("GOOGLE_CREDENTIALS_JSON".into(), document.to_string())].into());
            assert!(GoogleProvider::from_credential(values).is_err());
        }
        let broker = Broker {
            settings: BTreeMap::new(),
            credential: Some(Arc::new(
                serde_json::json!({"type":"authorized_user","client_id":"fixture","client_secret":"fixture","refresh_token":"fixture"}),
            )),
        };
        broker.credentials(false).unwrap();
        broker.credentials(true).unwrap();
        let malformed = Broker {
            settings: BTreeMap::new(),
            credential: Some(Arc::new(serde_json::json!({"type":"authorized_user"}))),
        };
        assert!(malformed.credentials(false).is_err());
    }

    #[tokio::test]
    async fn invalid_setup_fails_before_loading_adc_or_contacting_google() {
        let provider = GoogleProvider::from_credential(CredentialValues(BTreeMap::new())).unwrap();
        for options in [
            BTreeMap::new(),
            [("unknown".into(), "secret".into())].into(),
            [("project".into(), "https://evil.invalid".into())].into(),
            [
                ("project".into(), "test-project".into()),
                ("gke_cluster".into(), "cluster".into()),
            ]
            .into(),
        ] {
            assert!(provider.configure(&options).await.is_err());
        }
    }

    #[tokio::test]
    async fn saved_configuration_and_adc_files_do_not_include_credentials() {
        let directory = tempfile::tempdir().unwrap();
        let path = directory.path().join("adc.json");
        std::fs::write(&path,serde_json::json!({"type":"authorized_user","client_id":"fixture","client_secret":"fixture","refresh_token":"secret-refresh-token"}).to_string()).unwrap();
        let broker = Broker {
            settings: [
                ("PROJECT".into(), "test-project".into()),
                ("LOCATION".into(), "global".into()),
                ("ADC_FILE".into(), path.to_str().unwrap().into()),
            ]
            .into(),
            credential: None,
        };
        broker.validate().unwrap();
        broker.credentials(false).unwrap();
        assert!(
            !serde_json::to_string(&broker.settings)
                .unwrap()
                .contains("secret-refresh-token")
        );
        let replacement = serde_json::json!({"type":"authorized_user","client_id":"replacement","client_secret":"replacement","refresh_token":"replacement"});
        let rotated = Broker {
            credential: Some(Arc::new(replacement.clone())),
            ..broker.clone()
        };
        rotated.validate().unwrap();
        assert_eq!(rotated.credential_data().unwrap().unwrap(), replacement);
        let gke = Broker {
            settings: [
                ("PROJECT".into(), "test-project".into()),
                ("GKE_LOCATION".into(), "us-central1".into()),
                ("GKE_CLUSTER".into(), "cluster".into()),
            ]
            .into(),
            credential: None,
        };
        gke.validate().unwrap();
    }
}
