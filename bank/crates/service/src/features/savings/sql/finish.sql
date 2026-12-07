UPDATE   savings_operation
SET      plan_lock     =NULL
       , result        =:1
WHERE    operation_key =:2
