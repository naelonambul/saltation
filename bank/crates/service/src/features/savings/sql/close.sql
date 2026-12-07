UPDATE   savings_plan
SET      status    ='CLOSED'
       , closed_at =:1
WHERE    plan_id   =:2
