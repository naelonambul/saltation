pub(super) const CLOCK: &str = r#"
SELECT TRUNC(CAST((CASE WHEN clock_mode = 'LIVE' THEN SYSTIMESTAMP
                       ELSE business_time END) AT TIME ZONE '+09:00' AS TIMESTAMP)),
       rolled_through,
       (SELECT COUNT(*) FROM rollover_run r WHERE r.business_date > sim_clock.rolled_through),
       TO_CHAR(SYS_EXTRACT_UTC(SYSTIMESTAMP), 'YYYY-MM-DD HH24:MI:SS.FF6')
FROM sim_clock WHERE id = 'X'
"#;

pub(super) const SCOPE: &str = r#"
SELECT a.account_id, a.account_no, a.customer_id, a.balance, a.next_sequence,
       a.status, TRUNC(CAST(a.opened_at AT TIME ZONE '+09:00' AS TIMESTAMP)),
       NVL(p.account_sequence, 0), NVL(p.balance_after, 0),
       c.closing_balance, c.verified,
       CASE WHEN EXISTS (SELECT 1 FROM daily_close d WHERE d.business_date < CAST(:first_day AS DATE))
            THEN 1 ELSE 0 END
FROM JSON_TABLE({accounts}, '$[*]' COLUMNS (account_no VARCHAR2(16) PATH '$')) j
JOIN account a ON a.account_no = j.account_no
OUTER APPLY (
    SELECT r.account_sequence, r.balance_after
    FROM account_transaction r
    WHERE r.account_id = a.account_id AND r.business_date < CAST(:first_day AS DATE)
    ORDER BY r.business_date DESC, r.account_sequence DESC
    FETCH FIRST 1 ROW ONLY
) p
LEFT JOIN daily_close c ON c.account_id = a.account_id AND c.business_date = CAST(:first_day AS DATE) - 1
"#;

pub(super) const LEDGER: &str = r#"
SELECT r.account_id, r.business_date, r.account_sequence, r.amount, r.balance_after,
       r.request_id, r.transfer_id, r.channel
FROM JSON_TABLE({accounts}, '$[*]' COLUMNS (account_id NUMBER PATH '$')) j
JOIN account_transaction r ON r.account_id = j.account_id
WHERE r.business_date BETWEEN CAST(:first_day AS DATE) AND CAST(:last_day AS DATE)
ORDER BY r.account_id, r.business_date, r.account_sequence
"#;

pub(super) const FINISHED: &str = r#"
SELECT business_date FROM rollover_run
WHERE job = 'daily_close' AND finished_at IS NOT NULL
  AND business_date >= CAST(:first_day AS DATE) AND business_date < CAST(:last_day AS DATE)
"#;

pub(super) const CLOSES: &str = r#"
SELECT c.account_id, c.business_date, c.opening_balance, c.closing_balance, c.verified
FROM daily_close c
WHERE c.business_date >= CAST(:first_day AS DATE) AND c.business_date < CAST(:last_day AS DATE)
  AND (c.verified = 'N' OR c.account_id IN (
      SELECT j.account_id
      FROM JSON_TABLE({accounts}, '$[*]' COLUMNS (account_id NUMBER PATH '$')) j
  ))
"#;

pub(super) const REQUESTS: &str = r#"
WITH sent AS (
    SELECT j.request_id, j.bank_tran_id, j.idem_scope
    FROM JSON_TABLE({attempts}, '$[*]' COLUMNS (
        request_id VARCHAR2(26) PATH '$[0]',
        bank_tran_id VARCHAR2(20) PATH '$[1]',
        idem_scope VARCHAR2(40) PATH '$[2]'
    )) j
), candidates AS (
    SELECT r.request_id FROM sent s JOIN transaction_request r ON r.request_id = s.request_id
    UNION
    SELECT r.request_id FROM sent s JOIN transaction_request r
      ON r.idem_scope = s.idem_scope AND r.idem_key = s.bank_tran_id
)
SELECT r.request_id, r.bank_tran_id, r.idem_scope, r.idem_key, r.request_type, r.status,
       TRUNC(CAST(r.occurred_at AT TIME ZONE '+09:00' AS TIMESTAMP)),
       CASE WHEN SYS_EXTRACT_UTC(r.recorded_at) >=
           TO_TIMESTAMP(:started_at, 'YYYY-MM-DD HH24:MI:SS.FF6') THEN 1 ELSE 0 END
FROM candidates c JOIN transaction_request r ON r.request_id = c.request_id
"#;

pub(super) const MOVEMENTS: &str = r#"
WITH candidates AS (
    SELECT t.transfer_id
    FROM JSON_TABLE({requests}, '$[*]' COLUMNS (request_id VARCHAR2(26) PATH '$')) j
    JOIN transfer t ON t.request_id = j.request_id
    UNION
    SELECT j.transfer_id
    FROM JSON_TABLE({transfers}, '$[*]' COLUMNS (transfer_id NUMBER PATH '$')) j
)
SELECT t.transfer_id, t.request_id, t.bank_tran_id, t.kind, t.amount,
       r.account_id, r.account_sequence, r.amount, r.request_id, r.business_date
FROM candidates c JOIN transfer t ON t.transfer_id = c.transfer_id
LEFT JOIN account_transaction r ON r.transfer_id = t.transfer_id
"#;

pub(super) const UNLINKED: &str = r#"
SELECT r.account_id, r.account_sequence, r.amount, r.request_id
FROM JSON_TABLE({requests}, '$[*]' COLUMNS (request_id VARCHAR2(26) PATH '$')) j
JOIN account_transaction r ON r.request_id = j.request_id
LEFT JOIN transfer t ON t.transfer_id = r.transfer_id
WHERE r.occurred_at >= FROM_TZ(CAST(:first_day AS TIMESTAMP), '+09:00')
  AND r.occurred_at < FROM_TZ(CAST(:until_day AS TIMESTAMP), '+09:00')
  AND (t.request_id IS NULL OR t.request_id <> r.request_id)
"#;
