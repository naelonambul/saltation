#![forbid(unsafe_code)]
use std::io::{BufRead, BufReader, Read, Write};
use std::net::{SocketAddr, TcpStream};
use std::time::Duration;

use anyhow::Context;
use bank::app;
use bank::features::outbox_relay::{self, kafka};
use bank::shared::clock::Clock;
use bank::shared::db::{Db, DbConfig};
use bank::shared::rollover::Registry;
use bank::shared::telemetry;
use tokio::net::TcpListener;

fn addr(var: &str, default: &str) -> anyhow::Result<SocketAddr> {
    std::env::var(var)
        .unwrap_or_else(|_| default.to_owned())
        .parse()
        .with_context(|| format!("{var} is not an address"))
}

fn healthcheck(mut public: SocketAddr) -> anyhow::Result<()> {
    public.set_ip(if public.is_ipv4() {
        std::net::Ipv4Addr::LOCALHOST.into()
    } else {
        std::net::Ipv6Addr::LOCALHOST.into()
    });
    let timeout = Duration::from_secs(2);
    let mut stream = TcpStream::connect_timeout(&public, timeout)?;
    stream.set_read_timeout(Some(timeout))?;
    stream.set_write_timeout(Some(timeout))?;
    write!(
        stream,
        "GET /readyz HTTP/1.1\r\nHost: {public}\r\nConnection: close\r\n\r\n"
    )?;
    let mut status = String::new();
    BufReader::new(stream).take(1024).read_line(&mut status)?;
    anyhow::ensure!(
        (status.starts_with("HTTP/1.1 200 ") || status.starts_with("HTTP/1.0 200 "))
            && status.ends_with("\r\n"),
        "bank readiness check failed"
    );
    Ok(())
}

async fn shutdown() {
    let ctrl_c = async {
        let _ = tokio::signal::ctrl_c().await;
    };
    let term = async {
        if let Ok(mut s) = tokio::signal::unix::signal(tokio::signal::unix::SignalKind::terminate())
        {
            s.recv().await;
        }
    };
    tokio::select! { () = ctrl_c => {}, () = term => {} }
}

async fn serve(name: &'static str, addr: SocketAddr, router: axum::Router) -> anyhow::Result<()> {
    let listener = TcpListener::bind(addr)
        .await
        .with_context(|| format!("bind {name} listener on {addr}"))?;
    tracing::info!(listener = name, %addr, "listening");
    axum::serve(
        listener,
        router.into_make_service_with_connect_info::<SocketAddr>(),
    )
    .with_graceful_shutdown(shutdown())
    .await
    .with_context(|| format!("{name} listener"))
}

/// MongoDB connection string: MONGO_URI, or built from MONGO_HOST, MONGO_USER,
/// MONGO_PASSWORD and MONGO_DB so no credential sits inside a configured URI.
fn mongo_uri() -> Result<String, std::env::VarError> {
    if let Ok(uri) = std::env::var("MONGO_URI") {
        return Ok(uri);
    }
    let host = std::env::var("MONGO_HOST")?;
    let user = std::env::var("MONGO_USER")?;
    let password = std::env::var("MONGO_PASSWORD")?;
    let db = std::env::var("MONGO_DB")?;
    let enc = |v: &str| -> String {
        v.bytes()
            .map(|b| match b {
                b'A'..=b'Z' | b'a'..=b'z' | b'0'..=b'9' | b'-' | b'.' | b'_' | b'~' => {
                    (b as char).to_string()
                }
                _ => format!("%{b:02X}"),
            })
            .collect()
    };
    Ok(format!(
        "mongodb://{}:{}@{host}/{db}",
        enc(&user),
        enc(&password)
    ))
}

