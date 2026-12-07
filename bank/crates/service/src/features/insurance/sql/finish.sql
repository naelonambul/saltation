UPDATE   insurance_operation
SET      policy_lock   =NULL
       , result        =:1
WHERE    operation_key =:2
