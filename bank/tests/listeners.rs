//! Step 4 proof: listener separation and the response envelope.
//! - `/internal` exists on the generator listener and is 404 on the public one
//! - `/metrics` exists only on the metrics listener
//! - every response echoes the request ID; envelopes carry it too
//!
//! Simulated-context trust per listener is unit-tested in `shared::context`.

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
        core_client: None,
        core_rpc_token: None,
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
    let public = app::public_router(state.clone());
    let generator = app::generator_router(state);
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

    let (status, header, _) = get(&public, "/internal/v1/clock", None).await;
    assert_eq!(
        status,
        StatusCode::NOT_FOUND,
        "internal routes are absent on the public listener"
    );
    assert!(
        header.is_some(),
        "a generated request ID is echoed even on 404"
    );

    let (status, _, _) = get(&public, "/internal/v1/sms/01000000000", None).await;
    assert_eq!(status, StatusCode::NOT_FOUND);

    for path in ["/oauth/2.0/token", "/v2.0/transfer/deposit/fin_num"] {
        let res = public
            .clone()
            .oneshot(Request::post(path).body(Body::empty()).expect("request"))
            .await
            .expect("response");
        assert_eq!(
            res.status(),
            StatusCode::NOT_FOUND,
            "{path} is generator only"
        );
    }

    for (router, expected) in [
        (&public, StatusCode::NOT_FOUND),
        (&generator, StatusCode::BAD_REQUEST),
    ] {
        let res = router
            .clone()
            .oneshot(
                Request::post("/atm/v1/session")
                    .header("content-type", "application/json")
                    .body(Body::from("{} "))
                    .expect("request"),
            )
            .await
            .expect("response");
        assert_eq!(res.status(), expected, "ATM listener separation");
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

const RPC_TOKEN: &str = "process-split-secret";

fn bank_command(role: &str, logs: &LogDir) -> Command {
    let mut cmd = Command::new(env!("CARGO_BIN_EXE_bank"));
    cmd.env("SALTATION_ROLE", role)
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
    success(client.post(format!("{generator}/internal/v1/seed/customers")).json(&json!({"customers":[{"customer_no":no,"phone":phone,"name":"김수취","customer_type":"INDIVIDUAL","password":"pw-payees"}]}))).await;
    let seeded = success(client.post(format!("{generator}/internal/v1/seed/accounts")).json(&json!({"accounts":[{"customer_no":no,"atm_pin":common::TEST_ATM_PIN,"account_no":account,"opening_balance":2000000}]}))).await;
    (
        phone,
        account,
        seeded["accounts"][0]["fintech_use_num"]
            .as_str()
            .unwrap()
            .into(),
    )
}

#[tokio::test]
async fn core_and_service_processes_run_end_to_end() {
    let listeners =
        std::array::from_fn::<_, 5, _>(|_| std::net::TcpListener::bind("127.0.0.1:0").unwrap());
    let [rpc, core_metrics, public, generator, service_metrics] = listeners
        .each_ref()
        .map(|l| l.local_addr().unwrap().to_string());
    drop(listeners);
    let core_logs = LogDir::new();
    let service_logs = LogDir::new();
    let core = ChildGuard(
        bank_command("core", &core_logs)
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
    let service = ChildGuard(
        bank_command("service", &service_logs)
            .env("SALTATION_CORE_RPC_URL", format!("http://{rpc}"))
            .env("SALTATION_PUBLIC_ADDR", &public)
            .env("SALTATION_GENERATOR_ADDR", &generator)
            .env("SALTATION_METRICS_ADDR", service_metrics)
            .spawn()
            .unwrap(),
    );
    let public = format!("http://{public}");
    let generator = format!("http://{generator}");
    let ready = format!("{public}/readyz");
    wait_for_ok(client.get(&ready)).await;
    let (phone, _, fin) = seed(&client, &generator).await;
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
    let clock = success(client.get(format!("{generator}/internal/v1/clock"))).await;
    let now =
        chrono::DateTime::parse_from_rfc3339(clock["business_time"].as_str().unwrap()).unwrap();
    let dt = now.format("%Y%m%d%H%M%S").to_string();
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
    success(get(&format!("/v2.0/account/balance/fin_num?{}", query()))).await;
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
    let clock_state = success(client.get(format!("{generator}/internal/v1/clock"))).await;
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
                    .json(&json!({"seconds":86400})),
            )
        );
        let transfer_status = transfer.unwrap().status();
        assert!(matches!(
            transfer_status,
            StatusCode::OK | StatusCode::SERVICE_UNAVAILABLE
        ));
        let updated = success(client.get(format!("{generator}/internal/v1/clock"))).await;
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
}
