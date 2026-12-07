SELECT   JSON_OBJECT('seq' VALUE seq, 'due_date' VALUE TO_CHAR(due_date, 'YYYY-MM-DD'), 'scheduled_amt' VALUE scheduled_amt, 'status' VALUE status, 'transfer_id' VALUE transfer_id, 'paid_at' VALUE paid_at)
FROM     savings_schedule
WHERE    plan_id=(SELECT   plan_id
                  FROM     savings_plan
                  WHERE    1=1
                  AND      customer_id =:1
                  AND      plan_no     =:2
                 )
ORDER BY seq
