use anyhow::Result;
mod rpc;

#[tokio::main(flavor = "current_thread")]
async fn main() -> Result<()> {
    rpc::run().await
}
