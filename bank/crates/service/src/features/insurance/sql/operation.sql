SELECT     request_body
         , decided_at
         , result
FROM       insurance_operation
WHERE      operation_key=:1
FOR UPDATE
