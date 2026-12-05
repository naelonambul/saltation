use axum::Router;
use axum::body::Body;
use axum::http::{Request, StatusCode};
use bank::app::{self, AppState};
use bank::shared::clock::Clock;
use bank::shared::db::{Db, DbConfig};
use bank::shared::rollover::Registry;
use bank::shared::telemetry;
use http_body_util::BodyExt;
use tower::ServiceExt;

async fn state() -> AppState {
    let db = Db::connect(&DbConfig::from_env().expect("config")).expect("connect");
    db.migrate().await.expect("migrate");
    let clock = Clock::init(db.clone(), Registry::default())
        .await
        .expect("clock");
    AppState {
        db,
        clock,
        limits: Default::default(),
        core_target: bank::app::CoreTarget::Local,
        core_rpc_token: None,
        ingress: bank::app::IngressAuth::new(Some("sim-test"), Some("internal-test")).unwrap(),
        maintenance_minutes: 0,
    }
}

async fn get(
    router: &Router,
    path: &str,
    request_id: Option<&str>,
) -> (StatusCode, Option<String>, serde_json::Value) {
    let mut req = Request::get(path);
    if let Some(id) = request_id {
        req = req.header("x-request-id", id);
    }
    let res = router
        .clone()
        .oneshot(req.body(Body::empty()).expect("request"))
        .await
        .expect("response");
    let status = res.status();
    let header = res
        .headers()
        .get("x-request-id")
        .and_then(|v| v.to_str().ok())
        .map(str::to_owned);
    let bytes = res.into_body().collect().await.expect("body").to_bytes();
    let json = serde_json::from_slice(&bytes).unwrap_or(serde_json::Value::Null);
    (status, header, json)
}

