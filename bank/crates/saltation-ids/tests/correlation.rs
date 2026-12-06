use saltation_ids::correlation::*;

fn ids() -> ScoredWindow<'static> {
    ScoredWindow {
        window: Window {
            start_ms: 0,
            sensor: "ids",
            source_host: "host",
        },
        available_ms: 60_000,
        attack_probability: 0.,
        label: 0,
        alert_count: 0,
        bundle_version: "v1",
        model_sha256: "abababababababababababababababababababababababababababababababab",
    }
}

fn mapping(id: &str) -> TrustedMapping<'_> {
    TrustedMapping {
        request_id: id,
        subject: "customer",
        sensor: "ids",
        source_host: "host",
        available_ms: 0,
    }
}

fn event(id: &str, signal: Signal) -> BankEvent<'_> {
    BankEvent {
        request_id: id,
        signal,
        event_ms: 0,
        available_ms: 59_999,
    }
}

fn score() -> TransactionScore {
    TransactionScore {
        value: 50.,
        minimum: 0.,
        maximum: 100.,
        threshold: 50.,
        direction: Direction::Higher,
    }
}

#[test]
fn network_and_bank_groups() {
    for anomaly in [false, true] {
        for alerts in [0, 2] {
            for bank in [false, true] {
                let ids = ScoredWindow {
                    attack_probability: if anomaly { 1. } else { 0. },
                    label: i64::from(anomaly),
                    alert_count: alerts,
                    ..ids()
                };
                let events: Vec<_> = bank
                    .then(|| event("t", Signal::Transaction(score())))
                    .into_iter()
                    .collect();
                let result = correlate(ids, 60_000, &[mapping("t")], &events).unwrap();
                let mut reasons = vec![];
                if anomaly {
                    reasons.push(Reason::IdsAnomaly);
                }
                if alerts > 0 {
                    reasons.push(Reason::SnortAlert);
                }
                if bank {
                    reasons.push(Reason::TransactionScore);
                }
                assert_eq!(result.reasons, reasons);
                assert_eq!(
                    result.verdict,
                    match (anomaly || alerts > 0, bank) {
                        (true, true) => Verdict::Block,
                        (false, false) => Verdict::Allow,
                        _ => Verdict::StepUp,
                    }
                );
                assert_eq!(result.failed_login_ratio, None);
                assert_eq!(result.transaction_score, bank.then(score));
                assert_eq!(result.ids, ids);
                assert_eq!((result.policy_version, result.decision_ms), (1, 60_000));
            }
        }
    }
}

#[test]
fn distinct_finalized_logins() {
    let keys = ["a", "b", "c", "d", "e", "f"];
    let mappings = keys.map(mapping);
    let events: Vec<_> = keys
        .iter()
        .enumerate()
        .map(|(i, k)| {
            event(
                k,
                if i < 3 {
                    Signal::FailedLogin
                } else {
                    Signal::SuccessfulLogin
                },
            )
        })
        .collect();
    for (n, flag) in [(4, false), (5, true), (6, true)] {
        let mut input = events[..n].to_vec();
        input.extend([events[0], event("b", Signal::PendingLogin)]);
        let r = correlate(ids(), 60_000, &mappings, &input).unwrap();
        assert_eq!((r.failed_logins, r.successful_logins), (3, n - 3));
        assert_eq!(r.failed_login_ratio, Some(3. / n as f64));
        assert_eq!(r.reasons.contains(&Reason::FailedLoginRatio), flag);
    }
}

