use saltation_detect::gateway::{Approval, LlmGateway};
use saltation_detect::{
    api,
    decisions::{DecisionScorer, Policy},
    evidence::{Detector, Event, aggregate},
    kafka,
    store::{AlertStore, InMemoryAlertStore},
};
use std::{env, error::Error, fs};

#[tokio::main]
async fn main() -> Result<(), Box<dyn Error>> {
    let store = InMemoryAlertStore::default();
    let args: Vec<_> = env::args().skip(1).collect();
    let detector = match args.as_slice() {
        [] => env::var_os("DETECT_MODEL_DIR")
            .map(Detector::load)
            .transpose()?,
        [flag] if flag == "--healthcheck" => {
            let response = reqwest::get("http://127.0.0.1:3000/healthz").await?;
            if response.status() != reqwest::StatusCode::OK {
                return Err("health check failed".into());
            }
            return Ok(());
        }
        [model] => Some(Detector::load(model)?),
        [model, file, decision] => {
            let detector = Detector::load(model)?;
            let events: Vec<Event> = serde_json::from_slice(&fs::read(file)?)?;
            let decision_ms = decision.parse()?;
            for window in aggregate(&events)? {
                let alert = store.upsert(detector.score(&window, decision_ms, &[], &[])?);
                println!("{}", alert.alert_id);
            }
            Some(detector)
        }
        _ => {
            return Err(
                "usage: saltation-detect [--healthcheck | MODEL_DIR [EVENTS_JSON DECISION_MS]]"
                    .into(),
            );
        }
    };
    let bind = env::var("DETECT_BIND_ADDR").unwrap_or_else(|_| "127.0.0.1:3000".into());
    let listener = tokio::net::TcpListener::bind(bind).await?;
    let provider = env::var("DECISION_PROVIDER").unwrap_or_else(|_| "mock".into());
    let mode = live_mode("DECISION", provider == "openai", |name| env::var(name).ok())?;
    let address = env::var("DECISION_ADDR").unwrap_or_else(|_| "127.0.0.1:9081".into());
    let scorer = match provider.as_str() {
        "mock" => DecisionScorer::Mock,
        "qwen" => DecisionScorer::Qwen(address.parse()?),
        "openai" if let Some(mode) = mode => DecisionScorer::LiveOpenAI {
            key: api_key("DECISION", env::var("OPENAI_API_KEY"))?,
            approved_synthetic_digest: mode.digest(),
        },
        "openai" => DecisionScorer::OpenAI(address.parse()?),
        _ => return Err("unknown DECISION_PROVIDER".into()),
    };
    let policy = Policy {
        shadow_promotions: env::var("SHADOW_PROMOTIONS")
            .unwrap_or_else(|_| "true".into())
            .parse()?,
    };
    let store: api::Store = std::sync::Arc::new(store);
    let gateway = gateway()?;
    let runtime_routes = match env::var("DETECT_RUNTIME_TOKEN") {
        Ok(token) if !token.trim().is_empty() => {
            use saltation_detect::{
                mock::SimulatedRuntime,
                supervisor::{Profile, Supervisor},
            };
            use std::time::{Instant, SystemTime, UNIX_EPOCH};
            if matches!(scorer, DecisionScorer::Qwen(_))
                || matches!(&gateway,LlmGateway::OpenAICompat{provider,..} if provider=="llama")
            {
                return Err("simulated runtime cannot supervise direct local providers".into());
            }
            let epoch = SystemTime::now().duration_since(UNIX_EPOCH)?.as_micros() as u64;
            let runtime = Supervisor::new(
                SimulatedRuntime::default(),
                Instant::now(),
                Profile::Decision,
                epoch,
            );
            let routes = runtime.router(token);
            tokio::spawn(runtime.run());
            routes
        }
        Ok(token) if token.is_empty() => axum::Router::new(),
        Err(env::VarError::NotPresent) => axum::Router::new(),
        _ => return Err("invalid DETECT_RUNTIME_TOKEN".into()),
    };
    let kafka = kafka::Config::from_env()?;
    if kafka.is_some() && detector.is_none() {
        return Err("Kafka ingestion requires a detector model".into());
    }
    let min_alerts = env::var("DETECT_DECISION_MIN_ALERTS").unwrap_or_default();
    let ingestion = api::Ingestion::new(
        detector,
        scorer,
        policy,
        if min_alerts.is_empty() {
            0
        } else {
            min_alerts.parse()?
        },
    );
    let app = api::routes(store.clone(), gateway, ingestion.clone()).merge(runtime_routes);
    if let Some(config) = kafka {
        config.start(store, ingestion)?;
    }
    axum::serve(listener, app).await?;
    Ok(())
}

enum LiveMode {
    Synthetic(String),
    Runtime,
}

impl LiveMode {
    fn digest(self) -> Option<String> {
        match self {
            Self::Synthetic(digest) => Some(digest),
            Self::Runtime => None,
        }
    }
}

