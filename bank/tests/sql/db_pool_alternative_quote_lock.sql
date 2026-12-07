SELECT   q'[it's]'
FROM     db_pool_probe
WHERE    id = 1 FOR /* locking clause */ UPDATE NOWAIT
