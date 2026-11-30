WHENEVER SQLERROR EXIT FAILURE
WHENEVER OSERROR EXIT FAILURE
SET PAGESIZE 0 FEEDBACK OFF HEADING OFF VERIFY OFF ECHO OFF TRIMSPOOL ON LINESIZE 300
ALTER SESSION SET CONTAINER = ORCLPDB1;
ALTER SESSION SET CURRENT_SCHEMA = SALTATION;
SELECT 'customers|' || COUNT(*) FROM customer;
SELECT 'outbox|' || COUNT(*) FROM outbox;
SELECT 'close|' || TO_CHAR(business_date, 'YYYY-MM-DD') || '|' || COUNT(*) || '|' ||
       COUNT(CASE WHEN verified <> 'Y' THEN 1 END)
FROM daily_close WHERE business_date >= DATE '&1' AND business_date < DATE '&2'
GROUP BY business_date ORDER BY business_date;
SELECT 'missing_close|' || COUNT(*)
FROM rollover_run WHERE business_date >= DATE '&1' AND business_date < DATE '&2' AND finished_at IS NULL;
SELECT 'bad_ledger|' || COUNT(*)
FROM account a LEFT JOIN (
  SELECT account_id, SUM(amount) balance, COUNT(*) n, MAX(account_sequence) hi,
         MAX(balance_after) KEEP (DENSE_RANK LAST ORDER BY account_sequence) last_balance
  FROM account_transaction GROUP BY account_id
) r ON r.account_id = a.account_id
WHERE a.balance <> NVL(r.balance, 0) OR a.balance <> NVL(r.last_balance, 0)
   OR a.next_sequence <> NVL(r.hi, 0) + 1 OR r.n <> r.hi;
SELECT 'bad_transfer|' || COUNT(*)
FROM transfer t LEFT JOIN (
  SELECT transfer_id, COUNT(*) n, COUNT(DISTINCT account_id) accounts,
         SUM(amount) net, MIN(ABS(amount)) lo, MAX(ABS(amount)) hi,
         COUNT(CASE WHEN counterparty_bank_code = '998' THEN 1 END) local_legs,
         COUNT(CASE WHEN counterparty_bank_code <> '998' THEN 1 END) external_legs
  FROM account_transaction GROUP BY transfer_id
) r ON r.transfer_id = t.transfer_id
WHERE r.n IS NULL OR r.lo <> t.amount OR r.hi <> t.amount
 OR (t.kind = 'transfer' AND NOT (
      (r.n = 2 AND r.accounts = 2 AND r.net = 0 AND r.local_legs = 2)
      OR (r.n = 1 AND r.net = -t.amount AND r.external_legs = 1)))
 OR (t.kind IN ('term_open', 'term_close') AND (r.accounts <> 2 OR r.net <> 0))
 OR (t.kind IN ('term_open', 'term_close', 'loan_disburse', 'loan_repay') AND r.n <> 2)
 OR (t.kind = 'loan_disburse' AND (r.accounts <> 2 OR r.net <> 2 * t.amount))
 OR (t.kind = 'loan_repay' AND (r.accounts <> 2 OR r.net <> -2 * t.amount))
 OR (t.kind = 'card_payment' AND (r.n <> 1 OR r.net <> -t.amount));
SELECT 'duplicates|' || COUNT(*) FROM (
  SELECT request_id FROM transfer WHERE request_id IS NOT NULL GROUP BY request_id HAVING COUNT(*) > 1
);
SELECT 'request|' || request_id || '|' || listener FROM transaction_request;
SELECT 'leg|' || r.request_id || '|' || a.account_no || '|' || SIGN(r.amount)
FROM account_transaction r JOIN account a ON r.account_id = a.account_id
JOIN transaction_request q ON r.request_id = q.request_id
WHERE q.listener = 'GENERATOR' AND (q.request_type <> 'TERM_OPEN' OR r.amount < 0);
SELECT 'bad_timestamp|' || COUNT(*)
FROM transaction_request
WHERE occurred_at < TO_TIMESTAMP_TZ('&1 00:00:00 +09:00', 'YYYY-MM-DD HH24:MI:SS TZH:TZM')
   OR occurred_at >= TO_TIMESTAMP_TZ('&2 00:00:00 +09:00', 'YYYY-MM-DD HH24:MI:SS TZH:TZM')
   OR recorded_at < TO_TIMESTAMP_TZ('&3', 'YYYY-MM-DD"T"HH24:MI:SS.FFTZH:TZM')
   OR recorded_at > TO_TIMESTAMP_TZ('&4', 'YYYY-MM-DD"T"HH24:MI:SS.FFTZH:TZM');
SELECT 'bad_ledger_timestamp|' || COUNT(*)
FROM account_transaction
WHERE request_id IS NOT NULL AND (
      occurred_at < TO_TIMESTAMP_TZ('&1 00:00:00 +09:00', 'YYYY-MM-DD HH24:MI:SS TZH:TZM')
   OR occurred_at >= TO_TIMESTAMP_TZ('&2 00:00:00 +09:00', 'YYYY-MM-DD HH24:MI:SS TZH:TZM')
   OR recorded_at < TO_TIMESTAMP_TZ('&3', 'YYYY-MM-DD"T"HH24:MI:SS.FFTZH:TZM')
   OR recorded_at > TO_TIMESTAMP_TZ('&4', 'YYYY-MM-DD"T"HH24:MI:SS.FFTZH:TZM'));
SELECT 'bad_card|' || COUNT(*)
FROM transaction_request q LEFT JOIN card_authorization c ON q.request_id = c.request_id
WHERE q.request_type = 'CARD_PAYMENT' AND (c.request_id IS NULL OR TRIM(c.merchant_name) IS NULL
   OR NOT REGEXP_LIKE(c.country, '^[A-Z]{2}$', 'c') OR (c.country <> 'KR' AND c.currency = 'KRW')
   OR (c.entry_mode = 'in_person' AND (c.latitude IS NULL OR c.longitude IS NULL)));
EXIT SUCCESS
