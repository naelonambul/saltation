SELECT   tx.account_sequence
       , t.transfer_id
       , t.kind
       , tx.channel
       , tx.inout_type
       , tx.tran_type
       , tx.amount
       , tx.balance_after
       , tx.print_content
       , TO_CHAR(tx.occurred_at, 'YYYY-MM-DD"T"HH24:MI:SS.FF6TZH:TZM')
FROM     account_transaction tx JOIN transfer t
ON       t.transfer_id       = tx.transfer_id
WHERE    1=1
AND      tx.account_id       = :1
AND      tx.account_sequence < NVL(:2, 1000000000000)
AND      tx.business_date    >= NVL(TO_DATE(:3, 'YYYY-MM-DD'), tx.business_date)
AND      tx.business_date    < NVL(TO_DATE(:4, 'YYYY-MM-DD'), tx.business_date) + 1
ORDER BY tx.account_sequence DESC
FETCH    FIRST :5 ROWS ONLY
