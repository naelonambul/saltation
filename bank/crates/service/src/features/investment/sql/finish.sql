UPDATE   investment_operation
SET      account_lock  =NULL
       , result        =:1
WHERE    operation_key =:2
