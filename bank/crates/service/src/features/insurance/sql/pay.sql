UPDATE   insurance_premium_bill
SET      status      ='PAID'
       , idem_key    =:1
       , transfer_id =:2
       , paid_at     =:3
WHERE    1=1
AND      policy_id   =:4
AND      billing_seq =:5
