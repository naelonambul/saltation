UPDATE   savings_schedule
SET      status      ='PAID'
       , transfer_id =:1
       , paid_at     =:2
WHERE    1=1
AND      plan_id     =:3
AND      seq         =:4
