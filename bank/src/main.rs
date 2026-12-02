use std::net::SocketAddr;

use anyhow::Context;
use bank::app::{self, AppState};
use bank::features::outbox_relay::{self, iggy, kafka};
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

#[derive(PartialEq, Eq)]
enum Role {
    All,
    Core,
    Service,
}

fn required(name: &str) -> anyhow::Result<String> {
    let value = std::env::var(name).with_context(|| format!("{name} is required"))?;
    if value.trim().is_empty() {
        anyhow::bail!("{name} must be non-empty");
    }
    Ok(value)
}

#[tokio::main]
async fn main() -> anyhow::Result<()> {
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
    let role = match std::env::var("SALTATION_ROLE").as_deref() {
        Err(std::env::VarError::NotPresent) | Ok("all") => Role::All,
        Ok("core") => Role::Core,
        Ok("service") => Role::Service,
        Ok(other) => anyhow::bail!("SALTATION_ROLE must be one of all, core, service; got {other}"),
        Err(e) => anyhow::bail!("invalid SALTATION_ROLE: {e}"),
    };
    let (core_client, core_rpc_token) = match role {
        Role::All => (None, None),
        Role::Core => (None, Some(required("SALTATION_CORE_RPC_TOKEN")?)),
        Role::Service => (
            Some(
                bank::core_rpc::CoreClient::new(
                    required("SALTATION_CORE_RPC_URL")?,
                    required("SALTATION_CORE_RPC_TOKEN")?,
                )
                .context("configure Core RPC client")?,
            ),
            None,
        ),
    };
    let relay_config = if role != Role::Service {
        let iggy_config = iggy::IggyConfig::from_env()
            .map_err(anyhow::Error::msg)
            .context("iggy configuration")?;
        let kafka_config = kafka::KafkaConfig::from_env();
        anyhow::ensure!(
            iggy_config.is_none() || kafka_config.is_none(),
            "IGGY_HTTP_URL and KAFKA_BOOTSTRAP_SERVERS cannot both be configured"
        );
        let mongo = mongo_uri();
        if kafka_config.is_some() && mongo.is_err() {
            anyhow::bail!("KAFKA_BOOTSTRAP_SERVERS requires a MongoDB connection configuration");
        }

        Some((mongo, kafka_config, iggy_config))
    } else {
        None
    };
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
    let mut registry = Registry::default();
    if role != Role::Service {
        let applied = db.migrate().await.context("apply migrations")?;
        tracing::info!(applied, "migrations up to date");
        registry.register(std::sync::Arc::new(
            bank::features::auth::AuthSessionExpiryJob,
        ));
        registry.register(std::sync::Arc::new(
            bank::features::atm::AtmSessionExpiryJob,
        ));
        registry.register(std::sync::Arc::new(bank::features::deposits::MaturityJob));
        registry.register(std::sync::Arc::new(
            bank::features::installment::InstallmentOverdueJob,
        ));
        registry.register(std::sync::Arc::new(
            bank::features::savings::SavingsMissedJob,
        ));
        for job in bank::features::accounts_lifecycle::jobs() {
            registry.register(job);
        }
        registry.register(std::sync::Arc::new(
            bank::features::daily_close::DailyCloseJob,
        ));
    }
    let clock = if role == Role::Service {
        Clock::init_readonly(db.clone())
            .await
            .context("initialise readonly clock")?
    } else {
        Clock::init(db.clone(), registry)
            .await
            .context("initialise the clock")?
    };
    if role != Role::Service {
        clock.catch_up().await.context("catch up rollover")?;
        clock.spawn_live_scheduler();
    }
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
    let state = AppState {
        ingress,
        db: db.clone(),
        clock,
        limits,
        core_client,
        core_rpc_token,
        maintenance_minutes,
    };
    if let Some((mongo, kafka_config, iggy_config)) = relay_config {
        let iggy_sink = match iggy_config {
            Some(cfg) => {
                tracing::info!(
                    http_url = %cfg.http_url,
                    stream = %cfg.stream,
                    topic = %cfg.topic,
                    partitions = cfg.partitions_count,
                    message_expiry_micros = cfg.message_expiry_micros,
                    max_topic_size = cfg.max_topic_size,
                    "outbox relay dual-sink enabled for Apache Iggy"
                );
                Some(iggy::IggySink::new(cfg).context("initialize Iggy HTTP client")?)
            }
            None => None,
        };
        match (mongo, kafka_config) {
            (Ok(uri), Some(cfg)) => {
                tracing::info!(topic = %cfg.topic, "outbox relay dual-sink enabled for Apache Kafka");
                let sink = kafka::KafkaSink::new(cfg).context("initialize Kafka producer")?;
                tokio::spawn(outbox_relay::run_with_kafka(db, uri, sink));
            }
            (Ok(uri), None) => {
                tokio::spawn(outbox_relay::run_with_iggy(db, uri, iggy_sink));
            }
            (Err(_), _) => tracing::warn!("MONGO_URI is not set; the outbox relay is not running"),
        }
    }
    let metrics = serve(
        "metrics",
        addr("SALTATION_METRICS_ADDR", "0.0.0.0:9100")?,
        app::metrics_router(metrics),
    );
    if role == Role::Core {
        let core = serve(
            "core",
            addr("SALTATION_CORE_RPC_ADDR", "0.0.0.0:8082")?,
            bank::core_rpc::router().with_state(state),
        );
        tokio::try_join!(core, metrics)?;
        return Ok(());
    }
    let public = serve(
        "public",
        addr("SALTATION_PUBLIC_ADDR", "0.0.0.0:8080")?,
        app::service_router(state),
    );
    tokio::try_join!(public, metrics)?;
    Ok(())
}
