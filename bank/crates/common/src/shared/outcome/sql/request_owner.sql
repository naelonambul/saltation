SELECT   idem_scope
       , idem_key
FROM     transaction_request
WHERE    request_id = :request_id
