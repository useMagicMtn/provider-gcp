use anyhow::Result;
use magicmtn_provider_google::GoogleProvider;
use magicmtn_sdk::plugin::Capabilities;

#[tokio::main(flavor = "current_thread")]
async fn main() -> Result<()> {
    magicmtn_provider_framework::run_inference(
        "google",
        env!("CARGO_PKG_VERSION"),
        Capabilities::inference(vec!["chat".into()]),
        GoogleProvider::from_env(),
    )
    .await
}
