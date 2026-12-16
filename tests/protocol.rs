#![cfg(feature = "plugin")]
use magicmtn_sdk::plugin::{Outcome, Response};
use serde_json::{Value, json};
use std::{
    io::Write,
    process::{Command, Stdio},
};

fn rpc(version: u32, operations: Vec<Value>) -> Vec<Response> {
    rpc_named("google", version, operations)
}

fn rpc_named(name: &str, version: u32, operations: Vec<Value>) -> Vec<Response> {
    let mut child = Command::new(env!("CARGO_BIN_EXE_magicmtn-provider-google"))
        .env_remove("GOOGLE_CLOUD_PROJECT")
        .env(
            "GOOGLE_APPLICATION_CREDENTIALS",
            "/nonexistent/secret-adc.json",
        )
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .unwrap();
    let mut stdin = child.stdin.take().unwrap();
    for (id, operation) in operations.iter().enumerate() {
        writeln!(
            stdin,
            "{}",
            json!({"id":id,"protocol_version":version,"provider":name,"operation":operation})
        )
        .unwrap();
    }
    drop(stdin);
    let output = child.wait_with_output().unwrap();
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    assert!(output.stderr.is_empty());
    let text = String::from_utf8(output.stdout).unwrap();
    assert!(!text.contains("secret-adc"));
    assert!(!text.contains("secret-parameter"));
    let responses: Vec<Response> = text
        .lines()
        .map(|line| serde_json::from_str(line).unwrap())
        .collect();
    assert_eq!(responses.len(), operations.len());
    for (id, response) in responses.iter().enumerate() {
        assert_eq!(response.id, id as u64);
        assert_eq!(response.provider, name);
        assert_eq!(response.protocol_version, version);
    }
    responses
}

#[test]
fn persistent_discovery_failures_and_shutdown_support_legacy_and_diagnostic_protocols() {
    for version in [1, 5] {
        let inference = json!({"name":"infer","arguments":{"request":{"model":{"model":"google/test","provider":"google","version":null,"parameters":{}},"task":"chat","input":{"messages":[{"role":"user","content":"Hello"}]}}}});
        let mut invalid = inference.clone();
        invalid["arguments"]["request"]["model"]["parameters"] = json!({"secret-parameter":true});
        let responses = rpc(
            version,
            vec![
                json!({"name":"describe"}),
                json!({"name":"sandbox_create","arguments":{"egress":"unrestricted","template":"test"}}),
                inference,
                invalid,
                json!({"name":"describe"}),
                json!({"name":"inference_models_list"}),
                json!({"name":"shutdown"}),
            ],
        );
        for index in [0, 4] {
            let Outcome::Ok(magicmtn_sdk::plugin::Value::Description(manifest)) =
                &responses[index].outcome
            else {
                panic!("SDK could not decode discovery")
            };
            assert_eq!(
                manifest.manifest_version,
                magicmtn_sdk::plugin::MANIFEST_VERSION
            );
            assert_eq!(manifest.provider_version, env!("CARGO_PKG_VERSION"));
            assert_eq!(manifest.capabilities.inference_tasks, vec!["chat"]);
            assert_eq!(
                manifest.capabilities.sandbox_operations.len(),
                if cfg!(feature = "inference-only") {
                    0
                } else {
                    6
                }
            );
            assert!(manifest.credential.is_none());
            assert!(manifest.capabilities.inference_model_discovery);
            assert!(manifest.capabilities.inference_models.is_empty());
            assert_eq!(
                manifest.capabilities.computer_offerings.len(),
                if cfg!(feature = "inference-only") {
                    0
                } else {
                    4
                }
            );
            if !cfg!(feature = "inference-only") {
                assert!(manifest.capabilities.supports(
                    &magicmtn_sdk::plugin::Operation::ComputerCreate {
                        egress: magicmtn_sdk::computer::EgressPolicy::Unrestricted,
                        template: "image:test".into(),
                        ttl_seconds: 60,
                        allocation: magicmtn_sdk::computer::ComputerAllocation {
                            offering_id: "linux-1cpu-1gib".into(),
                            disk_gib: 10
                        }
                    }
                ));
            }
        }
        for (index, reason, message) in [
            (2, "project_missing", "GOOGLE_CLOUD_PROJECT is required"),
            (5, "project_missing", "GOOGLE_CLOUD_PROJECT is required"),
            (
                3,
                "request_invalid",
                "unsupported Google inference parameter; use the parameters listed in the usage guide",
            ),
        ] {
            match &responses[index].outcome {
                Outcome::Failure(failure) if version == 5 => {
                    failure.validate().unwrap();
                    assert_eq!(failure.diagnostics.reason, reason);
                    assert!(failure.diagnostics.action.is_some());
                    assert_eq!(failure.error.message, message);
                    assert_eq!(
                        failure.error.code,
                        magicmtn_sdk::plugin::ErrorCode::InvalidRequest
                    );
                    assert!(!failure.error.retryable);
                }
                Outcome::Error(error) if version == 1 => {
                    assert_eq!(error.message, message);
                    assert_eq!(error.code, magicmtn_sdk::plugin::ErrorCode::InvalidRequest);
                    assert!(!error.retryable);
                }
                outcome => panic!("unexpected outcome: {outcome:?}"),
            }
        }
        let wire = serde_json::to_value(&responses[1]).unwrap();
        if cfg!(feature = "inference-only") {
            let code = wire["outcome"]["error"]["code"]
                .as_str()
                .or_else(|| wire["outcome"]["failure"]["error"]["code"].as_str());
            assert_eq!(code, Some("unsupported_operation"));
        } else if version == 5 {
            assert_eq!(
                wire["outcome"]["failure"]["diagnostics"]["reason"],
                "sandbox_template_invalid"
            );
        } else {
            assert_eq!(wire["outcome"]["error"]["code"], "invalid_request");
        }
        let wire = serde_json::to_value(&responses[6]).unwrap();
        assert_eq!(wire["outcome"]["ok"]["kind"], "done");
    }
}

