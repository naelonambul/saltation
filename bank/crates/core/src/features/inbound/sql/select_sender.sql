-- inbound.select_sender: resolve the sending counterparty and institution name.
-- Access path: COUNTERPARTY_ACCOUNT_UK then INSTITUTION primary key.
SELECT   c.name
       , i.name
FROM     counterparty c JOIN institution i
ON       i.institution_code = c.institution_code
WHERE    1=1
AND      c.institution_code = :code
AND      c.account_no       = :account
