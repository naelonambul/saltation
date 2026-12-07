UPDATE   pension_operation
SET      pension_lock  =NULL
       , result        =:1
WHERE    operation_key =:2
