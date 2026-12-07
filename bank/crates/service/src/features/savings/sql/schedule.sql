INSERT INTO savings_schedule (plan_id
                            , seq
                            , due_date
                            , scheduled_amt
                            , status
                            , transfer_id
                            , paid_at
                             )
SELECT   plan_id
       , :1
       , :2
       , :3
       , :4
       , :5
       , :6
FROM     savings_plan
WHERE    plan_no=:7
