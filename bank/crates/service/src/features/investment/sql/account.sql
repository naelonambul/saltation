SELECT   inv_account_id
       , linked_account_no
       , cash_balance
FROM     investment_account
WHERE    1=1
AND      customer_id    =:1
AND      inv_account_no =:2
AND      status         ='ACTIVE'
