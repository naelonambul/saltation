use std::{
    collections::{BTreeMap, HashSet},
    sync::{Arc, Mutex},
    time::{Duration, Instant},
};

use serde_json::{Value, json};
use tokio::{
    io::{AsyncReadExt, AsyncWriteExt},
    net::{TcpListener, TcpStream},
    task::JoinHandle,
};

use super::{Client, PairPicker, Window, prepare_actors, run};

struct Request {
    method: String,
    path: String,
    headers: BTreeMap<String, String>,
    body: Value,
}

async fn read_request(stream: &mut TcpStream) -> Request {
    let mut data = Vec::new();
    let (head, body_start) = loop {
        let mut chunk = [0; 4096];
        let read = stream.read(&mut chunk).await.unwrap();
        assert_ne!(read, 0);
        data.extend(&chunk[..read]);
        if let Some(index) = data.windows(4).position(|window| window == b"\r\n\r\n") {
            break (
                String::from_utf8(data[..index].to_vec()).unwrap(),
                index + 4,
            );
        }
    };
    let mut lines = head.lines();
    let mut request_line = lines.next().unwrap().split_ascii_whitespace();
    let method = request_line.next().unwrap().to_owned();
    let path = request_line.next().unwrap().to_owned();
    let headers: BTreeMap<_, _> = lines
        .map(|line| {
            let (name, value) = line.split_once(':').unwrap();
            (name.to_ascii_lowercase(), value.trim().to_owned())
        })
        .collect();
    let length = headers
        .get("content-length")
        .map_or(0, |size| size.parse::<usize>().unwrap());
    while data.len() - body_start < length {
        let mut chunk = [0; 4096];
        let read = stream.read(&mut chunk).await.unwrap();
        assert_ne!(read, 0);
        data.extend(&chunk[..read]);
    }
    let body = if length > 0 {
        serde_json::from_slice(&data[body_start..body_start + length]).unwrap()
    } else {
        Value::Null
    };
    Request {
        method,
        path,
        headers,
        body,
    }
}

struct Server(JoinHandle<()>);

impl Drop for Server {
    fn drop(&mut self) {
        self.0.abort();
    }
}

async fn serve(
    handler: impl Fn(Request) -> Option<(u16, String)> + Send + Sync + 'static,
) -> (String, Server) {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let url = format!("http://{}/root/", listener.local_addr().unwrap());
    let handler = Arc::new(handler);
    let task = tokio::spawn(async move {
        loop {
            let (mut stream, _) = listener.accept().await.unwrap();
            let handler = Arc::clone(&handler);
            tokio::spawn(async move {
                let request = read_request(&mut stream).await;
                if let Some((status, body)) = handler(request) {
                    let response = format!(
                        "HTTP/1.1 {status} Test\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
                        body.len()
                    );
                    stream.write_all(response.as_bytes()).await.unwrap();
                }
            });
        }
    });
    (url, Server(task))
}

#[derive(Default)]
struct Seen {
    ids: HashSet<String>,
    batches: Vec<(String, usize)>,
    logins: HashSet<usize>,
    transfers: usize,
    scrapes: usize,
}

async fn wait_for(description: &str, observed: impl Fn() -> bool) {
    let deadline = Instant::now() + Duration::from_secs(5);
    while !observed() {
        assert!(
            Instant::now() < deadline,
            "fixture did not observe {description}"
        );
        tokio::task::yield_now().await;
    }
}

