//! Persistent legacy ADC and broker startup protocols share one dispatcher.
use anyhow::{Result, bail};
use magicmtn_provider_google::{GoogleProvider, VERSION, capabilities, setup_spec};
use magicmtn_sdk::{InferenceBackend, SandboxBackend, plugin::*, provider_setup::ProviderSetup};

fn manifest(protocol: u32) -> ProviderManifest {
    let mut capabilities = capabilities();
    if is_credential_protocol(protocol) {
        capabilities.setup = Some(setup_spec());
    }
    ProviderManifest {
        credential: is_credential_protocol(protocol).then(GoogleProvider::credential_spec),
        manifest_version: MANIFEST_VERSION,
        provider_version: VERSION.into(),
        capabilities,
    }
}

pub async fn run() -> Result<()> {
    let mut input = std::io::stdin().lock();
    let mut output = std::io::stdout().lock();
    let limit = rpc::MessageLimit::from_env()?;
    let mut protocol = None;
    let mut identity: Option<String> = None;
    let mut broker_started = false;
    let mut backend = GoogleProvider::from_env();
    while let Some(bytes) = limit.read_frame(&mut input)? {
        if protocol.is_none()
            && let Ok(startup) = serde_json::from_slice::<ProviderStartupInput>(&bytes)
        {
            drop(bytes);
            if !is_credential_protocol(startup.protocol_version)
                || startup.id != 1
                || !matches!(startup.provider.as_str(), "gcp" | "google")
                || (startup.verify_account && startup.credential.is_none())
            {
                bail!("invalid provider startup frame");
            }
            identity = Some(startup.provider.clone());
            let discovery = startup.credential.is_none();
            let result = match startup.credential {
                None => Ok(Value::Description(manifest(startup.protocol_version))),
                Some(values) => {
                    match GoogleProvider::from_credential_for_provider(values, &startup.provider) {
                        Ok(provider) => {
                            backend = provider;
                            if startup.verify_account {
                                backend.verify().await.map(Value::VerifiedAccount)
                            } else {
                                Ok(Value::Description(manifest(startup.protocol_version)))
                            }
                        }
                        Err(error) => Err(error),
                    }
                }
            };
            let failed = result.is_err();
            limit.write_frame(
                &mut output,
                &Response {
                    id: startup.id,
                    protocol_version: startup.protocol_version,
                    provider: startup.provider,
                    outcome: outcome(result, startup.protocol_version, true),
                },
            )?;
            if discovery || startup.verify_account || failed {
                return Ok(());
            }
            broker_started = true;
            protocol = Some(startup.protocol_version);
            continue;
        }
        let request: Request = serde_json::from_slice(&bytes)
            .map_err(|_| anyhow::anyhow!("invalid provider RPC frame"))?;
        drop(bytes);
        let selected = *protocol.get_or_insert(request.protocol_version);
        if request.protocol_version != selected
            || !matches!(request.provider.as_str(), "gcp" | "google")
            || identity
                .as_ref()
                .is_some_and(|name| name != &request.provider)
            || !matches!(
                selected,
                PROTOCOL_VERSION
                    | LOCAL_DIAGNOSTIC_PROTOCOL_VERSION
                    | CREDENTIAL_PROTOCOL_VERSION
                    | DIAGNOSTIC_PROTOCOL_VERSION
            )
        {
            bail!("provider protocol or identity mismatch");
        }
        identity.get_or_insert_with(|| request.provider.clone());
        // Credential-aware workloads must follow a credential startup frame.
        if is_credential_protocol(selected) && !broker_started {
            bail!("provider startup required");
        }
        let shutdown = matches!(request.operation, Operation::Shutdown);
        let supported = manifest(selected).capabilities.supports(&request.operation);
        let result = match request.operation {
            Operation::Describe => Ok(Value::Description(manifest(selected))),
            Operation::Shutdown => Ok(Value::Done),
            _ if !supported => Err(anyhow::anyhow!("unsupported operation")),
            Operation::ProviderConfigure { options } => {
                backend.configure(&options).await.map(|mut connection| {
                    if request.provider == "gcp" {
                        connection.configuration = connection
                            .configuration
                            .into_iter()
                            .map(|(key, value)| {
                                (key.replacen("MAGICMTN_GOOGLE_", "MAGICMTN_GCP_", 1), value)
                            })
                            .collect();
                    }
                    Value::ConfiguredConnection(connection)
                })
            }
            Operation::InferenceModelsList => {
                backend.list_models().await.map(Value::InferenceModels)
            }
            Operation::Infer { request } => backend.infer(&request).await.map(Value::Inference),
            Operation::SandboxPrepareImage { images } => backend
                .prepare_image(&images)
                .await
                .map(Value::PreparedImage),
            Operation::ComputerCreate {
                egress,
                template,
                ttl_seconds,
                allocation,
            } => backend
                .create_computer(&template, ttl_seconds, &allocation, &egress)
                .await
                .map(Value::Sandbox),
            Operation::SandboxCreate {
                egress,
                template,
                ttl_seconds,
            } => match ttl_seconds {
                Some(ttl) => backend.create_with_ttl(&template, ttl, &egress).await,
                None => backend.create(&template, &egress).await,
            }
            .map(Value::Sandbox),
            Operation::SandboxStatus { sandbox } => {
                backend.status(&sandbox).await.map(Value::SandboxStatus)
            }
            Operation::SandboxTerminate { sandbox } => {
                backend.terminate(&sandbox).await.map(|()| Value::Done)
            }
            Operation::SandboxExec {
                sandbox,
                command,
                args,
            } => backend
                .exec(&sandbox, &command, &args)
                .await
                .map(Value::Text),
            Operation::SandboxExecBounded {
                sandbox,
                command,
                args,
                timeout_ms,
                max_output_bytes,
            } => backend
                .exec_bounded(&sandbox, &command, &args, timeout_ms, max_output_bytes)
                .await
                .map(Value::Exec),
            _ => Err(anyhow::anyhow!("unsupported operation")),
        };
        limit.write_frame(
            &mut output,
            &Response {
                id: request.id,
                protocol_version: selected,
                provider: request.provider,
                outcome: outcome(result, selected, supported),
            },
        )?;
        if shutdown {
            return Ok(());
        }
    }
    Ok(())
}

fn outcome(result: Result<Value>, protocol: u32, supported: bool) -> Outcome {
    match result {
        Ok(value) => Outcome::Ok(value),
        Err(error) => {
            if let Some(failure) = error.downcast_ref::<ProviderFailure>()
                && failure.validate().is_ok()
            {
                return if is_diagnostic_protocol(protocol) {
                    Outcome::Failure(failure.clone())
                } else {
                    Outcome::Error(failure.error.clone())
                };
            }
            Outcome::Error(error.downcast_ref::<ProviderError>().cloned().unwrap_or(
                ProviderError {
                    code: if supported {
                        ErrorCode::Internal
                    } else {
                        ErrorCode::UnsupportedOperation
                    },
                    retryable: false,
                    message: "provider operation failed".into(),
                },
            ))
        }
    }
}
