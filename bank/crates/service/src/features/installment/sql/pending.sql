SELECT   COUNT(*)
FROM     installment_repayment
WHERE    1=1
AND      contract_id =:1
AND      transfer_id IS NULL
AND      rejected    =0
