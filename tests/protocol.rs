#![cfg(feature = "plugin")]
use magicmtn_sdk::plugin::{Outcome, Response};
use serde_json::{Value, json};
use std::{
    io::Write,
    process::{Command, Stdio},
};

fn rpc(version: u32, operations: Vec<Value>) -> Vec<Response> {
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
            json!({"id":id,"protocol_version":version,"provider":"google","operation":operation})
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
        assert_eq!(response.provider, "google");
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
                json!({"name":"sandbox_create","arguments":{"template":"test"}}),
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
                json!({"name":"sandbox_create","arguments":{"template":format!("image:registry.example/canonical@sha256:{}|55555555-5555-4555-8555-555555555555","a".repeat(64)),"ttl_seconds":60}}),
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
