SELECT   pension_no
       , linked_account_no
       , pension_type
       , status
       , total_contributed
       , total_withdrawn
       , total_received
       , balance
       , TO_CHAR(opened_at, 'YYYY-MM-DD"T"HH24:MI:SS.FF6TZH:TZM')
FROM     pension_account
WHERE    customer_id = :1
ORDER BY pension_id
