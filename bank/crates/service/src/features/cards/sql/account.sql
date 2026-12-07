SELECT   account_id
FROM     account
WHERE    1=1
AND      account_no = :1
AND      subtype    = 'DEMAND'
