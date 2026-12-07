UPDATE   installment_schedule
SET      status   ='OVERDUE'
WHERE    1=1
AND      due_date <:1
AND      status   ='SCHEDULED'
