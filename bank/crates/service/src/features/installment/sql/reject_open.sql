UPDATE   installment_open_request
SET      rejected    = 1
WHERE    1=1
AND      customer_id = :1
AND      idem_key    = :2