#[test]
#[cfg(not(feature = "inference-only"))]
fn valid_sandbox_request_reaches_gke_configuration_without_affecting_discovery() {
    for version in [1, 5] {
        let responses = rpc(
            version,
            vec![
                json!({"name":"sandbox_create","arguments":{"egress":"unrestricted","template":format!("image:registry.example/canonical@sha256:{}|55555555-5555-4555-8555-555555555555","a".repeat(64)),"ttl_seconds":60}}),
                json!({"name":"describe"}),
                json!({"name":"shutdown"}),
            ],
        );
        match &responses[0].outcome {
            Outcome::Failure(f) if version == 5 => {
                f.validate().unwrap();
                assert_eq!(f.diagnostics.reason, "gke_configuration_missing");
                assert_eq!(f.diagnostics.context["operation"], "sandbox");
            }
            Outcome::Error(e) if version == 1 => {
                assert_eq!(e.code, magicmtn_sdk::plugin::ErrorCode::InvalidRequest)
            }
            other => panic!("unexpected response: {other:?}"),
        }
        assert!(matches!(responses[1].outcome, Outcome::Ok(_)));
    }
}

fn broker(credential: Value, operations: Vec<Value>) -> Vec<Response> {
    broker_named("google", credential, operations)
}

fn broker_named(name: &str, credential: Value, operations: Vec<Value>) -> Vec<Response> {
    let mut command = Command::new(env!("CARGO_BIN_EXE_magicmtn-provider-google"));
    for key in [
        "PROJECT",
        "LOCATION",
        "GKE_LOCATION",
        "GKE_CLUSTER",
        "GKE_NAMESPACE",
        "ADC_FILE",
        "PROJECT_NUMBER",
    ] {
        command.env_remove(format!("MAGICMTN_GOOGLE_{key}"));
    }
    let mut child = command
        .env("GOOGLE_CLOUD_PROJECT", "ambient-project-must-not-be-used")
        .env(
            "GOOGLE_APPLICATION_CREDENTIALS",
            "/nonexistent/secret-adc.json",
        )
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .unwrap();
    let mut input = child.stdin.take().unwrap();
    writeln!(input,"{}",json!({"id":1,"protocol_version":4,"provider":name,"credential":credential,"verify_account":false})).unwrap();
    for (index, operation) in operations.into_iter().enumerate() {
        writeln!(
            input,
            "{}",
            json!({"id":index+2,"protocol_version":4,"provider":name,"operation":operation})
        )
        .unwrap();
    }
    drop(input);
    let output = child.wait_with_output().unwrap();
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    assert!(output.stderr.is_empty());
    let text = String::from_utf8(output.stdout).unwrap();
    assert!(!text.contains("secret-adc"));
    assert!(!text.contains("fixture-secret"));
    text.lines()
        .map(|line| serde_json::from_str(line).unwrap())
        .collect()
}

