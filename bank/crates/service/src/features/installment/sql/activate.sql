SELECT   contract_id
FROM     installment_contract
WHERE    1=1
AND      customer_id = :1
AND      idem_key    = :2
