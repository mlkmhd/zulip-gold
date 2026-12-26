-- Serialize the database emptiness check with native initializers.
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
        RAISE EXCEPTION 'This operation requires an empty database';
    END IF;
END
$check$;
