use anyhow::Result;
use magicmtn_provider_google::{GoogleProvider, capabilities};

#[tokio::main(flavor = "current_thread")]
async fn main() -> Result<()> {
    magicmtn_provider_framework::run_sandbox_with_inference(
        "google",
        env!("CARGO_PKG_VERSION"),
        capabilities(),
        GoogleProvider::from_env(),
    )
    .await
}
