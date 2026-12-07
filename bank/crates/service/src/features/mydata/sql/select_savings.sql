SELECT   plan_no
       , linked_account_no
       , status
       , monthly_amount
       , term_months
       , total_paid_amount
       , TO_CHAR(opened_at, 'YYYY-MM-DD"T"HH24:MI:SS.FF6TZH:TZM')
FROM     savings_plan
WHERE    customer_id = :1
ORDER BY plan_id
