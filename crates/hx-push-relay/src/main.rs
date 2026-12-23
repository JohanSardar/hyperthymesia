#[tokio::main]
async fn main() -> anyhow::Result<()> {
    hx_server::push::serve_relay().await
}
