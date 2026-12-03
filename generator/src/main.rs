#![forbid(unsafe_code)]

#[tokio::main]
async fn main() -> std::process::ExitCode {
    saltation_gen::app::main().await
}
