UPDATE installment_schedule SET status='OVERDUE' WHERE due_date<:1 AND status='SCHEDULED'
