UPDATE   savings_plan
SET      total_paid_amount =:1
       , status            =:2
WHERE    plan_id           =:3