#[test]
fn broker_discovery_declares_optional_credentials_and_explicit_project_setup() {
    let responses = broker(Value::Null, vec![]);
    let Outcome::Ok(magicmtn_sdk::plugin::Value::Description(manifest)) = &responses[0].outcome
    else {
        panic!("manifest")
    };
    assert_eq!(manifest.provider_version, env!("CARGO_PKG_VERSION"));
    assert!(manifest.credential.as_ref().unwrap().fields.is_empty());
    let options = &manifest.capabilities.setup.as_ref().unwrap().options;
    assert_eq!(options["location"].default.as_deref(), Some("global"));
    assert!(options.contains_key("project"));
    assert!(options.contains_key("gke_cluster"));
}

#[tokio::test]
#[ignore = "requires ./package.sh to build the native release archive"]
async fn packaged_archive_installs_and_discovers_without_credentials() {
    use magicmtn_provider_framework::host::Registry;
    use std::path::Path;

    let root = tempfile::tempdir().unwrap();
    let registry = Registry::new(root.path().to_path_buf()).unwrap();
    let archive = Path::new(env!("CARGO_MANIFEST_DIR")).join(format!(
        "dist/gcp-{}-{}-{}.tar.gz",
        env!("CARGO_PKG_VERSION"),
        std::env::consts::OS,
        std::env::consts::ARCH,
    ));
    let bytes = std::fs::read(archive).unwrap();
    let installed = registry.install(&bytes).await.unwrap();
    assert_eq!(installed.package.name, "gcp");
    assert_eq!(installed.package.version, env!("CARGO_PKG_VERSION"));
    assert_eq!(installed.package.protocol_version, 4);
    assert_eq!(
        installed.manifest.provider_version,
        env!("CARGO_PKG_VERSION")
    );
    assert!(installed.manifest.credential.unwrap().fields.is_empty());
    let capabilities = installed.manifest.capabilities;
    assert_eq!(capabilities.inference_tasks, ["chat"]);
    assert!(capabilities.inference_model_discovery);
    assert!(capabilities.setup.unwrap().options.contains_key("project"));
    assert_eq!(capabilities.computer_offerings.len(), 4);
    assert_eq!(
        std::fs::read(
            root.path()
                .join("gcp")
                .join(env!("CARGO_PKG_VERSION"))
                .join("LICENSE")
        )
        .unwrap(),
        include_bytes!("../LICENSE")
    );
    // Reinstalling the identical release preserves its immutable identity.
    let reinstalled = registry.install(&bytes).await.unwrap();
    assert_eq!(reinstalled.package, installed.package);
    registry.shutdown().await;
}

