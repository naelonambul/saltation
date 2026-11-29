use std::collections::BTreeSet;

use serde::Serialize;
use serde_json::Value;

use crate::workload::Window;

use super::Server;

pub(crate) const N3_STEPS: &[u64] = &[25, 50, 100, 200];

#[derive(Serialize)]
pub(crate) struct Check {
    pub name: String,
    pub passed: bool,
    pub detail: String,
}

pub(crate) struct Verdict {
    pub scenario: &'static str,
    pub complete: bool,
    pub checks: Vec<Check>,
}

impl Verdict {
    pub(crate) fn check(&mut self, name: &str, passed: bool, detail: impl Into<String>) {
        self.checks.push(Check {
            name: name.into(),
            passed,
            detail: detail.into(),
        });
    }

    pub(crate) fn passed(&self) -> bool {
        self.complete && self.checks.iter().all(|check| check.passed)
    }

    pub(crate) fn incomplete(&mut self, name: &str, detail: impl Into<String>) {
        self.complete = false;
        self.check(name, false, detail);
    }

    pub(crate) fn oracle(&mut self, proof: &Value) -> Option<bool> {
        let mut passed = true;
        for key in [
            "daily_close_mismatches",
            "duplicate_movements",
            "f21_violations",
        ] {
            let count = proof[key].as_u64()?;
            self.check(&format!("{key} == 0"), count == 0, count.to_string());
            passed &= count == 0;
        }
        Some(passed)
    }

    fn latency(&mut self, check: &str, label: &str, value: Option<f64>, threshold: f64) {
        self.check(
            check,
            value.is_some_and(|value| value <= threshold),
            value.map_or_else(
                || format!("missing {label}"),
                |value| format!("{label}={value:.2}ms"),
            ),
        );
    }

    fn success_rate(&mut self, value: f64) {
        self.check(
            "success_rate >= 99.9%",
            value >= 0.999,
            format!("success_rate={:.3}%", value * 100.0),
        );
    }
}

fn workload_complete(window: &Window) -> bool {
    window.expected > 0
        && window.total_sent == window.expected
        && window.late == 0
        && window.missed == 0
}

fn server_complete(window: &Window, server: &Server) -> bool {
    let received = window
        .total_sent
        .saturating_sub(window.status_counts.get(&0).copied().unwrap_or(0));
    received > 0
        && received <= server.transfer_count
        && server.transfer_count <= window.total_sent
        && server.status_counts.values().sum::<usize>() == server.transfer_count
        && window.status_counts.iter().all(|(status, count)| {
            *status == 0
                || server
                    .status_counts
                    .get(status)
                    .is_some_and(|actual| actual >= count)
        })
}