#[tokio::test]
async fn listeners_expose_only_their_routes() {
    let state = state().await;
    let expected_mode =
        serde_json::to_value(state.clock.state().await.expect("clock").mode).expect("mode");
    let public = app::service_router(state.clone());
    let generator = common::generator_router(state);
    let metrics = app::metrics_router(telemetry::metrics_handle());
    let id = ulid::Ulid::new().to_string();

    let (status, header, body) = get(&generator, "/internal/v1/clock", Some(&id)).await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(header.as_deref(), Some(id.as_str()), "X-Request-Id echoed");
    assert_eq!(body["rsp_code"], "A0000");
    assert_eq!(body["request_id"], id.as_str());
    assert_eq!(body["mode"], expected_mode);
    assert_eq!(
        body["api_tran_dtm"].as_str().map(str::len),
        Some(17),
        "api_tran_dtm is N(17)"
    );

    let (status, _, _) = get(&public, "/internal/v1/clock", None).await;
    assert_eq!(status, StatusCode::FORBIDDEN);
    let options_id = ulid::Ulid::new().to_string();
    let options_res = public
        .clone()
        .oneshot(
            Request::builder()
                .method(axum::http::Method::OPTIONS)
                .uri("/internal/v1/clock")
                .header("origin", "http://localhost:5173")
                .header("access-control-request-method", "GET")
                .header("x-request-id", &options_id)
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(options_res.status(), StatusCode::FORBIDDEN);
    assert_eq!(
        options_res
            .headers()
            .get("x-request-id")
            .and_then(|v| v.to_str().ok()),
        Some(options_id.as_str())
    );
    for router in [&public, &generator] {
        let response = router
            .clone()
            .oneshot(
                Request::post("/atm/v1/session")
                    .header("content-type", "application/json")
                    .header("x-internal-token", "internal-test")
                    .body(Body::from(json!({"terminal_id":"T1","account_no":"970000000001","pin":common::TEST_ATM_PIN}).to_string()))
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(response.status(), StatusCode::UNAUTHORIZED);
    }

    for router in [&public, &generator] {
        let (status, _, _) = get(router, "/metrics", None).await;
        assert_eq!(
            status,
            StatusCode::NOT_FOUND,
            "metrics are only on the metrics listener"
        );
        let (status, _, _) = get(router, "/healthz", None).await;
        assert_eq!(status, StatusCode::OK);
    }

    let res = metrics
        .oneshot(
            Request::get("/metrics")
                .body(Body::empty())
                .expect("request"),
        )
        .await
        .expect("response");
    assert_eq!(res.status(), StatusCode::OK);
    let text = String::from_utf8(
        res.into_body()
            .collect()
            .await
            .expect("body")
            .to_bytes()
            .to_vec(),
    )
    .expect("utf8");
    assert!(
        text.contains("bank_http_request_duration_seconds"),
        "request latency histogram exported"
    );
    assert!(
        text.contains("bank_db_statement_duration_seconds"),
        "statement latency histogram exported"
    );
}

#[tokio::test]
async fn login_provenance_round_trips_through_oracle_and_outbox() {
    use bank::shared::db::SqlStmt;
    use bank::sql_stmt;

    const LOGIN: SqlStmt = sql_stmt!(
        "test.generator_behavior_login",
        "sql/generator_behavior_login.sql"
    );
    const EVENTS: SqlStmt = sql_stmt!("test.outcome_related", "sql/outcome_related.sql");
    let api = common::api().await;
    for (token, listener, human) in [
        (None, "public", true),
        (Some("sim-test"), "generator", false),
        (Some("wrong"), "public", true),
    ] {
        let digits = common::unique_digits(10);
        let phone = format!("010{digits}");
        let (status, body) = common::call(&api.generator, "POST", "/internal/v1/seed/customers", &common::new_id(), None,
            Some(json!({"customers":[{"customer_no":format!("C{digits}"),"name":"Test","phone":phone,"customer_type":"INDIVIDUAL","password":"pw-payees"}]}))).await;
        assert_eq!(status, StatusCode::OK, "{body}");
        let id = common::new_id();
        let mut req = Request::post("/v2.0/ext/auth/login")
            .header("x-request-id", &*id)
            .header("content-type", "application/json");
        if let Some(token) = token {
            req = req
                .header("x-sim-token", token)
                .header("x-sim-device", "simulated")
                .header("x-sim-region", "US")
                .header("x-sim-ip", "192.0.2.1");
        }
        let response = api
            .public
            .clone()
            .oneshot(
                req.body(Body::from(
                    json!({"phone":phone,"password":"pw-payees"}).to_string(),
                ))
                .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(response.status(), StatusCode::OK);
        let (session, events): (String, Vec<String>) = api
            .state
            .db
            .run(move |s| Ok((s.query_row(&LOGIN, &[&id])?, s.query_all(&EVENTS, &[&id])?)))
            .await
            .unwrap();
        let session: Value = serde_json::from_str(&session).unwrap();
        assert_eq!(session["session_listener"], listener.to_uppercase());
        assert_eq!(session["session_human"], if human { "Y" } else { "N" });
        assert!(!events.is_empty());
        for event in events {
            let event: Value = serde_json::from_str(&event).unwrap();
            assert_eq!(event["listener"], listener);
            assert_eq!(event["human"], human);
        }
    }
}

#[tokio::test]
async fn control_credentials() {
    let mut state = state().await;
    assert!(app::IngressAuth::new(Some("same"), Some("same")).is_err());
    for (sim, internal, expected) in [
        (Some(" "), Some(""), None),
        (None, Some("internal-test"), Some("public")),
        (Some("sim-test"), None, None),
        (Some("sim-test"), Some("internal-test"), Some("generator")),
    ] {
        state.ingress = app::IngressAuth::new(sim, internal).unwrap();
        let router = common::generator_router(state.clone());
        let (status, _, body) = get(&router, "/internal/v1/sim/preflight", None).await;
        if let Some(listener) = expected {
            assert_eq!(status, StatusCode::OK);
            assert_eq!(
                body,
                json!({"listener":listener,"human":listener=="public"})
            );
        } else {
            assert_eq!(status, StatusCode::FORBIDDEN);
        }
    }
    let core = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let address = core.local_addr().unwrap();
    let clock_rpc = Router::new().route(
        "/core/v1/clock/live",
        axum::routing::post(|| async { axum::Json(json!({"rsp_code":"A0000"})) }),
    );
    let server = tokio::spawn(async move { axum::serve(core, clock_rpc).await.unwrap() });
    let router = app::service_router(state.clone());
    state.core_target = bank::app::CoreTarget::Remote(
        bank::core_rpc::CoreClient::new(format!("http://{address}"), "test-core").unwrap(),
    );
    let clock_router = app::service_router(state);
    for path in [
        "clock",
        "clock/set",
        "clock/advance",
        "clock/live",
        "mode/live",
        "outbox",
        "seed/customers",
        "seed/accounts",
        "seed/atm_terminals",
        "seed/counterparties",
        "seed/counterparty_clients",
        "seed/cards",
        "seed/analysts",
        "sms/01000000000",
        "deposits/1/identity",
        "sim/preflight",
    ] {
        for (sim, internal, allowed) in [
            (vec![], vec![], false),
            (vec![" "], vec![""], false),
            (vec!["wrong"], vec!["wrong"], false),
            (vec![], vec!["internal-test", "internal-test"], false),
            (vec!["internal-test"], vec!["sim-test"], false),
            (vec!["sim-test"], vec![], false),
            (vec![], vec!["internal-test"], true),
            (vec!["sim-test", "sim-test"], vec!["internal-test"], true),
            (vec!["sim-test"], vec!["internal-test"], true),
        ] {
            let preflight = path == "sim/preflight";
            let mut req = Request::builder()
                .method(
                    if preflight
                        || matches!(
                            path,
                            "clock" | "outbox" | "sms/01000000000" | "deposits/1/identity"
                        )
                    {
                        "GET"
                    } else {
                        "POST"
                    },
                )
                .uri(format!("/internal/v1/{path}"));
            let generator = sim == ["sim-test"];
            for value in sim {
                req = req.header("x-sim-token", value);
            }
            for value in internal {
                req = req.header("x-internal-token", value);
            }
            let target = if matches!(path, "mode/live" | "clock/live") {
                &clock_router
            } else {
                &router
            };
            let res = target
                .clone()
                .oneshot(req.body(Body::empty()).unwrap())
                .await
                .unwrap();
            let expected = if !allowed {
                StatusCode::FORBIDDEN
            } else {
                match path {
                    "sim/preflight" | "clock" | "outbox" => StatusCode::OK,
                    "clock/live" | "mode/live" => StatusCode::OK,
                    "sms/01000000000" => StatusCode::NOT_FOUND,
                    "deposits/1/identity" => StatusCode::UNAUTHORIZED,
                    _ => StatusCode::BAD_REQUEST,
                }
            };
            assert_eq!(res.status(), expected, "{path}");
            if allowed && preflight {
                let bytes = res.into_body().collect().await.unwrap().to_bytes();
                assert_eq!(
                    serde_json::from_slice::<Value>(&bytes).unwrap(),
                    json!({"listener":if generator {"generator"} else {"public"},"human":!generator})
                );
            }
        }
    }
    server.abort();
}

mod common;

use serde_json::{Value, json};
use std::process::{Child, Command};
use std::time::Duration;

struct LogDir(std::path::PathBuf);

impl LogDir {
    fn new() -> Self {
        let path = std::env::temp_dir().join(format!("bank-{}", ulid::Ulid::new()));
        std::fs::create_dir(&path).unwrap();
        Self(path)
    }
}

impl Drop for LogDir {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

struct ChildGuard(Child);

impl Drop for ChildGuard {
    fn drop(&mut self) {
        let _ = self.0.kill();
        let _ = self.0.wait();
    }
}

const SIGNING_KEY: &str = "core-only-process-signing-secret";
const RPC_TOKEN: &str = "process-split-secret";

fn bank_command(role: &str, logs: &LogDir) -> Command {
    let mut cmd = Command::new(env!("CARGO_BIN_EXE_bank"));
    cmd.env_remove("SALTATION_CORE_PRODUCT_SIGNING_KEY")
        .env("SALTATION_ROLE", role)
        .env("SALTATION_LOG_DIR", &logs.0)
        .env("SALTATION_CORE_RPC_TOKEN", RPC_TOKEN)
        .env("SALTATION_MAINTENANCE_MINUTES", "0");
    for key in [
        "MONGO_URI",
        "MONGO_HOST",
        "KAFKA_BOOTSTRAP_SERVERS",
        "IGGY_HTTP_URL",
    ] {
        cmd.env_remove(key);
    }
    cmd
}

async fn wait_for_ok(request: reqwest::RequestBuilder) {
    tokio::time::timeout(Duration::from_secs(30), async {
        loop {
            if request
                .try_clone()
                .unwrap()
                .send()
                .await
                .is_ok_and(|r| r.status() == StatusCode::OK)
            {
                break;
            }
            tokio::time::sleep(Duration::from_millis(100)).await;
        }
    })
    .await
    .expect("listener readiness");
}

async fn success(request: reqwest::RequestBuilder) -> Value {
    let response = request
        .header("x-request-id", common::new_id())
        .send()
        .await
        .unwrap();
    let status = response.status();
    let body: Value = response.json().await.unwrap();
    assert_eq!(status, StatusCode::OK, "{body}");
    assert_eq!(body["rsp_code"], "A0000", "{body}");
    body
}

async fn seed(client: &reqwest::Client, generator: &str) -> (String, String, String) {
    let n = common::unique_digits(8);
    let phone = format!("010{n}");
    let no = format!("C{n}");
    let account = format!("97{n}01");
    success(client.post(format!("{generator}/internal/v1/seed/customers")).header("x-sim-token","sim-test").header("x-internal-token","internal-test").json(&json!({"customers":[{"customer_no":no,"phone":phone,"name":"김수취","customer_type":"INDIVIDUAL","password":"pw-payees"}]}))).await;
    let seeded = success(client.post(format!("{generator}/internal/v1/seed/accounts")).header("x-sim-token","sim-test").header("x-internal-token","internal-test").json(&json!({"accounts":[{"customer_no":no,"atm_pin":common::TEST_ATM_PIN,"account_no":account,"opening_balance":2000000}]}))).await;
    (
        phone,
        account,
        seeded["accounts"][0]["fintech_use_num"]
            .as_str()
            .unwrap()
            .into(),
    )
}

async fn movement_fixture(
    client: &reqwest::Client,
    generator: &str,
    public: &str,
) -> (String, String, String) {
    let (phone, account, fin) = seed(client, generator).await;
    let login = success(
        client
            .post(format!("{public}/v2.0/ext/auth/login"))
            .json(&json!({"phone": phone, "password": "pw-payees", "device_id": "movement-test"})),
    )
    .await;
    (
        account,
        fin,
        login["access_token"].as_str().unwrap().to_owned(),
    )
}

async fn movement_balance(
    client: &reqwest::Client,
    public: &str,
    fixture: &(String, String, String),
    dt: &str,
) -> i64 {
    success(
        client
            .get(format!("{public}/v2.0/account/balance/fin_num"))
            .bearer_auth(&fixture.2)
            .query(&[
                ("bank_tran_id", common::bank_tran_id().as_str()),
                ("fintech_use_num", fixture.1.as_str()),
                ("tran_dtime", dt),
            ]),
    )
    .await["balance_amt"]
        .as_str()
        .unwrap()
        .parse()
        .unwrap()
}

async fn product_movements(
    client: &reqwest::Client,
    rpc: &str,
    public: &str,
    generator: &str,
    now: chrono::DateTime<chrono::FixedOffset>,
) {
    use bank::core_rpc::CoreClient;
    use bank::core_rpc::movements::{CallerKind, MovementCommand, MovementKind, MovementReason};

    let core = CoreClient::new(format!("http://{rpc}"), RPC_TOKEN).unwrap();
    let first = movement_fixture(client, generator, public).await;
    let second = movement_fixture(client, generator, public).await;
    let dt = now.format("%Y%m%d%H%M%S").to_string();
    let stats = telemetry::RequestStats::default();
    let domain = "insurance";
    let caller_id = common::new_id();
    let caller = caller_id.as_str();
    let provisioned = bank::core_rpc::product_token(SIGNING_KEY, domain, caller);
    let command =
        |kind, reason, amount, source: Option<&String>, target: Option<&String>| MovementCommand {
            ctx: serde_json::from_value(
                json!({"request_id":common::new_id(),"listener":"PUBLIC","human":false}),
            )
            .unwrap(),
            now,
            kind,
            reason,
            amount,
            source_account_no: source.cloned(),
            target_account_no: target.cloned(),
            product_domain: domain.into(),
            product_ref: "contract-1".into(),
            idempotency_key: common::new_id(),
            caller_kind: CallerKind::ProductService,
            caller_id: caller.into(),
            print_content: None,
        };
    let mut credit = command(
        MovementKind::Credit,
        MovementReason::LoanDisbursement,
        500,
        None,
        Some(&first.0),
    );
    credit.idempotency_key = ".".into();
    let posted = core
        .post_movement(&credit.ctx.request_id, &stats, &credit, &provisioned)
        .await
        .unwrap();
    assert!(!posted.replayed);
    let snapshot = serde_json::to_value(&posted.record).unwrap();
    assert_eq!(snapshot["status"], "DONE");
    assert!(snapshot["transfer_id"].is_i64());
    assert_eq!(snapshot["version"], 1);
    assert_eq!(snapshot["balances_after"][&first.0], 2_000_500);
    assert_eq!(
        movement_balance(client, public, &first, &dt).await,
        2_000_500
    );
    credit.ctx.request_id = common::new_id();
    let replay = core
        .post_movement(&credit.ctx.request_id, &stats, &credit, &provisioned)
        .await
        .unwrap();
    assert!(replay.replayed);
    assert_eq!(serde_json::to_value(replay.record).unwrap(), snapshot);
    credit.ctx.request_id = common::new_id();
    credit.amount += 1;
    assert!(
        core.post_movement(&credit.ctx.request_id, &stats, &credit, &provisioned)
            .await
            .is_err()
    );
    let endpoint = format!("http://{rpc}/core/v1/movements");
    let foreign = bank::core_rpc::product_token(SIGNING_KEY, "extended_loan", "loan-svc");
    for token in [
        None,
        Some(foreign.clone()),
        Some(RPC_TOKEN.to_owned()),
        Some(bank::core_rpc::product_token(RPC_TOKEN, domain, caller)),
    ] {
        let mut post = client.post(&endpoint).json(&json!({"command": &credit}));
        let mut get = client.get(format!("{endpoint}/_")).query(&[
            ("dot_key", "."),
            ("product_domain", domain),
            ("caller_id", caller),
        ]);
        if let Some(token) = token {
            post = post.header("x-core-product-token", &token);
            get = get.header("x-core-product-token", &token);
        }
        for request in [post, get] {
            assert_eq!(
                request
                    .header("x-core-token", RPC_TOKEN)
                    .send()
                    .await
                    .unwrap()
                    .status(),
                StatusCode::FORBIDDEN
            );
        }
    }
    let conflict = client
        .post(&endpoint)
        .header("x-core-product-token", &provisioned)
        .header("x-core-token", RPC_TOKEN)
        .json(&json!({"command": &credit}))
        .send()
        .await
        .unwrap();
    assert_eq!(conflict.status(), StatusCode::CONFLICT);
    assert_eq!(
        movement_balance(client, public, &first, &dt).await,
        2_000_500
    );
    let debit = command(
        MovementKind::Debit,
        MovementReason::InsurancePremium,
        200,
        Some(&first.0),
        None,
    );
    core.post_movement(&debit.ctx.request_id, &stats, &debit, &provisioned)
        .await
        .unwrap();
    assert_eq!(
        movement_balance(client, public, &first, &dt).await,
        2_000_300
    );
    let transfer = command(
        MovementKind::Transfer,
        MovementReason::ProductFee,
        300,
        Some(&first.0),
        Some(&second.0),
    );
    core.post_movement(&transfer.ctx.request_id, &stats, &transfer, &provisioned)
        .await
        .unwrap();
    assert_eq!(
        movement_balance(client, public, &second, &dt).await,
        2_000_300
    );
    assert_eq!(
        movement_balance(client, public, &first, &dt).await,
        2_000_000
    );
    let insufficient = command(
        MovementKind::Debit,
        MovementReason::InsurancePremium,
        2_000_001,
        Some(&first.0),
        None,
    );
    let rejected = serde_json::to_value(
        core.post_movement(
            &insufficient.ctx.request_id,
            &stats,
            &insufficient,
            &provisioned,
        )
        .await
        .unwrap()
        .record,
    )
    .unwrap();
    assert_eq!(rejected["status"], "REJECTED");
    assert_eq!(rejected["rejection_reason"], "INSUFFICIENT_BALANCE");
    assert!(rejected["transfer_id"].is_null());
    assert_eq!(
        movement_balance(client, public, &first, &dt).await,
        2_000_000
    );
    for (key, expected) in [
        (&credit.idempotency_key, snapshot),
        (&insufficient.idempotency_key, rejected),
    ] {
        let stored = core
            .get_movement(&common::new_id(), &stats, domain, caller, key, &provisioned)
            .await
            .unwrap()
            .unwrap();
        assert_eq!(serde_json::to_value(stored).unwrap(), expected);
    }
    let db = Db::connect(&DbConfig::from_env().expect("config")).expect("connect");
    for subtype in ["TERM", "LOAN"] {
        let restricted = movement_fixture(client, generator, public).await;
        let account_no = restricted.0.clone();
        db.run(move |s| {
            s.execute(
                &bank::shared::db::SqlStmt {
                    name: "test.movement_subtype",
                    sql: "UPDATE account SET subtype = :1 WHERE account_no = :2",
                },
                &[&subtype, &account_no],
            )?;
            s.commit()
        })
        .await
        .unwrap();
        for (kind, reason, source, target) in [
            (
                MovementKind::Debit,
                MovementReason::ProductFee,
                Some(&restricted.0),
                None,
            ),
            (
                MovementKind::Credit,
                MovementReason::ProductRefund,
                None,
                Some(&restricted.0),
            ),
            (
                MovementKind::Transfer,
                MovementReason::ProductFee,
                Some(&restricted.0),
                Some(&first.0),
            ),
            (
                MovementKind::Transfer,
                MovementReason::ProductRefund,
                Some(&first.0),
                Some(&restricted.0),
            ),
        ] {
            let numbers = [restricted.0.clone(), first.0.clone()];
            let balances =
                |numbers: [String; 2]| {
                    let db = db.clone();
                    async move {
                        db.run(move |s| {
                            numbers
                                .iter()
                                .map(|number| {
                                    s.query_opt::<i64>(&bank::shared::db::SqlStmt {
                                name: "test.movement_balance",
                                sql: "SELECT balance FROM account WHERE account_no = :1",
                            }, &[number]).map(|balance| balance.expect("account"))
                                })
                                .collect::<Result<Vec<_>, _>>()
                        })
                        .await
                        .unwrap()
                    }
                };
            let before = balances(numbers.clone()).await;
            let mut request = command(kind, reason, 10, source, target);
            let response = core
                .post_movement(&request.ctx.request_id, &stats, &request, &provisioned)
                .await
                .unwrap();
            let record = response.record;
            let payload = serde_json::to_value(&record).unwrap();
            assert_eq!(payload["status"], "REJECTED");
            assert_eq!(payload["rejection_reason"], "ACCOUNT_SUBTYPE_NOT_ALLOWED");
            assert!(record.transfer_id.is_none());
            assert!(!response.replayed);
            request.ctx.request_id = common::new_id();
            let replay = core
                .post_movement(&request.ctx.request_id, &stats, &request, &provisioned)
                .await
                .unwrap();
            assert!(replay.replayed);
            assert_eq!(replay.record, record);
            assert_eq!(
                core.get_movement(
                    &common::new_id(),
                    &stats,
                    domain,
                    caller,
                    &request.idempotency_key,
                    &provisioned
                )
                .await
                .unwrap(),
                Some(record)
            );
            assert_eq!(balances(numbers).await, before);
        }
    }
    let mut foreign_command = insufficient.clone();
    foreign_command.ctx.request_id = common::new_id();
    foreign_command.idempotency_key = common::new_id();
    foreign_command.product_domain = "extended_loan".into();
    foreign_command.caller_id = "loan-svc".into();
    core.post_movement(
        &foreign_command.ctx.request_id,
        &stats,
        &foreign_command,
        &foreign,
    )
    .await
    .unwrap();
    assert!(
        core.get_movement(
            &common::new_id(),
            &stats,
            domain,
            caller,
            &foreign_command.idempotency_key,
            &provisioned
        )
        .await
        .unwrap()
        .is_none()
    );
    let foreign_lookup = |key: &str| {
        client
            .get(format!("{endpoint}/{key}"))
            .query(&[
                ("product_domain", "extended_loan"),
                ("caller_id", "loan-svc"),
            ])
            .header("x-core-token", RPC_TOKEN)
    };
    assert_eq!(
        foreign_lookup(&foreign_command.idempotency_key)
            .header("x-core-product-token", &provisioned)
            .send()
            .await
            .unwrap()
            .status(),
        StatusCode::FORBIDDEN
    );
    assert_eq!(
        foreign_lookup("_")
            .query(&[("dot_key", ".")])
            .header("x-core-product-token", &foreign)
            .send()
            .await
            .unwrap()
            .status(),
        StatusCode::NOT_FOUND
    );
    for (domain, caller) in [("other", caller), (domain, "other")] {
        assert!(
            core.get_movement(
                &common::new_id(),
                &stats,
                domain,
                caller,
                &credit.idempotency_key,
                &bank::core_rpc::product_token(SIGNING_KEY, domain, caller)
            )
            .await
            .unwrap()
            .is_none()
        );
    }
}

async fn channel_token(client: &reqwest::Client, generator: &str, scope: &str) -> String {
    let id = format!("process_{}", common::new_id());
    let secret = "synthetic-channel-test-secret";
    success(
        client
            .post(format!("{generator}/internal/v1/seed/counterparty_clients"))
            .header("x-sim-token", "sim-test")
            .header("x-internal-token", "internal-test")
            .json(
                &json!({"counterparty_clients": [{"client_id": id, "client_secret": secret,
            "institution_code": "901", "scope": scope}]}),
            ),
    )
    .await;
    let response = success(
        client
            .post(format!("{generator}/oauth/2.0/token"))
            .header("x-sim-token", "sim-test")
            .header("x-internal-token", "internal-test")
            .header("content-type", "application/x-www-form-urlencoded")
            .body(format!(
                "client_id={id}&client_secret={secret}&scope={scope}&grant_type=client_credentials"
            )),
    )
    .await;
    response["access_token"].as_str().unwrap().to_owned()
}

async fn recording_proxy(
    client: reqwest::Client,
    upstream: String,
) -> (
    std::net::SocketAddr,
    tokio::sync::mpsc::UnboundedReceiver<String>,
    tokio::task::JoinHandle<()>,
) {
    let proxy = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let proxy_addr = proxy.local_addr().unwrap();
    let (record, recorded) = tokio::sync::mpsc::unbounded_channel();
    let proxy_app = Router::new().fallback(move |request: Request<Body>| {
        let client = client.clone();
        let url = format!("{upstream}{}", request.uri());
        let record = record.clone();
        async move {
            let (parts, body) = request.into_parts();
            assert!(!parts.headers.contains_key("x-sim-token"));
            assert!(!parts.headers.contains_key("x-internal-token"));
            let body = body.collect().await.unwrap().to_bytes();
            let response = client
                .request(parts.method, url)
                .headers(parts.headers)
                .body(body)
                .send()
                .await
                .map_err(|_| StatusCode::BAD_GATEWAY)?;
            if response.status().is_success() {
                record.send(parts.uri.path().to_owned()).unwrap();
            }
            Ok::<_, StatusCode>((
                response.status(),
                response
                    .bytes()
                    .await
                    .map_err(|_| StatusCode::BAD_GATEWAY)?,
            ))
        }
    });
    let proxy_task = tokio::spawn(async move { axum::serve(proxy, proxy_app).await.unwrap() });
    (proxy_addr, recorded, proxy_task)
}

#[tokio::test]
async fn core_and_service_processes_run_end_to_end() {
    let listeners =
        std::array::from_fn::<_, 4, _>(|_| std::net::TcpListener::bind("127.0.0.1:0").unwrap());
    let [rpc, core_metrics, public, service_metrics] = listeners
        .each_ref()
        .map(|l| l.local_addr().unwrap().to_string());
    drop(listeners);
    let core_logs = LogDir::new();
    let service_logs = LogDir::new();
    let core = ChildGuard(
        bank_command("core", &core_logs)
            .env("SALTATION_CORE_PRODUCT_SIGNING_KEY", SIGNING_KEY)
            .env("SALTATION_CORE_RPC_ADDR", &rpc)
            .env("SALTATION_METRICS_ADDR", &core_metrics)
            .spawn()
            .unwrap(),
    );
    let client = reqwest::Client::builder()
        .timeout(Duration::from_secs(20))
        .build()
        .unwrap();
    let health = format!("http://{rpc}/core/v1/healthz");
    wait_for_ok(client.get(&health).header("x-core-token", RPC_TOKEN)).await;
    assert_eq!(
        client.get(&health).send().await.unwrap().status(),
        StatusCode::UNAUTHORIZED
    );
    let (proxy_addr, mut recorded, proxy_task) =
        recording_proxy(client.clone(), format!("http://{rpc}")).await;
    let service = ChildGuard(
        bank_command("service", &service_logs)
            .env("SALTATION_CORE_PRODUCT_SIGNING_KEY", SIGNING_KEY)
            .env("SALTATION_CORE_RPC_URL", format!("http://{proxy_addr}"))
            .env("SALTATION_PUBLIC_ADDR", &public)
            .env("SALTATION_SIM_TOKEN", "sim-test")
            .env("SALTATION_INTERNAL_TOKEN", "internal-test")
            .env("SALTATION_METRICS_ADDR", service_metrics)
            .spawn()
            .unwrap(),
    );
    let public = format!("http://{public}");
    let generator = public.clone();
    let ready = format!("{public}/readyz");
    wait_for_ok(client.get(&ready)).await;
    assert_eq!(
        client
            .get(format!("{public}/healthz"))
            .send()
            .await
            .unwrap()
            .status(),
        StatusCode::OK
    );
    assert_eq!(
        client
            .get(format!("{public}/core/v1/healthz"))
            .header("x-core-token", RPC_TOKEN)
            .send()
            .await
            .unwrap()
            .status(),
        StatusCode::NOT_FOUND
    );
    let (product_phone, product_account, product_fin) = seed(&client, &generator).await;
    let product_login =
        success(client.post(format!("{public}/v2.0/ext/auth/login")).json(
            &json!({"phone":product_phone,"password":"pw-payees","device_id":"product-smoke"}),
        ))
        .await;
    let product_token = product_login["access_token"].as_str().unwrap();
    let plan = success(
        client
            .post(format!("{public}/savings/v1/plans"))
            .bearer_auth(product_token)
            .json(&json!({
                "idempotency_key": common::new_id(),
                "linked_account_no": product_account,
                "monthly_amount": 50_000,
                "term_months": 6
            })),
    )
    .await;
    let plan_no = plan["plan_no"].as_str().unwrap();
    let contribution = success(
        client
            .post(format!("{public}/savings/v1/plans/{plan_no}/contribute"))
            .bearer_auth(product_token)
            .json(&json!({"idempotency_key": common::new_id()})),
    )
    .await;
    assert_eq!(contribution["total_paid_amount"], 100_000);
    let product_clock = success(
        client
            .get(format!("{generator}/internal/v1/clock"))
            .header("x-sim-token", "sim-test")
            .header("x-internal-token", "internal-test"),
    )
    .await;
    let product_dt =
        chrono::DateTime::parse_from_rfc3339(product_clock["business_time"].as_str().unwrap())
            .unwrap()
            .format("%Y%m%d%H%M%S")
            .to_string();
    assert_eq!(
        success(
            client
                .get(format!(
                    "{public}/v2.0/account/balance/fin_num?bank_tran_id={}&fintech_use_num={product_fin}&tran_dtime={product_dt}",
                    common::bank_tran_id()
                ))
                .bearer_auth(product_token)
        )
        .await["balance_amt"],
        "1900000"
    );
    let mut saw_product_movement = false;
    while let Ok(path) = recorded.try_recv() {
        if path == "/core/v1/movements" {
            saw_product_movement = true;
        }
    }
    assert!(
        saw_product_movement,
        "signed product movement must traverse Core RPC"
    );
    let (phone, account, fin) = seed(&client, &generator).await;
    let (_, recipient, _) = seed(&client, &generator).await;
    let login = success(
        client
            .post(format!("{public}/v2.0/ext/auth/login"))
            .json(&json!({"phone":phone,"password":"pw-payees","device_id":"process-test"})),
    )
    .await;
    let token = login["access_token"].as_str().unwrap();
    let get = |path: &str| client.get(format!("{public}{path}")).bearer_auth(token);
    let post = |path: &str, body: Value| {
        client
            .post(format!("{public}{path}"))
            .bearer_auth(token)
            .json(&body)
    };
    let clock = success(
        client
            .get(format!("{generator}/internal/v1/clock"))
            .header("x-sim-token", "sim-test")
            .header("x-internal-token", "internal-test"),
    )
    .await;
    let now =
        chrono::DateTime::parse_from_rfc3339(clock["business_time"].as_str().unwrap()).unwrap();
    let dt = now.format("%Y%m%d%H%M%S").to_string();
    product_movements(&client, &rpc, &public, &generator, now).await;
    let day = now.format("%Y%m%d");
    for path in ["/v2.0/user/me", "/v2.0/account/list"] {
        assert_eq!(
            success(get(path)).await["res_list"][0]["fintech_use_num"],
            fin
        );
    }
    let query = || {
        format!(
            "bank_tran_id={}&fintech_use_num={fin}&tran_dtime={dt}",
            common::bank_tran_id()
        )
    };
    let generator_post = |path: &str, body: Value| {
        client
            .post(format!("{generator}{path}"))
            .header("x-sim-token", "sim-test")
            .header("x-internal-token", "internal-test")
            .json(&body)
    };
    let terminal = format!("T{}", common::unique_digits(15));
    let provisioned = success(generator_post(
        "/internal/v1/seed/atm_terminals",
        json!({"atm_terminals": [{"terminal_id": terminal, "region": "KR-11", "location": "서울",
            "latitude": "37.566500", "longitude": "126.978000"}]}),
    ))
    .await;
    let credential = provisioned["credentials"][terminal.as_str()]
        .as_str()
        .unwrap();
    let atm_post = |path: &str, body: Value| {
        client
            .post(format!("{public}{path}"))
            .header("x-atm-terminal-token", credential)
            .json(&body)
    };
    let session = success(atm_post(
        "/atm/v1/session",
        json!({"terminal_id": terminal, "account_no": account, "pin": common::TEST_ATM_PIN}),
    ))
    .await;
    let atm = session["atm_session_token"].as_str().unwrap();
    let balance = || {
        client
            .get(format!("{public}/atm/v1/balance"))
            .header("x-atm-terminal-token", credential)
            .bearer_auth(atm)
    };
    let request_id = common::new_id();
    let response = balance()
        .header("x-request-id", &request_id)
        .send()
        .await
        .unwrap();
    assert_eq!(response.status(), StatusCode::OK);
    assert_eq!(
        response.json::<Value>().await.unwrap()["balance"],
        "2000000"
    );
    let completion = client
        .post(format!("http://{rpc}/core/v1/requests/completed"))
        .header("x-core-token", RPC_TOKEN)
        .json(&json!({"request_id": request_id}))
        .send()
        .await
        .unwrap()
        .error_for_status()
        .unwrap()
        .json::<Value>()
        .await
        .unwrap();
    assert_eq!(completion["committed"], true);
    for (op, amount, expected) in [
        ("deposit", "500", "2000500"),
        ("withdraw", "200", "2000300"),
    ] {
        let cash = success(
            atm_post(
                &format!("/atm/v1/cash/{op}"),
                json!({"idempotency_key": common::unique_digits(20), "amount": amount}),
            )
            .bearer_auth(atm),
        )
        .await;
        assert_eq!(cash["balance_after"], expected);
    }
    success(
        client
            .post(format!("{public}/atm/v1/session/end"))
            .header("x-atm-terminal-token", credential)
            .bearer_auth(atm),
    )
    .await;
    let card = success(generator_post(
        "/internal/v1/seed/cards",
        json!({"cards": [{"account_no": account, "status": "ACTIVE"}]}),
    ))
    .await;
    let card_token = channel_token(&client, &generator, "card").await;
    let payment = success(
        generator_post(
            common::card_network::ENDPOINT,
            common::card_network::message(
                card["cards"][0]["card_no"].as_str().unwrap(),
                &common::new_id(),
                "100",
            ),
        )
        .bearer_auth(card_token),
    )
    .await;
    assert_eq!(payment["approved"], true);
    let sender = format!("94{}", common::unique_digits(10));
    success(generator_post(
        "/internal/v1/seed/counterparties",
        json!({"counterparties": [{"counterparty_type": "INDIVIDUAL", "institution_code": "901",
            "account_no": sender, "name": "외부수취인"}]}),
    ))
    .await;
    let inbound_token = channel_token(&client, &generator, "oob").await;
    let inbound = success(
        generator_post(
            "/v2.0/transfer/deposit/fin_num",
            json!({"cntr_account_type": "N", "cntr_account_num": sender, "wd_print_content": "송금",
            "name_check_option": "off", "tran_dtime": dt, "req_cnt": "1", "req_list": [{
                "tran_no": "1", "bank_tran_id": common::bank_tran_id(), "fintech_use_num": fin,
                "print_content": "입금", "tran_amt": "123", "req_client_name": "외부수취인",
                "transfer_purpose": "TR"}]}),
        )
        .bearer_auth(inbound_token),
    )
    .await;
    assert_eq!(inbound["res_list"][0]["bank_rsp_code"], "000");
    assert_eq!(
        success(get(&format!("/v2.0/account/balance/fin_num?{}", query()))).await["balance_amt"],
        "2000323"
    );
    let mut channel_paths = Vec::new();
    while let Ok(path) = recorded.try_recv() {
        if path.starts_with("/core/v1/atm/")
            || path.starts_with("/core/v1/cards/")
            || path.starts_with("/core/v1/inbound/")
        {
            channel_paths.push(path);
        }
    }
    assert_eq!(
        channel_paths,
        [
            "/core/v1/atm/balance",
            "/core/v1/atm/cash",
            "/core/v1/atm/cash",
            "/core/v1/cards/payments",
            "/core/v1/inbound/deposits"
        ]
    );
    success(post(
        "/v2.0/ext/payees",
        json!({"bank_code_std":"998","account_num":recipient}),
    ))
    .await;
    let id = common::bank_tran_id();
    let transfer = |id: &str| {
        post(
            "/v2.0/transfer/withdraw/fin_num",
            json!({"bank_tran_id":id,"tran_dtime":dt,"fintech_use_num":fin,"tran_amt":"1000","transfer_purpose":"TR","recv_client_name":"김수취","recv_client_bank_code":"998","recv_client_account_num":recipient}),
        )
    };
    success(transfer(&id)).await;
    let result = success(post(
        "/v2.0/transfer/result",
        json!({"req_list":[{"tran_no":"1","org_bank_tran_id":id}]}),
    ))
    .await;
    assert_eq!(result["res_list"][0]["bank_rsp_code"], "000");
    let history=success(get(&format!("/v2.0/account/transaction_list/fin_num?{}&inquiry_type=A&inquiry_base=D&from_date={day}&to_date={day}&sort_order=D",query()))).await;
    assert!(!history["res_list"].as_array().unwrap().is_empty());
    let deposit=success(post("/v2.0/ext/deposits",json!({"bank_tran_id":common::bank_tran_id(),"fintech_use_num":fin,"terms_id":"2","tran_amt":"100000","tran_dtime":dt}))).await;
    let id = deposit["deposit_id"].as_str().unwrap();
    let closed = success(post(
        &format!("/v2.0/ext/deposits/{id}/close"),
        json!({"bank_tran_id":common::bank_tran_id(),"tran_dtime":dt}),
    ))
    .await;
    assert_eq!(closed["close_type"], "EARLY");
    let loan=success(post("/v2.0/ext/loans",json!({"bank_tran_id":common::bank_tran_id(),"fintech_use_num":fin,"terms_id":"5","tran_amt":"1000000","tran_dtime":dt}))).await;
    let id = loan["loan_id"].as_str().unwrap();
    let repaid = success(post(
        &format!("/v2.0/ext/loans/{id}/repay"),
        json!({"bank_tran_id":common::bank_tran_id(),"tran_amt":"1000000","tran_dtime":dt}),
    ))
    .await;
    assert_eq!(repaid["balance_amt"], "0");
    let metrics_client = &client;
    let core_metrics = &core_metrics;
    let metric = |prefix: &'static str| async move {
        let metrics = metrics_client
            .get(format!("http://{core_metrics}/metrics"))
            .send()
            .await
            .unwrap()
            .error_for_status()
            .unwrap()
            .text()
            .await
            .unwrap();
        metrics
            .lines()
            .find_map(|line| line.strip_prefix(prefix))
            .map(|value| value.parse::<u64>().unwrap())
    };
    let clock_state = success(
        client
            .get(format!("{generator}/internal/v1/clock"))
            .header("x-sim-token", "sim-test")
            .header("x-internal-token", "internal-test"),
    )
    .await;
    if clock_state["mode"] == "BACKFILL" {
        let before = metric("bank_daily_close_runs_total ")
            .await
            .unwrap_or_default();
        let before_bal: i64 = success(
            client
                .get(format!("{public}/v2.0/account/balance/fin_num"))
                .bearer_auth(token)
                .query(&[
                    ("bank_tran_id", common::bank_tran_id().as_str()),
                    ("fintech_use_num", fin.as_str()),
                    ("tran_dtime", dt.as_str()),
                ]),
        )
        .await["balance_amt"]
            .as_str()
            .unwrap()
            .parse()
            .unwrap();
        let concurrent = transfer(&common::bank_tran_id()).header("x-request-id", common::new_id());
        let (transfer, _) = tokio::join!(
            concurrent.send(),
            success(
                client
                    .post(format!("{generator}/internal/v1/clock/advance"))
                    .header("x-sim-token", "sim-test")
                    .header("x-internal-token", "internal-test")
                    .json(&json!({"seconds":86400})),
            )
        );
        let transfer_status = transfer.unwrap().status();
        assert!(matches!(
            transfer_status,
            StatusCode::OK | StatusCode::SERVICE_UNAVAILABLE
        ));
        let updated = success(
            client
                .get(format!("{generator}/internal/v1/clock"))
                .header("x-sim-token", "sim-test")
                .header("x-internal-token", "internal-test"),
        )
        .await;
        let updated =
            chrono::DateTime::parse_from_rfc3339(updated["business_time"].as_str().unwrap())
                .unwrap();
        assert_eq!(updated, now + chrono::Duration::days(1));
        assert_eq!(
            metric("bank_daily_close_runs_total ").await,
            Some(before + 1)
        );
        let updated_dt = updated.format("%Y%m%d%H%M%S").to_string();
        let relogin = success(
            client
                .post(format!("{public}/v2.0/ext/auth/login"))
                .json(&json!({"phone":phone,"password":"pw-payees","device_id":"process-test"})),
        )
        .await;
        let fresh_token = relogin["access_token"].as_str().unwrap();
        let after_bal: i64 = success(
            client
                .get(format!("{public}/v2.0/account/balance/fin_num"))
                .bearer_auth(fresh_token)
                .query(&[
                    ("bank_tran_id", common::bank_tran_id().as_str()),
                    ("fintech_use_num", fin.as_str()),
                    ("tran_dtime", updated_dt.as_str()),
                ]),
        )
        .await["balance_amt"]
            .as_str()
            .unwrap()
            .parse()
            .unwrap();
        let expected_bal = if transfer_status == StatusCode::OK {
            before_bal - 1000
        } else {
            before_bal
        };
        assert_eq!(after_bal, expected_bal);
        let stale = client
            .post(format!("http://{rpc}/core/v1/transfers/execute"))
            .header("x-core-token", RPC_TOKEN)
            .json(&json!({"command": {
                "now": updated - chrono::Duration::days(1), "bank_tran_id": common::bank_tran_id(),
                "fintech_use_num": fin, "tran_amt_width": 4, "wd_print_content": "",
                "dps_print_content": "", "recv_client_bank_code": "998",
                "recv_client_account_num": recipient, "amount": 1000, "daily_limit": 1000000,
                "hash": "stale", "customer_id": 1, "customer_no": "1", "session_id": "stale",
                "ctx": {"request_id": common::new_id(), "listener": "PUBLIC", "human": true}
            }}))
            .send()
            .await
            .unwrap();
        assert_eq!(stale.status(), StatusCode::SERVICE_UNAVAILABLE);
    } else {
        let response = client
            .post(format!("{generator}/internal/v1/clock/advance"))
            .header("x-sim-token", "sim-test")
            .header("x-internal-token", "internal-test")
            .header("x-request-id", common::new_id())
            .json(&json!({"seconds":86400}))
            .send()
            .await
            .unwrap();
        assert_eq!(response.status(), StatusCode::BAD_REQUEST);
        let body: Value = response.json().await.unwrap();
        assert_eq!(body["rsp_code"], "A0002", "{body}");
    }
    drop(core);
    let response = client.get(ready).send().await.unwrap();
    assert_eq!(response.status(), StatusCode::SERVICE_UNAVAILABLE);
    assert_eq!(
        response.json::<Value>().await.unwrap(),
        json!({"status":"not_ready","oracle":"ok","core":"unavailable"})
    );
    drop(service);
    proxy_task.abort();
}

async fn wait_for_response(request: reqwest::RequestBuilder) -> reqwest::Response {
    tokio::time::timeout(Duration::from_secs(30), async {
        loop {
            if let Ok(response) = request.try_clone().unwrap().send().await {
                return response;
            }
            tokio::time::sleep(Duration::from_millis(100)).await;
        }
    })
    .await
    .expect("listener response")
}

#[tokio::test]
async fn split_role_readiness_requires_product_signing_key() {
    let listeners =
        std::array::from_fn::<_, 6, _>(|_| std::net::TcpListener::bind("127.0.0.1:0").unwrap());
    let [
        bad_rpc,
        bad_core_metrics,
        good_rpc,
        good_core_metrics,
        bad_public,
        bad_service_metrics,
    ] = listeners
        .each_ref()
        .map(|l| l.local_addr().unwrap().to_string());
    drop(listeners);
    let client = reqwest::Client::builder()
        .timeout(Duration::from_secs(20))
        .build()
        .unwrap();

    let bad_core_logs = LogDir::new();
    let bad_core = ChildGuard(
        bank_command("core", &bad_core_logs)
            .env("SALTATION_CORE_RPC_ADDR", &bad_rpc)
            .env("SALTATION_METRICS_ADDR", &bad_core_metrics)
            .spawn()
            .unwrap(),
    );
    let core_resp = wait_for_response(
        client
            .get(format!("http://{bad_rpc}/core/v1/healthz"))
            .header("x-core-token", RPC_TOKEN),
    )
    .await;
    assert_eq!(core_resp.status(), StatusCode::SERVICE_UNAVAILABLE);
    assert_eq!(
        core_resp.json::<Value>().await.unwrap(),
        json!({"ok": false, "product_signing_key": "missing"})
    );
    drop(bad_core);

    let good_core_logs = LogDir::new();
    let good_core = ChildGuard(
        bank_command("core", &good_core_logs)
            .env("SALTATION_CORE_PRODUCT_SIGNING_KEY", SIGNING_KEY)
            .env("SALTATION_CORE_RPC_ADDR", &good_rpc)
            .env("SALTATION_METRICS_ADDR", &good_core_metrics)
            .spawn()
            .unwrap(),
    );
    wait_for_ok(
        client
            .get(format!("http://{good_rpc}/core/v1/healthz"))
            .header("x-core-token", RPC_TOKEN),
    )
    .await;

    let bad_service_logs = LogDir::new();
    let bad_service = ChildGuard(
        bank_command("service", &bad_service_logs)
            .env("SALTATION_CORE_RPC_URL", format!("http://{good_rpc}"))
            .env("SALTATION_PUBLIC_ADDR", &bad_public)
            .env("SALTATION_METRICS_ADDR", &bad_service_metrics)
            .spawn()
            .unwrap(),
    );
    let service_resp = wait_for_response(client.get(format!("http://{bad_public}/readyz"))).await;
    assert_eq!(service_resp.status(), StatusCode::SERVICE_UNAVAILABLE);
    assert_eq!(
        service_resp.json::<Value>().await.unwrap(),
        json!({
            "status": "not_ready",
            "oracle": "ok",
            "core": "unavailable"
        })
    );
    drop(bad_service);
    for (key, expected) in [
        (" ", StatusCode::SERVICE_UNAVAILABLE),
        ("wrong-key", StatusCode::SERVICE_UNAVAILABLE),
        (SIGNING_KEY, StatusCode::OK),
    ] {
        let logs = LogDir::new();
        let service = ChildGuard(
            bank_command("service", &logs)
                .env("SALTATION_CORE_PRODUCT_SIGNING_KEY", key)
                .env("SALTATION_CORE_RPC_URL", format!("http://{good_rpc}"))
                .env("SALTATION_PUBLIC_ADDR", &bad_public)
                .env("SALTATION_METRICS_ADDR", &bad_service_metrics)
                .spawn()
                .unwrap(),
        );
        let response = wait_for_response(client.get(format!("http://{bad_public}/readyz"))).await;
        assert_eq!(response.status(), expected);
        drop(service);
    }
    drop(good_core);
}

#[tokio::test]
async fn core_readiness_probes_database_and_authenticates_challenge() {
    let state = state().await;
    let core_state = bank_core::core_rpc::CoreState {
        db: state.db.clone(),
        clock: state.clock.clone(),
        core_rpc_token: Some(RPC_TOKEN.into()),
    };
    let nonce = "a".repeat(64);
    for key in [
        None,
        Some(""),
        Some(" "),
        Some("wrong-key"),
        Some(SIGNING_KEY),
    ] {
        let router = bank_core::core_rpc::router_with_signing_key(key.map(str::to_owned))
            .with_state(core_state.clone());
        let proof = bank_common::core_rpc::readiness_proof(SIGNING_KEY, &nonce, false);
        let response = router
            .oneshot(
                Request::get(format!("/core/v1/healthz?nonce={nonce}&proof={proof}"))
                    .header("x-core-token", RPC_TOKEN)
                    .body(Body::empty())
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(
            response.status(),
            if key == Some(SIGNING_KEY) {
                StatusCode::OK
            } else {
                StatusCode::SERVICE_UNAVAILABLE
            }
        );
    }
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let core_url = format!("http://{}", listener.local_addr().unwrap());
    let live_core = bank_core::core_rpc::router_with_signing_key(Some(SIGNING_KEY.into()))
        .with_state(core_state.clone());
    let server = tokio::spawn(async move { axum::serve(listener, live_core).await.unwrap() });
    let listeners =
        std::array::from_fn::<_, 2, _>(|_| std::net::TcpListener::bind("127.0.0.1:0").unwrap());
    let [public, metrics] = listeners
        .each_ref()
        .map(|listener| listener.local_addr().unwrap().to_string());
    drop(listeners);
    let logs = LogDir::new();
    let service = ChildGuard(
        bank_command("service", &logs)
            .env("SALTATION_CORE_PRODUCT_SIGNING_KEY", SIGNING_KEY)
            .env("SALTATION_CORE_RPC_URL", &core_url)
            .env("SALTATION_PUBLIC_ADDR", &public)
            .env("SALTATION_METRICS_ADDR", &metrics)
            .spawn()
            .unwrap(),
    );
    let client = reqwest::Client::builder()
        .timeout(Duration::from_secs(20))
        .build()
        .unwrap();
    let ready_url = format!("http://{public}/readyz");
    wait_for_ok(client.get(&ready_url)).await;
    state.db.close().unwrap();
    let response = client.get(&ready_url).send().await.unwrap();
    assert_eq!(response.status(), StatusCode::SERVICE_UNAVAILABLE);
    assert_eq!(
        response.json::<Value>().await.unwrap(),
        json!({"status": "not_ready", "oracle": "ok", "core": "unavailable"})
    );
    drop(service);
    server.abort();
    let router = bank_core::core_rpc::router_with_signing_key(Some(SIGNING_KEY.into()))
        .with_state(core_state);
    let response = router
        .oneshot(
            Request::get("/core/v1/healthz")
                .header("x-core-token", RPC_TOKEN)
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(response.status(), StatusCode::SERVICE_UNAVAILABLE);
    let body = response.into_body().collect().await.unwrap().to_bytes();
    assert_eq!(
        serde_json::from_slice::<Value>(&body).unwrap()["oracle"],
        "unavailable"
    );
}
