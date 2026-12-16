//! SDK adaptation for existing GKE microVM clusters.
use super::gke::{Gke, GkeConfig, MAX_TTL, digest_image, failure, require, template};
use crate::GoogleProvider;
use anyhow::Result;
use google_cloud_auth::credentials::Builder;
use magicmtn_sdk::image_registry::{Image, PreparedImage};
use magicmtn_sdk::plugin::{Capabilities, SandboxOperation};
use magicmtn_sdk::{
    BoxFuture, ExecResult, ProviderSandbox, SandboxBackend, SandboxState, ScpDirection,
};
use serde_json::json;
use std::collections::BTreeMap;
use std::path::Path;
use std::time::Duration;
use tokio::time::timeout;

/// Configurations schedulable on an existing GKE microVM node pool.
/// Available node capacity and namespace quotas govern admission.
pub fn computer_offerings() -> Vec<magicmtn_sdk::computer::ComputerOffering> {
    use magicmtn_sdk::computer::{ComputerOffering, OperatingSystem};
    [(1, 1), (2, 4), (2, 8), (4, 8)]
        .into_iter()
        .map(|(vcpu, ram_gib)| ComputerOffering {
            id: format!("linux-{vcpu}cpu-{ram_gib}gib"),
            os: OperatingSystem::Linux,
            vcpu,
            ram_mib: ram_gib * 1024,
            min_disk_gib: 5,
            max_disk_gib: 100,
        })
        .collect()
}

pub(super) fn offering(
    allocation: &magicmtn_sdk::computer::ComputerAllocation,
) -> Result<magicmtn_sdk::computer::ComputerOffering> {
    computer_offerings().into_iter().find(|o| o.supports(allocation))
        .ok_or_else(|| failure("sandbox_allocation_invalid","Select an advertised Google computer offering and a disk budget between 5 and 100 GiB"))
}

pub fn capabilities() -> Capabilities {
    let mut capabilities = Capabilities::inference(vec!["chat".into()]);
    capabilities.inference_model_discovery = true;
    if !cfg!(feature = "inference-only") {
        capabilities.computer_offerings = computer_offerings();
        capabilities.egress = true;
        capabilities.sandbox_operations = vec![
            SandboxOperation::PrepareImage,
            SandboxOperation::Create,
            SandboxOperation::Status,
            SandboxOperation::Terminate,
            SandboxOperation::Exec,
            SandboxOperation::ExecBounded,
        ];
    }
    capabilities
}

impl GoogleProvider {
    pub(crate) async fn verify_gke(&self) -> Result<()> {
        self.gke().await?;
        Ok(())
    }

