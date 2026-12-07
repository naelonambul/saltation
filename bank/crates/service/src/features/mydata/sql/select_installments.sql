SELECT   contract_no
       , linked_account_no
       , status
       , principal
       , remaining_principal
       , installment_count
       , TO_CHAR(opened_at, 'YYYY-MM-DD"T"HH24:MI:SS.FF6TZH:TZM')
FROM     installment_contract
WHERE    customer_id = :1
ORDER BY contract_id
