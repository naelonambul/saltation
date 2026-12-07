-- transfers.select_sender: the customer's own account by fintech number.
-- Access path: FINTECH_ACCOUNT primary key, ACCOUNT and CUSTOMER primary keys.
SELECT   a.account_id
       , a.account_no
       , c.customer_no
       , c.name
FROM     fintech_account f JOIN account a
ON       a.account_id      = f.account_id
JOIN     customer c
ON       c.customer_id     = a.customer_id
WHERE    1=1
AND      f.fintech_use_num = :fintech_use_num
AND      a.customer_id     = :customer_id
