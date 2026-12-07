SELECT   installment_no
       , due_date
       , scheduled_amt
       , paid_amt
       , status
FROM     installment_schedule
WHERE    contract_id=(SELECT   contract_id
                      FROM     installment_contract
                      WHERE    1=1
                      AND      customer_id =:1
                      AND      contract_no =:2
                     )
ORDER BY installment_no
