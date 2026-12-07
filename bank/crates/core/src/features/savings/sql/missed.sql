UPDATE   savings_schedule
SET      status   ='MISSED'
WHERE    1=1
AND      status   ='SCHEDULED'
AND      due_date <:1
AND      plan_id  IN (SELECT   plan_id
                      FROM     savings_plan
                      WHERE    status='ACTIVE'
                     )
