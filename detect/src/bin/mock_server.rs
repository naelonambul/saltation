#[tokio::main]
async fn main() -> std::io::Result<()> {
    let case = std::env::args().nth(1).unwrap_or_else(|| "success".into());
    let listener = tokio::net::TcpListener::bind("127.0.0.1:9081").await?;
    axum::serve(listener, saltation_detect::mock::router(&case)).await
}
