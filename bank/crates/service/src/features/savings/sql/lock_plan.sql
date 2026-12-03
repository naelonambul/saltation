SELECT plan_id, linked_account_no, status, monthly_amount, total_paid_amount FROM savings_plan WHERE customer_id=:1 AND plan_no=:2 FOR UPDATE
