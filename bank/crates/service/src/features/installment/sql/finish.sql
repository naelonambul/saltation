UPDATE   installment_repayment
SET      transfer_id =:1
       , occurred_at =:2
WHERE    1=1
AND      contract_id =:3
AND      idem_key    =:4
AND      transfer_id IS NULL