#[test]
fn keyless_and_supplied_broker_credentials_use_setup_without_ambient_routing() {
    for credentials in [
        json!({}),
        json!({"type":"authorized_user","client_id":"fixture","client_secret":"fixture-secret","refresh_token":"fixture-secret"}),
    ] {
        let responses = broker(
            credentials,
            vec![
                json!({"name":"provider_configure","arguments":{"options":{"unknown":"value"}}}),
                json!({"name":"provider_configure","arguments":{"options":{"project":"https://invalid.test"}}}),
                json!({"name":"infer","arguments":{"request":{"task":"chat","model":{"provider":"google","model":"google/test","parameters":{}},"input":{"messages":[{"role":"user","content":"Hello"}]}}}}),
                json!({"name":"inference_models_list"}),
                json!({"name":"describe"}),
                json!({"name":"shutdown"}),
            ],
        );
        assert_eq!(responses.len(), 7);
        for index in [1, 2, 3, 4] {
            let Outcome::Failure(failure) = &responses[index].outcome else {
                panic!("typed configuration failure")
            };
            failure.validate().unwrap();
            assert_eq!(failure.diagnostics.reason, "configuration_invalid");
        }
        assert!(matches!(responses[5].outcome, Outcome::Ok(_)));
    }
    let responses = broker(json!({"type":"api_key","api_key":"fixture-secret"}), vec![]);
    assert!(matches!(responses[0].outcome, Outcome::Failure(_)));
}

#[tokio::test]
async fn sdk_host_starts_broker_with_saved_routing_and_optional_credentials() {
    use magicmtn_provider_framework::host::{
        CredentialRef, Installed, Package, PreparedCredential, ProcessEnvironment, Registry,
        Release,
    };
    use magicmtn_sdk::plugin::{CredentialValues, Operation};
    use sha2::{Digest, Sha256};
    use std::{collections::BTreeMap, path::PathBuf, sync::Arc, time::Duration};

    for name in ["gcp", "google"] {
        let executable = PathBuf::from(env!("CARGO_BIN_EXE_magicmtn-provider-google"));
        let responses = broker_named(name, Value::Null, vec![]);
        let Outcome::Ok(magicmtn_sdk::plugin::Value::Description(manifest)) = &responses[0].outcome
        else {
            panic!("manifest")
        };
        let installed = Installed {
            package: Package {
                name: name.into(),
                version: env!("CARGO_PKG_VERSION").into(),
                protocol_version: 4,
                os: std::env::consts::OS.into(),
                arch: std::env::consts::ARCH.into(),
                sha256: Sha256::digest(std::fs::read(&executable).unwrap())
                    .iter()
                    .map(|byte| format!("{byte:02x}"))
                    .collect(),
                runtime: None,
            },
            manifest: manifest.clone(),
            active: true,
        };
        let pin = installed.pin();
        let registry = Registry::from_releases(vec![Release {
            installed,
            executable: Some(executable),
            configuration_keys: vec![format!("MAGICMTN_{}_PROJECT", name.to_uppercase())],
            runtime_environment: BTreeMap::new(),
        }])
        .unwrap();
        let environment = ProcessEnvironment {
            values: [(
                format!("MAGICMTN_{}_PROJECT", name.to_uppercase()),
                "test-project".into(),
            )]
            .into(),
        };
        for (index, values) in [
        CredentialValues(BTreeMap::new()),
        CredentialValues([("GOOGLE_CREDENTIALS_JSON".into(), json!({"type":"authorized_user","client_id":"fixture","client_secret":"fixture-secret","refresh_token":"fixture-secret"}).to_string())].into()),
    ].into_iter().enumerate() {
        // Invalid setup must fail locally, before loading or refreshing credentials.
        assert!(registry.configure_credential(&pin, &environment, &values, &[("unknown".into(), "value".into())].into()).await.is_err());
        let key = CredentialRef {
            organization: "test-org".into(),
            connection: format!("connection-{index}"),
            provider: name.into(),
            reference: format!("credential-{index}"),
        };
        let update = registry.begin_credential_update(key.clone()).unwrap();
        registry.publish_credential(update, PreparedCredential {
            version: "fixture-version".into(),
            account: "projects/123".into(),
            values: Arc::new(values),
            expires_at: None,
        }).unwrap();
        let admission = registry.admit_credential(&key, &pin).unwrap();
        let client = registry.prepared_client(admission, "test-scope", &environment.values).await.unwrap();
        assert_eq!(client.manifest, *manifest);
        assert!(matches!(client.call(Operation::Describe, Duration::from_secs(5)).await.unwrap(), magicmtn_sdk::plugin::Value::Description(_)));
        client.shutdown().await;
    }
        registry.shutdown().await;
    }
}