fn live_mode(
    channel: &str,
    supports_live: bool,
    get: impl Fn(&str) -> Option<String>,
) -> Result<Option<LiveMode>, String> {
    let synthetic = format!("{channel}_LIVE_APPROVED_SYNTHETIC");
    let runtime = format!("{channel}_LIVE_RUNTIME");
    match (
        get(&synthetic).as_deref() == Some("true"),
        get(&runtime).as_deref() == Some("true"),
    ) {
        (true, true) => Err(format!("{synthetic} and {runtime} cannot both be true")),
        _ if !supports_live => Ok(None),
        (false, false) => Ok(None),
        (false, true) => Ok(Some(LiveMode::Runtime)),
        (true, false) => {
            let name = format!("{channel}_APPROVED_INPUT_SHA256");
            let digest = get(&name)
                .filter(|value| !value.trim().is_empty())
                .ok_or_else(|| format!("missing {name}"))?;
            Ok(Some(LiveMode::Synthetic(digest)))
        }
    }
}

fn api_key(channel: &str, key: Result<String, env::VarError>) -> Result<String, String> {
    key.ok()
        .filter(|value| !value.trim().is_empty())
        .ok_or_else(|| format!("{channel} live provider requires a non-empty API key"))
}

fn gateway() -> Result<LlmGateway, Box<dyn Error>> {
    let provider = env::var("LLM_PROVIDER").unwrap_or_else(|_| "mock".into());
    let mode = live_mode("LLM", provider != "mock", |name| env::var(name).ok())?;
    let address = env::var("LLM_ADDR").unwrap_or_else(|_| {
        if provider == "llama" {
            "127.0.0.1:8081"
        } else {
            "127.0.0.1:9081"
        }
        .into()
    });
    let default = match provider.as_str() {
        "mock" => return Ok(LlmGateway::Mock),
        "openai" if let Some(mode) = mode => {
            return Ok(LlmGateway::LiveOpenAIResponses {
                key: api_key("LLM", env::var("OPENAI_API_KEY"))?,
                approved_synthetic_digest: mode.digest(),
            });
        }
        "openai" => return Ok(LlmGateway::OpenAIResponses(address.parse()?)),
        "llama" => "Qwen3.8-27B",
        "gemini" => "gemini-4-hydrogen",
        "claude" => "claude-mock",
        "openrouter" => "openai/gpt-6-luna",
        _ => return Err("unknown LLM_PROVIDER".into()),
    };
    let base_url = match env::var("LLM_BASE_URL") {
        Ok(url) if !url.is_empty() => url,
        _ if mode.is_none() => format!("http://{address}/v1"),
        _ if provider == "gemini" => {
            "https://generativelanguage.googleapis.com/v1beta/openai".into()
        }
        _ if provider == "openrouter" => "https://openrouter.ai/api/v1".into(),
        Ok(_) => return Err("missing LLM_BASE_URL".into()),
        Err(e) => return Err(e.into()),
    };
    let live = if let Some(mode) = mode {
        let key = env::var("LLM_API_KEY").or_else(|error| {
            match (provider.as_str(), base_url.trim_end_matches('/')) {
                ("gemini", "https://generativelanguage.googleapis.com/v1beta/openai") => {
                    env::var("GEMINI_API_KEY")
                }
                ("openrouter", "https://openrouter.ai/api/v1") => env::var("OPENROUTER_API_KEY"),
                ("claude", "https://api.anthropic.com/v1") => env::var("ANTHROPIC_API_KEY"),
                _ => Err(error),
            }
        });
        Some(Approval {
            key: api_key("LLM", key)?,
            approved_synthetic_digest: mode.digest(),
        })
    } else {
        None
    };
    Ok(LlmGateway::OpenAICompat {
        provider,
        model: env::var("LLM_MODEL")
            .ok()
            .filter(|model| !model.is_empty())
            .unwrap_or_else(|| default.into()),
        base_url,
        live,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn live_configuration() {
        for channel in ["DECISION", "LLM"] {
            let synthetic = format!("{channel}_LIVE_APPROVED_SYNTHETIC");
            let runtime = format!("{channel}_LIVE_RUNTIME");
            let digest = format!("{channel}_APPROVED_INPUT_SHA256");
            let parse = |vars: &[(&str, &str)]| {
                live_mode(channel, true, |name| {
                    vars.iter()
                        .find(|(k, _)| *k == name)
                        .map(|(_, v)| v.to_string())
                })
            };
            let inactive = live_mode(channel, false, |name| {
                (name == synthetic).then(|| "true".into())
            });
            assert!(matches!(inactive, Ok(None)));
            assert!(matches!(parse(&[]), Ok(None)));
            assert!(parse(&[(&synthetic, "true"), (&runtime, "true"), (&digest, "a")]).is_err());
            assert!(parse(&[(&synthetic, "true")]).is_err());
            let locked = parse(&[(&synthetic, "true"), (&digest, "a")])
                .unwrap()
                .unwrap();
            assert_eq!(locked.digest().as_deref(), Some("a"));
            let dynamic = parse(&[(&runtime, "true")]).unwrap().unwrap();
            assert_eq!(dynamic.digest(), None);
            assert!(api_key(channel, Err(env::VarError::NotPresent)).is_err());
            for key in ["", "   "] {
                assert!(api_key(channel, Ok(key.into())).is_err());
            }
            assert_eq!(api_key(channel, Ok("key".into())).unwrap(), "key");
        }
    }
}
