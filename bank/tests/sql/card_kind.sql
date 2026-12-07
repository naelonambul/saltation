SELECT   search_condition_vc
FROM     user_constraints
WHERE    1=1
AND      table_name      = 'TRANSFER'
AND      constraint_name = 'TRANSFER_KIND_CK'
AND      constraint_type = 'C'
