use saltation_detect::{
    api,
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
    axum::serve(listener, api::router(store)).await?;
    Ok(())
}