#[tokio::test]
async fn wire_seeding_login_transfer_and_metrics_match_python_baseline() {
    let seen = Arc::new(Mutex::new(Seen::default()));
    let bank_seen = Arc::clone(&seen);
    let (bank, _bank_server) = serve(move |request| {
        let mut seen = bank_seen.lock().unwrap();
        let Request {
            method,
            path,
            headers,
            body,
        } = request;
        assert_eq!(headers["x-sim-token"], "simulation");
        assert_eq!(
            headers.get("x-internal-token").map(String::as_str),
            path.starts_with("/root/internal/v1/").then_some("internal")
        );
        if method == "POST" {
            let id = &headers["x-request-id"];
            assert_eq!(id.parse::<ulid::Ulid>().unwrap().to_string(), *id);
            assert!(seen.ids.insert(id.clone()));
        }
        let (status, response) = match path.as_str() {
            "/root/healthz" => {
                assert_eq!(method, "GET");
                (200, String::new())
            }
            "/root/internal/v1/clock" => {
                assert_eq!(method, "GET");
                (200, json!({"mode": "LIVE"}).to_string())
            }
            "/root/internal/v1/seed/customers" => {
                let batch = body["customers"].as_array().unwrap();
                let start = if seen.batches.is_empty() { 0 } else { 100 };
                for (index, customer) in batch.iter().enumerate() {
                    let index = index + start;
                    let number = 80_100_000 + index;
                    assert_eq!(
                        *customer,
                        json!({
                            "customer_no": format!("L{number}"),
                            "name": format!("부하{index:04}"),
                            "phone": format!("019{number}"),
                            "address": "서울",
                            "customer_type": "INDIVIDUAL",
                            "password": format!("LtPass!{number}"),
                        })
                    );
                }
                seen.batches.push(("customers".into(), batch.len()));
                (201, String::new())
            }
            "/root/internal/v1/seed/accounts" => {
                let batch = body["accounts"].as_array().unwrap();
                let start = if seen.batches.len() == 1 { 0 } else { 100 };
                let accounts: Vec<_> = batch
                    .iter()
                    .enumerate()
                    .rev()
                    .map(|(index, account)| {
                        let number = 80_100_000 + start + index;
                        assert_eq!(
                            *account,
                            json!({
                                "customer_no": format!("L{number}"),
                                "account_no": format!("998{number}"),
                                "atm_pin": "1234",
                                "opening_balance": 100_000_000,
                            })
                        );
                        json!({
                            "account_no": account["account_no"],
                            "fintech_use_num": format!("FIN{number}"),
                        })
                    })
                    .collect();
                seen.batches.push(("accounts".into(), batch.len()));
                (200, json!({ "accounts": accounts }).to_string())
            }
            "/root/v2.0/ext/auth/login" => {
                assert_eq!(seen.batches.len(), 4);
                let phone = body["phone"].as_str().unwrap();
                let number = phone.strip_prefix("019").unwrap().parse::<usize>().unwrap();
                let index = number - 80_100_000;
                assert!(seen.logins.insert(index));
                assert_eq!(headers["x-sim-ip"], format!("198.51.100.{}", index + 1));
                assert_eq!(headers["x-sim-region"], "KR-11");
                assert_eq!(headers["x-sim-device"], format!("lt-dev-L{number}"));
                assert_eq!(
                    body,
                    json!({
                        "phone": phone,
                        "password": format!("LtPass!{number}"),
                        "device_id": format!("lt-dev-L{number}"),
                    })
                );
                (
                    200,
                    json!({"access_token": format!("TOKEN{number}")}).to_string(),
                )
            }
            "/root/v2.0/transfer/withdraw/fin_num" => {
                seen.transfers += 1;
                let index = seen.transfers;
                let number = 80_100_000 + index;
                assert_eq!(headers["authorization"], format!("Bearer TOKEN{number}"));
                assert_eq!(headers["x-sim-ip"], format!("198.51.100.{}", index + 1));
                assert_eq!(headers["x-sim-region"], "KR-11");
                assert_eq!(headers["x-sim-device"], format!("lt-dev-L{number}"));
                let tran_id = body["bank_tran_id"].as_str().unwrap();
                let suffix = tran_id.strip_prefix("M2026LTSTGU").unwrap();
                assert_eq!(suffix.len(), 9);
                assert!(
                    suffix
                        .bytes()
                        .all(|b| b.is_ascii_digit() || b.is_ascii_uppercase())
                );
                let date = body["tran_dtime"].as_str().unwrap();
                assert_eq!(date.len(), 14);
                assert!(chrono::NaiveDateTime::parse_from_str(date, "%Y%m%d%H%M%S").is_ok());
                assert_eq!(
                    body,
                    json!({
                        "bank_tran_id": tran_id,
                        "fintech_use_num": format!("FIN{number}"),
                        "tran_amt": "100",
                        "tran_dtime": date,
                        "transfer_purpose": "TR",
                        "wd_print_content": "LOADTEST",
                        "recv_client_name": "부하0000",
                        "recv_client_bank_code": "998",
                        "recv_client_account_num": "99880100000",
                    })
                );
                match index {
                    1 => (200, json!({"rsp_code": "A0000"}).to_string()),
                    2 => (
                        422,
                        json!({"rsp_code": "A0004", "bank_rsp_code": "405"}).to_string(),
                    ),
                    3 => (
                        422,
                        json!({"rsp_code": "A0004", "bank_rsp_code": 405}).to_string(),
                    ),
                    4 => return None,
                    5 => (200, "invalid response".into()),
                    _ => panic!("unexpected transfer"),
                }
            }
            _ => panic!("unexpected bank endpoint"),
        };
        Some((status, response))
    })
    .await;

    const GAUGES: &str = "bank_db_pool_in_use 8\nbank_db_pool_capacity 8\n";
    let metrics_seen = Arc::clone(&seen);
    let (metrics, _metrics_server) = serve(move |request| {
        assert_eq!(request.method, "GET");
        assert_eq!(request.path, "/root/metrics");
        assert!(!request.headers.contains_key("x-sim-token"));
        assert!(!request.headers.contains_key("x-internal-token"));
        let mut seen = metrics_seen.lock().unwrap();
        seen.scrapes += 1;
        Some((
            200,
            format!("{GAUGES}bank_transfer_test_counter {}\n", seen.transfers),
        ))
    })
    .await;

    let client =
        Client::with_tokens(&bank, &metrics, "simulation".into(), "internal".into()).unwrap();
    assert!(client.healthz().await.unwrap());
    assert_eq!(client.clock_state().await.unwrap(), json!({"mode": "LIVE"}));
    let actors = prepare_actors(&client, 101, 191).await.unwrap();
    assert_eq!(actors.len(), 101);
    for (index, actor) in actors.iter().enumerate() {
        assert_eq!(actor.account_no, format!("998{}", 80_100_000 + index));
    }
    {
        let seen = seen.lock().unwrap();
        assert_eq!(
            seen.batches,
            [
                ("customers".to_owned(), 100),
                ("accounts".to_owned(), 100),
                ("customers".to_owned(), 1),
                ("accounts".to_owned(), 1),
            ]
        );
        assert_eq!(seen.logins.len(), 101);
    }

    let mut selector = PairPicker::new("n2", actors.len());
    tokio::time::pause();
    let workload = run(&client, &actors, "n2", 2, 2.2, &mut selector);
    let clock = async {
        wait_for("initial and periodic metrics", || {
            seen.lock().unwrap().scrapes >= 2
        })
        .await;
        for index in 1..5 {
            wait_for(&format!("transfer {index}"), || {
                seen.lock().unwrap().transfers == index
            })
            .await;
            tokio::time::advance(Duration::from_millis(501)).await;
        }
        wait_for("the last transfer and periodic metrics", || {
            let seen = seen.lock().unwrap();
            seen.transfers == 5 && seen.scrapes >= 3
        })
        .await;
        tokio::time::advance(Duration::from_millis(200)).await;
    };
    let (window, ()) = tokio::join!(workload, clock);
    let window: Window = window.unwrap();
    assert_eq!((window.missed, window.late), (0, 0));
    assert_eq!(window.expected, 5);
    assert_eq!(window.total_sent, 5);
    assert_eq!(
        window
            .dispatch
            .iter()
            .map(|(seq, _)| *seq)
            .collect::<Vec<_>>(),
        [0, 1, 2, 3, 4]
    );
    assert_eq!(
        window.status_counts,
        BTreeMap::from([(0, 1), (200, 2), (422, 2)])
    );
    assert_eq!(window.non_business_success_rate, 1.0 / 4.0);
    assert_eq!(
        window.business_rejections,
        BTreeMap::from([("405".to_owned(), 1)])
    );
    assert_eq!(
        window.metrics_before.as_deref(),
        Some(format!("{GAUGES}bank_transfer_test_counter 0\n").as_str())
    );
    assert_eq!(
        window.metrics_after.as_deref(),
        Some(format!("{GAUGES}bank_transfer_test_counter 5\n").as_str())
    );
    assert_eq!(window.metrics_error, None);
    assert!(window.pool_samples.len() >= 2);
    for &(offset, occupied, capacity) in &window.pool_samples {
        assert!((0.0..2.2).contains(&offset));
        assert_eq!((occupied, capacity), (8.0, 8.0));
    }
    assert_eq!(seen.lock().unwrap().ids.len(), 110);

    let mut latency: Vec<_> = window
        .attempts
        .iter()
        .map(|attempt| attempt.elapsed_ms)
        .collect();
    latency.sort_unstable_by(f64::total_cmp);
    assert_eq!(window.client_p50_ms, Some(latency[2]));
    assert_eq!(window.client_p95_ms, Some(latency[4]));
    assert_eq!(window.client_p99_ms, Some(latency[4]));
    let report = serde_json::to_value(&window).unwrap();
    assert_eq!(report["status_counts"], json!({"0": 1, "200": 2, "422": 2}));
    assert_eq!(report["attempts"].as_array().unwrap().len(), 5);

    for attempt in &window.attempts {
        assert_eq!(attempt.receiver, actors[0].account_no);
        assert!(seen.lock().unwrap().ids.contains(&attempt.request_id));
    }
}