#[test]
fn excludes_unmatched_adjacent_and_late_evidence() {
    let e = event("a", Signal::FailedLogin);
    let m = mapping("a");
    for (e, m) in [
        (BankEvent { event_ms: -1, ..e }, m),
        (
            BankEvent {
                event_ms: 60_000,
                ..e
            },
            m,
        ),
        (
            BankEvent {
                available_ms: 60_001,
                ..e
            },
            m,
        ),
        (
            e,
            TrustedMapping {
                available_ms: 60_001,
                ..m
            },
        ),
        (e, mapping("other")),
        (
            e,
            TrustedMapping {
                sensor: "other",
                ..m
            },
        ),
        (
            e,
            TrustedMapping {
                source_host: "other",
                ..m
            },
        ),
    ] {
        assert_eq!(
            correlate(ids(), 60_000, &[m], &[e])
                .unwrap()
                .failed_login_ratio,
            None
        );
    }
    let last = BankEvent {
        event_ms: 59_999,
        ..e
    };
    assert_eq!(
        correlate(ids(), 60_000, &[m], &[last])
            .unwrap()
            .failed_logins,
        1
    );
}

#[test]
fn rejects_conflicting_evidence() {
    let a = mapping("a");
    let e = event("a", Signal::SuccessfulLogin);
    for other in [
        TrustedMapping {
            subject: "other",
            ..a
        },
        TrustedMapping {
            source_host: "other",
            ..a
        },
    ] {
        assert_eq!(
            correlate(ids(), 60_000, &[a, other], &[e]),
            Err(Error::AmbiguousIdentity)
        );
    }
    assert_eq!(
        correlate(
            ids(),
            60_000,
            &[
                a,
                TrustedMapping {
                    subject: "other",
                    ..mapping("b")
                }
            ],
            &[e, event("b", Signal::FailedLogin)]
        ),
        Err(Error::AmbiguousIdentity)
    );
    assert_eq!(
        correlate(ids(), 60_000, &[a], &[e, event("a", Signal::FailedLogin)]),
        Err(Error::ConflictingEvidence)
    );
}

#[test]
fn validates_scales_directions_and_ids_labels() {
    for (direction, value, flag) in [
        (Direction::Lower, 49., true),
        (Direction::Lower, 50., true),
        (Direction::Lower, 51., false),
        (Direction::Higher, 49., false),
    ] {
        let tx = TransactionScore {
            direction,
            value,
            ..score()
        };
        assert_eq!(
            correlate(
                ids(),
                60_000,
                &[mapping("t")],
                &[event("t", Signal::Transaction(tx))]
            )
            .unwrap()
            .verdict,
            if flag {
                Verdict::StepUp
            } else {
                Verdict::Allow
            }
        );
    }
    for tx in [
        TransactionScore {
            value: f64::NAN,
            ..score()
        },
        TransactionScore {
            threshold: 101.,
            ..score()
        },
        TransactionScore {
            minimum: 100.,
            ..score()
        },
        TransactionScore {
            maximum: f64::INFINITY,
            ..score()
        },
        TransactionScore {
            value: -1.,
            ..score()
        },
    ] {
        assert_eq!(
            correlate(
                ids(),
                60_000,
                &[mapping("t")],
                &[event("t", Signal::Transaction(tx))]
            ),
            Err(Error::InvalidTransactionScore)
        );
    }
    for (attack_probability, label) in [
        (0., -1),
        (1., 2),
        (-f32::from_bits(1), 1),
        (1.0001, 1),
        (f32::NAN, 1),
        (f32::INFINITY, 0),
    ] {
        assert_eq!(
            correlate(
                ScoredWindow {
                    attack_probability,
                    label,
                    ..ids()
                },
                60_000,
                &[],
                &[]
            ),
            Err(Error::InvalidIdsScore)
        );
    }
}

#[test]
fn requires_bundle_identity() {
    let invalid_hex = "g".repeat(64);
    for (bundle_version, model_sha256) in [
        ("", ids().model_sha256),
        ("  ", ids().model_sha256),
        ("v1", "abcd"),
        ("v1", invalid_hex.as_str()),
    ] {
        assert_eq!(
            correlate(
                ScoredWindow {
                    bundle_version,
                    model_sha256,
                    ..ids()
                },
                60_000,
                &[],
                &[]
            ),
            Err(Error::InvalidBundleIdentity)
        );
    }
}
