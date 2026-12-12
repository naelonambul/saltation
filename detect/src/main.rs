use saltation_detect::{
    api,
    decisions::{DecisionScorer, Policy},
    evidence::{Detector, Event, aggregate},
    store::{AlertStore, InMemoryAlertStore},
};
use std::{env, error::Error, fs};

#[tokio::main]
async fn main() -> Result<(), Box<dyn Error>> {
    let mut store = InMemoryAlertStore::default();
    let args: Vec<_> = env::args().skip(1).collect();
    match args.as_slice() {
        [] => {}
        [model, file, decision] => {
            let detector = Detector::load(model)?;
            let events: Vec<Event> = serde_json::from_slice(&fs::read(file)?)?;
            let decision_ms = decision.parse()?;
            for window in aggregate(&events)? {
                let alert = store.upsert(detector.score(&window, decision_ms, &[], &[])?);
                println!("{}", alert.alert_id);
            }
        }
        _ => return Err("usage: saltation-detect [MODEL_DIR EVENTS_JSON DECISION_MS]".into()),
    }
    let listener = tokio::net::TcpListener::bind("127.0.0.1:3000").await?;
    let provider = env::var("DECISION_PROVIDER").unwrap_or_else(|_| "mock".into());
    let address = env::var("DECISION_ADDR").unwrap_or_else(|_| "127.0.0.1:9081".into());
    let scorer = match provider.as_str() {
        "mock" => DecisionScorer::Mock,
        "qwen" => DecisionScorer::Qwen(address.parse()?),
        "openai" if env::var("DECISION_LIVE_APPROVED_SYNTHETIC").as_deref() == Ok("true") => {
            DecisionScorer::LiveOpenAI {
                key: env::var("OPENAI_API_KEY")?,
                approved_synthetic_digest: env::var("DECISION_APPROVED_INPUT_SHA256")?,
            }
        }
        "openai" => DecisionScorer::OpenAI(address.parse()?),
        _ => return Err("unknown DECISION_PROVIDER".into()),
    };
    let policy = Policy {
        shadow_promotions: env::var("SHADOW_PROMOTIONS")
            .unwrap_or_else(|_| "true".into())
            .parse()?,
    };
    let store = std::sync::Arc::new(store);
    let app = api::shared_router(store.clone());
    tokio::spawn(async move {
        for alert in store.alerts() {
            alert.score(&scorer, &policy).await;
        }
    });
    axum::serve(listener, app).await?;
    Ok(())
}
