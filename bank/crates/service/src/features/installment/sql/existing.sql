SELECT   r.linked_account_no
       , r.principal
       , r.installment_count
       , c.disburse_transfer_id
       , r.decided_at
       , r.rejected
FROM     installment_open_request r LEFT JOIN installment_contract c
ON       c.customer_id = r.customer_id
AND      c.idem_key    = r.idem_key
WHERE    1=1
AND      r.customer_id = :1
AND      r.idem_key    = :2