pub(crate) fn evaluate(
    name: &str,
    windows: &[Window],
    servers: &[Option<Server>],
    resources: &[String],
    receiver: &str,
) -> Verdict {
    let mut verdict = Verdict {
        scenario: match name {
            "n1" => "N-1",
            "n2" => "N-2",
            _ => "N-3",
        },
        complete: true,
        checks: vec![],
    };
    let incomplete = "Complete prescribed workload and server evidence";
    if windows.is_empty() {
        verdict.incomplete(incomplete, "incomplete");
        return verdict;
    }
    let first = &windows[0];
    let server = servers[0].as_ref();
    let exact = first.target_tps == 50
        && workload_complete(first)
        && server.is_some_and(|server| server_complete(first, server));
    match name {
        "n1" => {
            verdict.latency(
                "p50 <= 50ms",
                "p50",
                server.and_then(|s| s.transfer_p50_ms),
                50.0,
            );
            verdict.latency(
                "p95 <= 300ms",
                "p95",
                server.and_then(|s| s.transfer_p95_ms),
                300.0,
            );
            verdict.latency(
                "p99 <= 1000ms",
                "p99",
                server.and_then(|s| s.transfer_p99_ms),
                1000.0,
            );
            verdict.latency(
                "row_lock_wait_p95 <= 50ms",
                "lock_p95",
                server.and_then(|s| s.lock_wait_p95_ms),
                50.0,
            );
            verdict.success_rate(first.non_business_success_rate);
            let successes = first.attempts.iter().filter(|a| a.succeeded).count();
            if !(exact
                && first.duration_seconds == 600.0
                && successes > 0
                && server.is_some_and(|s| {
                    s.lock_wait_count >= successes
                        && s.lock_wait_p95_ms.is_some()
                        && s.transfer_p50_ms.is_some()
                        && s.transfer_p95_ms.is_some()
                        && s.transfer_p99_ms.is_some()
                }))
            {
                verdict.incomplete(incomplete, "incomplete");
            }
        }
        "n2" => {
            let senders = first
                .attempts
                .iter()
                .map(|a| &a.sender)
                .collect::<BTreeSet<_>>()
                .len();
            verdict.check(
                "senders >= 200",
                senders >= 200,
                format!("senders={senders}"),
            );
            verdict.latency(
                "p95 <= 500ms",
                "p95",
                server.and_then(|s| s.transfer_p95_ms),
                500.0,
            );
            verdict.success_rate(first.non_business_success_rate);
            if !(exact
                && first.duration_seconds == 300.0
                && server.is_some_and(|s| s.transfer_p95_ms.is_some())
                && first.attempts.iter().all(|a| a.receiver == receiver))
            {
                verdict.incomplete(incomplete, "incomplete");
            }
        }
        _ => {
            if !windows
                .iter()
                .map(|w| w.target_tps)
                .eq(N3_STEPS.iter().copied())
                || !windows.iter().zip(servers).all(|(w, s)| {
                    w.duration_seconds == 180.0
                        && w.achieved_tps == w.target_tps as f64
                        && workload_complete(w)
                        && s.as_ref().is_some_and(|s| {
                            server_complete(w, s)
                                && s.transfer_p95_ms.is_some_and(|p| p.is_finite() && p >= 0.0)
                        })
                })
            {
                verdict.incomplete(incomplete, "incomplete");
                return verdict;
            }
            let crossing = servers.iter().position(|s| {
                s.as_ref()
                    .and_then(|s| s.transfer_p95_ms)
                    .is_some_and(|p| p > 300.0)
            });
            let detail = crossing.map_or_else(
                || "No crossing observed through the 200 TPS step".into(),
                |i| {
                    format!(
                        "first step > 300ms: {} TPS (limiting={})",
                        windows[i].target_tps, resources[i]
                    )
                },
            );
            let known = crossing.is_none_or(|i| {
                matches!(
                    resources[i].as_str(),
                    "row_lock_wait" | "disk" | "cpu" | "db_pool"
                )
            });
            verdict.check(
                "first_p95_over_300ms > 100 TPS",
                crossing.is_none_or(|i| windows[i].target_tps > 100),
                detail.clone(),
            );
            verdict.check(
                "successful load before saturation",
                windows.iter().enumerate().all(|(i, w)| {
                    w.attempts.iter().any(|a| a.succeeded)
                        && (Some(i) == crossing || w.non_business_success_rate >= 0.999)
                }),
                "success counters by step",
            );
            verdict.check("limiting resource supported", known, detail);
            verdict.complete = known;
        }
    }
    verdict
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::workload::Attempt;

    fn window(rate: u64) -> Window {
        let count = rate as usize * 180;
        Window {
            target_tps: rate,
            duration_seconds: 180.0,
            total_sent: count,
            achieved_tps: rate as f64,
            status_counts: [(200, count)].into(),
            non_business_success_rate: 1.0,
            client_p50_ms: None,
            client_p95_ms: None,
            client_p99_ms: None,
            expected: count,
            missed: 0,
            late: 0,
            attempts: vec![Attempt {
                request_id: "request".into(),
                bank_tran_id: "bank".into(),
                sender: "sender".into(),
                receiver: "receiver".into(),
                amount: 100,
                status: 200,
                succeeded: true,
                business_rejection: None,
                elapsed_ms: 1.0,
            }],
            dispatch: vec![],
            business_rejections: Default::default(),
            drain_seconds: 0.0,
            metrics_error: None,
            metrics_before: None,
            metrics_after: None,
            pool_samples: vec![],
        }
    }

    fn server(window: &Window, p95_ms: f64) -> Server {
        let mut sample = crate::evidence::summarize("", "").unwrap();
        sample.transfer_count = window.total_sent;
        sample.status_counts = window.status_counts.clone();
        sample.transfer_p95_ms = Some(p95_ms);
        sample
    }

    #[test]
    fn n3_crossing_thresholds_and_resource_proof() {
        let mut windows: Vec<_> = N3_STEPS.iter().copied().map(window).collect();
        let mut servers: Vec<_> = windows
            .iter()
            .map(|window| Some(server(window, 300.0)))
            .collect();
        let mut resources = vec!["unknown".into(); 4];
        assert!(evaluate("n3", &windows, &servers, &resources, "").passed());
        servers[3].as_mut().unwrap().transfer_p95_ms = Some(300.01);
        assert!(!evaluate("n3", &windows, &servers, &resources, "").complete);
        resources[3] = "cpu".into();
        assert!(evaluate("n3", &windows, &servers, &resources, "").passed());
        servers[2].as_mut().unwrap().transfer_p95_ms = Some(300.01);
        resources[2] = "disk".into();
        let early = evaluate("n3", &windows, &servers, &resources, "");
        assert!(early.complete);
        assert!(!early.passed());
        windows[1].missed = 1;
        assert!(!evaluate("n3", &windows, &servers, &resources, "").complete);
        windows[1].missed = 0;
        servers[1] = None;
        assert!(!evaluate("n3", &windows, &servers, &resources, "").complete);
    }
}
