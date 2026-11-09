#![cfg(feature = "plugin")]
use serde_json::{Value, json};
use std::{
    io::Write,
    process::{Command, Stdio},
};

#[test]
fn persistent_discovery_rejection_and_shutdown_without_credentials() {
    let mut child = Command::new(env!("CARGO_BIN_EXE_magicmtn-provider-google"))
        .env_remove("GOOGLE_CLOUD_PROJECT")
        .env(
            "GOOGLE_APPLICATION_CREDENTIALS",
            "/nonexistent/google-provider-test.json",
        )
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .unwrap();
    let mut stdin = child.stdin.take().unwrap();
    let operations = [
        json!({"name":"describe"}),
        json!({"name":"sandbox_create","arguments":{"template":"test"}}),
        json!({"name":"infer","arguments":{"request":{"model":{"model":"google/test","provider":"google","version":null,"parameters":{}},"task":"chat","input":{"messages":[{"role":"user","content":"Hello"}]}}}}),
        json!({"name":"describe"}),
        json!({"name":"shutdown"}),
    ];
    for (id, operation) in operations.iter().enumerate() {
        writeln!(
            stdin,
            "{}",
            json!({"id":id,"protocol_version":1,"provider":"google","operation":operation})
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
    // Decode the wire output with the SDK types used by Cloud's provider host.
    let typed: Vec<magicmtn_sdk::plugin::Response> = String::from_utf8_lossy(&output.stdout)
        .lines()
        .map(|line| serde_json::from_str(line).unwrap())
        .collect();
    let magicmtn_sdk::plugin::Outcome::Ok(magicmtn_sdk::plugin::Value::Description(manifest)) =
        &typed[0].outcome
    else {
        panic!("SDK could not decode provider discovery")
    };
    assert_eq!(
        manifest.manifest_version,
        magicmtn_sdk::plugin::MANIFEST_VERSION
    );
    assert_eq!(manifest.provider_version, env!("CARGO_PKG_VERSION"));
    let responses: Vec<Value> = String::from_utf8(output.stdout)
        .unwrap()
        .lines()
        .map(|s| serde_json::from_str(s).unwrap())
        .collect();
    assert_eq!(responses.len(), 5);
    for (id, response) in responses.iter().enumerate() {
        assert_eq!(response["id"], id);
        assert_eq!(response["provider"], "google");
        assert_eq!(response["protocol_version"], 1);
    }
    for index in [0, 3] {
        let capabilities = &responses[index]["outcome"]["ok"]["value"]["capabilities"];
        assert_eq!(capabilities["inference_tasks"], json!(["chat"]));
        assert_eq!(capabilities["sandbox_operations"], json!([]));
        assert!(
            capabilities
                .get("inference_deployment_operations")
                .is_none()
        );
    }
    assert_eq!(
        responses[1]["outcome"]["error"]["code"],
        "unsupported_operation"
    );
    assert_eq!(responses[2]["outcome"]["error"]["code"], "internal");
    assert_eq!(responses[2]["outcome"]["error"]["retryable"], false);
    assert_eq!(
        responses[2]["outcome"]["error"]["message"],
        "provider operation failed"
    );
    assert_eq!(responses[4]["outcome"]["ok"]["kind"], "done");
}