#[test]
fn computer_create_dispatches_and_invalid_allocations_are_rejected() {
    let create = |disk| {
        json!({"name":"computer_create","arguments":{"egress":"unrestricted",
        "template":format!("image:registry.example/canonical@sha256:{}|55555555-5555-4555-8555-555555555555","a".repeat(64)),
        "ttl_seconds":60,"allocation":{"offering_id":"linux-1cpu-1gib","disk_gib":disk}}})
    };
    let responses = rpc(5, vec![create(101), create(10), json!({"name":"shutdown"})]);
    let Outcome::Error(error) = &responses[0].outcome else {
        panic!("unsupported allocation accepted")
    };
    assert_eq!(
        error.code,
        magicmtn_sdk::plugin::ErrorCode::UnsupportedOperation
    );
    if cfg!(feature = "inference-only") {
        let Outcome::Error(error) = &responses[1].outcome else {
            panic!("sandbox operation advertised by inference-only build")
        };
        assert_eq!(
            error.code,
            magicmtn_sdk::plugin::ErrorCode::UnsupportedOperation
        );
    } else {
        let Outcome::Failure(failure) = &responses[1].outcome else {
            panic!("computer create did not reach GKE dispatch")
        };
        assert_eq!(failure.diagnostics.reason, "gke_configuration_missing");
    }
}

#[test]
fn gcp_registry_identity_supports_discovery_and_broker_setup() {
    for version in [1, 5] {
        let responses = rpc_named(
            "gcp",
            version,
            vec![json!({"name":"describe"}), json!({"name":"shutdown"})],
        );
        assert!(
            responses
                .iter()
                .all(|r| matches!(r.outcome, Outcome::Ok(_)))
        );
    }
    let responses = broker_named("gcp", Value::Null, vec![]);
    assert_eq!(responses[0].provider, "gcp");
    assert!(matches!(responses[0].outcome, Outcome::Ok(_)));
    let responses = broker_named(
        "gcp",
        json!({}),
        vec![json!({"name":"describe"}), json!({"name":"shutdown"})],
    );
    assert!(
        responses
            .iter()
            .all(|r| r.provider == "gcp" && matches!(r.outcome, Outcome::Ok(_)))
    );
}

#[test]
fn registry_alias_cannot_change_identity_during_a_session() {
    for broker in [false, true] {
        let mut child = Command::new(env!("CARGO_BIN_EXE_magicmtn-provider-google"))
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()
            .unwrap();
        let mut input = child.stdin.take().unwrap();
        let first = if broker {
            json!({"id":1,"protocol_version":4,"provider":"gcp","credential":{},"verify_account":false})
        } else {
            json!({"id":1,"protocol_version":1,"provider":"gcp","operation":{"name":"describe"}})
        };
        writeln!(input, "{first}").unwrap();
        writeln!(input, "{}", json!({"id":2,"protocol_version":if broker {4} else {1},"provider":"google","operation":{"name":"shutdown"}})).unwrap();
        drop(input);
        let output = child.wait_with_output().unwrap();
        assert!(!output.status.success());
        let responses: Vec<Response> = String::from_utf8(output.stdout)
            .unwrap()
            .lines()
            .map(|line| serde_json::from_str(line).unwrap())
            .collect();
        assert_eq!(responses.len(), 1);
        assert_eq!(responses[0].provider, "gcp");
    }
}
