SELECT     installment_no
         , scheduled_amt-paid_amt
FROM       installment_schedule
WHERE      1=1
AND        contract_id =:1
AND        status      IN ('OVERDUE', 'SCHEDULED')
ORDER BY   CASE status WHEN 'OVERDUE' THEN 0 ELSE 1 END
         , installment_no
FOR UPDATE
