SELECT     request_body
         , decided_at
         , result
FROM       pension_operation
WHERE      operation_key=:1
FOR UPDATE
