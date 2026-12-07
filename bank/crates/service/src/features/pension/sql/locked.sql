SELECT     linked_account_no
         , status
         , balance
         , total_contributed
FROM       pension_account
WHERE      1=1
AND        customer_id =:1
AND        pension_no  =:2
FOR UPDATE
