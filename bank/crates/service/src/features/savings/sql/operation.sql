SELECT     request_body
         , decided_at
         , result
FROM       savings_operation
WHERE      operation_key=:1
FOR UPDATE