    async fn gke(&self) -> Result<Gke> {
        let config = if let Some(broker) = &self.broker {
            broker.gke()?
        } else {
            self.sandbox_config
                .clone()
                .map(Ok)
                .unwrap_or_else(GkeConfig::from_env)?
        };
        // GKE requires email identity for RBAC; inference-only ADC uses a narrower scope set.
        let credentials = self
            .sandbox_credentials
            .get_or_try_init(|| async {
                if let Some(broker) = &self.broker {
                    return broker.credentials(true);
                }
                Builder::default()
                    .with_scopes([
                        "https://www.googleapis.com/auth/cloud-platform",
                        "https://www.googleapis.com/auth/userinfo.email",
                    ])
                    .build()
                    .map_err(|_| failure("gke_authentication_failed", "Could not load ADC for GKE"))
            })
            .await?
            .clone();
        timeout(Duration::from_secs(40), Gke::connect(config, credentials)).await
            .map_err(|_| failure("gke_discovery_timeout", "GKE discovery timed out; check Google API access, ADC and control-plane connectivity"))?
    }
}
impl SandboxBackend for GoogleProvider {
    fn prepare_image<'a>(
        &'a self,
        images: &'a BTreeMap<String, Image>,
    ) -> BoxFuture<'a, PreparedImage> {
        Box::pin(async move {
            let image=images.get("linux/amd64").filter(|i|digest_image(&i.reference())).ok_or_else(||failure("sandbox_image_invalid","Provide an immutable linux/amd64 OCI image with Python 3 and a writable /workspace for UID 1000"))?;
            self.gke().await?;
            Ok(PreparedImage {
                image: image.clone(),
                platform: "linux/amd64".into(),
                artifact: image.reference(),
                configuration: BTreeMap::new(),
            })
        })
    }
    fn create<'a>(
        &'a self,
        template: &'a str,
        egress: &'a magicmtn_sdk::computer::EgressPolicy,
    ) -> BoxFuture<'a, ProviderSandbox> {
        self.create_with_ttl(template, MAX_TTL, egress)
    }
    fn create_with_ttl<'a>(
        &'a self,
        value: &'a str,
        ttl: u32,
        egress: &'a magicmtn_sdk::computer::EgressPolicy,
    ) -> BoxFuture<'a, ProviderSandbox> {
        if !matches!(egress, magicmtn_sdk::computer::EgressPolicy::Unrestricted) {
            return Box::pin(async {
                anyhow::bail!("this provider cannot enforce restricted egress")
            });
        }
        Box::pin(async move {
            let (image, session) = template(value)?;
            require(
                ttl > 0,
                "sandbox_ttl_invalid",
                "Sandbox TTL must be positive",
            )?;
            self.gke()
                .await?
                .create(image, session, ttl.min(MAX_TTL))
                .await
        })
    }
    fn create_computer<'a>(
        &'a self,
        value: &'a str,
        ttl: u32,
        allocation: &'a magicmtn_sdk::computer::ComputerAllocation,
        egress: &'a magicmtn_sdk::computer::EgressPolicy,
    ) -> BoxFuture<'a, ProviderSandbox> {
        if !matches!(egress, magicmtn_sdk::computer::EgressPolicy::Unrestricted) {
            return Box::pin(async {
                anyhow::bail!("this provider cannot enforce restricted egress")
            });
        }
        Box::pin(async move {
            offering(allocation)?;
            let (image, session) = template(value)?;
            require(
                ttl > 0,
                "sandbox_ttl_invalid",
                "Sandbox TTL must be positive",
            )?;
            self.gke()
                .await?
                .create_computer(image, session, ttl.min(MAX_TTL), Some(allocation))
                .await
        })
    }
    fn status<'a>(&'a self, sandbox: &'a ProviderSandbox) -> BoxFuture<'a, SandboxState> {
        Box::pin(async move {
            let api = self.gke().await?;
            api.status(&api.reference(sandbox)?).await
        })
    }
    fn terminate<'a>(&'a self, sandbox: &'a ProviderSandbox) -> BoxFuture<'a, ()> {
        Box::pin(async move {
            let api = self.gke().await?;
            api.terminate(&api.reference(sandbox)?).await
        })
    }
    fn exec<'a>(
        &'a self,
        sandbox: &'a ProviderSandbox,
        command: &'a str,
        args: &'a [String],
    ) -> BoxFuture<'a, String> {
        Box::pin(async move {
            let result = self
                .exec_bounded(sandbox, command, args, 30000, 16384)
                .await?;
            require(
                result.exit_code == Some(0) && !result.timed_out && !result.truncated,
                "sandbox_command_failed",
                "Sandbox command failed, timed out or exceeded its output limit; use bounded exec to inspect the result",
            )?;
            Ok(result.stdout)
        })
    }
    fn exec_bounded<'a>(
        &'a self,
        sandbox: &'a ProviderSandbox,
        command: &'a str,
        args: &'a [String],
        timeout_ms: u64,
        max_output_bytes: usize,
    ) -> BoxFuture<'a, ExecResult> {
        Box::pin(async move {
            require(
                !command.is_empty()
                    && command.len() <= 256
                    && !command.contains('\0')
                    && args.len() <= 32
                    && args.iter().all(|a| a.len() <= 2048 && !a.contains('\0'))
                    && (1..=30000).contains(&timeout_ms)
                    && (1..=16384).contains(&max_output_bytes),
                "sandbox_exec_invalid",
                "Use a command up to 256 bytes, at most 32 arguments of 2 KiB, a timeout up to 30 seconds and output up to 16 KiB",
            )?;
            let body = json!({"command":command,"args":args,"timeout_ms":timeout_ms,"max_output_bytes":max_output_bytes});
            require(
                serde_json::to_vec(&body)?.len() < 128 * 1024,
                "sandbox_exec_invalid",
                "Serialized command input must fit within 128 KiB; reduce escaped argument data",
            )?;
            timeout(Duration::from_secs(100),async {
                let api=self.gke().await?;let r=api.reference(sandbox)?;let pod=api.wait_ready(&r).await?;
                api.execute(&pod,body).await
            }).await.map_err(|_|failure("sandbox_exec_timeout","GKE exec deadline exceeded; the command may have executed, reconcile before retrying"))?
        })
    }
    fn ssh<'a>(&'a self, _: &'a ProviderSandbox) -> BoxFuture<'a, ()> {
        Box::pin(async {
            Err(failure(
                "sandbox_operation_unsupported",
                "Use bounded exec; SSH is not supported by GKE microVM sandboxes",
            ))
        })
    }
    fn scp<'a>(
        &'a self,
        _: &'a ProviderSandbox,
        _: &'a Path,
        _: &'a Path,
        _: ScpDirection,
    ) -> BoxFuture<'a, ()> {
        Box::pin(async {
            Err(failure(
                "sandbox_operation_unsupported",
                "Use bounded exec for files; SCP is not supported by GKE microVM sandboxes",
            ))
        })
    }
}
