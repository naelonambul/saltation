-- deposits.payer: finds a customer-owned funding account.
-- Access path: FINTECH_ACCOUNT primary key then ACCOUNT primary key.
SELECT   a.account_id
       , c.name
       , a.account_no
FROM     fintech_account f JOIN account a
ON       a.account_id      = f.account_id
JOIN     customer c
ON       c.customer_id     = a.customer_id
WHERE    1=1
AND      f.fintech_use_num = :fin
AND      a.customer_id     = :customer