#[tokio::main]
async fn main() -> anyhow::Result<()> {
    let public_addr = addr("SALTATION_PUBLIC_ADDR", "0.0.0.0:8080")?;
    if std::env::args_os().skip(1).eq(["--healthcheck"]) {
        return healthcheck(public_addr);
    }
    let mut ingress = app::IngressAuth::new(
        std::env::var("SALTATION_SIM_TOKEN").ok().as_deref(),
        std::env::var("SALTATION_INTERNAL_TOKEN").ok().as_deref(),
    )?;
    ingress.trusted_proxy = std::env::var("SALTATION_TRUSTED_PROXY_IP")
        .ok()
        .filter(|v| !v.trim().is_empty())
        .map(|v| v.parse())
        .transpose()
        .context("invalid trusted proxy IP")?;
    let kafka_config = kafka::KafkaConfig::from_env();
    let mongo = mongo_uri();
    if kafka_config.is_some() && mongo.is_err() {
        anyhow::bail!("KAFKA_BOOTSTRAP_SERVERS requires a MongoDB connection configuration");
    }
    let limits = bank::shared::limits::Limits::from_env()?;
    let argon2 = bank::shared::auth::init_argon2_from_env().context("argon2 configuration")?;
    let log_dir =
        std::env::var("SALTATION_LOG_DIR").unwrap_or_else(|_| "/var/log/saltation".to_owned());
    let _log_guard = telemetry::init_logging(&log_dir).context("app.log")?;
    let metrics = telemetry::metrics_handle();
    tracing::info!(
        m_kib = argon2.m_kib,
        t_cost = argon2.t_cost,
        p_cost = argon2.p_cost,
        concurrency = argon2.concurrency,
        "argon2 configured"
    );

    let db = Db::connect(&DbConfig::from_env().context("database configuration")?)
        .context("connect to Oracle")?;
    let maintenance_minutes = match std::env::var("SALTATION_MAINTENANCE_MINUTES") {
        Ok(raw) if !raw.trim().is_empty() => {
            let minutes: u32 = raw
                .trim()
                .parse()
                .context("SALTATION_MAINTENANCE_MINUTES must be an integer in 0..=60")?;
            anyhow::ensure!(
                minutes <= 60,
                "SALTATION_MAINTENANCE_MINUTES must be in 0..=60, got {minutes}"
            );
            minutes
        }
        _ => 30,
    };
    tracing::info!(maintenance_minutes, "daily maintenance window configured");
    let metrics = serve(
        "metrics",
        addr("SALTATION_METRICS_ADDR", "0.0.0.0:9100")?,
        app::metrics_router(metrics),
    );
    let applied = db.migrate().await.context("apply migrations")?;
    tracing::info!(applied, "migrations up to date");
    let mut registry = Registry::default();
    bank_core::features::register_jobs(&mut registry);
    let clock = Clock::init(db.clone(), registry).await?;
    clock.catch_up().await?;
    clock.spawn_live_scheduler();
    match (mongo, kafka_config) {
        (Ok(uri), Some(cfg)) => {
            tracing::info!(topic = %cfg.topic, "outbox relay dual-sink enabled for Apache Kafka");
            let sink = kafka::KafkaSink::new(cfg).context("initialize Kafka producer")?;
            tokio::spawn(outbox_relay::run_with_kafka(db.clone(), uri, sink));
        }
        (Ok(uri), None) => {
            tokio::spawn(outbox_relay::run(db.clone(), uri));
        }
        (Err(_), _) => {
            tracing::warn!("MONGO_URI is not set; the outbox relay is not running")
        }
    }
    let state = app::AppState {
        db,
        clock,
        ingress,
        limits,
        maintenance_minutes,
    };
    let public = serve("public", public_addr, app::service_router(state));
    tokio::try_join!(public, metrics)?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn healthcheck_requires_readyz_200() -> anyhow::Result<()> {
        for (status, expected) in [
            ("HTTP/1.1 200 OK", true),
            ("HTTP/1.0 200 OK", true),
            ("HTTP/1.1 503 Unavailable", false),
            ("HTTP/1.1 2000", false),
        ] {
            let listener = std::net::TcpListener::bind("127.0.0.1:0")?;
            let port = listener.local_addr()?.port();
            let server = std::thread::spawn(move || -> std::io::Result<()> {
                let (mut stream, _) = listener.accept()?;
                stream.set_read_timeout(Some(Duration::from_secs(2)))?;
                let mut request = BufReader::new(&stream).lines();
                assert_eq!(
                    request.next().transpose()?.as_deref(),
                    Some("GET /readyz HTTP/1.1")
                );
                for header in request {
                    if header?.is_empty() {
                        break;
                    }
                }
                write!(stream, "{status}\r\nContent-Length: 0\r\n\r\n")
            });
            let result = healthcheck(([0, 0, 0, 0], port).into());
            if expected {
                result?;
            } else {
                assert_eq!(
                    result.unwrap_err().to_string(),
                    "bank readiness check failed"
                );
            }
            server.join().expect("test server panicked")?;
        }
        Ok(())
    }
}
