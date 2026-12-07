UPDATE   installment_schedule
SET      paid_amt       =paid_amt+:1
       , status         =CASE WHEN paid_amt+:2=scheduled_amt THEN 'PAID' ELSE status END
       , paid_at        =CASE WHEN paid_amt+:3=scheduled_amt THEN :4 ELSE paid_at END
WHERE    1=1
AND      contract_id    =:5
AND      installment_no =:6
