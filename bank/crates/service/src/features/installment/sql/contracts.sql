SELECT   contract_no
       , linked_account_no
       , principal
       , remaining_principal
       , installment_count
       , status
FROM     installment_contract
WHERE    1=1
AND      customer_id          =:1
AND      disburse_transfer_id IS NOT NULL
ORDER BY contract_id
