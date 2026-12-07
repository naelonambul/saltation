SELECT   MIN(seq)
FROM     savings_schedule
WHERE    1=1
AND      plan_id =:1
AND      status  IN ('SCHEDULED', 'MISSED')
