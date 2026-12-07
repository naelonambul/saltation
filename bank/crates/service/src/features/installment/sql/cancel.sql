UPDATE   installment_repayment
SET      rejected    =1
WHERE    1=1
AND      contract_id =:1
AND      idem_key    =:2
AND      transfer_id IS NULL
