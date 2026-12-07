SELECT     account_id
FROM       account
WHERE      1=1
AND        customer_id =:1
AND        account_no  =:2
AND        subtype     ='DEMAND'
AND        (status='ACTIVE' OR :3=1)
FOR UPDATE
