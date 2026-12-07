UPDATE   transaction_request
SET      status        = :new_status
       , rsp_code      = :code
       , bank_rsp_code = :bank_code
       , response_json = :response
WHERE    request_id    = :id
