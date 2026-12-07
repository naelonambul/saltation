SELECT   ended_at
FROM     auth_session
WHERE    session_id = :session_id
