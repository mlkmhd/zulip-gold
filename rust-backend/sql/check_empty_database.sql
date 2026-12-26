-- Serialize native initializers for this database before checking its state.
SELECT pg_catalog.pg_advisory_xact_lock(589127, 1);

DO $check$
BEGIN
    IF EXISTS (
        SELECT FROM pg_catalog.pg_namespace
        WHERE nspname NOT IN ('information_schema', 'public') AND nspname !~ '^pg_'
    ) OR EXISTS (
        SELECT FROM pg_catalog.pg_class
        JOIN pg_catalog.pg_namespace ON pg_namespace.oid = pg_class.relnamespace
        WHERE nspname = 'public'
    ) THEN
        RAISE EXCEPTION 'zulip-db initialize requires an empty database';
    END IF;
END
$check$;
