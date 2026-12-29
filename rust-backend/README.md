# Zulip Gold backend migration

See [the migration plan](https://github.com/mlkmhd/zulip-gold/blob/main/rust-backend/MIGRATION_PLAN.md) for priorities and
[the handoff](https://github.com/mlkmhd/zulip-gold/blob/main/rust-backend/MIGRATION_HANDOFF.md) for
the verified baseline, Multipass results, and remaining work.

The first Rust component chooses display colors for new channel subscriptions.
The Rust library builds without Python. While Django still handles
subscriptions, it can call the Rust implementation through a Python extension.
The Python implementation stays as the default and as the reference for
comparison. The Rust implementation accepts signed 64-bit recipient IDs,
matching the database ID type.

## Run the compatibility checks

Run from the repository root with Rust 1.89 or newer and a virtual environment
with CPython 3.10 or newer activated:

```sh
cargo test --manifest-path rust-backend/Cargo.toml --locked
python -m pip install ./rust-backend
ZULIP_RUST_STREAM_COLOR=1 python -m unittest discover -s rust-backend/tests
```

The comparison suite checks that the two implementations return the same
colors in the same order and that Rust leaves the input unchanged. It can run
without Django or the database. GitHub Actions runs these checks when the
Rust code or its Python reference changes.

To exercise the existing subscription tests with Rust, install the extension
in Zulip's own virtual environment in your provisioned development environment:

```sh
.venv/bin/python -m pip install ./rust-backend
ZULIP_RUST_STREAM_COLOR=0 ./tools/test-backend zerver.tests.test_subs
ZULIP_RUST_STREAM_COLOR=1 ./tools/test-backend zerver.tests.test_subs
```

If the Zulip virtual environment does not have pip, use
`uv pip install --python .venv/bin/python ./rust-backend` to install the
extension. Set `ZULIP_RUST_STREAM_COLOR=1` before starting a development server
to try the same path there. If you enable it without installing the extension,
Python reports the import error instead of silently running the old code.
Unset the variable to switch back.

`ZULIP_RUST_ALERT_WORDS=1` selects the Rust implementation for trimming and
deduplicating additions through `POST /api/v1/users/me/alert_words` and its
web app equivalent. It also executes the owner-scoped PostgreSQL delete
for `DELETE /api/v1/users/me/alert_words` and the matching web route.
Rust uses the cursor from Django's transaction. Django handles HTTP validation,
input lowercasing for deletion, cache invalidation, and post-commit events.
The addition bridge uses Python's Unicode lowercase rules for deduplication.

Reinstall the extension before enabling the flag to load the current
deletion function.

Run the existing alert-word and event tests in both modes:

```sh
ZULIP_RUST_ALERT_WORDS=0 ./tools/test-backend zerver.tests.test_alert_words zerver.tests.test_events.NormalActionsTest.test_alert_words_events
ZULIP_RUST_ALERT_WORDS=1 ./tools/test-backend zerver.tests.test_alert_words zerver.tests.test_events.NormalActionsTest.test_alert_words_events
```

`ZULIP_RUST_USER_STATUS=1` selects Rust for status response fields and the
rules for missing values and clearing an emoji in the user status API.
Django still handles permissions, emoji lookup, and database writes.
On Ubuntu 24.04 x86-64 the matching wheel also enables read formatting and
the compatible status input preparation routine without setting that flag.
Without the newer entry point, write preparation keeps the previous
implementation; Django remains responsible for permissions, emoji
validation and the write.

```sh
./tools/test-backend zerver.tests.test_user_status zerver.tests.test_user_status_input_rust
ZULIP_RUST_USER_STATUS=1 ./tools/test-backend zerver.tests.test_user_status
```

`ZULIP_RUST_BOT_STORAGE=1` selects Rust for computing changes to a bot's
character quota on `PUT /api/v1/bot_storage` and when embedded bots write
data. The database reads and writes still use Django.

```sh
ZULIP_RUST_BOT_STORAGE=0 ./tools/test-backend zerver.tests.test_embedded_bot_system
ZULIP_RUST_BOT_STORAGE=1 ./tools/test-backend zerver.tests.test_embedded_bot_system
```

`ZULIP_RUST_DRAFT_TEXT=1` selects Rust for normalizing bodies and channel
topics during draft creation and editing. The extension enforces the Django
character limits and NUL validation order, including for Unicode text.
Reinstall the extension before enabling the flag.

```sh
ZULIP_RUST_DRAFT_TEXT=0 ./tools/test-backend zerver.tests.test_drafts
ZULIP_RUST_DRAFT_TEXT=1 ./tools/test-backend zerver.tests.test_drafts
```

Set `ZULIP_RUST_DRAFT_TIMESTAMP=1` to round draft creation and edit
timestamps in Rust. Rust preserves microsecond precision and rejects
negative values after rounding. Django supplies the current time for
omitted timestamps and handles values outside Python's datetime range.

Set `ZULIP_RUST_DRAFT_INPUT=1` to validate draft JSON in Rust for
`POST` and `PATCH` through Django. Rust checks the entire batch before
Django resolves any recipients. Rust identifies the first ordinary schema
error and its field path. Django uses the existing translated API error
format. Rust keeps the last value of duplicate fields and preserves large
integers and special float values. Pydantic handles JSON parser failures
and inputs near its maximum JSON integer length.
Reinstall the extension before enabling this flag. Unset the flag and
restart Django to restore Pydantic validation for all draft inputs.

Set `ZULIP_RUST_DRAFT_CHANNEL_ACCESS=1` to resolve channel recipients
through Rust during draft creation and editing. The query uses Django's
PostgreSQL connection and checks the organization, archive status,
active subscriptions, and nested group membership. Reinstall the
extension before enabling this flag. Unset it and restart Django to
restore the ORM lookup.

Set `ZULIP_RUST_DRAFT_DIRECT_ACCESS=1` to validate direct-message
recipients in Rust for draft creation and editing. The query uses Django's
PostgreSQL connection and checks guest visibility before creating any
subscriptions. Rust uses Django's configured cross-realm bot emails.
Reinstall the extension before enabling the flag. Unset it and restart
Django to restore the ORM validator.

`ZULIP_RUST_DRAFT_CREATION=1` enables Rust bulk insertion for draft creation
through both the API and web endpoints. Rust uses the PostgreSQL cursor from
the existing Django transaction and returns IDs in request order. Django
validates recipients and schedules the owner-only event for delivery
after commit. This flag is independent of `ZULIP_RUST_DRAFT_TEXT`.
Reinstall the extension before enabling it. Unset it and restart Django to
restore ORM insertion.

```sh
for mode in 0 1; do
    ZULIP_RUST_DRAFT_CREATION=$mode ./tools/test-backend \
        zerver.tests.test_drafts zerver.tests.test_events.DraftActionTest
done
```

Reinstall the extension and set `ZULIP_RUST_DRAFT_EDIT=1` to execute the
owner-scoped draft update through Rust. Django validates the recipient and
uses its current transaction for the update and the `drafts/update` event.
Unset the flag to return to the ORM update. The flag is independent of text
normalization and draft creation.

```sh
for mode in 0 1; do
    ZULIP_RUST_DRAFT_EDIT=$mode ./tools/test-backend \
        zerver.tests.test_drafts zerver.tests.test_events.DraftActionTest
done
```

Reinstall the extension and set `ZULIP_RUST_DRAFT_GROUPS=1` to look up and
create direct-message groups in Rust during draft creation and editing.
The recipient validator runs before Rust uses Django's transaction cursor
to find or create the group, recipient, and subscriptions. PostgreSQL
enforces the same group uniqueness for both writers. A valid earlier draft
can create a group before a later draft in the batch fails validation.
The failed batch saves no drafts and emits no draft event.

Set `ZULIP_RUST_DRAFT_SERIALIZATION=1` to use the Rust draft response
fields in Django's draft listing, initial event state, and add and update
events. Django supplies the recipients from its existing lookup and cache.
The standalone Rust draft reader uses the same serializer.

Reinstall the extension before enabling the timestamp and serialization
flags. Unset the corresponding flag and restart Django to roll back each
bridge independently. Compare draft input, recipient lookup, timestamps,
and serialization using the same tests.

```sh
for mode in 0 1; do
    ZULIP_RUST_DRAFT_INPUT=$mode ZULIP_RUST_DRAFT_CHANNEL_ACCESS=$mode \
        ZULIP_RUST_DRAFT_DIRECT_ACCESS=$mode ZULIP_RUST_DRAFT_GROUPS=$mode \
        ZULIP_RUST_DRAFT_TIMESTAMP=$mode \
        ZULIP_RUST_DRAFT_SERIALIZATION=$mode ./tools/test-backend \
        zerver.tests.test_drafts zerver.tests.test_events.DraftActionTest \
        zerver.tests.test_home.HomeTest.test_limit_drafts
done
```

### Invalidate alert-word caches through Rust

Reinstall the extension and set `ZULIP_RUST_ALERT_WORD_CACHE=1` in Django.
The flag requires Zulip's default Memcached backend with one unauthenticated
server accepting the text protocol on a numeric loopback IP and port. This flag is independent
of `ZULIP_RUST_ALERT_WORDS`. Unset it to use Django's Memcached client.

Django resolves the active deployment prefixes and applies its cache key
version and any configured key function. Rust deletes the alert-word list
and matching automaton entries for each prefix and waits for a reply for
each delete. An unavailable cache or unrecognized reply raises a connection
error to the surrounding transaction. The standalone Rust HTTP listener
still serves alert-word reads.

For the real Memcached comparison, use a dedicated loopback server and set
`ZULIP_RUST_ALERT_WORD_CACHE_TEST_ADDRESS` to its IP and port. Run
`./tools/test-backend zerver.tests.test_alert_words.AlertWordMemcachedTest`
with the cache flag off and on. The connection failure case runs with the
Rust cache flag on.

### Share Django's alert-word cache namespace with zulip-http

On the same host as the Rust service, export the namespace using the
running deployment's Django settings:

```sh
./manage.py export_rust_alert_word_cache "$PWD/var/rust-alert-word-cache.json"
export ZULIP_RUST_ALERT_WORD_CACHE_MANIFEST="$PWD/var/rust-alert-word-cache.json"
```

The command uses the active deployment prefixes and Django's default key
function, including its configured prefix and version. It writes the JSON
with an atomic replacement. Publish it again when deployment prefixes or
Memcached settings change. The destination directory must already exist and
the service user needs read access to the file.

With the manifest configured and the usual [session settings](#read-alert-words-with-a-django-session)
in place, `/health/rust-alert-words` checks the current file and the
unauthenticated loopback Memcached connection. A missing or invalid file or
an unreachable server gives `503`. Republish the file or restore Memcached
to recover in the same Rust process. Use this check before enabling
[deletion through Rust](#delete-alert-words-through-rust).

Use the dedicated Memcached test address from the preceding section and
`ZULIP_RUST_HTTP_BIN` to run
`zerver.tests.test_alert_words.AlertWordsRustHTTPTest.test_alert_word_cache_manifest_readiness`.

### Test the Rust alert-word removal transaction

`http::alert_words::remove` takes exclusive access to a writable PostgreSQL
client, the cache manifest path, the authenticated user's ID and realm ID, and
words already lowercased with Python's rules. It deletes matching rows, clears
both realm caches using the current manifest, and returns the remaining words
after commit. A cache error rolls back the deletion. An empty list still clears
the caches and returns the current words. The [HTTP handler](#delete-alert-words-through-rust)
uses this transaction before publishing the event.

Run the opt-in integration test with an empty disposable PostgreSQL database
and a dedicated loopback Memcached instance. The test creates a `zulip` schema
and seeds both services. Use a new database for each run. Set the database DSN
and the Memcached address to those fixtures:

```sh
export ZULIP_RUST_ALERT_WORD_TEST_DATABASE='host=/var/run/postgresql dbname=zulip_rust_alert_word_test'
export ZULIP_RUST_ALERT_WORD_CACHE_TEST_ADDRESS=127.0.0.1:11212
export ZULIP_RUST_ALERT_WORD_TEST_DIR="$(mktemp -d)"
cargo test --manifest-path rust-backend/Cargo.toml --locked --features http \
    --test alert_word_removal -- --ignored
```

Remove the temporary directory and discard both service fixtures after the test.

## Run the mobile compatibility API over HTTP

`zulip-http` serves `GET /compatibility` and `HEAD /compatibility` directly in
Rust. Start it in the provisioned environment from the repository root so it
can read the compiled translation catalogs under `locale/`:

```sh
cargo run --manifest-path rust-backend/Cargo.toml --locked --features http --bin zulip-http -- 127.0.0.1:9997
```

In a second terminal in the same environment, use the development proxy to
route requests on the canonical development host to Rust:

```sh
source .venv/bin/activate
./tools/run-dev --rust-http-port 9997
```

The production configuration continues to route requests through Django.
The existing test cases run against Django by default. With the Rust server
running, run the same cases over HTTP by selecting its loopback port:

```sh
./tools/test-backend zerver.tests.test_compatibility
ZULIP_RUST_COMPATIBILITY_TEST_PORT=9997 ./tools/test-backend zerver.tests.test_compatibility
```

## Run the alert-word read API over HTTP

Set `ZULIP_RUST_DATABASE_URL` to a PostgreSQL connection string for the local
Zulip database and `ZULIP_RUST_EXTERNAL_HOST` to the base hostname without a
port. The database role needs read access to `zulip.zerver_userprofile`,
`zulip.zerver_realm`, and `zulip.zerver_alertword`. Use a local Unix socket
or loopback PostgreSQL connection.

```sh
export ZULIP_RUST_DATABASE_URL='host=/var/run/postgresql dbname=zulip user=zulip'
export ZULIP_RUST_EXTERNAL_HOST=zulipdev.com
cargo run --manifest-path rust-backend/Cargo.toml --locked --features http --bin zulip-http -- 127.0.0.1:9997
```

Send `GET /api/v1/users/me/alert_words` to the loopback listener with
`Host: <organization>.zulipdev.com` and HTTP Basic authentication. The user
name is the account email and the password is its API key. The base hostname
selects the root-domain organization. This direct development route supports
the standard realm subdomain layout.

To share the API quota, set `ZULIP_RUST_REDIS_URL` to Django's Redis database
0 and `ZULIP_RUST_RATE_LIMIT_RULES` to the effective
`RATE_LIMITING_RULES["api_by_user"]` as JSON, for example `[[60,200]]`. Use
`[]` for Django's empty rule list. Per-user PostgreSQL overrides take
precedence. `ZULIP_RUST_REDIS_KEY_PREFIX` defaults to the empty prefix used
outside tests. Basic Auth requests from the `internal` client are exempt
when the request originates at `127.0.0.1` or `::1`, or when
`ZULIP_RUST_DEBUG_RATE_LIMITING=1` mirrors Django's `DEBUG_RATE_LIMITING=True`.
Client names are case-insensitive for this check. Exempt requests still
authenticate and record activity when RabbitMQ is configured.

Set `ZULIP_RUST_CLIENT_IP_SOURCE=proxy` when the loopback listener is behind
a trusted proxy that overwrites `X-Real-IP` with the verified client address.
The supplied nginx include and the Rust read routes in `tools/run-dev` do
this. For a listener used directly, set `ZULIP_RUST_CLIENT_IP_SOURCE=peer`
to use the TCP peer address. With the setting unset, the server applies
the quota unless debug mode exempts the client.

To publish activity, set `ZULIP_RUST_AMQP_URL` to the AMQP endpoint and vhost
used by Django, including its credentials. Set
`ZULIP_RUST_USER_ACTIVITY_SHARDS` to Django's shard count if it differs from
`1`. The database role needs `SELECT` and `INSERT` on `zulip.zerver_client`
and `USAGE` on its ID sequence so new client names can be registered.
The PostgreSQL session remains read-only when activity is disabled. The
Redis and RabbitMQ settings are independent and optional for direct tests.
If PostgreSQL disconnects after startup, the next database-backed request
or readiness probe can reopen the connection. Requests that fail after
acquiring a connection return an error without retrying the operation.

If RabbitMQ disconnects after startup, the readiness probe or a subsequent
request reopens the connection and declares the activity and notification
queues. Requests fail with `503` while RabbitMQ is unavailable. The listener
does not resend a publication when its confirmation failed. If RabbitMQ
loses the connection after a database commit, the data change may already
be visible when the client receives `503`.

In a provisioned Zulip development environment, the comparison test starts Django
and the Rust binary on loopback and gives them the same test database with
committed fixtures.

```sh
source .venv/bin/activate
cargo build --manifest-path rust-backend/Cargo.toml --locked --features http --bin zulip-http
ZULIP_RUST_HTTP_BIN="$PWD/rust-backend/target/debug/zulip-http" \
    ./tools/test-backend zerver.tests.test_alert_words.AlertWordsRustHTTPTest
```

This suite also terminates the Rust connection in the test database and
checks that the same Rust process serves the original response after reconnecting.

To include the shared Redis and RabbitMQ test, create a dedicated RabbitMQ
vhost beginning with `zulip-rust-test-` and grant the development broker
user access. The test purges and reads its own activity queues in that vhost.

```sh
sudo rabbitmqctl add_vhost zulip-rust-test-alert-words
sudo rabbitmqctl set_permissions -p zulip-rust-test-alert-words zulip '.*' '.*' '.*'
ZULIP_RUST_HTTP_BIN="$PWD/rust-backend/target/debug/zulip-http" \
    ZULIP_RUST_ACTIVITY_TEST_VHOST=zulip-rust-test-alert-words \
    ./tools/test-backend zerver.tests.test_alert_words.AlertWordsRustHTTPTest
```

### Test RabbitMQ recovery

Use a separate test vhost so the recovery test can inspect and purge its
own queues. A TCP relay interrupts only the Rust listener's broker
connection. The test checks that a rejected deletion leaves the draft
intact, that readiness recovers on the same listener after 90 seconds,
and that the next deletion publishes one event for the owner.

```sh
sudo rabbitmqctl add_vhost zulip-rust-test-broker-recovery
sudo rabbitmqctl set_permissions -p zulip-rust-test-broker-recovery zulip '.*' '.*' '.*'
ZULIP_RUST_HTTP_BIN="$PWD/rust-backend/target/debug/zulip-http" \
    ZULIP_RUST_BROKER_RECOVERY_TEST_VHOST=zulip-rust-test-broker-recovery \
    ./tools/test-backend zerver.tests.test_rust_broker_recovery
sudo rabbitmqctl delete_vhost zulip-rust-test-broker-recovery
```

## Read alert words with a Django session

The direct Rust listener also serves `GET /json/users/me/alert_words` and
`HEAD` when session authentication is enabled. It reads Django's session
table and checks the signature and the current password-bound session hash.
The database role needs `SELECT` on `zulip.django_session` in addition to the
permissions above.

Use a private file containing only the current Django `SECRET_KEY`. Set
`ZULIP_RUST_DJANGO_SECRET_KEY_FILE` to its path and set
`ZULIP_RUST_DJANGO_AUTH_BACKENDS` to a JSON list of enabled Zulip authentication
backends whose sessions Rust should accept. For example, to accept development
login sessions:

```sh
export ZULIP_RUST_DJANGO_SECRET_KEY_FILE=/path/to/private/django-secret-key
export ZULIP_RUST_DJANGO_AUTH_BACKENDS='["zproject.backends.DevAuthBackend"]'
```

`ZULIP_RUST_SESSION_COOKIE_NAME` and `ZULIP_RUST_CSRF_COOKIE_NAME` default to
`sessionid` and `csrftoken`. When testing settings with secure cookie names,
set them to `__Host-sessionid` and `__Host-csrftoken`. The current implementation
uses the standard cookie path, SameSite policy, CSRF cookie age and login URL.
It reads database-backed sessions, including Zulip's cached database engine,
through PostgreSQL. Django manages session writes, key rotation and login.

Django and Rust allow these read methods without a CSRF token. Rust replaces a
malformed CSRF cookie and keeps the response private. Run
`AlertWordsRustHTTPTest.test_alert_words_session_and_csrf_parity` with
`ZULIP_RUST_HTTP_BIN` as above. The test creates its own committed sessions.

## Delete alert words through Rust

On the host running the Rust listener, run the exporter using the deployment's
Django settings and Python interpreter. The cache manifest is reloaded on each
deletion. Rust loads the Unicode tables at startup. Re-export the tables and
restart Rust when the Python runtime changes.

```sh
./manage.py export_rust_alert_word_cache "$PWD/var/rust-alert-word-cache.json" \
    --lowercase-output "$PWD/var/rust-alert-word-lowercase.json"
export ZULIP_RUST_ALERT_WORD_CACHE_MANIFEST="$PWD/var/rust-alert-word-cache.json"
export ZULIP_RUST_ALERT_WORD_LOWERCASE_FILE="$PWD/var/rust-alert-word-lowercase.json"
```

With the [alert-word read settings](#run-the-alert-word-read-api-over-http),
including `ZULIP_RUST_AMQP_URL`, start `zulip-http` to serve
`DELETE /api/v1/users/me/alert_words` with Basic Auth. The database role also
needs `DELETE` on `zulip.zerver_alertword`. The handler targets the default
`notify_tornado` queue unless [Tornado routing is configured](#route-write-events-to-multiple-tornado-processes).
The cache requires one unauthenticated loopback Memcached server using the
text protocol.

For `DELETE /json/users/me/alert_words`, also configure
[Django session authentication](#read-alert-words-with-a-django-session) and
set `ZULIP_RUST_WEB_POST_SCHEME` to the external scheme (`http` or `https`).
Use the `X-CSRFToken` header for this method. Rust checks any supplied Origin
against the request's origin. Under HTTPS, it requires a secure same-origin
Referer when the Origin header is absent.

The handler accepts the `alert_words` JSON array of strings from a form or the
query string. It clears both realm caches before database commit and publishes
the remaining list just for the affected user after commit. Unavailable cache
or broker services return `503`. A broker failure after commit can leave the
deletion persisted with its notification unconfirmed.

These settings enable DELETE on the direct listener. See the separate routing
steps for [the development proxy](#route-alert-word-deletion-through-the-development-proxy)
and [nginx staging](#stage-alert-word-deletion-in-nginx). Unset
`ZULIP_RUST_ALERT_WORD_LOWERCASE_FILE` and restart Rust to disable direct DELETE.
If using `ZULIP_RUST_WEB_POST_SCHEME` solely for alert-word deletion, unset it
as well.

For the comparison, set `ZULIP_RUST_ACTIVITY_TEST_VHOST` and
`ZULIP_RUST_ALERT_WORD_CACHE_TEST_ADDRESS` to the dedicated test instances
described above. From the provisioned checkout, run:

```sh
ZULIP_RUST_HTTP_BIN="$PWD/rust-backend/target/debug/zulip-http" \
    ./tools/test-backend zerver.tests.test_alert_words.AlertWordWriteHTTPTest.test_delete_http_cache_and_event_parity
```

Omit `ZULIP_RUST_HTTP_BIN` to run the Django baseline. The test uses a single
Tornado queue and compares its messages directly with the HTTP responses,
committed data and Memcached entries.

## Add alert words through Rust

After configuring [deletion](#delete-alert-words-through-rust), set
`ZULIP_RUST_ALERT_WORD_POSTS=1` and restart `zulip-http`. This enables `POST` on
the direct alert-word API and, with sessions and the external web scheme set,
on its web counterpart. The PostgreSQL role also needs `INSERT` on
`zulip.zerver_alertword` and `USAGE` on its ID sequence.

The handler checks the 100-character limit before trimming whitespace. It
discards empty words and matches existing words using the exported Python
lowercase rules. For duplicates within one request, it uses the last spelling
at the first occurrence's position. Like DELETE, it clears the realm caches
before commit and sends the updated list to the same user afterward.

A web POST accepts the form CSRF token or the `X-CSRFToken` header. The usual
POST method overrides for `GET`, `HEAD`, and `DELETE` also check CSRF. Remove
`ZULIP_RUST_ALERT_WORD_POSTS` and restart to disable direct POST. For proxy
routing, see [development](#route-alert-word-post-through-the-development-proxy)
and [nginx staging](#stage-alert-word-post-in-nginx).

Use the same fixtures as the DELETE comparison and run
`zerver.tests.test_alert_words.AlertWordWriteHTTPTest.test_post_http_cache_and_event_parity`.

## Route write events to multiple Tornado processes

Export the routing file with the deployment's Django settings after updating
its [Tornado sharding configuration](https://zulip.readthedocs.io/en/latest/production/system-configuration.html#tornado_sharding).
Django resolves its exact and regex hostname rules to an ordered list of
notification queues per organization.

```sh
./manage.py export_rust_tornado_routing "$PWD/var/rust-tornado-routing.json"
export ZULIP_RUST_TORNADO_ROUTING_FILE="$PWD/var/rust-tornado-routing.json"
```

Start or restart Rust with the file and the deployment's `ZULIP_RUST_AMQP_URL`.
Rust chooses the recipient's queue using the same user ID modulo rule as
Django. This applies to alert-word and saved-snippet changes. A missing
organization in the file causes a write to return `503` before modifying data.
Re-export and restart Rust when organizations or shard assignments change.
For a single Tornado process, the default queue is `notify_tornado`.

The [HTTP comparison](#delete-alert-words-through-rust) fixtures also support
`zerver.tests.test_alert_words.AlertWordWriteHTTPTest.test_delete_tornado_shard_parity`.

## Route alert-word reads through the development proxy

Start the Rust HTTP server with the database and session settings above. Set
`ZULIP_RUST_EXTERNAL_HOST` to Django's base hostname without the port, then start
the proxy with both options:

```sh
./tools/run-dev --rust-http-port 9997 --rust-alert-words
```

The proxy forwards `GET` and `HEAD` on `/api/v1/users/me/alert_words`
and `/json/users/me/alert_words` when the hostname selects the same realm
in Django and Rust. Use a standard realm hostname such as
`zulip.zulipdev.com:9991` with the default development settings.
Custom host mappings such as the default `localhost:9991` mapping to the
`zulip` realm are served by Django when the Rust mapping differs. Django also
serves `OPTIONS`, `POST`, `DELETE`, and other methods on these paths.

To restore Django reads, stop the proxy and restart it without
`--rust-alert-words`. Keep `--rust-http-port` if you still want Rust to
serve the mobile compatibility route. A Rust upstream error uses the proxy's
normal error handling.

The proxy smoke test uses committed fixtures and writes only to a disposable
clone of `zulip_test_template` whose name starts with `zulip_rust_proxy_`.
Point both services and the test at that clone. Use `TEST_EXTERNAL_HOST=testserver`,
`EXTERNAL_HOST=testserver:9981`, and the Rust base host `testserver`.
Configure Rust with `ZULIP_RUST_RATE_LIMIT_RULES='[[60,200]]'` and a Redis key prefix
unique to the clone. The Rust rate header distinguishes the upstream from
Django, where the test settings disable rate limiting. Start the proxy with
`--test --streamlined --rust-http-port 9997 --rust-alert-words` and run:

```sh
DJANGO_SETTINGS_MODULE=zproject.test_settings ZULIP_RUST_PROXY_EXPECT_RUST=1 \
    ./manage.py shell --no-imports -c 'from runpy import run_path; run_path("rust-backend/tests/check_alert_words_proxy.py", run_name="__main__")'
```

Restart the proxy without `--rust-alert-words` and repeat with
`ZULIP_RUST_PROXY_EXPECT_RUST=0`, leaving the Rust service running.

### Route alert-word deletion through the development proxy

Start Rust with the [alert-word DELETE settings](#delete-alert-words-through-rust).
To send both `GET` and `HEAD` and physical `DELETE` requests to Rust, run:

```sh
./tools/run-dev --rust-http-port 9997 --rust-alert-words --rust-alert-word-deletes
```

The supported host and exact paths are the same as for reads. A physical POST
using `method=DELETE` follows the selected POST route. A disconnect during a
proxied DELETE returns `502`. Restart the proxy without
`--rust-alert-word-deletes` to restore Django deletion. The read flag can be
toggled independently.

Run the same proxy smoke test with `ZULIP_RUST_PROXY_EXPECT_DELETE=1` when
the delete flag is enabled and `0` after rollback. Set
`ZULIP_RUST_PROXY_EXPECT_RUST` to match the read flag.

### Route alert-word POST through the development proxy

Start Rust with [alert-word POST enabled](#add-alert-words-through-rust) and
add `--rust-alert-word-posts` to `run-dev` alongside the Rust port. The option
selects the physical POST method, including requests with a `method` override.
Restart without the option to restore Django POST. The read and delete options
can be left enabled. Set `ZULIP_RUST_PROXY_EXPECT_POST` to `1` or `0` when
running the proxy smoke test.

## Read saved snippets through Rust

Start `zulip-http` with the PostgreSQL and host settings used for the
alert-word API. The database role also needs `SELECT` on
`zulip.zerver_savedsnippet`. `GET /api/v1/saved_snippets` and its `HEAD`
variant use the same Basic authentication, Redis quota and RabbitMQ activity
configuration as alert-word reads. The activity query is `get_saved_snippets`.

To use this API through the development proxy, start it with:

```sh
./tools/run-dev --rust-http-port 9997 --rust-saved-snippets
```

The proxy sends `GET` and `HEAD` to Rust for hostnames that select the same
realm in Django and Rust. The web route and write methods have separate
switches. Restart the proxy without `--rust-saved-snippets` to return API
reads to Django.

With the same test binary and database setup as above, run the HTTP comparison:

```sh
ZULIP_RUST_HTTP_BIN="$PWD/rust-backend/target/debug/zulip-http" \
    ./tools/test-backend zerver.tests.test_saved_snippets
```

Omit `ZULIP_RUST_HTTP_BIN` to run the same cases on Django alone.

## Read drafts through Rust

The direct listener serves `GET` and `HEAD` on `/api/v1/drafts` with Basic
Auth and on `/json/drafts` with the [Django session settings](#read-alert-words-with-a-django-session).
Use the same PostgreSQL, Redis and activity configuration as the other read
routes. The database role also needs `SELECT` on `zulip.zerver_draft`,
`zulip.zerver_recipient`, and `zulip.zerver_subscription`.

Rust checks the account's draft synchronization preference and returns only
its drafts. The response uses Django's ascending edit-time order, including
the same recipient IDs for channels, direct messages and drafts without a
recipient. See [proxy routing](#route-draft-reads-and-deletion-through-proxies)
to test the routes through development or staging.

```sh
ZULIP_RUST_HTTP_BIN="$PWD/rust-backend/target/debug/zulip-http" \
    ./tools/test-backend zerver.tests.test_drafts
```

## Delete drafts through Rust

Set `ZULIP_RUST_DRAFT_DELETES=1` and `ZULIP_RUST_AMQP_URL` before starting
the listener. The database role needs `DELETE` on `zulip.zerver_draft`.
Use the Django session settings and `ZULIP_RUST_WEB_POST_SCHEME` for web
deletion. Web `DELETE` uses the `X-CSRFToken` header.

The operation requires draft synchronization for the authenticated account.
Only a successfully deleted row produces a `drafts/remove` event, published
to its owner's Tornado queue after commit. Missing drafts and drafts owned by
a different account return the same `404` response.

With a dedicated `ZULIP_RUST_ACTIVITY_TEST_VHOST`, the drafts test suite
compares both DELETE routes and checks concurrent requests. Remove the
`ZULIP_RUST_DRAFT_DELETES` setting and restart to disable direct deletion.

## Create drafts through Rust

Set `ZULIP_RUST_DRAFT_POSTS=1` and configure PostgreSQL and RabbitMQ as
for draft deletion. Set `ZULIP_RUST_MAX_MESSAGE_LENGTH` to Django's
`MAX_MESSAGE_LENGTH` and `ZULIP_RUST_CROSS_REALM_BOT_EMAILS` to a JSON array
of Django's `CROSS_REALM_BOT_EMAILS`. For `POST /json/drafts`, also configure
the Django session and `ZULIP_RUST_WEB_POST_SCHEME`.

The database role needs access to channel and direct-message membership and
permission to insert drafts, groups, recipients, and subscriptions. It also
needs to update the new group's recipient and use the corresponding sequences.
The response returns draft IDs in request order. After the batch commits, the
listener publishes a `drafts/add` event to the authenticated user, including
for an empty batch.

Run the direct comparison with a dedicated RabbitMQ test vhost.

```bash
ZULIP_RUST_HTTP_BIN="$PWD/rust-backend/target/debug/zulip-http" \
    ZULIP_RUST_ACTIVITY_TEST_VHOST=zulip-rust-test-drafts \
    ./tools/test-backend zerver.tests.test_drafts.DraftCreateHTTPTest
```

Pass `--rust-draft-posts` alongside `--rust-http-port 9997` to enable
creation through the development proxy. For isolated nginx staging with
reads and deletes enabled, use `drafts-post-map.conf` in place of
`drafts-delete-map.conf` with the existing `drafts-routes.conf`. To roll
back creation, remove `--rust-draft-posts` or switch back to
`drafts-delete-map.conf` and reload nginx.

## Edit drafts through Rust

Set `ZULIP_RUST_DRAFT_PATCHES=1` to enable
`PATCH /api/v1/drafts/{draft_id}` and, with sessions and
`ZULIP_RUST_WEB_POST_SCHEME` configured, `PATCH /json/drafts/{draft_id}`.
Use the same PostgreSQL, RabbitMQ, message length, and cross-realm bot
settings as for [draft creation](#create-drafts-through-rust). The database
role needs permission to update drafts. Rust checks the input schema before
looking up the draft by ID and owner. It validates recipients after that
lookup and publishes a `drafts/update` event to the owner after commit.

Run the direct comparison with a dedicated RabbitMQ test vhost.

```bash
ZULIP_RUST_HTTP_BIN="$PWD/rust-backend/target/debug/zulip-http" \
    ZULIP_RUST_ACTIVITY_TEST_VHOST=zulip-rust-test-drafts \
    ./tools/test-backend zerver.tests.test_drafts.DraftEditHTTPTest
```

Use `--rust-draft-patches` with `--rust-http-port 9997` for development.
For isolated nginx staging with the full set of draft operations enabled,
replace `drafts-post-map.conf` with `drafts-patch-map.conf` and retain
`drafts-routes.conf`. To roll back editing, remove `--rust-draft-patches`
or restore `drafts-post-map.conf` and reload nginx. Unset
`ZULIP_RUST_DRAFT_PATCHES` and restart the listener to disable direct editing.

## Route draft reads and deletion through proxies

With [Rust draft deletion enabled](#delete-drafts-through-rust), use the two
independent development flags for the same supported realm hosts as alert words:

```sh
./tools/run-dev --rust-http-port 9997 --rust-draft-reads --rust-draft-deletes
```

For nginx staging, include `drafts-delete-map.conf` in the HTTP context and
`drafts-routes.conf` in `app.d/`. Use the sample host and port only in the test
environment or replace them with the verified target values. Validate with
`nginx -t` and reload. This forwards `GET` and `HEAD` on the two collection
paths and physical `DELETE` on their numeric detail paths. Django handles
POST, PATCH, and OPTIONS. When the Rust upstream is down, nginx returns its
API error response for routed requests.

To roll back deletion alone, remove `--rust-draft-deletes` in development or
replace `drafts-delete-map.conf` with `drafts-map.conf` and reload nginx.
To roll back all draft routing, also remove `--rust-draft-reads` or remove
`drafts-routes.conf` and reload after validation.

### Rehearse draft composition and rollback

Use a new [private Django fixture](#rehearse-saved-snippet-read-routing-and-rollback-locally)
with `TORNADO_PROCESSES = 1` in its test settings and only loopback networking.
From the fixture project, use the cached Rust listener and executables:

```sh
ZULIP_RUST_HTTP_BIN="$checkout/rust-backend/target/debug/zulip-http" \
  PYTHONPATH="$PWD" "$venv/bin/python" \
  "$checkout/rust-backend/tests/check_draft_workflow.py" \
  --fixture-root "$fixture_root" --nginx /usr/sbin/nginx \
  --uwsgi "$venv/bin/uwsgi" --venv "$venv" --openssl /usr/bin/openssl \
  --rabbitmq-server /usr/lib/rabbitmq/bin/rabbitmq-server --epmd /usr/bin/epmd
```

The rehearsal creates an ordinary draft using Basic Auth, edits it
using a Django session and its normal CSRF header, and checks both
lists and empty HEAD responses. It sends the draft as a direct message
through Django, then issues the separate draft deletion the client
normally makes. It checks the other account cannot see the owner's
draft and reads each owner-only draft notification from the private
RabbitMQ broker. Fractional edit timestamps survive in storage while
the API and events retain their integer timestamps.

After stopping Rust, the selected draft lists return 502 and a retained
draft remains in storage. Removing the optional route include and
reloading nginx restores the same edited draft and session; the user
can still send it through Django and clear it. This tests ordinary
synthetic composition over private TLS, not browser login, live
Tornado delivery or production. No defaults or independent HTTP
coverage change.

### Rehearse scheduled-message writes, reads, and rollback

Use the [same private Django and RabbitMQ fixture](#rehearse-draft-composition-and-rollback), replacing the script in that command with
`$checkout/rust-backend/tests/check_scheduled_message_workflow.py`.
Use only disposable test data and a loopback-only network namespace.

Basic Auth schedules a future direct message through Django. A Django
session sends a content edit through nginx's internal redirect using
the original PATCH body and CSRF header. Both API aliases then
reschedule through the opt-in Rust route. The rehearsal compares
responses, checks the sending client and the reset failure state, and
receives the owner-only update events from RabbitMQ. GET and HEAD
reflect the committed job and keep the peer's list empty.

Stopping Rust produces 502 on the opted-in reads and writes. Removing
the route include and reloading nginx restores access through Django.
The owner can still edit and cancel the retained job.

## Reschedule scheduled messages through Rust HTTP

Set `ZULIP_RUST_SCHEDULED_MESSAGE_RESCHEDULES=1` on the Rust listener
with local PostgreSQL and `ZULIP_RUST_AMQP_URL`. To enable the browser
alias, also configure Django sessions and `ZULIP_RUST_WEB_POST_SCHEME`.
On the isolated nginx host, use `scheduled-messages-reschedule-map.conf`
in place of `scheduled-messages-map.conf` and include
`scheduled-messages-routes.conf` in `app.d/`. Run `nginx -t` before
reloading. The sample map is scoped to the staging realm host.

The pilot accepts form-encoded PATCH requests that change only
`scheduled_delivery_timestamp` to an integer within Django's datetime
range. Unrecognized parameters appear in the success response under
`ignored_parameters_unsupported`. An unsupported request shape takes nginx's named internal
redirect to Django before Rust authenticates, records activity, or
writes. A RabbitMQ confirmation failure can return an error after the
reschedule commits.

To roll back PATCH routing, restore `scheduled-messages-map.conf` and
reload nginx. Unset the listener flag and restart after the proxy switch.

## Schedule direct messages through Rust HTTP

Use the same PostgreSQL, AMQP, session and proxy settings as for
[rescheduling](#reschedule-scheduled-messages-through-rust-http). Set
`ZULIP_RUST_SCHEDULED_DIRECT_WRITES=1` and set
`ZULIP_RUST_MAX_MESSAGE_LENGTH` to Django's `MAX_MESSAGE_LENGTH`.
This also enables timestamp-only edits. Use
`scheduled-messages-direct-map.conf` in place of the reschedule map.
Keep the named Django locations in `scheduled-messages-routes.conf`.

The pilot accepts form POSTs and PATCHes on both aliases. Use a JSON
list of recipient IDs. To resolve IDs outside the sender's realm, set
`ZULIP_RUST_CROSS_REALM_BOT_EMAILS` to a JSON array containing Django's
exact `CROSS_REALM_BOT_EMAILS` setting, as for drafts. Restart the
listener when it changes. Without this setting, foreign IDs go to
Django. With it, Rust checks the delivery address during lookup and
rejects unlisted foreign IDs as invalid. After checking visibility
and account status, it uses public addresses to exempt configured
bots from the single-realm rule for conversations.

On success, the writer lists unsupported query and form parameters
once each, in sorted order. Errors omit this list. Only creation reads
`read_by_sender`. A PATCH uses `client` from the query string or the
user agent. A body-only `client` is reported as ignored on PATCH.
POST requests with a method override still go to Django.

Rust checks for empty edits and required fields on a type change before
validating the delivery time. It checks the recipient shape after the
delivery time and, for edits, after checking ownership and job state.
Rust reports invalid user IDs and invalid topic characters before empty
messages or null bytes. It checks channel existence after validating the
body. If several requested IDs are missing or several accounts are
inactive, the first error within that group follows CPython's integer
set order. The writer limits the number of hash table slots inspected
during insertions and resizes. Exhausting that budget sends the
request to Django. Edits retaining the conversation use ascending
recipient IDs.
The writer checks missing fields, malformed JSON, incorrect JSON types,
unknown recipient types and conflicting `topic` and `subject` values
in the order of the Django view's parameters. On creation,
`read_by_sender` precedes `to` and `type`. For edits, `type` and
`scheduled_delivery_timestamp` precede `to`. These errors still require
authentication, CSRF checks for web requests, quota and user activity.
Invalid fields never acquire the scheduled message lock or publish a
message change. Integer values outside the supported ranges and POST
method overrides still go to Django.
For guests, Rust checks visibility through group membership or shared
subscriptions before checking account status. Only a visible, inactive
recipient can produce the error containing the user's public email.
Mirror dummy accounts are exempt from the activity check. Rejections
at this stage leave no new group or subscriptions. Realm-wide file
visibility alone does not authorize guest access. Rust checks the participants'
send permissions, then the sender's right to initiate the conversation
or the presence of a sent message. If either DM policy rejects a new
conversation, a POST retains the group, recipient and subscriptions.
A PATCH rolls them back with the edit. Neither publishes a scheduled
message event. A guest who cannot see the recipients is rejected before
group creation.
After visibility checks, bot senders and senders addressing only bots
or themselves are exempt from the two DM policies. Adding another human
recipient to a DM sent by a human restores the regular policy checks.
The renderer accepts simple paragraphs, Markdown headings with one to
six leading hashes, horizontal rules and Markdown tables. It normalizes
CRLF and CR for rendering and preserves internal line endings in storage.
Paragraphs can mix scripts and retain combining marks, including Arabic
vowel marks and decomposed accents. Upload labels and paths accept Unicode
letters and numbers. Emoji sequences such as keycaps still require the
emoji catalog.
The writer also recognizes bare web addresses, email and application
links using the native autolinker. It escapes queries and keeps the full
display text when rewriting same-realm upload links. These links use the
same attachment permission checks as explicit Markdown links. Code spans
remain literal. URL embeds are deferred until delivery. Links requiring
external media previews, unsupported suffixes, ambiguous boundaries and
file URLs still use Django. When upgrading the pinned `tlds` package, run
`tests/check_autolink_parity.py` as described below with the additional
`--update-scheduled-tlds` option and rebuild the listener.
Explicit Markdown links can also carry a label and an optional title.
The writer retains literal label text, uses the sanitized URL for
an empty label and supports ordinary root-relative links and fragments.
The upload parser still controls local file claims. Reply links to a
local channel or DM with a message ID preserve the sender and excerpt
as separate fields with automatic text direction. Both the vertical
bar and legacy encoded middle dot separators work. Decimal character
references from the web composer remain intact. Ambiguous escapes
and labels requiring mention expansion go to Django.
Inline `<time:2024-03-01T01:15+03:30>` timestamps keep their original
display text and use UTC in the HTML `datetime` attribute. Invalid
calendar dates are escaped. Unsupported separators and incomplete
timestamps go to Django. Code spans preserve the literal syntax.
Each line can mix emphasis, strikethrough, inline code and local Markdown
links to PDF, plain text, CSV, JSON, ZIP and common office documents.
Inline code supports matching runs of backticks across lines in paragraphs
and ordinary blockquotes. The delimiter length can exceed the length of any
backtick run inside the code. Text inside a span retains spaces and line
breaks without claiming uploads or triggering linkifiers. Blank lines and
new blocks end the paragraph.
The writer preserves complete named and decimal HTML references and
hexadecimal references with a lowercase `x`. It escapes literal
ampersands and displays references inside code as literal text.
The writer also accepts source and configuration files such as `.rs`,
`.py`, `.yaml` and `.toml`. Simple download queries and fragments
stay in the rendered URL. The attachment lookup uses only the path,
preserving encoded spaces and non-ASCII bytes. A suffix that could
trigger a video preview, such as `?name=video.mp4`, still goes to Django.
Rust normalizes and truncates the text before
collecting links. It ignores document syntax inside code spans. Nested
inline markup and unsupported block syntax go to Django. The writer
deduplicates visible upload paths across all blocks. It refreshes
unknown realm visibility in one query and claims authorized files in
another, checking receipts and group permissions separately for each
private file. Existing links remain attached without another claim.
Message length bounds the number of document and image paths.
Tables can have outer pipes and per-column alignment. The renderer pads
short rows, drops cells past the header width and ignores pipes inside
inline code. Only visible cells contribute attachment links. To bound
padding and output size, tables whose column count times input line
count exceeds 4096 go to Django.
Four leading spaces or a tab at the start of a block can introduce
plain code. Rust inserts list separators before expanding tabs and
escapes the code without expanding emoji or claiming document links.
Backtick and tilde fences also support plain code. An untagged fence
uses the authenticated realm's `default_code_block_language`. The
writer reads it from `zerver_realm` when the source includes a possible
fence. The empty language, `text`, `txt` and `plain` are supported.
Valid `json` and `json-object` fences use the same token classes as Pygments.
JSON-like snippets containing comments or incomplete expressions use Django.
The `diff` and `udiff` fences preserve unified and context diff highlighting.
The `quote` and `quoted` fence tags produce separate blockquotes.
The `spoiler` tag renders its optional title and content independently.
Mentions in spoilers still require the usual permissions. Plain code,
quotes and spoilers can appear inside fenced quotes and spoilers when
their block boundaries are supported. A plain fenced code block at the end
of a quote keeps Django's paragraph and line break. Fenced code stays
literal at every level. Empty unclosed quotes, ambiguous closing quote
markers, other highlighted languages and shebangs go to Django.
Blockquotes accept up to 16 nested levels. A line without a quote
marker can continue the previous quote. Blank lines between quotes
start new blocks. Document links in a quote can claim attachments,
while code in the quote preserves the link as text. Ambiguous empty
markers and deeper nesting still go to Django.

The writer resolves user mentions by name, numeric ID or exact name
and ID. Name-only lookup requires `ZULIP_RUST_CROSS_REALM_BOT_EMAILS`
to include the same candidates as Django. Quoted mentions and inactive
users are silent. Guest visibility filters the lookup before rendering.
Unresolved references, including hidden users, can render as ordinary
emphasis using only the supplied text. Addressing a DM to a hidden
recipient still fails. Direct messages support channel and topic
wildcards. The candidate query and renderer share the same ID parser.
It accepts decimal digits from Unicode 13, including Persian digits,
mixed scripts and leading zeroes. Ambiguous names, newer decimal
digits, unsupported display characters and excessive duplicate
database matches still require Django.
Only the owner receives the scheduling event.

For custom and system groups the writer checks all mention policies
in one query using the sender's direct and inherited memberships.
It uses the configured cross-realm bot list
for restricted policies. Quoted, silent and deactivated groups do not
require mention permission. A change to the recipient rechecks the
original content. Messages with multiple distinct group permission
errors go to Django because the first error depends on database order.
System group labels use the Markdown worker's English default even
on localized requests. Permission errors retain the raw group name.

Channel links such as `#**Denmark**`, `#**Denmark>release**` and
`#**Denmark>release@42**` require an exact channel name and content
access for the sender. A bot cannot use its owner's subscription for
this lookup. Topic links without a message ID use the latest matching
message in public history or the sender's latest matching receipt in
protected history. A single query checks the history of all accessible
topic links, including mixed public and protected channels. Explicit
IDs keep their original digits. The writer needs read access to
`zulip.zerver_usermessage`. For an unknown or inaccessible channel,
the original text can render as ordinary bold Markdown after a literal
`#`. The output contains no resolved channel ID or history. This also
applies to nonempty topics in empty-topic-only channels. Ambiguous
names containing `>` and unsupported emphasis still go to Django.

Ordered lists preserve the initial number, including Persian digits
and leading zeros. Unordered lists can mix `*`, `+` and `-` markers.
Rust handles continuation lines, blank lines between items and nested
lists of the same type. Lists and quotes share a 16-level nesting
limit. A nested change of list type or a separate indented paragraph
following a list still requires Django.

Rust reads custom linkifiers in realm order on every render. It
recognizes up to 32 patterns with a literal ASCII prefix containing
`#` or `-` and an ID capture of `(?P<id>[0-9]+)` or
`(?P<id>[0-9]{2,8})`. A repository capture of
`(?P<repo>[a-zA-Z-_0-9]+)#` can precede the ID. The HTTPS template
must have a fixed host and simple path substitutions. Links in code
and labels of existing links are left alone. For any other pattern
the writer checks whether a required `#` or `-` in the literal prefix
is absent from the inline text. If it cannot exclude a match, nginx
passes the request to Django. Recipient-only edits validate the
original content again but preserve the previously stored HTML.
Dates with hyphens, percentages, arithmetic signs, underscores and
ordinary text such as `@team` and `#tag` survive as written when no
link or mention matches. Ambiguous block prefixes in list items and
emphasis containing possible linkifiers still go to Django.

For attachment changes, Rust checks access and updates the links in the
scheduled message transaction. It publishes the owner's event after commit.
An error confirming publication can occur after the message is saved.

For absolute document links, set `ZULIP_RUST_SCHEDULED_REALM_URLS` to a
JSON object mapping numeric realm IDs to Django's canonical `Realm.url`
values, for example `{"1":"https://chat.example.com"}`. Keep this mapping
in sync with realm host changes. Rust uses the authenticated realm ID.
It preserves the absolute URL if only the scheme differs. A different
host or port, or an absent entry, sends absolute links to Django.
Root-relative links work with the default empty mapping.

The scheduled writer needs `SELECT` on `zulip.zerver_imageattachment`
to check upload metadata, even for links in code or with document
extensions. To enable pending thumbnails, set
`ZULIP_RUST_SCHEDULED_INLINE_IMAGE_PREVIEW` to `1` or `0` to match Django's
`INLINE_IMAGE_PREVIEW`. Either value requires permission to declare
and publish to the durable RabbitMQ `thumbnail` queue. Without the
setting, messages matching image metadata go to Django.

When both the site and realm allow inline previews, root-relative
image links in paragraphs get previews in link order. List items keep
their previews inside the item. Headings and table cells append them
at the end of the document. Each URL must appear outside quotes at
least once. The first occurrence in breadth-first order determines
the preview's position and title. More than 24 distinct unquoted
URLs suppress automatic previews. Explicit Markdown images pointing to a local
upload such as `/user_uploads/1/a/photo.png` render in place each time, even
when automatic previews are off. Both forms use a loading placeholder
while the thumbnail is pending. For existing thumbnails the writer
uses the repository's 840×560 WebP defaults, selects the animated
variant for multiple frames and uses the largest stored pixel area
for a transcoded image. Keep the output formats and inline MIME list
in sync with `zerver/lib/thumbnail.py` and `zerver/lib/mime_types.py`.
Unsupported metadata still goes to Django.
Discovery scans the Markdown source before rendering, so
even a link inside code can queue work without claiming the file.
Each pending image queues once per render in image ID order. Creation
publishes before saving the scheduled message. Edits publish after
commit, before the owner event. The limit of 24 distinct unquoted
URLs affects automatic preview HTML only. The writer still checks
every attachment and queues all pending thumbnails.

For root-relative uploads, explicit Markdown embeds can also render
audio. The writer checks the attachment's stored Content-Type in the
authenticated realm, excluding files with image metadata. The title
is optional. If neither an image row nor a supported audio type
matches the complete local URL, the original embed syntax remains
visible and the bare path still goes through attachment checks.
Complex Content-Type values can still require Django. Ordinary
links to MP4, MPG4, M4V, MOV, QT and WebM files can generate a video
preview even without an image row. For paths matched by the upload
scanner, an ordinary link can claim a file regardless of its extension.
Rust matches the full URL for video detection, ignoring one compression
suffix (`.gz`, `.Z`, `.bz2`, `.xz` or `.br`). For example, `clip.mp4?dl=1`
has no video preview, while `doc.pdf?name=clip.mp4` has one. Only the
path identifies the attachment. Named Markdown links to supported HTTPS
images can also generate previews using the
[Camo configuration](#record-onboarding-steps-and-schedule-the-video-reminder-through-rust).
The site and realm image preview settings, quote rules and 24-URL limit
apply. Django handles bare external image URLs and previews that require
provider-specific URL rewriting or fetching.

For Unicode emoji and shortcodes, set
`ZULIP_RUST_SCHEDULED_EMOJI_CODES_FILE` to the deployment's
`static/generated/emoji/emoji_codes.json` and grant the writer
`SELECT` on `zulip.zerver_realmemoji`. Restart the listener when the
catalog changes. For custom images use the
[custom emoji upload root](#read-custom-emoji-through-rust) setting
`ZULIP_RUST_EMOJI_URL_BASE`, which also enables the emoji read routes.
If the root is unset, requests needing custom images go to Django.
Rust looks up active custom names in the authenticated realm on each
write. They override standard shortcodes. Unicode characters retain
their standard names. Inline code preserves the original syntax.
Ambiguous asterisk keycaps next to emphasis still go to Django.

The listener verifies all 12 emoticon conversions against the same
catalog at startup. When text includes a possible emoticon, the writer
reads `zerver_userprofile.translate_emoticons` for the sender. A
translated smile or heart always uses the standard Unicode emoji.
With translation off, Rust preserves the text and escapes HTML. Without
the catalog, possible translations such as a trailing `(:` go to Django.

nginx forwards unsupported shapes to Django. Checks that depend on the
account or locked job run after authentication and before charging quota
or publishing activity. Run the [private rehearsal](#rehearse-scheduled-message-writes-reads-and-rollback)
with `--direct-writes` on an exclusive disposable database. It temporarily
changes DM policies and the default code block language, toggles the
sender's emoticon setting, and adds a ticket linkifier and a custom
emoji in the synthetic realm. It also temporarily deactivates test
recipients with Django's account status helper. It restores these
settings on exit. Start with emoticon translation off for Hamlet.
The cross-realm cases require a human in a different realm and an
active trusted bot in another realm with no existing DM group with
Hamlet. The rehearsal removes the temporary group on exit.
Use a realm with one active generic bot and no
pending messages for the bot. The group rejection cases need an unused
DM group consisting of Hamlet, Cordelia and the first three other active
humans by ID. They delete only the synthetic group and its recipient
after each case. The fixture and uWSGI share a temporary Django
file cache so policy changes invalidate cached user profiles.
The emoji check requires the standard rocket shortcode to be available.
It creates, deactivates and removes a synthetic custom override.
For rollback, restore the original read map, test and reload nginx,
then restart the listener with the write flags disabled.

## Schedule channel messages through Rust HTTP

On the [scheduled DM pilot](#schedule-direct-messages-through-rust-http),
add `ZULIP_RUST_SCHEDULED_CHANNEL_WRITES=1` to the listener. It uses
the same map and rollback procedure. Run the private rehearsal with
`--channel-writes` to include both channel and DM cases. The disposable
fixture requires the Denmark and core team channels and the
hamletcharacters group. It temporarily changes posting permissions,
topic creation, topic policy and archive status on Denmark, then
restores the original values. For wildcard mentions Denmark needs
between one and 15 active subscribers. The fixture temporarily changes
the realm's wildcard permission, adds test users, subscriptions,
a message and reactions, then restores the setting and removes the
synthetic data. It requires the Persian Django catalog
for localized invalid-topic errors. It temporarily changes and restores
the hamletcharacters group's mention policy and deactivation status.
During the guest cases the fixture
limits access to the full user directory to members, then restores
the original permission. Polonius must subscribe to Verona, be absent
from Denmark and have no existing conversation with Imported User.
For the bot cases, the generic bot's owner must be an organization
owner subscribed to core team. The bot itself must be unsubscribed.
The rehearsal temporarily changes the channel's posting and topic
creation groups, the bot's last reminder time and active subscriptions
to Denmark. It also triggers a real owner alert in the isolated
database, verifies the notification and message receipts, and deletes
the test message and any group created for it.
The attachment cases also temporarily change the core team history
setting, subscriber management group and Hamlet's active subscription.
They check a private upload before and after a receipt, a group grant
and a move to a public channel, then restore the fixture.

Use an integer channel ID and a topic for creation or a change to
channel type. For content or recipient changes Rust checks channel
access, group membership, existing topics and the effective topic
policy. A topic-only edit follows Django's separate validation rules.
The pilot can move a scheduled message between a channel and a DM.
It retains the DM pilot's limits on Markdown and linkifiers. For active
human senders it handles missing, archived and inaccessible channels.
Posting and access checks precede topic creation and topic policy.
The listener also needs `SELECT` on `zulip.zerver_reaction` for topic
wildcards. Channel wildcards count active subscribers. Topic wildcards
count distinct authors and people who reacted, including the sender
even on a first post. Above 15 people the sender must belong to the
realm's `can_mention_many_users_group`. The channel check comes first.
Silent mentions and code do not trigger either check.

The empty-topic label uses the sender's language. The surrounding
error message uses the language of the request. For generic bots with
an active owner in the same realm, Rust checks the owner's subscription
and posting and topic creation groups. For a missing channel or one
with no active subscribers, Rust checks the bot's `last_reminder`
against the one-minute owner alert interval. A recent alert suppresses
another DM. Add `--memcached /usr/bin/memcached` to the channel rehearsal
to test new alerts against a private loopback cache shared by the test
process, Django and Rust. Without it, nginx sends requests needing a
new alert to Django.

To enable new alerts on the test listener, set
`ZULIP_RUST_SCHEDULED_BOT_ALERTS` to a JSON object with these fields.

| Field                    | Value                                                                            |
| ------------------------ | -------------------------------------------------------------------------------- |
| `notification_bot`       | Django's `NOTIFICATION_BOT`, also present in `ZULIP_RUST_CROSS_REALM_BOT_EMAILS` |
| `offline_threshold_secs` | Positive integer matching `OFFLINE_THRESHOLD_SECS`                               |
| `address`                | Loopback Memcached socket address, for example `127.0.0.1:11211`                 |
| `cache_prefix`           | Current wire prefix from `cache.make_key(KEY_PREFIX)`                            |
| `key_prefixes`           | Array of wire prefixes for all active deployments, including the current one     |

Use the same realm origins, translation catalogs and Memcached instance
as Django. The listener writes the encoded message under the current
prefix and invalidates the sending bot's profile keys across deployments.
The writer needs access to notification preferences, presence, devices,
muted users and alert words. It must also be able to insert messages
and user messages, allocate their IDs and update `last_reminder`.
A successful POST to an empty channel uses a separate database
connection for the notification. A rejected POST can also deliver the
DM. During an edit the alert shares the scheduled message transaction.
Its Tornado event is published only on commit, before the schedule
update. Missing configuration, an unavailable cache at preflight,
matching alert words or unsupported channel link syntax leave the
request with Django. Unset the variable to restore that routing for
all new alerts.

For a separate accounting check, add `--redis-server /usr/bin/redis-server`
to the rehearsal command. It starts an isolated Redis and measures one
user's writes before enabling Rust, with routing enabled and after
restoring Django. It checks that rejected edits consume quota and record
activity without publishing a message change. Use `--channel-writes` to include both channel and DM
requests. Run the normal rehearsal without the Redis argument to check
the broader edit and rollback matrix.

### Rehearse reminder creation, cancellation, and read rollback

Use the [same private Django and RabbitMQ fixture](#rehearse-draft-composition-and-rollback),
replacing the script with `$checkout/rust-backend/tests/check_reminder_workflow.py`.
The fixture creates a synthetic direct message; no delivery worker is run.

Basic and session requests create reminders through Django and cancel them
using the session's CSRF header. Both opt-in Rust lists show the committed
cards in delivery-time order, preserve the note and message reference,
return empty HEAD bodies, and do not show the owner's cards to the peer.
The harness verifies one owner-only broker event per write.

While Rust is stopped, its opt-in reads return 502, but Django can still
create and cancel reminders. Removing the route include and reloading
private nginx restores the same retained card and selected headers through
Django. No reminder is delivered. This test changes no route configuration,
default, or independent HTTP coverage count.

## Read organization linkifiers through Rust

The listener serves `GET` and `HEAD` on `/api/v1/realm/linkifiers` with Basic
Auth and on `/json/realm/linkifiers` with the [Django session settings](#read-alert-words-with-a-django-session).
The Rust database role needs `SELECT` on `zulip.zerver_realmfilter`. The
query reads the authenticated account's organization from PostgreSQL in
linkifier precedence order. It reads the saved templates without Django's
linkifier cache. The existing Redis quota and RabbitMQ activity settings
also apply to linkifier requests.

```sh
ZULIP_RUST_HTTP_BIN="$PWD/rust-backend/target/debug/zulip-http" \
    ./tools/test-backend zerver.tests.test_realm_linkifiers
```

### Route linkifier reads through proxies

```sh
./tools/run-dev --rust-http-port 9997 --rust-linkifier-reads
```

For nginx staging, include `linkifiers-map.conf` in the HTTP context and
`linkifiers-routes.conf` in `app.d/`. Confirm that both services resolve the
allowlisted host and port to the same organization before enabling the routes.
`PATCH` and `OPTIONS` use Django. Remove the development option or the
`linkifiers-routes.conf` include and reload nginx after validation to roll back.

## Read allowed organization email domains through Rust

The listener serves `GET` and `HEAD` on `/api/v1/realm/domains` with Basic
Auth and on `/json/realm/domains` with the [Django session settings](#read-alert-words-with-a-django-session).
The Rust database role needs `SELECT` on `zulip.zerver_realmdomain`. The
response contains the authenticated organization's domains and their
`allow_subdomains` values. The existing Redis quota and RabbitMQ activity
settings apply to these reads.

```sh
ZULIP_RUST_HTTP_BIN="$PWD/rust-backend/target/debug/zulip-http" \
    ./tools/test-backend zerver.tests.test_realm_domains
./tools/run-dev --rust-http-port 9997 --rust-realm-domain-reads
```

For nginx staging, include `realm-domains-map.conf` and
`realm-domains-routes.conf` in the same contexts as the linkifier files
above. Confirm that the allowlisted host and port resolve to the same
organization in both services. Domain creation, editing, and deletion
use Django. To roll back reads, remove the development option or the
`realm-domains-routes.conf` include and reload nginx after validation.

### Rehearse realm-domain read routing and rollback locally

Use the [private saved-snippet fixture](#rehearse-saved-snippet-read-routing-and-rollback-locally)
with `check_realm_domains_read_proxy.py` instead and omit `--requests`.
Use two synthetic organizations with distinct domain lists. The same
[optional loopback TLS check](#verify-the-local-tls-readiness-gate) also applies.
Ordinary authenticated members see their organization's list, including each
entry's `allow_subdomains` value. Compare the list without depending on row
order, but do not discard duplicates. Missing credentials, realm mismatches,
HEAD body handling, and routing of OPTIONS and detail GETs are also checked.

The existing read include opts in both the API and web paths on the
allowlisted host. When Rust stops, mapped GET and HEAD requests return
`502` and excluded requests stay on Django. Remove the single include, run
`nginx -t`, and reload the private nginx to restore both routes. The
rehearsal does not issue write requests or change the host configuration.
It does not validate production ingress, Redis quota, or RabbitMQ activity.

## Read custom profile field definitions through Rust

The listener serves `GET` and `HEAD` on `/api/v1/realm/profile_fields` with
Basic Auth and on `/json/realm/profile_fields` with the
[Django session settings](#read-alert-words-with-a-django-session). The Rust
database role needs `SELECT` on `zulip.zerver_customprofilefield`. The
response contains the authenticated organization's field definitions in
display order. The existing Redis quota and RabbitMQ activity settings
apply to these reads.

```sh
ZULIP_RUST_HTTP_BIN="$PWD/rust-backend/target/debug/zulip-http" \
    ./tools/test-backend zerver.tests.test_custom_profile_data
./tools/run-dev --rust-http-port 9997 --rust-profile-field-reads
```

For nginx staging, include `profile-fields-map.conf` in the HTTP context
and `profile-fields-routes.conf` in `app.d/`. Confirm that the allowlisted
host and port resolve to the same organization in both services. `POST`,
`PATCH`, `OPTIONS` and field-specific URLs use Django. To roll back the
reads, remove the development option or the `profile-fields-routes.conf`
include and reload nginx after validation.

## Read navigation views through Rust

The listener serves `GET` and `HEAD` on `/api/v1/navigation_views` with Basic
Auth and on `/json/navigation_views` with the
[Django session settings](#read-alert-words-with-a-django-session). The Rust
database role needs `SELECT` on `zulip.zerver_navigationview`. The response
contains the authenticated user's saved navigation views. The existing
Redis quota and RabbitMQ activity settings apply to these reads.

```sh
ZULIP_RUST_HTTP_BIN="$PWD/rust-backend/target/debug/zulip-http" \
    ./tools/test-backend zerver.tests.test_navigation_views
./tools/run-dev --rust-http-port 9997 --rust-navigation-view-reads
```

For nginx staging, include `navigation-views-map.conf` in the HTTP context
and `navigation-views-routes.conf` in `app.d/`. Confirm that the allowlisted
host and port resolve to the same organization in both services. This setup
sends `POST`, `OPTIONS` and fragment-specific URLs to Django. To roll back the reads,
remove the development option or the `navigation-views-routes.conf` include
and reload nginx after validation.

### Create navigation views through Rust

Set `ZULIP_RUST_NAVIGATION_VIEW_POSTS=1` and configure
[RabbitMQ activity and notifications](#run-the-alert-word-read-api-over-http).
Grant the Rust database role `INSERT` on `zulip.zerver_navigationview`
and `zulip.zerver_realmauditlog`, with access to the sequences used by
both tables. Browser POST also requires Django session settings and
`ZULIP_RUST_WEB_POST_SCHEME=http` or `https`, matching the external
scheme. The API uses Basic Auth.

Rust stores the view and its audit entry in one transaction. The owner's
`navigation_view/add` event is published after commit. If notification
confirmation fails after commit, the view and audit entry can already
exist when the client receives an error.

Run the direct comparison with a dedicated RabbitMQ test vhost. Omit
`ZULIP_RUST_HTTP_BIN` to run the Django baseline.

```sh
ZULIP_RUST_HTTP_BIN="$PWD/rust-backend/target/debug/zulip-http" \
    ZULIP_RUST_ACTIVITY_TEST_VHOST=zulip-rust-test-alert-words \
    ./tools/test-backend zerver.tests.test_navigation_views
./tools/run-dev --rust-http-port 9997 --rust-navigation-view-posts --rust-navigation-view-reads
```

For nginx staging, replace the read map with
`navigation-views-post-map.conf` and keep the routes include. Validate
and reload nginx. Restore `navigation-views-map.conf` and reload to
return POST to Django while keeping GET and HEAD on Rust. In development,
remove `--rust-navigation-view-posts` for the same rollback.

### Edit and delete navigation views through Rust

Set `ZULIP_RUST_NAVIGATION_VIEW_DETAILS=1` with the same RabbitMQ, session,
and scheme settings as for creation. Grant the Rust database role
`UPDATE` and `DELETE` on `zulip.zerver_navigationview`. It also needs
the audit table and sequence permissions used for creation.

`PATCH` and `DELETE` use the authenticated user's fragment, including
fragments with slashes. Web requests use the CSRF header. Each patch
records the old and new value of each supplied field in the same transaction
as the update. Each successful delete records the deleted fragment.
The corresponding owner-only event is published after commit.

Use `--rust-navigation-view-details` in development. In nginx staging,
keep the navigation view collection config and add
`navigation-views-detail-map.conf` and `navigation-views-detail-routes.conf`
in the HTTP context and `app.d/` respectively. Make the host and port
match the collection map, validate and reload nginx. The detail route sends
physical PATCH and DELETE to Rust. Django handles OPTIONS and POST method
overrides. Remove the development option or the detail includes to return
the two methods to Django while preserving the collection routes.

## Read uploaded files through Rust

The listener serves `GET` and `HEAD` on `/api/v1/attachments` with Basic Auth
and on `/json/attachments` with the
[Django session settings](#read-alert-words-with-a-django-session).
Grant the Rust database role `SELECT` on `zulip.zerver_attachment`,
`zulip.zerver_attachment_messages` and `zulip.analytics_realmcount`.

The list contains the authenticated user's attachments and their linked
message IDs. Organization usage is the latest daily byte count plus
uploads at or after that count's cutoff. Rust calculates it from PostgreSQL
per request.

```sh
ZULIP_RUST_HTTP_BIN="$PWD/rust-backend/target/debug/zulip-http" \
    ./tools/test-backend zerver.tests.test_attachments
./tools/run-dev --rust-http-port 9997 --rust-attachment-reads
```

For nginx staging, install `attachments-map.conf` in the HTTP context and
`attachments-routes.conf` in `app.d/` for the verified organization host
and port. Validate and reload nginx. To roll back, remove the development
option or remove the nginx routes include, validate and reload. Attachment
detail requests, uploads and OPTIONS use Django.

### Rehearse the attachment lifecycle and rollback

In a new [private Django fixture](#rehearse-saved-snippet-read-routing-and-rollback-locally),
seed the database before choosing an empty, owner-private local upload
directory under the fixture root. In that test settings module only,
set `DEVELOPMENT = True` for local file responses. Set `LOCAL_UPLOADS_DIR` to that directory
and `LOCAL_FILES_DIR` to its `files` subdirectory. From the fixture project,
inside the loopback-only namespace:

```sh
ZULIP_RUST_HTTP_BIN="$checkout/rust-backend/target/debug/zulip-http" \
  PYTHONPATH="$PWD" "$venv/bin/python" \
  "$checkout/rust-backend/tests/check_attachment_workflow.py" \
  --fixture-root "$fixture_root" --nginx /usr/sbin/nginx \
  --uwsgi "$venv/bin/uwsgi" --venv "$venv" --openssl /usr/bin/openssl
```

The rehearsal uploads two small text files through Django and links each
to a direct message, including a new upload while the Rust list is
selected. It compares Basic and Django-session lists, message links,
organization upload usage, and empty HEAD responses. The recipient can
download the shared bytes from Django without seeing the sender's files
in their own list. Rust outage leaves Django downloads working; removing
the optional route include and reloading nginx restores both lists on
the same session.

This gate uses private nginx/uWSGI, verified TLS, and local development
storage. It does not test production file offload, S3, usage under load,
request rate limits or activity delivery. The distinct routes, defaults,
and independent HTTP coverage do not change.

## Read custom emoji through Rust

Set `ZULIP_RUST_EMOJI_URL_BASE` to the public upload root from the Django
deployment. This enables `GET` and `HEAD` on `/api/v1/realm/emoji` with
Basic Auth and on `/json/realm/emoji` with the
[Django session settings](#read-alert-words-with-a-django-session).
The root is `/user_avatars/` for local uploads. For S3 it includes the
configured path and CDN or bucket host.

```sh
./manage.py shell --verbosity 0 -c 'from zerver.lib.upload import get_public_upload_root_url; print(get_public_upload_root_url())'
```

Grant the Rust database role `SELECT` on `zulip.zerver_realmemoji`. The
response includes active and deactivated uploads with a stored filename.
Animated emoji include the still image URL.

```sh
ZULIP_RUST_HTTP_BIN="$PWD/rust-backend/target/debug/zulip-http" \
    ./tools/test-backend zerver.tests.test_realm_emoji
./tools/run-dev --rust-http-port 9997 --rust-realm-emoji-reads
```

For nginx staging, install `realm-emoji-map.conf` in the HTTP context and
`realm-emoji-routes.conf` in `app.d/` for the verified organization host and
port. Validate and reload. To return the reads to Django, remove the
development option or the nginx routes include and reload after validation.
Emoji uploads, deactivation and OPTIONS use Django.

## Read bot storage through Rust

The listener serves `GET` and `HEAD` on `/api/v1/bot_storage` with Basic
Auth and on `/json/bot_storage` with the
[Django session settings](#read-alert-words-with-a-django-session).
The Rust database role needs `SELECT` on `zulip.zerver_botstoragedata`.
The authenticated bot can read all of its own storage or request specific
keys with a JSON list. The existing Redis quota and RabbitMQ activity
settings apply.

```sh
ZULIP_RUST_HTTP_BIN="$PWD/rust-backend/target/debug/zulip-http" \
    ./tools/test-backend zerver.tests.test_embedded_bot_system
./tools/run-dev --rust-http-port 9997 --rust-bot-storage-reads
```

For nginx staging, install `bot-storage-map.conf` in the HTTP context and
`bot-storage-routes.conf` in `app.d/` for the verified organization host
and port. Validate and reload. With this map, `PUT`, `DELETE`, and `OPTIONS`
use Django.
Remove the development option or the nginx routes include and reload after
validation to return reads to Django.

### Delete bot storage through Rust

Set `ZULIP_RUST_BOT_STORAGE_DELETES=1` for the listener. Web deletes also
require Django sessions and `ZULIP_RUST_WEB_POST_SCHEME=http` or `https`
to match the public origin. The database role needs `DELETE` and `UPDATE`
on `zulip.zerver_botstoragedata`. PostgreSQL requires the latter for
locking the requested rows before deletion.

Omit `keys` or pass JSON `null` to clear the authenticated bot's storage.
A list with a missing or repeated key fails without deleting any entries.

```sh
./tools/run-dev --rust-http-port 9997 --rust-bot-storage-reads --rust-bot-storage-deletes
```

For nginx staging, use `bot-storage-with-deletes-map.conf` in place of
`bot-storage-map.conf` with the same routes include. Restore the read-only
map, or remove `--rust-bot-storage-deletes` from the development proxy, to
return deletion to Django while keeping Rust reads active.

### Update bot storage through Rust

Set `ZULIP_RUST_BOT_STORAGE_UPDATES=1` and set
`ZULIP_RUST_USER_STATE_SIZE_LIMIT` to the same character limit as Django's
`USER_STATE_SIZE_LIMIT` (normally `10000000`). The development proxy and
nginx forward physical `PUT` requests. Web updates require the session and
public scheme settings used for web deletes. Grant `SELECT`, `INSERT`, and
`UPDATE` on `zulip.zerver_botstoragedata` and `USAGE` on its ID sequence to
the listener role.

Deploy the updated Django storage helpers and Rust delete handler before
routing `PUT` to Rust. Django, embedded bots, and Rust take the same
transaction lock for each bot. The quota counts Unicode code points in the
keys and values after replacement. A rejected batch leaves every entry
unchanged.

```sh
ZULIP_RUST_HTTP_BIN="$PWD/rust-backend/target/debug/zulip-http" \
    ./tools/test-backend --parallel 1 --include-transaction-tests \
    zerver.tests.test_embedded_bot_system
./tools/run-dev --rust-http-port 9997 --rust-bot-storage-reads \
    --rust-bot-storage-deletes --rust-bot-storage-updates
```

For nginx staging, use `bot-storage-with-updates-map.conf` with
`bot-storage-routes.conf`. To roll back updates, restore
`bot-storage-with-deletes-map.conf` and validate and reload nginx. For the
development proxy, restart it without `--rust-bot-storage-updates`.

## Read channel folders through Rust

The listener serves `GET` and `HEAD` on `/api/v1/channel_folders` with Basic
Auth and on `/json/channel_folders` with the
[Django session settings](#read-alert-words-with-a-django-session). The Rust
database role needs `SELECT` on `zulip.zerver_channelfolder`. The response
contains the authenticated organization's channel folders in display order.
Pass `include_archived=true` to include archived folders. The existing Redis
quota and RabbitMQ activity settings apply to these reads.

```sh
ZULIP_RUST_HTTP_BIN="$PWD/rust-backend/target/debug/zulip-http" \
    ./tools/test-backend zerver.tests.test_channel_folders
./tools/run-dev --rust-http-port 9997 --rust-channel-folder-reads
```

For nginx staging, include `channel-folders-map.conf` in the HTTP context
and `channel-folders-routes.conf` in `app.d/`. Confirm that the allowlisted
host and port resolve to the same organization in both services. `PATCH`,
`OPTIONS`, and the create and update URLs use Django. To roll back the reads,
remove the development option or the `channel-folders-routes.conf` include
and reload nginx after validation.

## Parse scheduled job input through Rust

Install a fresh PyO3 wheel and set `ZULIP_RUST_SCHEDULED_JOB_INPUT=1`
to parse strict JSON integers, recipient IDs or arrays, and booleans at
the scheduled-message and reminder endpoints. Pydantic handles malformed
values, invalid argument types, and integers outside the signed 64-bit
range. Unset the flag and restart Django to roll back independently of
the database flags below.

## Validate scheduled jobs and prepare message text through Rust

Install a fresh PyO3 wheel and set the applicable environment variables to
`1` in Django. Set `ZULIP_RUST_MESSAGE_BODY`, `ZULIP_RUST_CHANNEL_MESSAGE_TOPIC`,
`ZULIP_RUST_REMINDER_QUOTE`, and `ZULIP_RUST_SCHEDULED_DM_GROUPS` on the
delivery worker to use the applicable paths when sending scheduled jobs.

- `ZULIP_RUST_SCHEDULED_JOB_TIMESTAMP` compares a whole delivery second to
  the current time at microsecond precision for scheduled-message creation
  and edits and reminder creation. Python handles datetime conversion errors
  for timestamps outside its supported range.
- `ZULIP_RUST_SCHEDULED_MESSAGE_RECIPIENT` classifies channel and direct
  recipients on scheduled-message creation and edits. Django keeps the
  existing recipient lookup, deduplication order, and send permission checks.
- `ZULIP_RUST_MESSAGE_BODY` trims and truncates message bodies before the
  existing Markdown renderer for sends, edits, scheduled jobs, and mirrored
  email. `ZULIP_RUST_DRAFT_TEXT` also controls draft topic normalization.
- `ZULIP_RUST_CHANNEL_MESSAGE_TOPIC` trims channel send topics, recognizes
  the legacy empty-topic names, and reports invalid character positions.
- `ZULIP_RUST_REMINDER_QUOTE` builds the fenced quote and budgets its length
  alongside the localized context supplied by Django.
- `ZULIP_RUST_SCHEDULED_JOB_SERIALIZATION` uses the standalone Rust response
  types to assemble fields for Django list responses and add and update events.
- `ZULIP_RUST_SCHEDULED_DM_GROUPS` finds or creates the direct-message group,
  recipient, and memberships while preparing scheduled messages and reminders
  and while rechecking a scheduled direct message for delivery. Django still
  validates the recipients and applies direct-message permissions.
- `ZULIP_RUST_MESSAGE_CLIENT_DEFAULTS` applies the client rule for initially
  marking ordinary and scheduled messages read by their sender. Scheduled
  self-messages keep their existing exception when the caller omits the field.

Each flag can be unset independently followed by a restart of the affected
processes. Out-of-range limits and strings containing lone surrogates use
the existing Python paths where applicable.

## Check scheduled send permissions and resolve upload paths through Rust

Install a fresh PyO3 wheel and set the applicable flags to `1` in Django
and the scheduled delivery worker.

- `ZULIP_RUST_SCHEDULED_SEND_PERMISSIONS` reads nested posting and topic
  groups, existing topics, shared subscriptions for guests, direct-message
  permission groups, and sent conversation history. It also evaluates direct
  message system-group roles, inherited channel topic policy, and whether a bot
  channel has active subscribers. For restricted channels Rust also checks
  the sender and bot-owner subscriptions and the nested groups that grant
  access to channel history. Django retains validation order, channel
  lookup, localized errors, and rate-limited notifications to bot owners.
- `ZULIP_RUST_REMINDER_ACCESS` looks up message receipt and restricted
  channel content access during reminder creation and delivery. The worker
  uses the stored reminder text when the referenced message is inaccessible.
- `ZULIP_RUST_SCHEDULED_ATTACHMENTS` writes or removes links to authorized
  attachments inside the scheduled job transaction. Public visibility is
  updated when a message using the attachment is delivered.
- `ZULIP_RUST_SCHEDULED_ATTACHMENT_ACCESS` checks direct-message receipt,
  active channel subscriptions, protected history, and nested content-access
  groups before scheduled creation or editing links an upload. It also refills
  an invalidated realm-public cache inside the existing transaction. Ownership
  and cached public access also run in Rust when both attachment flags are
  set. That path locks the attachment key before linking it to the scheduled
  row. Either flag can be rolled back alone.
- `ZULIP_RUST_MARKDOWN_UPLOAD_PATHS` extracts path IDs from common local upload
  URLs used by the Markdown renderer, including literal Unicode path segments.
  Other URLs use the existing Python parser. The Markdown renderer supplies
  both the HTML and candidate attachment paths to the scheduled write.
- `ZULIP_RUST_URL_FRAGMENTS` encodes channel and topic fragment components
  and sorts numeric direct-message slugs for links, including in reminder
  context. Python handles strings with lone surrogates and IDs outside
  the signed 64-bit range.

Unset any flag and restart the affected processes to roll back that slice.
To compare these bridges with their Django paths, run the endpoint,
rendering, upload, and URL suites with both flag values.

```sh
for mode in 0 1; do
    ZULIP_RUST_SCHEDULED_SEND_PERMISSIONS=$mode \
        ZULIP_RUST_REMINDER_ACCESS=$mode \
        ZULIP_RUST_SCHEDULED_ATTACHMENTS=$mode \
        ZULIP_RUST_SCHEDULED_ATTACHMENT_ACCESS=$mode \
        ZULIP_RUST_MARKDOWN_UPLOAD_PATHS=$mode \
        ZULIP_RUST_URL_FRAGMENTS=$mode ./tools/test-backend \
        zerver.tests.test_scheduled_messages zerver.tests.test_reminders \
        zerver.tests.test_markdown zerver.tests.test_upload.FileUploadTest \
        zerver.tests.test_url_encoding zerver.tests.test_topic_link_util
done
```

## Prepare reminder context and Markdown mention data through Rust

Install a fresh PyO3 wheel before enabling these flags in Django and the
scheduled delivery worker. Each flag is independent and can be unset followed
by a restart to return to the Python implementation.

- `ZULIP_RUST_REMINDER_CONTEXT` trims and validates reminder notes, classifies
  widget content, escapes channel and topic labels, and sorts silent direct
  recipient mentions. Django selects the translated context templates and
  conjunction and retrieves the referenced message and recipients.
- `ZULIP_RUST_MARKDOWN_ALERT_WORDS` matches overlapping alert words with the
  existing punctuation boundaries. Matchers are cached by the alert word
  snapshot, so changing words also changes the matcher. Python supplies Unicode
  lowercasing before Rust matches UTF-8 bytes.
- `ZULIP_RUST_MARKDOWN_CHANNEL_LINKS` finds channel and topic link candidates
  before rendering metadata is fetched. Channel and topic patterns retain
  their independent overlap rules.
- `ZULIP_RUST_MARKDOWN_MENTIONS` finds user and group mention candidates,
  classifies wildcards, and gives non-silent group mentions precedence.
  Strings containing lone surrogates use the Python scanner.
- `ZULIP_RUST_MARKDOWN_GROUP_MEMBERS` fetches active members of non-silent,
  active mentioned groups in one recursive query. Membership stays associated
  with each mentioned root when subgroups overlap.
- `ZULIP_RUST_MARKDOWN_FENCES` parses fenced block delimiters, language
  tags, and headers in the fenced block and list preprocessors. Quote
  completion uses the same parser. Strings containing lone surrogates use
  the Python parser.
- `ZULIP_RUST_MARKDOWN_LISTS` locates separators before hanging lists and
  changes in list type, preserving the existing case-sensitive quote rules.
  Decimal markers added after Unicode 13.0 use Python so differences between
  the regex and Python Unicode versions do not change list behavior.
- `ZULIP_RUST_MARKDOWN_BLOCKS` plans fenced block nesting and line handling,
  including quote default-language inheritance, spoiler resets, and the
  unfinished stack used by reminder quote completion. Python retains the
  existing formatting callbacks, content validators, syntax highlighting,
  and TeX rendering. Ordinary Unicode default languages use Python's
  lowercase rules before native planning; unencodable defaults and
  string subclasses stay on the Python path.
- `ZULIP_RUST_MARKDOWN_WHITESPACE` removes control placeholders, normalizes
  line endings, expands tabs by Unicode character columns, and normalizes
  blank lines before rendering and reminder quote completion. On Ubuntu
  24.04 x86-64 with `MARKDOWN_WHITESPACE_API = 1` no flag is needed.
  All Python string code points, tab columns and line boundaries survive;
  older or absent wheels and unusual widths keep the original behavior.
- `ZULIP_RUST_MARKDOWN_QUOTE_MENTIONS` silences user, group, and wildcard
  mentions in quotes, preserving user replacement before group replacement.
- `ZULIP_RUST_MARKDOWN_INLINE_MENTIONS` builds span attributes, display text,
  and notification metadata for resolved users, groups, and wildcards.
  Django checks user visibility and name/ID agreement and supplies localized
  system group names. ElementTree serializes and escapes the span text.
- `ZULIP_RUST_MARKDOWN_TOPIC_ANCHORS` selects topic link anchors after Django
  checks channel content access. Shared history uses message ordering;
  protected history uses the existing user receipt ordering. Anonymous
  rendering does not reveal an anchor for protected history.

These bridges prepare rendering data and preprocessing decisions. The new
string bridges delegate lone surrogates to Python. Python-Markdown still
parses inline syntax, constructs the document tree, produces HTML, and manages
link and image previews. Django still checks permission to notify mentioned
groups and to use wildcard mentions. These flags do not route additional HTTP
operations to the standalone listener.

```sh
for mode in 0 1; do
    ZULIP_RUST_REMINDER_CONTEXT=$mode \
        ZULIP_RUST_MARKDOWN_ALERT_WORDS=$mode \
        ZULIP_RUST_MARKDOWN_CHANNEL_LINKS=$mode \
        ZULIP_RUST_MARKDOWN_MENTIONS=$mode \
        ZULIP_RUST_MARKDOWN_GROUP_MEMBERS=$mode \
        ZULIP_RUST_MARKDOWN_FENCES=$mode \
        ZULIP_RUST_MARKDOWN_LISTS=$mode \
        ZULIP_RUST_MARKDOWN_BLOCKS=$mode \
        ZULIP_RUST_MARKDOWN_WHITESPACE=$mode \
        ZULIP_RUST_MARKDOWN_QUOTE_MENTIONS=$mode \
        ZULIP_RUST_MARKDOWN_INLINE_MENTIONS=$mode \
        ZULIP_RUST_MARKDOWN_TOPIC_ANCHORS=$mode ./tools/test-backend \
        zerver.tests.test_markdown zerver.tests.test_reminders \
        zerver.tests.test_scheduled_messages zerver.tests.test_message_send \
        zerver.tests.test_message_edit zerver.tests.test_alert_words
done
```

## Run scheduled job database operations through Rust

Install a fresh PyO3 wheel in the Zulip environment, then set any of these
flags to `1` in the relevant Django or delivery worker process.

| Environment variable                | Database operation                                                                           |
| ----------------------------------- | -------------------------------------------------------------------------------------------- |
| `ZULIP_RUST_SCHEDULED_JOB_CREATION` | Insert validated scheduled messages and reminders in request order.                          |
| `ZULIP_RUST_SCHEDULED_MESSAGE_EDIT` | Save validated edits and lock and update a time-only edit in one statement.                  |
| `ZULIP_RUST_SCHEDULED_JOB_CLAIM`    | Select the first due, undelivered, non-failed job by ID and acquire its PostgreSQL row lock. |
| `ZULIP_RUST_SCHEDULED_JOB_RESULT`   | Store the delivered message ID or delivery failure on the locked row.                        |

All operations use Django's existing database transaction. The time-only
edit takes the same row lock as delivery, preserves the stored rendering
and clears a previous failure. Content and recipient edits use the
existing Markdown and permission entry points before persistence. Django
publishes owner events after commit. The worker's lock remains held through
delivery and the result write. Remove a flag and restart the corresponding
process to return that operation to Django.

```sh
for mode in 0 1; do
    ZULIP_RUST_SCHEDULED_JOB_INPUT=$mode \
        ZULIP_RUST_SCHEDULED_JOB_CREATION=$mode \
        ZULIP_RUST_SCHEDULED_MESSAGE_EDIT=$mode \
        ZULIP_RUST_SCHEDULED_JOB_CLAIM=$mode \
        ZULIP_RUST_SCHEDULED_JOB_RESULT=$mode ./tools/test-backend \
        zerver.tests.test_scheduled_messages zerver.tests.test_reminders \
        zerver.tests.test_events.ScheduledMessagesEventsTest \
        zerver.tests.test_events.RemindersEventsTest
done
```

## Deliver ordinary scheduled messages through Rust

Build the `zulip-scheduled-worker` binary with the `http` feature. Run the
worker with `--watch` to scan for due jobs continuously. Configure
`ZULIP_RUST_DATABASE_URL`, `ZULIP_RUST_AMQP_URL`,
`ZULIP_RUST_MESSAGE_SEND_CACHE`, `ZULIP_RUST_MAX_MESSAGE_LENGTH`, and
`ZULIP_RUST_SCHEDULED_REALM_URLS` to match Django. Set
`ZULIP_RUST_TORNADO_ROUTING_FILE` when events are sharded.

```sh
rust-backend/target/debug/zulip-scheduled-worker --watch -- .venv/bin/python ./manage.py deliver_scheduled_messages --skip-checks --once
```

In this mode, Rust reuses its PostgreSQL connection between jobs and
sleeps until the next minute when the queue is empty. The Django command
after `--` handles a single job when Rust delegates delivery. SIGTERM
lets the active job finish before exiting the watch loop. The supervisor
can also run the Django delivery command with
`--rust-worker /path/to/zulip-scheduled-worker` to use a Rust process
for one job at a time.

The worker locks the oldest due job by ID. It uses the same Rust body
renderer as the ordinary message sender for supported direct and
channel messages, including its supported Markdown and Unicode text.
Supported silent mentions do not trigger notifications. Fragment and
email links are eligible, and ordinary HTTP links are eligible when the
realm's inline URL preview setting is off at delivery time.
Rust can claim one plain document owned by the sender for a direct or
ordinary channel message. It updates visibility and claims the
attachment in the same transaction, then publishes the attachment update
before the message event.
Channel delivery requires a supported topic, current posting permissions,
and a subscribed sender. Rust commits the message and its scheduled job
result together. When delivery reactivates a dormant channel, the same
transaction updates the channel and sets its first message ID if needed.
After commit, Rust publishes applicable topic preference events and the
channel activity update, followed by the message and the owner-only
removal event. The activity update goes to clients with access to the
channel's metadata.

The existing command dispatches late messages, permission failures,
active mentions, links requiring preview processing, and other
unsupported messages through Django.
The command exits on unexpected Rust errors. The next invocation rechecks
the persisted job state before attempting delivery. Run the usual single
scheduler process for each database.

Set `ZULIP_RUST_NOTIFICATION_BOT` to Django's `NOTIFICATION_BOT` address
and `ZULIP_RUST_REMINDER_NOTE_LIMIT` to `MAX_REMINDER_NOTE_LENGTH` to try
Rust reminder delivery. Set `ZULIP_RUST_CROSS_REALM_BOT_EMAILS` to the
JSON array of Django's trusted cross-realm bot addresses. The worker
rechecks access to an existing target
and quotes its current text. It uses the saved reminder text when the
target was deleted. Rust supports the English reminder template with
supported Markdown and Unicode in the note and quote, and local links
to the original message. Rust delivers it from Notification
Bot as a direct message, including after the ordinary late cutoff, and
then sends the reminder removal event to its owner. Django handles
unsupported reminders and existing targets that fail the native access check.

To roll back, resume the Django command `deliver_scheduled_messages`.
The isolated replay is
[check_scheduled_delivery.py](https://github.com/mlkmhd/zulip-gold/blob/main/rust-backend/tests/check_scheduled_delivery.py).

## Read scheduled messages and reminders through Rust

The listener serves `GET` and `HEAD` on `/api/v1/scheduled_messages` and
`/api/v1/reminders` with Basic Auth. The corresponding `/json/` endpoints
use the [Django session settings](#read-alert-words-with-a-django-session).
The Rust database role needs `SELECT` on `zulip.zerver_scheduledmessage`,
`zulip.zerver_recipient`, and `zulip.zerver_subscription`. Each list
contains the authenticated user's undelivered items of the requested kind,
including failed deliveries, in scheduled time order. The existing Redis
quota and RabbitMQ activity settings apply to these reads.

```sh
ZULIP_RUST_HTTP_BIN="$PWD/rust-backend/target/debug/zulip-http" \
    ./tools/test-backend zerver.tests.test_scheduled_messages zerver.tests.test_reminders
./tools/run-dev --rust-http-port 9997 --rust-scheduled-message-reads --rust-reminder-reads
```

Enable either development flag independently. For nginx staging, include
`scheduled-messages-map.conf` and `reminders-map.conf` in the HTTP context and
the corresponding `*-routes.conf` files in `app.d/`. Confirm that the
allowlisted host and port resolve to the same organization in both services.
These read maps send writes to Django. Each proxy keeps its existing `OPTIONS`
handling. Per-item deletion has its own opt-in routing. To roll back either
read, remove its development flag or the corresponding routes include and
reload nginx after validation.

### Rehearse scheduled-message read routing and rollback locally

Use the [private fixture and command for saved snippets](#rehearse-saved-snippet-read-routing-and-rollback-locally),
but invoke `check_scheduled_messages_read_proxy.py` instead. Use fresh
synthetic users without existing scheduled messages, and do not run a worker.
The test sends only GET, HEAD, and OPTIONS. It never delivers, deletes, or
edits a scheduled message and does not exercise reminders.

The harness uses the existing scheduled-message read map and shared route
include for both the Basic Auth API and Django session web routes. It compares
direct Rust responses and each nginx route state, checks the owner's pending
and failed rows in delivery-time order, and confirms delivered rows and other
users' rows are absent. Successful GET responses are compared as JSON, with
list order preserved. Expires is compared relative to each response's Date,
not against a timestamp captured before benchmarking or reloading. Unsupported
detail reads, OPTIONS, and other realms remain on Django throughout.

There is no automatic failover. While the enabled Rust process is stopped,
mapped GETs return the standard JSON `502` and mapped HEADs return `502` with
no body. Removing the single scheduled-message include, running `nginx -t`,
and reloading the private nginx restores both routes to Django while Rust
remains stopped. The saved-snippet and scheduled-message tests share the
private process fixture but use separate routing definitions and test data.
The harness reports short local throughput and p95 samples, not production
performance.

### Rehearse reminder read routing and rollback locally

With the same disposable PostgreSQL fixture and private network namespace,
run `check_scheduled_messages_read_proxy.py` with
`--reminders --openssl /usr/bin/openssl` and omit `--requests`. It verifies
the existing read-only map for `/api/v1/reminders` and `/json/reminders`,
using Basic Auth and a Django-issued test session. The expected cards
include pending and failed reminders in delivery-time order, but exclude
delivered reminders and scheduled messages. Other owners see only their own
cards. OPTIONS, detail requests, and other hosts stay on Django. The
method check does not send write requests to either application.

Run `check_read_proxy_activity.py` with `--reminders`, the
[private Redis and RabbitMQ arguments](#verify-quota-and-activity-together-over-private-https),
and the same fixture settings. It verifies full reminder cards on healthy
GETs and empty HEAD responses, one Redis charge and one matching activity
per ordinary read, and no charge or activity on Rust-down probes. Removing
the existing reminder read include and reloading the private nginx
restores Django while Rust stays stopped. This does not exercise delivery
or deletion, browser login, or an actual staging or production deployment.

## Create message reminders through Rust

Set `ZULIP_RUST_REMINDER_NOTE_LIMIT` to Django's `MAX_REMINDER_NOTE_LENGTH`
along with the [scheduled-write settings](#schedule-direct-messages-through-rust-http).
Set `ZULIP_RUST_SCHEDULED_REALM_URLS` to the canonical organization origins.
This enables `POST /api/v1/reminders` and the session alias `/json/reminders`
when the listener has signed sessions and `ZULIP_RUST_WEB_POST_SCHEME` configured.
The listener also needs read access to `zulip.zerver_message` and
`zulip.zerver_usermessage`.

The pilot handles English reminders for channel messages and direct
messages in the authenticated organization. It checks access to the target
using the same channel history, subscription, group, and UserMessage rules
as read receipts. The saved job retains the original note and target ID and
sends the private `reminders/add` event after commit. Cross-organization
recipients, other languages, and Markdown that the scheduled writer
delegates go to Django before quota or activity is recorded.

In staging, use `reminders-write-map.conf` in place of the read map and
include `reminders-routes.conf` in `app.d/`. Scope the map to the staging
organization. Restore the read map, validate nginx and reload to roll back.
Run `rust-backend/tests/check_reminder_write_workflow.py` with the same
private fixture and arguments as [the topic visibility replay](#update-topic-visibility-through-rust).

## Delete scheduled messages and reminders through Rust

Set `ZULIP_RUST_SCHEDULED_MESSAGE_DELETES=1` or
`ZULIP_RUST_REMINDER_DELETES=1` on the Rust listener. Each flag enables
`DELETE /api/v1/{scheduled_messages,reminders}/{id}` for its resource.
The `/json/` aliases require the [Django session settings](#read-alert-words-with-a-django-session)
and `ZULIP_RUST_WEB_POST_SCHEME` matching the external HTTP or HTTPS scheme.
Configure the existing [RabbitMQ event delivery settings](#route-write-events-to-multiple-tornado-processes).
The database role needs `SELECT` and `DELETE` on
`zulip.zerver_scheduledmessage` and `zulip.zerver_attachment_scheduled_messages`.

The transaction deletes the authenticated sender's row of the requested
kind and removes its attachment links. The attachment records and their
other links remain available. The listener publishes `scheduled_messages/remove`
or `reminders/remove` to the sender's Tornado queue after commit.

```sh
./tools/run-dev --rust-http-port 9997 --rust-scheduled-message-deletes --rust-reminder-deletes

# Use a dedicated RabbitMQ vhost with permissions for the Zulip test account.
ZULIP_RUST_HTTP_BIN="$PWD/rust-backend/target/debug/zulip-http" \
    ZULIP_RUST_ACTIVITY_TEST_VHOST=zulip-rust-test-scheduled-delete \
    ./tools/test-backend zerver.tests.test_scheduled_messages.ScheduledJobDeleteHTTPTest
```

For nginx staging, use `scheduled-messages-delete-map.conf` or
`reminders-delete-map.conf` in place of the corresponding read-only map in
the HTTP context. Include the corresponding `*-routes.conf` in `app.d/`.
Match the allowlisted organization host and port to the staging deployment.
To revert deletion while keeping reads in Rust, remove the relevant development
flag or restore the read-only nginx map, validate the config and reload nginx.

## Update own user settings through Rust

Set `ZULIP_RUST_USER_SETTINGS_CACHE_MANIFEST` to a JSON file with the
loopback Memcached `address` and Django wire `key_prefixes`. The
listener accepts supported boolean settings through `PATCH /api/v1/settings`
and its legacy display and notification aliases. It also accepts
`web_display_preferences` and `web_ui_version` under `/settings`.
All five paths have signed-session web aliases.

Changed account settings record the previous and new values and publish a
private `user_settings/update` event after commit. Web-only preferences
flush the profile cache as Django does. Other settings, changes targeting
other users and unsupported input go to Django before accounting.

Configure PostgreSQL, Redis and RabbitMQ, plus signed sessions and
`ZULIP_RUST_WEB_POST_SCHEME` for the web aliases. Include
`user-settings-write-map.conf` and `user-settings-write-routes.conf`
for the verified staging host. Run `check_realm_domain_writes.py --user-settings`
with the [private replay arguments](#update-topic-visibility-through-rust).
Remove the route include and reload nginx to restore Django.

## Mark messages as read through Rust

Set `ZULIP_RUST_MESSAGE_READ_MOBILE_SHARDS` to Django's
`MOBILE_NOTIFICATIONS_SHARDS` to enable `POST /api/v1/mark_stream_as_read`,
`POST /api/v1/mark_topic_as_read` and `POST /api/v1/mark_all_as_read`,
along with their web aliases.
The listener verifies channel access, marks matching messages read,
updates the hourly read counters, and sends the owner the same event
after commit. It clears stale push flags for users without a device and
queues notification removal for registered devices.

The mark-all route clears outstanding push notifications first, writes
batches of up to 2,000 messages, and checks its 50-second deadline
between batches. It publishes the mark-all event once every batch has
committed.

Use the staging `message-read-write-map.conf` and
`message-read-write-routes.conf` for the verified host with PostgreSQL,
Redis, RabbitMQ and signed sessions. Run `check_realm_domain_writes.py
--message-read` and `check_realm_domain_writes.py --message-read-all` with
the [private replay arguments](#update-topic-visibility-through-rust).
Remove the route include and reload nginx to restore Django.

## Write reactions and submessages through Rust

Set `ZULIP_RUST_MESSAGE_INTERACTION_CACHE_MANIFEST` to a JSON file with
a Memcached `address` and the wire `key_prefixes` that precede
`message_dict:<id>`. Set `ZULIP_RUST_USER_STATUS_EMOJI_CODES_FILE` to
the deployment's emoji catalog for new reactions and lookup by name.
Use `ZULIP_RUST_MESSAGE_READ_MOBILE_SHARDS` when authors can be notified
via mobile push.

The pilot adds and removes reactions on `/api/v1/messages/{id}/reactions`
and creates submessages on `/api/v1/submessage` and their web aliases.
It locks the target message before changing its state. Reaction votes
reuse the first stored emoji name, and a reaction on accessible history
creates the caller's historical receipt. Mutations clear the message
cache and publish to the message's viewers after commit. A separate
notification reaches the author when enabled.

Cross-organization mutations, automatic topic preference changes and
poll or to-do edits use Django. Enable the staging
`message-interactions-write-map.conf` and
`message-interactions-write-routes.conf` for the verified host.
Run `check_realm_domain_writes.py --message-interactions` with the
[private replay arguments](#update-topic-visibility-through-rust).
Remove the route include and reload nginx to restore Django.

## Manage default channels through Rust

Set `ZULIP_RUST_DEFAULT_CHANNEL_WRITES=1` to add or remove default channels
and create, edit or remove default channel groups and their memberships.
The listener uses the realm administrator and channel access checks.
Active organization users other than guests receive the refreshed list.
Setting an existing default again produces no event. Removing an absent
default publishes the current list.

Include `default-channels-write-map.conf` and
`default-channels-write-routes.conf` for the verified staging host.
Use signed sessions and `ZULIP_RUST_WEB_POST_SCHEME` for the browser
aliases. The listener delegates validation failures before recording
quota and activity. This also preserves Django's partial membership
updates when a later channel in a group edit is rejected.

Run `check_realm_domain_writes.py --default-channels` with the
[private replay arguments](#update-topic-visibility-through-rust).
Remove the route include and reload nginx to restore Django.

## Mute and unmute users through Rust

Set `ZULIP_RUST_MUTED_USER_CACHE_MANIFEST` to a JSON file with a Memcached
`address` and the wire `key_prefixes` that precede `muting_users_list:<id>`.
The pilot uses `ZULIP_RUST_MESSAGE_READ_MOBILE_SHARDS` for the mobile
notification queue. Configure signed Django sessions and
`ZULIP_RUST_WEB_POST_SCHEME` for the browser alias.

The listener serves `POST` and `DELETE` on
`/api/v1/users/me/muted_users/{id}` and `/json/users/me/muted_users/{id}`.
Muting marks the target's unread messages as read for the caller. The
relationship, read receipts, statistics and audit commit together.
The listener invalidates the target's cached mute audience and sends the
caller's read and mute events after commit. Guest and cross-organization
access rules use Django.

Include `muted-users-write-map.conf` and `muted-users-write-routes.conf`
for the verified staging host. Run `check_realm_domain_writes.py --muted-users`
with the [private replay arguments](#update-topic-visibility-through-rust).
Remove the route include and reload nginx to restore Django.

## Update message display flags through Rust

Set `ZULIP_RUST_MESSAGE_FLAG_WRITES=1` for `POST /api/v1/messages/flags`
and `POST /json/messages/flags`, including their `/narrow` variants.
The listener adds or removes
`starred`, `collapsed` and `hide_link_previews`. It validates access before
creating historical receipts and sends the owner an `update_message_flags`
event after commit. Set `ZULIP_RUST_MESSAGE_READ_MOBILE_SHARDS` to
Django's mobile shard count to add the `read` flag by message ID.
That operation updates read statistics and clears push notifications
for the changed messages. To remove the `read` flag, also configure
`ZULIP_RUST_CHANNEL_TOPICS_LOWERCASE_FILE` with Django's lowercase table.
The listener skips unsubscribed channels and supplies conversation, topic
visibility and mention details in the owner's event. Unsupported flags
and invalid forms go to Django.

The `/narrow` variants share the message page selector for receipt history,
direct conversations and accessible channel or topic history. They apply the flag change to
the selected IDs and return the processed and updated counts, the first
and last processed IDs and the window boundaries.

Use the staging `message-flags-write-map.conf` and
`message-flags-write-routes.conf` for the verified host with PostgreSQL,
Redis, RabbitMQ and signed sessions. Run `check_realm_domain_writes.py
--message-flags` and `check_realm_domain_writes.py --flag-narrow` with the
[private replay arguments](#update-topic-visibility-through-rust).
Remove the route include and reload nginx to restore Django.

## Revoke invitations through Rust

Set `ZULIP_RUST_INVITATION_WRITES=1` for `DELETE` on
`/api/v1/invites/{id}` and `/api/v1/invites/multiuse/{id}` and their web
aliases. The listener checks the referrer's organization and the acting
user's role. It marks the invitation revoked and records the confirmation
and invitation IDs in the audit log. Revoking an email invitation also
removes the pending invitation reminders for that address.

Administrators and the referrer receive `invites_changed` after commit.
Unsupported or rejected requests go to Django before accounting.
Configure PostgreSQL, Redis and RabbitMQ, plus signed sessions and
`ZULIP_RUST_WEB_POST_SCHEME` for web aliases.

Use the staging `invitation-write-map.conf` and
`invitation-write-routes.conf` for the verified host. Run
`check_realm_domain_writes.py --invitations` with the
[private replay arguments](#update-topic-visibility-through-rust).
Remove the route include and reload nginx to restore Django.

## Upload ordinary local attachments through Rust

Set `ZULIP_RUST_ATTACHMENT_UPLOAD_CONFIG` to a JSON file with `root`,
`address`, `key_prefixes` and `max_file_bytes`. These are the local upload
root, Memcached address and prefixes, and the deployment's file size limit
in bytes. POST `/api/v1/user_uploads` and `/json/user_uploads` accept a
single multipart file with a simple filename in self-hosted realms.
Supported types include octet-stream, PDF, common audio and video, text
in ASCII or with a standard Unicode byte order mark, and PNG,
JPEG, GIF, WebP, TIFF, AVIF and HEIC images. The listener checks the realm storage quota, saves the
original bytes and attachment, refreshes the storage usage cache and
sends the owner an attachment event. For images it reads the dimensions
with libvips, applies the orientation, records the image metadata and
publishes a job for the existing thumbnail worker.

Use `attachment-upload-map.conf` and `attachment-upload-routes.conf` in staging.
`check_realm_domain_writes.py --attachment-upload` compares saved bytes,
metadata, quota, cache and events. Django handles other image formats,
storage backends, multipart shapes and text requiring charset detection.

## Delete local attachments through Rust

Set `ZULIP_RUST_ATTACHMENT_DELETE_CONFIG` to the JSON configuration for the
local upload root and Memcached connection. DELETE `/api/v1/attachments/{id}`
and the `/json/` alias accept ordinary unclaimed files owned by the account,
including PNG and JPEG images with pending thumbnails. The listener locks
the image row before deleting it, then removes the local file and its
companion metadata, updates storage usage, invalidates the usage cache
and publishes an owner event. Django handles completed thumbnails, claimed
files, remote storage and unsupported paths.

In the native Compose profile, deleting an unclaimed image also
removes the files in its local thumbnail directory.

Use `attachment-delete-map.conf` and `attachment-delete-routes.conf` in
staging. `check_realm_domain_writes.py --attachment-delete` verifies ownership,
file removal, quota, cache, notification and rollback against Django.

## Check thumbnail readiness through Rust

Export the deployment policy with `manage.py export_rust_thumbnail_readiness`
and pass the resulting file to `ZULIP_RUST_THUMBNAIL_READINESS_CONFIG`.
GET and HEAD on `/api/v1/thumbnail/status/{realm_id}/{filename}` and the
`/json/` alias check attachment access and refresh missing visibility data.
The listener evaluates the stored thumbnail variants using the configured
formats, animation and transcode requirements. It returns `has_thumbnail`
without accessing the file or starting an image decoder.

Use `thumbnail-status-read-map.conf` and `thumbnail-status-read-routes.conf`
for staging. `check_realm_domain_writes.py --thumbnail-status` verifies both
aliases, quota, activity, protected attachments, existing and pending variants,
legacy metadata and rollback. Django handles errors and unsupported metadata
in staged deployments.

The native Compose attachment profile includes this endpoint with the default
thumbnail formats. Requests without access or without an image attachment
receive the same `Invalid attachment` error.
The profile serves stored variants at
`/user_uploads/thumbnail/{path_id}/{format}` after checking the browser
session and the original attachment's access rules.
For an unsupported format or size, the listener selects the closest
registered variant using animation, format, the client's Accept header,
width and byte size. An authorized request for a configured preview can
render missing variants immediately. It shares the image row lock with
queued thumbnail jobs.

The native listener consumes thumbnail jobs for PNG, JPEG, GIF, WebP, TIFF, AVIF and HEIC uploads.
It uses libvips to fit a WebP thumbnail inside 840 by 560 pixels, writes
it to the attachment volume and records the dimensions and size in
PostgreSQL. Animated GIF and WebP uploads get still and animated WebP variants. TIFF
and HEIC uploads get an additional larger WebP for display in clients.
The browser and API readiness endpoints can report the variant
as ready once the file and its metadata are present.
Native message sends render supported uploaded images as inline images and
previews of links. Pending images display a loading placeholder and queue
thumbnail work after the message is saved.
Editing a message while retaining its existing attachments refreshes the
image previews and preserves the attachment associations.
Scheduled delivery also keeps local image attachments and renders their
previews when the message is sent.
The worker replaces loading placeholders in linked messages and delivers
a rendering-only update to recipients. It also refreshes stored previews in
archived messages.
If an original cannot be decoded and the image has no stored variants, the
worker removes its image metadata and preview placeholders. The original
attachment stays available under its existing access rules.

## Issue temporary attachment URLs through Rust

Enable `ZULIP_RUST_ATTACHMENT_URLS=1` with the Django signing secret for
GET and HEAD on `/api/v1/user_uploads/{realm_id}/{filename}` and the
`/json/` alias. The listener refreshes missing attachment visibility data,
checks owner, realm, channel and direct-message access, and signs the
existing temporary URL format. Django's download handler accepts the URL.
The endpoint records normal activity without using the per-user API quota.
Requests with a legacy query API key, unsupported filename shapes and
attachment access errors go to Django.

Use `attachment-url-map.conf`, `attachment-url-routes.conf` and
`check_realm_domain_writes.py --attachment-urls` in private staging to
verify both aliases, session and Basic authentication, Django token
validation, Redis quota and rollback.

## Update or archive channels through Rust

Enable `ZULIP_RUST_CHANNEL_MUTATION_WRITES=1` for `PATCH` and `DELETE`
on `/api/v1/streams/{id}` and for `DELETE /api/v1/streams/{id}/icon`,
including the `/json/` aliases. The listener checks channel administration
permissions. It updates a single folder, description, default push setting
or topic policy, and can clear the icon. It archives channels without
announcement or default-channel dependencies in realms with channel event
messages disabled. Archiving deactivates the channel email addresses and
refreshes cached attachment visibility on subsequent reads.

The database commits before the listener publishes stream events. The
archive update precedes the stream deletion event. Django handles other
settings, image uploads and the archive cases that need additional actions.
Use `channel-mutation-write-map.conf` with `channel-details-routes.conf`
and `channel-icon-routes.conf` in staging. This map enables writes and can
replace the two read maps for the mutation rehearsal.
Run `check_realm_domain_writes.py --channel-mutations` to compare both
aliases, database changes, rejected CSRF, events, accounting and rollback.

## Create channels through Rust

Enable `ZULIP_RUST_CHANNEL_CREATE_WRITES=1` to handle
`POST /api/v1/channels/create` and `POST /json/channels/create`. The listener
supports public and private channels with no initial subscribers and default
permission groups. It validates creation permissions, the topic and push
settings and the folder within the authenticated realm. It creates the channel,
recipient, administering group and audit record in one PostgreSQL transaction.
It then publishes the full creation event to users with channel metadata access.

Django handles requests with subscribers, custom permission groups, web-public
visibility, custom retention or descriptions outside the simple ASCII Markdown subset.
Use `channel-create-write-map.conf` and `channel-create-write-routes.conf` for the
private staging realm. The `--channel-create` replay compares the two aliases,
PostgreSQL rows, permission rejection, quota, activity, events and rollback
against Django.

## Join and leave public channels through Rust

Set `ZULIP_RUST_OWN_SUBSCRIPTION_WRITE_LIMIT` to Django's
`MAX_BULK_SUBSCRIPTION_MESSAGES` value. The listener serves `POST` and
`DELETE` on `/api/v1/users/me/subscriptions` and the signed-session web
alias. It accepts a single existing public channel for the current user.
It stores the subscription change, subscriber count and audit entry in one
transaction and sends the owner and peer events after commit. With the
native user directory configured, guest subscribers receive profile events
when membership changes their access to the channel member's profile.
These events use the directory's email visibility rules. Leaving a channel
queues the existing mark-read job in `deferred_work`.

Django handles multiple channels, private channels, creating a channel
through the subscription endpoint, changes on behalf of other users, and
subscription changes by guests. In staging, select
`own-subscriptions-read-write-map.conf` with `own-subscriptions-routes.conf`
and the existing own-subscriptions read setting. Run
`check_realm_domain_writes.py --own-subscription-writes` to verify both
aliases, quota charges, counts, events, mark-read jobs and rollback.

## Update channel subscription settings through Rust

Set `ZULIP_RUST_SUBSCRIPTION_WRITES=1` for
`POST /api/v1/users/me/subscriptions/properties` and
`PATCH /api/v1/users/me/subscriptions/{id}` and their web aliases.
The listener verifies channel access and active subscription ownership,
records old and new values in the audit log, and publishes subscription
events to the account owner after commit. The `in_home_view` event
precedes `is_muted`, matching the order expected by older clients.

The bulk route validates the whole payload before writing. Each valid
entry commits separately, so earlier changes survive a later channel
access error. Unsupported form shapes go to Django before accounting.
Configure PostgreSQL, Redis and RabbitMQ, plus signed sessions and
`ZULIP_RUST_WEB_POST_SCHEME` for the web aliases.

Include `subscription-write-map.conf` and `subscription-write-routes.conf`
for the verified staging host. Run
`check_realm_domain_writes.py --subscription-settings` with the
[private replay arguments](#update-topic-visibility-through-rust).
Remove the route include and reload nginx to restore Django.

## Deactivate custom emoji through Rust

Set `ZULIP_RUST_REALM_EMOJI_CACHE_MANIFEST` to a JSON file with the
loopback Memcached `address` and Django wire `key_prefixes` for the
`realm_emoji:{realm_id}` entry. Set `ZULIP_RUST_EMOJI_URL_BASE` to
the upload backend's verified public emoji URL prefix. The listener
uses the same prefix for reading emoji metadata.

The pilot serves `DELETE /api/v1/realm/emoji/{name}` and
`DELETE /json/realm/emoji/{name}`. The organization administrator or
emoji author can deactivate a finished upload. The listener updates
the record and audit in one transaction, clears the shared cache and
publishes an update after commit. Uploads and validation errors use Django.

Include `realm-emoji-write-map.conf` and `realm-emoji-write-routes.conf`
for the verified staging host. Run `check_realm_domain_writes.py --emoji`
with the [private replay arguments](#update-topic-visibility-through-rust).
Remove the route include and reload nginx to restore Django.

## Send typing notifications through Rust

Set `ZULIP_RUST_TYPING_CHANNEL_LIMIT` to Django's
`MAX_STREAM_SIZE_FOR_TYPING_NOTIFICATIONS` to route
`POST /api/v1/typing` and `POST /api/v1/messages/{id}/typing` and their web
aliases. The listener checks the sender's settings, access and edit
deadline, and sends events to the eligible members of the conversation.
Typing for large channels returns a success response without an event.

The pilot covers organization-local human senders and supported channel
and direct-message recipients. Cross-organization recipients, bot senders
and validation failures go to Django before accounting. Configure
PostgreSQL, Redis and RabbitMQ, plus signed Django sessions and
`ZULIP_RUST_WEB_POST_SCHEME` for the web aliases.

Use the staging `typing-write-map.conf` and `typing-write-routes.conf`
for the verified host. Run `check_realm_domain_writes.py --typing` with
the [private replay arguments](#update-topic-visibility-through-rust).
Remove the route include and reload nginx to restore Django.

## Update own custom profile values through Rust

Set `ZULIP_RUST_PROFILE_DATA_WRITES=1` for `PATCH` and `DELETE` on
`/api/v1/users/me/profile_data` and `/json/users/me/profile_data`. The
listener checks field ownership and editability, commits each request
atomically, and then sends `realm_user/update` events to the users who
can see the edited profile.

The pilot accepts plain short text and paragraphs, dropdown choices, ISO
calendar dates, simple HTTP links, local user IDs, external accounts and
pronouns. Values requiring rich Markdown, other URL forms, and unsupported
or invalid requests go to Django before accounting.

Configure PostgreSQL, Redis and RabbitMQ, and signed sessions and
`ZULIP_RUST_WEB_POST_SCHEME` for the web alias. Include
`profile-data-write-map.conf` and `profile-data-write-routes.conf` for
the verified staging host. Run `check_realm_domain_writes.py --profile-data`
with the [private replay arguments](#update-topic-visibility-through-rust).
Remove the route include and reload nginx to restore Django.

## Update and poll presence through Rust

Set `ZULIP_RUST_PRESENCE_WRITE_CONFIG` to a JSON object to enable
`POST /api/v1/users/me/presence` and `POST /json/users/me/presence`.
Copy the values from the Django deployment:

| Key                     | Django value                                                |
| ----------------------- | ----------------------------------------------------------- |
| `min_update_seconds`    | `PRESENCE_UPDATE_MIN_FREQ_SECONDS`                          |
| `online_after_seconds`  | `OFFLINE_THRESHOLD_SECS - PRESENCE_PING_INTERVAL_SECS - 10` |
| `legacy_offset_seconds` | `PRESENCE_LEGACY_EVENT_OFFSET_FOR_ACTIVITY_SECONDS`         |
| `event_limit`           | `USER_LIMIT_FOR_SENDING_PRESENCE_UPDATE_EVENTS`             |
| `visibility_limits`     | `CAN_ACCESS_ALL_USERS_GROUP_LIMITS_PRESENCE`                |

The listener handles pings, legacy and slim presence responses, incremental
cursors, and user input. A presence write and its cursor advance commit
together before the online event. The web alias records user-input
intervals when requested and skips the standard HTTP activity event.
Configure PostgreSQL, Redis and RabbitMQ. Use signed Django sessions and
`ZULIP_RUST_WEB_POST_SCHEME` for the web path.

Malformed input and out-of-range history filters go to Django before
accounting. Use `presence-write-map.conf` and `presence-write-routes.conf`
for the verified staging host. Run `check_realm_domain_writes.py --presence`
with the [private replay arguments](#update-topic-visibility-through-rust).
Remove the route include and reload nginx to restore Django.

## Manage custom profile field definitions through Rust

Set `ZULIP_RUST_PROFILE_FIELD_WRITES=1` for creation and ordering at
`/api/v1/realm/profile_fields` and edits and deletion at
`/api/v1/realm/profile_fields/{id}`. The pilot uses administrator
authorization and sends the current field definitions to active
organization users after commit. Deletion removes the field's values in
the same transaction.

Creation and edits cover short text, paragraph, date, link, users and
pronouns. Creation and edits requiring dropdown or external-account
configuration go to Django before accounting. Configure PostgreSQL,
RabbitMQ and Redis. The web aliases use signed sessions and
`ZULIP_RUST_WEB_POST_SCHEME`.

Use the staging `profile-fields-write-map.conf` with
`profile-fields-routes.conf` for the verified host. Run
`check_realm_domain_writes.py --profile-fields` with the
[private replay arguments](#update-topic-visibility-through-rust).
Restore the read map and reload nginx to revert writes.

## Read bots and bot API keys through Rust

Set `ZULIP_RUST_BOT_READS=1` for `GET` and `HEAD` on
`/api/v1/bots` and `/api/v1/bots/{id}/api_key` and their signed-session
web aliases. The list includes the caller's active bots. Reading an
individual key checks the bot's organization, ownership or administrator
access, and the organization-owner requirement for user-creation bots.
The responses carry the usual no-store header.

The list uses the avatar policy from the own-profile or peer-profile
pilot bundle. When that policy cannot resolve an avatar, the request goes
to Django before accounting. Include `bot-reads-map.conf` and
`bot-reads-routes.conf` for the verified staging host. Run
`check_realm_domain_writes.py --bots` with the
[private replay arguments](#update-topic-visibility-through-rust).
Remove the route include and reload nginx to restore Django.

## Rotate API keys through Rust

Set `ZULIP_RUST_API_KEY_CACHE_MANIFEST` to a JSON file with the loopback
Memcached `address`, the Django `key_prefixes`, and the configured
`cross_realm_bot_emails` list. Configure PostgreSQL and RabbitMQ with the
`deferred_work` queue. The writer replaces the key and deletes encrypted
device registrations in one transaction with the audit entry. It invalidates
the affected authentication and profile cache entries and queues legacy push
token cleanup after commit.

Accounts rotate their own key using Basic authentication at
`/api/v1/users/me/api_key/regenerate`. Authorized users can rotate a bot's
key at `/api/v1/bots/{id}/api_key/regenerate` and the signed-session web alias.
Django handles validation failures and configured cross-realm bots. Use
`api-key-write-map.conf` and `api-key-write-routes.conf` in the private nginx
fixture and run `check_realm_domain_writes.py --api-key-writes` to verify
authorization, revocation of the previous key, audit entries, cleanup and rollback.

The native messaging write overlay exposes the account and bot rotation
routes over HTTPS, including the bot route for signed browser sessions.
It checks ownership and administrator privileges and removes the rotated
account's legacy push registrations along with its encrypted devices.

The combined native Compose profile also serves own-account rotation
over HTTPS. The key change, encrypted device removal, local push token
cleanup, and audit entry commit together.

## Read message pages through Rust

Set `ZULIP_RUST_MESSAGE_FETCH_READ=1` for `GET` and `HEAD` on
`/api/v1/messages` and the signed-session web alias. The listener serves
explicit message IDs and numeric, oldest, newest or first-unread anchors
for the caller's receipt history. The `dm` and `pm-with` filters accept
lists of user IDs in the requester's organization and select the exact
conversation. A channel or topic narrow can also
select accessible channel history. First-unread selection applies muted
channels and topic preferences, matching the channel-specific rule. The listener reuses
dedicated read connections and builds each response in one
repeatable-read snapshot. The organization cutoff and the found and
history-limited fields follow Django.

Configure the own-profile or peer-profile avatar bundle and the
PostgreSQL, Redis and RabbitMQ services. Anonymous requests and queries
with unsupported narrows go to Django before accounting.
Include `message-fetch-read-map.conf` and `message-fetch-read-routes.conf`
for the verified staging host. Run
`check_realm_domain_writes.py --message-fetch` with the
[private replay arguments](#update-topic-visibility-through-rust).
Remove the route include and reload nginx to restore Django.

## Send messages through Rust

Configure `ZULIP_RUST_MESSAGE_SEND_CACHE` with a JSON object containing
the loopback Memcached `address` and the active Django cache `prefix`.
Set `ZULIP_RUST_MAX_MESSAGE_LENGTH` and `ZULIP_RUST_SCHEDULED_REALM_URLS`
from Django, along with PostgreSQL, Redis and RabbitMQ. Configure signed
sessions and `ZULIP_RUST_WEB_POST_SCHEME` for the web alias.

The listener serves `POST /api/v1/messages` and `POST /json/messages`.
Direct messages accept numeric recipient lists, comma-separated email
addresses, or JSON email lists. Email addressing requires
`ZULIP_RUST_CROSS_REALM_BOT_EMAILS` with Django's configured system bot
addresses and resolves public addresses within the organization. Add
`offline_threshold_secs` to the cache configuration using Django's
`OFFLINE_THRESHOLD_SECS` to send to other active non-guest human users in
the same organization. The listener checks the permission to send or
initiate a conversation, commits the message and receipts together, and sends the
private event to the recipients' Tornado queues. Presence, mutes and
notification settings determine whether an idle recipient is eligible for
notifications.

With `offline_threshold_secs` set, the listener also accepts channel IDs
and names with a topic and an active sender subscription. It checks
posting and topic permissions, updates the first message pointer and
returns Django's channel link and Markdown label. It publishes only to
authorized subscribers and includes the public-channel event fields when
appropriate. The sender's automatic follow and unmute settings apply on
send, with the preference events published before the message event.
Alert words update individual receipts and events for supported ASCII
messages without fenced blocks. Other alert-word cases and unsupported
Markdown go to Django.

Include `message-send-map.conf` and `message-fetch-read-routes.conf`.
To stage both reading and sending, use one map for `GET`, `HEAD` and
`POST` on these routes and enable both features on the listener. Run
`check_realm_domain_writes.py --message-sends` with the
[private replay arguments](#update-topic-visibility-through-rust).
Remove the route include and reload nginx to restore Django.

## Match messages against a narrow through Rust

Set `ZULIP_RUST_MESSAGE_NARROW_MATCHES=1` for `GET` and `HEAD` on
`/api/v1/messages/matches_narrow` and `/json/messages/matches_narrow`.
The listener checks the caller's receipt, current channel access and
the organization's message visibility cutoff. Supported terms include
channel, topic, sender ID, message ID, public or archived channels,
message properties and receipt flags. It uses the stored rendered
message and the same escaped topic text as Django.

Search terms, missing rendered messages and unsupported filters use
Django. Include `message-narrow-matches-map.conf` and
`message-narrow-matches-routes.conf` for the verified staging host. Run
`check_realm_domain_writes.py --narrow-matches` with the
[private replay arguments](#update-topic-visibility-through-rust).
Remove the route include and reload nginx to restore Django.

## Read an individual message through Rust

Set `ZULIP_RUST_MESSAGE_READ_ONE=1` for `GET` and `HEAD` on
`/api/v1/messages/{id}` and `/json/messages/{id}`. Configure the
own-profile or peer-profile avatar bundle as well as PostgreSQL, Redis
and RabbitMQ. The web alias uses signed sessions. The listener checks
message access before returning raw or rendered text, flags, reactions,
submessages and participant information. Channel topics include raw URL
links and simple numeric or repository linkifiers in organization order.
They also support the empty topic preference. For edited messages the
listener applies the organization's history visibility policy. It keeps
edit and move timestamps and converts reply links for mobile clients.

Anonymous requests and cases that require guest-specific presentation,
cross-realm profiles, unsupported topic linkifiers, legacy file links or
rerendering go to Django before accounting. Include
`message-read-one-map.conf` and `message-read-one-routes.conf` for the
verified staging host. Run `check_realm_domain_writes.py --read-message`
with the [private replay arguments](#update-topic-visibility-through-rust).
Remove the route include and reload nginx to restore Django.

## Archive deleted messages through Rust

Set `ZULIP_RUST_MESSAGE_DELETE_MOBILE_SHARDS` to Django's positive
`MOBILE_NOTIFICATIONS_SHARDS` value to enable `DELETE` on
`/api/v1/messages/{id}` and the signed-session web alias. The listener needs
PostgreSQL and RabbitMQ. It verifies message access and deletion permissions,
then archives the message, receipts, reactions and submessages in one
transaction. It updates the channel's first-message pointer when necessary
and publishes the push removals and deletion events after commit.

Django handles messages with attachments, related scheduled jobs or email
records, and unsupported cases. Select `message-delete-write-map.conf` with
`message-read-one-routes.conf` in the private nginx fixture. Run
`check_realm_domain_writes.py --message-delete` to check archive restoration,
event order, permissions and rollback.

## Archive messages in a topic through Rust

`ZULIP_RUST_MESSAGE_DELETE_MOBILE_SHARDS` also enables `POST` on
`/api/v1/streams/{id}/delete_topic` and the signed-session web alias. The
writer checks the administrator's channel access and archives up to 100
visible messages in a batch. For protected channel history, the writer
checks the administrator's receipts and retains topic preferences for users
who can still see a message in that topic. It publishes the message deletion
and preference changes after commit.

Django handles larger batches and messages with unsupported archive
dependencies. Use `topic-delete-write-map.conf` and
`topic-delete-write-routes.conf` in the private nginx fixture and run
`check_realm_domain_writes.py --topic-delete` to check the archive, channel
permissions, topic preferences and rollback.

## Read message edit history through Rust

Set `ZULIP_RUST_MESSAGE_HISTORY=1` for `GET` and `HEAD` on
`/api/v1/messages/{id}/history` and the signed-session web alias. The
listener checks current access to the message and the organization's
history policy. It supports the original message, topic and channel
moves, and the moves-only view of messages whose content was edited.
The standalone native profile also returns all content revisions. It
highlights changed words in plain paragraphs and preserves rich markup by
highlighting whole versions of the rendered content. The hybrid listener
delegates histories needing HTML diffs to Django before accounting.

Use the staging `message-history-map.conf` and
`message-history-routes.conf` for the verified host. Run
`check_realm_domain_writes.py --history` with the
[private replay arguments](#update-topic-visibility-through-rust).
Remove the route include and reload nginx to restore Django.

## Register a selected event queue through Rust

Set `ZULIP_RUST_EVENT_REGISTER_CONFIG` to a private JSON file containing
`shared_secret`, `default_port`, the effective `zulip_version`,
`zulip_feature_level` and `zulip_merge_base`. For a split installation,
include `realm_ports` keyed by realm ID with ports in Django's sharding order.
Use Django's shared secret and route only to the matching loopback Tornado
workers. Use the existing authenticated rate-limit and activity configuration.

The pilot handles authenticated clients asking for selected initial data.
It allocates the queue, reads the selected message cursor, alert words,
saved snippets, scheduled messages and reminders, and applies intervening
Tornado events. The future event list and the initial fetch list are independent.
Django handles the complete initial state, spectators, narrow filters and soft
reactivation. Use `event-register-map.conf` with `event-register-routes.conf`
and run `check_realm_domain_writes.py --event-register` against the private
fixture with a disposable Tornado worker.

## Send welcome bot test messages through Rust

Set `ZULIP_RUST_WELCOME_BOT_EMAIL` to Django's `WELCOME_BOT` and include
that address in `ZULIP_RUST_CROSS_REALM_BOT_EMAILS`. Configure the message
send cache, realm URLs, message length limit, emoji catalog, and RabbitMQ
routing used by the existing message send pilot. The administrator receives
a private message from the welcome bot with the organization administrators'
silent mention and the configured text quoted in Markdown. Rust stores the
message and receipts and publishes a Tornado event with external notifications
disabled. Unsupported Markdown and unresolved alert word matches go to Django.

Enable `welcome-message-map.conf` and `welcome-message-routes.conf` together.
Run `check_realm_domain_writes.py --welcome-message` in the private fixture
for both aliases, localization, permissions, cache, event fields and rollback.

## Render message previews through Rust

Set `ZULIP_RUST_MESSAGE_RENDER=1` for `POST /api/v1/messages/render` and
its signed-session web alias. The preview uses the same Markdown, mentions,
emoji, linkifier and local media renderer as scheduled messages. Configure
`ZULIP_RUST_MAX_MESSAGE_LENGTH`, PostgreSQL, RabbitMQ and Redis. Use the
scheduled renderer's realm origins, emoji catalog and inline image settings
to match the deployment. This flag can run independently of scheduled writes.

The route preserves the mobile reply-link format, can publish pending
thumbnail jobs, and leaves messages and attachment links unwritten.
Requests that populate cached URL embeds and unsupported Markdown go to
Django before the listener records quota or activity.

Include `message-render-map.conf` and `message-render-routes.conf` for
the verified staging host. Run `check_realm_domain_writes.py --render`
with the [private replay arguments](#update-topic-visibility-through-rust).
Remove the route include and reload nginx to restore Django.

## Manage channel folders through Rust

Set `ZULIP_RUST_CHANNEL_FOLDER_WRITES=1` with PostgreSQL, RabbitMQ and
Redis. The pilot supports creating folders with plain descriptions, changing
one field at a time, archiving empty folders, unarchiving, and reordering.
Folder changes commit with their audit entries and the listener publishes
the corresponding events to active organization users. Ordering follows
Django's handling of repeated and unknown IDs. Multi-field changes and
descriptions with Markdown go through Django to preserve rendering and
the sequence of writes.

Use the staging `channel-folders-write-map.conf` and
`channel-folders-routes.conf` for the verified host. Web writes require
signed sessions and `ZULIP_RUST_WEB_POST_SCHEME`. Run
`check_realm_domain_writes.py --folders` with the private fixture arguments
from [the topic visibility replay](#update-topic-visibility-through-rust).
Restore the read map and reload nginx to revert writes.

## Update user status through Rust

Set `ZULIP_RUST_USER_STATUS_WRITES=1` to enable status-text updates and
emoji clearing on `POST /api/v1/users/me/status` and the administrator
endpoint `POST /api/v1/users/{id}/status`. Configure signed sessions and
`ZULIP_RUST_WEB_POST_SCHEME` for their web aliases.

The listener stores the status and client attribution in one transaction
and sends the event to viewers permitted to access the target user. Set
`ZULIP_RUST_USER_STATUS_EMOJI_CODES_FILE` to the installation's generated
`emoji_codes.json` to include Unicode, Zulip extra, and custom organization
emoji. The listener resolves active custom emoji from PostgreSQL and checks
explicit code and type against the same rules as Django. It delegates
nonempty selections if the catalog is unset. Away changes also go to Django
before activity or quota is recorded.

In staging, scope `user-status-write-map.conf` to the verified host and
include `user-status-routes.conf` in `app.d/`. Run
`check_realm_domain_writes.py --statuses` with the same private fixture
arguments as [the topic visibility replay](#update-topic-visibility-through-rust).
Restore the read map, validate nginx and reload to roll back.

## Update organization linkifiers through Rust

Set `ZULIP_RUST_LINKIFIER_CACHE_MANIFEST` to a JSON file with a Memcached
`address` and the Django wire `key_prefixes` preceding
`all_linkifiers_for_realm:<realm_id>`. For the current deployment, derive
the prefix with Django's cache key function.

```python
cache.make_key(KEY_PREFIX + get_linkifiers_cache_key(0)).removesuffix("all_linkifiers_for_realm:0")
```

Use the prefix for each active deployment that can have cached linkifiers.
Configure RabbitMQ and Redis, and signed sessions and
`ZULIP_RUST_WEB_POST_SCHEME` for the web aliases.

The pilot supports POST on `/api/v1/realm/filters`, PATCH and DELETE on
`/api/v1/realm/filters/{filter_id}`, and PATCH on `/api/v1/realm/linkifiers`.
Creation and edits use the simple numeric-ID patterns already supported by
the Rust Markdown renderer. Forms with other patterns or editor metadata
go to Django before accounting. The audit and mutation commit together.
A failed cache invalidation rolls back the transaction.

Use `linkifiers-write-map.conf` in place of the read map at staging and
include `linkifiers-routes.conf` in `app.d/`. Run
`check_realm_domain_writes.py --linkifiers` with the same private fixture
arguments as [the topic visibility replay](#update-topic-visibility-through-rust).
Restore the read map, validate nginx and reload to roll back.

## Manage realm code playgrounds through Rust

Set `ZULIP_RUST_REALM_PLAYGROUND_WRITES=1` for POST on
`/api/v1/realm/playgrounds` and DELETE on
`/api/v1/realm/playgrounds/{id}`. Configure signed sessions and
`ZULIP_RUST_WEB_POST_SCHEME` for the `/json/` paths.

The pilot accepts simple HTTP and HTTPS URL templates containing `{code}`.
The listener verifies the administrator role, writes the playground and
its audit record in one transaction, and publishes the updated list to
active users after commit. Other templates and deletion of the realm's
default code-block language go to Django before accounting.

In staging, scope `realm-playgrounds-write-map.conf` to the verified host
and add `realm-playgrounds-write-routes.conf` to `app.d/`. Run
`check_realm_domain_writes.py --playgrounds` with the same private
fixture arguments as [the topic visibility replay](#update-topic-visibility-through-rust).
Remove the route include, validate nginx and reload to roll back.

## Create reusable invitation links through Rust

Set `ZULIP_RUST_MULTIUSE_INVITE_DEFAULT_MINUTES` to Django's configured
invitation lifetime in minutes. Set `ZULIP_RUST_INVITATION_READ_POLICY` to the
existing private settings export for the canonical organization URL. The
private listener enables `POST /api/v1/invites/multiuse` and the corresponding
`/json/` route with signed sessions and CSRF configured. It checks the
organization invitation group, role and welcome-message permissions before
creating the invite and its confirmation in PostgreSQL. It sends the
`invites_changed` event to administrators and the inviter after commit.

The listener checks content access and subscriber-management permissions for
selected channels, and member-management permissions for selected groups.
Default channels keep the Django invitation exception for adding subscribers.
Assignments are stored in the invitation transaction. Enable the private
nginx `multiuse-invite-write-map.conf` and `multiuse-invite-write-routes.conf`
includes together. Run `tests/check_realm_domain_writes.py --multiuse-invites`
in the isolated staging fixture to check assignment permissions, expiry,
confirmation rows, accounting, recipients and rollback.

## Deactivate user groups through Rust

Set `ZULIP_RUST_GROUP_DEACTIVATE_WRITES=1` for `POST` requests on
`/api/v1/user_groups/{id}/deactivate` and its `/json/` alias. PostgreSQL and
RabbitMQ are required. Browser requests use signed sessions and CSRF.
Rust checks group management rights, active supergroups, and group, channel and
organization settings that reference the group directly or through an
anonymous group. It saves the deactivation and audit entry together and sends
the update and remove events in order. Django returns the existing errors for
in-use groups and unsupported requests.

Use the private nginx `group-deactivate-write-map.conf` and
`group-deactivate-write-routes.conf` includes together. Run
`tests/check_realm_domain_writes.py --group-deactivate` to compare authorization,
state, references, audit entries, events and rollback.

## Create user groups with default permissions through Rust

Set `ZULIP_RUST_GROUP_CREATE_WRITES=1` for `POST /api/v1/user_groups/create`
and `/json/user_groups/create`. The listener needs PostgreSQL and RabbitMQ.
Browser requests use signed sessions and CSRF. Rust checks the permission
to create groups and eligibility of the initial members. It stores the group,
its default permissions and creator memberships, and its audit entries in a
single transaction. The new group event goes to active users after commit.
Django handles custom permissions, subgroups and validation errors.

Use the private nginx `group-create-write-map.conf` and
`group-create-write-routes.conf` includes together. Run
`tests/check_realm_domain_writes.py --group-create` to compare creation,
permissions, database rows, audit entries, events and rollback.

## Update supported user group memberships through Rust

Set `ZULIP_RUST_GROUP_MEMBERSHIP_WRITES=1` to enable `POST` on
`/api/v1/user_groups/{id}/members` and its `/json/` alias. The listener
requires PostgreSQL and RabbitMQ. Browser requests use signed sessions and
CSRF. The pilot supports joining or leaving a group and authorized changes
for bot accounts. It checks recursive role and group permissions, saves
membership rows with their audit entries, and sends the update to active
realm users after commit.

Django handles changes to other human accounts, combined add and remove
requests, subgroups, and groups that affect channel metadata or workplace
billing. Use the private nginx `group-membership-write-map.conf` and
`user-group-details-routes.conf` includes together. Run
`tests/check_realm_domain_writes.py --group-membership` in the isolated
staging fixture to check permissions, audits, events and routing after
rollback.

## Update supported user group subgroups through Rust

Set `ZULIP_RUST_GROUP_SUBGROUPS_WRITES=1` for `POST` on
`/api/v1/user_groups/{id}/subgroups` and `/json/user_groups/{id}/subgroups`.
The listener requires PostgreSQL and RabbitMQ. Browser requests use signed
sessions and CSRF. Rust checks the permission for adding or removing
subgroups and locks the affected group graph to prevent cycles. Changes and
audit entries for the parent and children commit together. Active realm
users receive the subgroup event after commit.

Django handles requests that add and remove at once, use the historical
`/members` subgroup parameters, or affect channel metadata or workplace
billing. Load `group-subgroups-write-map.conf` and
`user-group-details-routes.conf` in the private nginx fixture. Run
`tests/check_realm_domain_writes.py --group-subgroups` to compare both aliases,
permissions, audit entries, events and rollback.

For a staging listener serving group detail reads and both kinds of writes,
enable `ZULIP_RUST_USER_GROUP_DETAIL_READ_PILOT`,
`ZULIP_RUST_GROUP_MEMBERSHIP_WRITES` and `ZULIP_RUST_GROUP_SUBGROUPS_WRITES`
and load `user-group-details-read-write-map.conf` with the shared
`user-group-details-routes.conf`. Select one group detail map for the listener.

## Change a user group's name and description through Rust

Set `ZULIP_RUST_GROUP_METADATA_WRITES=1` to enable `PATCH` on
`/api/v1/user_groups/{id}` and `/json/user_groups/{id}`. The web route uses the
existing signed-session and CSRF settings. Both need PostgreSQL and RabbitMQ.
The writer checks recursive membership in the group's or the organization's
management group. It saves the changes with each field's audit entry and
publishes the name and description events in order to active realm users.
It also reactivates groups with `deactivated=false`, publishing the update
followed by the restored group with its direct memberships and permission
settings. Permission changes accept named groups or inline member and subgroup
lists. Rust checks the optional previous value, validates the workplace
group restriction, and saves each change with its audit entry and event.
Validation failures and unsupported requests go to Django.

Use the private nginx `group-metadata-write-map.conf` and
`group-metadata-write-routes.conf` includes together. Run
`tests/check_realm_domain_writes.py --group-metadata` in the isolated staging
fixture to check recursive permissions, writes, audit entries, events and
rollback after removing the includes.

## Edit direct-message content through Rust

Set `ZULIP_RUST_MESSAGE_CONTENT_WRITES=1` alongside the existing message send
rendering and cache settings. The listener serves `PATCH /api/v1/messages/{id}`
and the corresponding `/json/` route with signed sessions and CSRF. It
supports the sender's edits to direct messages between active people in the
same organization and to visible messages in active channels for the supported
Markdown cases. It checks the edit time limit and optional previous-content
hash. A stale hash returns `EXPECTATION_MISMATCH` with
`field_name: prev_content_sha256` so clients can recover from conflicting
edits. Successful edits record the previous content and rendering, update
alert word flags, and invalidate the message cache before publishing an
event. The channel event goes to users with current access. Django handles
attachments, links, mentions, topic moves and other validation errors.

Use the private nginx `message-content-write-map.conf` with the shared
`message-read-one-routes.conf`. The PATCH map selects edits. A private map
can match both reads and edits when both listener flags are enabled, using
one map for the shared location. Run `tests/check_realm_domain_writes.py
--message-edits` in the isolated staging fixture to compare history,
receipts, cache invalidation, events and rollback.

## Report ordinary channel messages through Rust

Rust can file an English report of a plain-text message in a public
channel and send the reporter a private confirmation. It checks message
access, uses the configured private moderation channel, and sends both
messages as the configured notification bot. The writer records receipts,
warms the message cache, and delivers the two events in order.

Set `ZULIP_RUST_MESSAGE_REPORT_BOT_EMAIL` to Django's `NOTIFICATION_BOT`
with the native send cache and existing cross-realm bot configuration.
Enable `message-report-map.conf` and `message-report-routes.conf` in the
staged proxy. Private source messages, unsupported markup, and realms
with custom linkifiers use Django. Run
`check_realm_domain_writes.py --message-report` to compare both aliases.

## Create ordinary user accounts through Rust

`POST /api/v1/users` and `POST /json/users` can create a human account
when an active administrator has explicit permission to create users.
The pilot takes English organizations with public email visibility,
ordinary account defaults, built-in Argon2id, and the standard welcome
message. It records the account, memberships, audit entries, onboarding
step and starred welcome message in a single transaction, then delivers
user and group events, the queued registration email and the message event.
Custom signup, billing, LDAP and unsupported validation rules use Django.

Set `ZULIP_RUST_USER_CREATE_CONFIG` to a private JSON policy file populated
from the effective Django settings. The fixture function
`create_user_environment` in `tests/check_user_create.py` shows the required
keys. Supply the native message-send configuration, the profile cache
manifest, and the existing video preview settings. Enable signed Django
sessions and CSRF validation to stage the browser route.

Use `user-directory-routes.conf` with `user-create-map.conf` for account
creation, `user-directory-create-map.conf` for listing and creation, or
`user-directory-map.conf` for listing only. Switch maps or remove the
route include and reload nginx to roll back. Run
`check_realm_domain_writes.py --user-create` in the private TLS fixture to
compare both aliases and observe membership and email delivery envelopes.

## Create generic bots through Rust

`POST /api/v1/bots` and `POST /json/bots` can create an ordinary generic
bot with a default avatar and no service or default channel configuration.
The writer checks the actor's bot creation group, sets the bot owner
and unusable password, and records membership and audit entries. It
invalidates the realm's bot and profile caches and sends the user,
group and bot-owner events in order. File uploads and custom bot or realm
policies use Django.

Set `ZULIP_RUST_BOT_CREATE_CONFIG` to a private policy file. The private
test's `bot_creation_environment` function shows the keys, including
the effective bot domain and Django's bot model defaults. Use
`bot-reads-routes.conf` with `bot-create-map.conf` to stage creation, or
`bot-reads-create-map.conf` to stage reads and creation. Replacing the
map with `bot-reads-map.conf` and reloading nginx restores Django for
creation. `check_realm_domain_writes.py --bot-create` checks both aliases,
including the browser's multipart form without an avatar upload.

For native Compose, set `ZULIP_NATIVE_BOT_CREATION_CONFIG` to the same
owner-only JSON policy and set `profile_cache_manifest` in the policy to
`/run/zulip-message-cache.json`. Use `zulip-native start` to enable
generic bot creation through the API and signed browser session. The
organization's bot creation group controls access. Organizations using
generated default avatars need the local attachment storage overlay.

## Send test notifications through the remote push bouncer

Set `ZULIP_RUST_PUSH_TEST_CONFIG` on installations using the remote push
authorization service. The private policy file contains `services_url`,
`organization_id`, `organization_key`, `server_version`, `external_host`,
`realm_urls` and an optional `proxy` URL. Rust serves the API and web aliases,
selects only the authenticated user's APNs and FCM devices, and forwards the
legacy test notification to the bouncer. Installations delivering directly
to devices use Django.

Enable `push-test-map.conf` with `push-test-routes.conf`. The private
`check_realm_domain_writes.py --push-test` replay checks the actual HTTP
payload, local and remote token errors, and routing rollback against a
loopback bouncer.

For native Compose, set `ZULIP_NATIVE_PUSH_TEST_POLICY` to an owner-only
JSON file containing those settings and run `zulip-native start`. The
gateway exposes the API and signed-session endpoints for testing existing
device tokens through that remote service. The same overlay supports devices
registered for encrypted notifications. It uses the installation's Redis
connection to record recent successful bouncer requests.

## Send encrypted test notifications through Rust

The API and browser aliases of `mobile_push/e2ee/test_notification` use
the remote bouncer. Rust encrypts test payloads for the authenticated
user's devices and processes bouncer acknowledgments. That includes
removing revoked tokens, updating the push statistic and organization
status, and setting the recently working marker in Redis.

Use the remote policy from `ZULIP_RUST_PUSH_TEST_CONFIG` and set
`ZULIP_RUST_E2EE_PUSH_TEST_CONFIG` to a private JSON file containing
`redis_url`, `redis_prefix`, and `profile_cache_manifest`. Enable
`push-e2ee-test-map.conf` and `push-e2ee-test-routes.conf` for the staged
host. The `check_realm_domain_writes.py --push-e2ee-test` replay decrypts
the captured APNs and FCM payloads and checks the resulting state and
events with a loopback bouncer.

## Exchange a realm JWT for an API key through Rust

`POST /api/v1/jwt/fetch_api_key` supports a realm configured for HS256
using the default Django dummy authentication backend without a custom
wrapper. A valid token for an active human account returns the same
email and API key and records activity. Requests requiring a login email,
full profile output, or an unsupported authentication policy use Django.

Set `ZULIP_RUST_API_JWT_CONFIG` to a private JSON file with
`dummy_backend_enabled`, `custom_authentication_wrapper`,
`send_login_emails`, and `keys` keyed by subdomain. Source all values
from the effective Django settings. Use `api-jwt-map.conf` and
`api-jwt-routes.conf` only for the staged host. Run
`check_realm_domain_writes.py --api-jwt` with synthetic keys to compare
authentication, selective routing, activity, headers, and rollback.

## Exchange a password for an API key through Rust

`POST /api/v1/fetch_api_key` supports the built-in email backend with the
current Django Argon2id password format. Rust uses the same username quota
in Redis, clears authentication history after success, and records the
API login activity. Other hashers, external authentication and requests
that require a login email use Django.

Set `ZULIP_RUST_PASSWORD_API_KEY_CONFIG` to a private JSON file with the
effective `email_authentication`, `custom_authentication_wrapper`,
`ldap_authentication`, `default_argon2_hasher`, `rate_limit_authenticate`,
`rate_limiting`, `send_login_emails`, and `rules` settings. `rules` comes
from `RATE_LIMITING_RULES['authenticate_by_username']`. The listener uses
the existing Redis and RabbitMQ configuration. Enable
`password-api-key-map.conf` and `password-api-key-routes.conf` for the
staged host. Run `check_realm_domain_writes.py --password-api-key` to
compare successful and failed authentication, Redis, activity, and rollback.
The [native Compose overlay](#enable-native-password-authentication) sets
`standalone: true` so the password endpoint handles authentication failures
directly.

## Run slash commands through Rust

The settings writer also serves `POST /api/v1/zcommand` and its web alias.
`/ping`, `/dark`, `/light`, `/fluid-width`, and `/fixed-width` reuse the
existing settings policy, audit log, cache invalidation, and private event
delivery. A repeated setting command returns the existing mode without
adding an audit row or event. Invalid inputs use Django's response.

Use the same `ZULIP_RUST_USER_SETTINGS_CACHE_MANIFEST` as the settings
writer, with `zcommand-map.conf` and `zcommand-routes.conf` in the staged
proxy. Run `check_realm_domain_writes.py --zcommand` to replay both aliases.

## List development login users through Rust

Set `ZULIP_RUST_DEV_USER_LIST_CONFIG` only in development. The policy uses
the effective `development`, `production` and `dev_auth_backend` switches
and `realm_urls` keyed by realm ID. Rust lists active human accounts and
limits `extrauser` records to ten, in the reference query order. The
listener serves GET and HEAD. No session is created by the directory.

Use `dev-user-list-map.conf` and `dev-user-list-routes.conf` in the
private development proxy. Run `check_realm_domain_writes.py --dev-user-list`
to compare directory contents, headers and rollback in an isolated fixture.

## Discover a native organization from API clients

`GET /api/v1/server_settings` on the native HTTPS gateway advertises the
selected organization's URL, icon, name and available email sign-in. It
reports the repository's Zulip release and API feature level. The native
profile currently advertises no external authentication or push service.

## Confirm a browser password before returning an API key

`POST /json/fetch_api_key` supports existing signed Django sessions
with CSRF protection and current built-in Argon2id credentials.
Rust checks the live account and organization, records the request in
the regular API quota, and shares Django's username authentication
bucket. It clears the authentication history on success and returns
the current API key. The native gateway serves this route for password
accounts. The staged Django profile handles passwordless and custom authentication.

Use the same `ZULIP_RUST_PASSWORD_API_KEY_CONFIG` used for the API key
exchange, with signed Django sessions and `ZULIP_RUST_WEB_POST_SCHEME`.
Enable `session-api-key-map.conf` and `session-api-key-routes.conf` in
staging. Run `check_realm_domain_writes.py --session-api-key` to compare
password errors, combined Redis limits, activity and the routing rollback.

## Exchange a development login for an API key through Rust

`POST /api/v1/dev_fetch_api_key` supports new sessions on development
installations with Django's development and dummy authentication
backends. Rust writes the Django-signed session, issues session and
CSRF cookies, updates the user's last login, and records activity.
Existing sessions and deployments with custom authentication or login
side effects use Django.

Set `ZULIP_RUST_DEV_API_KEY_CONFIG` from the effective development
settings and supply the Django session signing key, supported backends,
and a user profile cache manifest. Use `dev-api-key-map.conf` and
`dev-api-key-routes.conf` only on the staged development host.
`check_realm_domain_writes.py --dev-api-key` checks the returned key and
verifies the new session by using it on a Django endpoint.

## Register encrypted mobile push notifications through Rust

On installations with the encrypted push service enabled, set
`ZULIP_RUST_PUSH_REGISTRATION_MOBILE_SHARDS` to Django's
`MOBILE_NOTIFICATIONS_SHARDS`. The listener enables `POST /api/v1/mobile_push/register`
and its `/json/` alias. Browser requests use signed sessions and CSRF.
The writer checks device ownership, locks the device while updating its
key or pending token, and returns success without a notification for an
identical registration. After commit, it publishes the owner event and sends
registration jobs to the existing mobile notification worker. Unsupported
encodings and validation errors use the Django route.

Use the private nginx `push-registration-write-map.conf` and
`push-registration-write-routes.conf` includes together.
`tests/check_realm_domain_writes.py --push-registration` replays initial
registration, key and token rotation, retry and rollback against the isolated
Django reference. Its private RabbitMQ fixture captures jobs without starting
a worker.

## Accept encrypted device registrations on the remote bouncer

Set `ZULIP_RUST_REMOTE_PUSH_REGISTRATION_CONFIG` on the staged bouncer
listener. The private JSON file contains the effective `bouncer_enabled`,
`rate_limiting_enabled`, `external_host`, `keys`, `redis_url`, `redis_prefix`,
`rate_limits`, and `debug_rate_limiting` settings. `keys` maps base64 public
keys to the corresponding private keys. `rate_limits` applies to remote
server credentials and uses the same Redis bucket as Django.

Enable `remote-push-registration-map.conf` and its companion routes for
the bouncer's root host. Rust checks the server credentials and its realm's
ownership, decrypts the registration, updates the last-request times, and
registers the device idempotently. Unsupported requests use Django.
Run `check_realm_domain_writes.py --remote-push-registration` to check
synthetic APNs and FCM registrations, quota, and route rollback.

## Register and remove local mobile push tokens through Rust

On installations where Django's `ZULIP_SERVICE_PUSH_NOTIFICATIONS` is disabled,
set `ZULIP_RUST_LOCAL_PUSH_TOKEN_WRITES=1` to enable `POST` and `DELETE` on
`/api/v1/users/me/android_gcm_reg_id` and `/api/v1/users/me/apns_device_token`
and their `/json/` aliases. The listener uses PostgreSQL, RabbitMQ for
activity, and signed sessions and CSRF for the browser routes. Device tokens
are scoped to the authenticated user. Duplicate registration keeps the
stored app ID and timestamp. APNs lookup is case-insensitive, while FCM
lookup matches the token exactly. Invalid inputs and bot requests go to Django.

Use the private nginx `push-token-write-map.conf` and
`push-token-write-routes.conf` includes together. Run
`tests/check_realm_domain_writes.py --push-tokens` in the isolated staging
fixture to verify cross-account isolation, APNs case and whitespace handling,
idempotency, Redis and activity, and rollback.

## Record onboarding steps and schedule the video reminder through Rust

Set `ZULIP_RUST_ONBOARDING_WRITE_CONFIG` to a private JSON file containing
`steps` in Django's `ALL_ONBOARDING_STEPS` order as `type` and `name` pairs,
`navigation_tour_video_url` and `tutorial_enabled`. The listener serves both
aliases and publishes the current onboarding steps to the signed-in user after
committing the completed step. A retry keeps the original completion timestamp.

Use the scheduled message and welcome bot settings for the video reminder.
For named external video and image links, set `ZULIP_RUST_SCHEDULED_VIDEO_PROXY_CONFIG`
to a private JSON file with `static_url`, `external_uri_scheme`, optional
`public_upload_root`, `camo_uri` and `camo_key` from Django. Set
`ZULIP_RUST_SCHEDULED_INLINE_IMAGE_PREVIEW` to Django's effective setting.
Rust keeps the video link, signs the preview URL and stores the reminder as
an internal scheduled direct message from the welcome bot. The request publishes
the private onboarding event.

Enable `onboarding-write-map.conf` with `onboarding-write-routes.conf`. Run
`check_realm_domain_writes.py --onboarding-write` to compare both aliases,
the completed-step retry, private event, scheduled content and routing rollback.

## Register and remove client devices through Rust

Set `ZULIP_RUST_DEVICE_WRITES=1` to enable Basic Auth `POST` requests on
`/api/v1/register_client_device` and `/api/v1/remove_client_device`. With the
Django signing and web write settings, the `/json/` aliases use signed
sessions and CSRF. The listener needs PostgreSQL and RabbitMQ. Registration
returns a device ID. Removal requires the ID to belong to the authenticated
user. Both operations publish the `device` event to that user after commit.
Malformed requests and method overrides go to Django.

Use the private nginx `device-write-map.conf` and `device-write-routes.conf`
includes together. `tests/check_realm_domain_writes.py --devices` compares
rows, responses, owner events, Redis quota and activity against Django and
checks rollback after nginx reloads without the includes.

## Update default user preferences through Rust

Set `ZULIP_RUST_REALM_USER_DEFAULT_WRITES=1` to enable `PATCH` on
`/api/v1/realm/user_settings_defaults` and `/json/realm/user_settings_defaults`.
The web route requires the existing signed-session and CSRF settings. Both
routes require PostgreSQL and RabbitMQ and check the organization administrator
role. Each changed preference is committed with its audit entry before the
corresponding `realm_user_settings_defaults` event is sent to active members.
Preferences apply to future accounts. Notification sound names other than
`none` and validation errors use the Django route.

Use the private nginx `realm-user-defaults-map.conf` and
`realm-user-defaults-routes.conf` includes together. Run
`tests/check_realm_domain_writes.py --realm-user-defaults` in the isolated
staging fixture to compare response bodies, stored defaults, ordered audits,
recipient events and routing after removing the includes.

## Update allowed organization email domains through Rust

Set `ZULIP_RUST_REALM_DOMAIN_WRITES=1` for POST on
`/api/v1/realm/domains` and PATCH or DELETE on
`/api/v1/realm/domains/{domain}`. Configure signed sessions and
`ZULIP_RUST_WEB_POST_SCHEME` for the `/json/` paths. Configure the
same RabbitMQ and Redis services as the other writes.

The listener verifies the organization's owner role against the writer
database, records the mutation and audit entry in one transaction, and
sends the realm event to active users after commit. Unsupported forms and
deletions for organizations currently restricting email domains go to
Django before accounting. Django handles the realm setting and its
notification when the last restricted domain is removed.

Use `realm-domains-write-map.conf` in place of the read map at staging and
include `realm-domains-routes.conf` in `app.d/`. Run
`rust-backend/tests/check_realm_domain_writes.py` with the same private
fixture arguments as [the topic visibility replay](#update-topic-visibility-through-rust).
Restore the read map, validate nginx and reload to roll back.

## Delete local realm exports through Rust

Set `ZULIP_RUST_LOCAL_EXPORT_DELETE_ROOT` to the deployment's local upload
directory and configure `ZULIP_RUST_LOCAL_EXPORT_ORIGINS` for the served realms.
DELETE `/api/v1/export/realm/{id}` and its `/json/` alias verify administrator
access and check that the completed export belongs to the current realm.
The listener removes its tarball within the configured directory, records the
deletion and its audit entry, and sends the updated list to human administrators.

Use `realm-export-delete-map.conf` and `realm-export-delete-routes.conf` in
staging. `check_realm_domain_writes.py --realm-export-delete` checks file
removal, missing files, repeat requests, quota, event recipients and rollback.
Django handles remote storage, other export states and unsupported paths.

## Request local realm exports through Rust

Set `ZULIP_RUST_REALM_EXPORT_QUEUE` to the deployment's `deferred_work` or
`deferred_work_high_latency` queue and configure `ZULIP_RUST_LOCAL_EXPORT_ORIGINS`.
The two `POST /export/realm` aliases enforce administrator and owner permissions,
check the seven-day request limit and the export size estimate, and commit a
pending export. The listener then publishes the export list to active human
administrators and sends a job to the existing export worker.

Use `realm-export-write-map.conf` with `realm-exports-routes.conf` in staging.
`check_realm_domain_writes.py --realm-export-requests` compares status and
payload, authorization, quota, PostgreSQL, event recipients, deferred jobs and
rollback. Failures with permissions or limits and remote-storage realms follow
the Django path.

## Read local realm exports through Rust

For deployments with local upload storage, set `ZULIP_RUST_LOCAL_EXPORT_ORIGINS`
to a JSON object mapping realm IDs to their canonical HTTP or HTTPS origins.
For example, `{"42":"https://zulip.testserver"}` enables local export URLs
for realm 42. Configure signed Django sessions for the web alias.

The listener serves GET and HEAD on `/api/v1/export/realm` and
`/json/export/realm`. It reads exports for the authenticated administrator's
organization, excluding rows without an acting user. A request for an
unconfigured organization or unsupported stored path delegates to Django
before recording activity or quota. S3 deployments use Django's export
URL signing.

For staging, scope `realm-exports-map.conf` to the verified host, then
include `realm-exports-routes.conf` in `app.d/`. Run
`rust-backend/tests/check_realm_exports.py` in the same private fixture as
the [topic visibility replay](#update-topic-visibility-through-rust).
Omit the memcached argument. Remove the route include, validate nginx and
reload to roll back.

## Update topic visibility through Rust

Set `ZULIP_RUST_USER_TOPIC_WRITES=1` to enable `POST /api/v1/user_topics`
and the deprecated `PATCH /api/v1/users/me/subscriptions/muted_topics` with
Basic Auth. Configure signed Django sessions and
`ZULIP_RUST_WEB_POST_SCHEME=https` for their `/json/` aliases.
Use the same PostgreSQL, Redis and RabbitMQ services as the other writes.
The listener needs read access to channel permissions and read, insert,
update and delete access to `zulip.zerver_usertopic`.

Active channels require content access when setting a preference. Clearing
the preference is allowed for channels in the user's organization, including
archived channels. A repeated policy leaves the saved timestamp intact and
produces no notification. A change commits before the private legacy
`muted_topics` event and the `user_topic` event are published in that order.

For nginx, scope `user-topics-write-map.conf` to the staging host and add
`user-topics-write-routes.conf` to `app.d`. The map selects POST for
`user_topics` and PATCH for `muted_topics`. The named Django locations receive
unsupported legacy forms and requests containing a null byte in the topic
before the listener records quota or activity. To roll back, remove the
route include, run `nginx -t`, and reload nginx.

Run the staged comparison in the [private Django fixture](#rehearse-saved-snippet-read-routing-and-rollback-locally)
using only loopback networking.
Add `--legacy` to replay the deprecated PATCH.

```sh
ZULIP_RUST_HTTP_BIN="$checkout/rust-backend/target/debug/zulip-http" \
  PYTHONPATH="$PWD" "$venv/bin/python" \
  "$checkout/rust-backend/tests/check_user_topic_workflow.py" \
  --fixture-root "$fixture_root" --nginx /usr/sbin/nginx \
  --uwsgi "$venv/bin/uwsgi" --venv "$venv" --openssl /usr/bin/openssl \
  --rabbitmq-server /usr/lib/rabbitmq/bin/rabbitmq-server --epmd /usr/bin/epmd \
  --redis-server /usr/bin/redis-server --memcached /usr/bin/memcached
```

## Read channel email addresses through Rust

Set `ZULIP_RUST_CHANNEL_EMAIL_GATEWAY` on the private HTTP listener to a
JSON object such as `{"pattern":"%s@example.invalid","gateway":"relay@example.invalid"}`
using the same address pattern and gateway as Django. `GET` and `HEAD` serve
`/api/v1/streams/{stream_id}/email_address` and the corresponding `/json/`
route with [Django session settings](#read-alert-words-with-a-django-session).
The endpoint checks channel access, posting permission, and bot ownership
before creating or reusing the channel email token. Responses carrying the
address use `Cache-Control: private, no-store`.

The pilot handles ordinary public channels, private channels with an active
subscription, and supported ASCII names. Django handles unsupported inputs and
channel policies. Enable the private nginx `channel-email-map.conf` and
`channel-email-routes.conf` includes together. Reload nginx after removing both
includes to restore Django routing. Run `tests/check_realm_domain_writes.py
--channel-email` in the isolated staging fixture to compare response bodies,
accounting, token creation and reuse, and rollback.

## Receive channel email in native Compose

Set `ZULIP_NATIVE_CHANNEL_EMAIL_GATEWAY` to the gateway address pattern and
system bot address, then start the native profile. For example, use
`{"pattern":"%s@inbox.example.test","gateway":"emailgateway@zulip.com"}`.
The channel email address API returns addresses using this pattern.

Configure the trusted local mail relay to pipe the envelope recipient, one
space, a stable delivery ID of up to 128 ASCII graphic characters, and a
newline to `scripts/setup/install --native receive-channel-email`. Append the
original RFC 5322 email after that first line. Use the same delivery ID for
retries to the same address. The native command records the ID in the
message transaction so a retry cannot post a second message. Keep the
recipient and message in standard input.

The native command accepts plain text and HTML mail in ASCII, UTF-8, or
ISO-8859-1. It prefers the plain text part by default. Add `.prefer-html` to
the channel address to prefer the HTML part of a multipart message.
It handles encoded subjects, standard reply prefixes, and the supported
address options. Set `ZULIP_NATIVE_ENABLE_ATTACHMENTS=1` to store named MIME
attachments from channel email alongside normal local uploads. Attachments
count toward the organization's upload quota. The worker accepts up to
64 attachments within the 512 KiB email limit, including MIME encoding.
An invalid address, revoked permission, or unsupported attachment returns
status 65. Attachments can be delivered to organization channels with
attachment storage enabled.

Set `ZULIP_NATIVE_CHANNEL_SMTP_POLICY` to an owner-only JSON file to accept
the same deliveries from a local SMTP relay. Use `listen` with
`"0.0.0.0:8025"` and a `server_name` for the SMTP greeting. The installer
publishes the listener on `127.0.0.1:8025`. Use
`ZULIP_NATIVE_CHANNEL_SMTP_BIND` and `ZULIP_NATIVE_CHANNEL_SMTP_PORT` to
change the host address and port. The optional `tls` object supplies
`certificate_pem` and `private_key_pem` strings for STARTTLS.
Send a separate SMTP transaction for each recipient. The worker uses the
same channel permissions, quotas, and attachment storage as the command
that reads mail from standard input.

For a mailbox that receives channel email, set
`ZULIP_NATIVE_CHANNEL_IMAP_POLICY` to an owner-only JSON file with
`server`, `port`, `username`, `password`, and `folder`. The mailbox provider
must support TLS and UID EXPUNGE. Use `certificate_authority_pem` if the
provider uses a private certificate authority. Run
`scripts/setup/install --native poll-channel-email` from the installation's
periodic mail job. The command processes up to 64 messages per run and
uses the mailbox's UID validity to suppress duplicates when a delivery
is retried. It leaves mail pending when delivery temporarily fails.

When native missed-message email is enabled, notifications about one
conversation include a reply address. Replies reuse the original channel
topic or direct conversation. Automated mail responses are ignored.
With attachment storage enabled, replies can carry named MIME attachments
into the same conversation.

The worker applies the organization email limits in Redis. The defaults
allow 50 messages per minute, 120 per five minutes, and 600 per hour.
Set `ZULIP_NATIVE_CHANNEL_EMAIL_RATE_LIMIT_RULES` to customize these rules
as an array of `[seconds, messages]` pairs. When the limit is reached, the
command returns status 75 so the relay can retry.

## Upload static PNG emoji through Rust

Set `ZULIP_RUST_REALM_EMOJI_UPLOAD_CONFIG` with the local avatar directory
as `local_root` and Django's emoji upload limit as `max_file_bytes`.
Configure `ZULIP_RUST_OWN_PROFILE_PILOT_DIR`,
`ZULIP_RUST_REALM_EMOJI_CACHE_MANIFEST` and `ZULIP_RUST_EMOJI_URL_BASE`
for local assets. An administrator in the configured emoji permission group
can add a PNG. Rust writes the original and 64px image, records the audit,
refreshes the realm emoji cache and publishes the emoji add event.

Enable `realm-emoji-upload-map.conf` with `realm-emoji-upload-routes.conf`
and use `check_realm_domain_writes.py --realm-emoji-upload` to compare both
aliases, name normalization, permission errors, image files and events.
Django handles remaining formats and nonadministrator uploads.

## Upload channel icons through Rust

Set `ZULIP_RUST_CHANNEL_ICON_UPLOAD_CONFIG` to a JSON file with
`local_root` pointing at the files directory under Django's local uploads
directory and `max_file_bytes` matching Django's icon size limit. Set
`allow_jpeg` to `true` to accept JPEG uploads alongside PNG. Rust verifies
permission to change the channel, renders a 100px PNG with libvips, writes a
versioned file, and records the URL change in the audit and channel event.
Django handles other formats and storage backends in staged deployments.

Enable `channel-icon-upload-map.conf` with `channel-icon-upload-routes.conf`.
Run `check_realm_domain_writes.py --channel-icon-upload` in the private
fixture for public and private channel requests, old icon retention,
event audiences and routing rollback.

## Upload PNG avatars through Rust

Enable `ZULIP_RUST_AVATAR_UPLOAD_CONFIG`,
`ZULIP_RUST_AVATAR_UPLOAD_CACHE_MANIFEST` and
`ZULIP_RUST_OWN_PROFILE_PILOT_DIR` for local uploads. The upload config
sets `local_avatars_root` to Django's local avatar directory and
`max_file_bytes` to the effective avatar limit in bytes. Configure
`ZULIP_RUST_AVATAR_CHANGES_DISABLED` to match Django's server setting.

The listener uses libvips 42 to render the standard 100px and 500px images.
It stores those PNGs and the original under the next avatar version,
records the source and audit, refreshes the profile cache and notifies
the profile's viewers. Django handles other formats and storage backends.

Use `avatar-upload-map.conf` and `avatar-upload-routes.conf` together.
`check_realm_domain_writes.py --avatar-upload` verifies file bytes,
authorization, cache and event effects, and routing rollback.

## Update user names and reset avatars through Rust

Set `ZULIP_RUST_USER_NAME_CACHE_MANIFEST` to enable name-only PATCH
requests by user ID or public email address. Supported changes cover an
administrator's own name, administrators changing inactive human
accounts, and authorized changes to ordinary bots. Active human
accounts that require a direct notification and requests with other
account changes go to Django. Use `user-name-write-map.conf` with the
peer-profile and peer-email route includes.

Set `ZULIP_RUST_AVATAR_RESET_CACHE_MANIFEST` and
`ZULIP_RUST_OWN_PROFILE_PILOT_DIR` to enable avatar DELETE. When the
realm's default is a static image or Gravatar, Rust updates the avatar
source, records the audit and notifies profile viewers. Requests that
require a Jdenticon use Django. Match Django's
`ZULIP_RUST_AVATAR_CHANGES_DISABLED` setting and use the
`avatar-reset-map.conf` and `avatar-reset-routes.conf` includes.

Run `check_realm_domain_writes.py --user-name-write` or
`--avatar-reset` in an isolated staging fixture. Both replays compare
the API and web aliases, accounting, audits, events, caches and rollback.

## Create Nextcloud Talk and Constructor Groups calls through Rust

Set `ZULIP_RUST_VIDEO_CALL_CONFIG` to a private JSON file with each provider's
effective Django deployment settings. Use `nextcloud` with `server`, `username`
and `password`, and `constructor_groups` with `server`, `access_key` and
`secret_key`. Set `proxy` to the same outgoing HTTP proxy URL used by Django
on production installations that use Smokescreen. The listener uses libcurl
and sends the `video_calls` proxy role on proxied requests.

Rust creates rooms through the configured provider and returns the call URL.
The HTTP response and invalid-payload errors use the same API format as Django.
The Rust handler treats provider redirects as errors. The provider rehearsal
uses a local service and compares the method, payload, authentication header,
response, quota and activity for both API and web aliases.

Enable `video-call-create-map.conf` and `video-call-create-routes.conf` together
and run `check_realm_domain_writes.py --video-call-create` in the private fixture.

### Enable Nextcloud Talk and Constructor Groups in native Compose

Set `ZULIP_NATIVE_VIDEO_CALL_CONFIG` to an owner-only file with the provider
settings above and run `zulip-native start`. Include either provider or both.
The native installer mounts the credentials for the listener and adds the
HTTPS routes for API keys and browser sessions.

Select a configured provider in the organization's video call settings.
The same setting is available through `PATCH /api/v1/realm` using
`video_chat_provider`. Event registration advertises the configured
providers, and existing event queues receive provider changes.

## Create Google Meet, Webex and Zoom calls through Rust

Set `ZULIP_RUST_OAUTH_VIDEO_CALL_CONFIG` to a private JSON file with
`google_meet_endpoint`, `webex_room_endpoint`, `webex_meeting_endpoint`
and `zoom_meeting_endpoint` from the effective OAuth provider settings.
Omit the endpoints for unconfigured providers. Webex uses both endpoint URLs
on the same origin. Set `zoom_server_account_configured` according to Django's
Zoom configuration, and set `profile_cache_manifest` to the file used by
the user profile cache invalidator.

Rust uses the authenticated user's current bearer token and handles Webex
public rooms and personal-room meetings. A provider `401` clears the same
token from the profile and emits the private notification. A token that
needs a refresh, and Zoom server-account authorization, use Django.

Enable `oauth-video-call-map.conf` with `oauth-video-call-routes.conf`.
Run `check_realm_domain_writes.py --oauth-video-call` in the private fixture
with a loopback provider to compare request payloads, response headers and
private token events.

## Create BigBlueButton join links through Rust

Set `ZULIP_RUST_BIGBLUEBUTTON_LINKS=1` and configure the Django signing key.
Rust serves GET and HEAD on `/api/v1/calls/bigbluebutton/create` and its
browser alias. It signs the meeting name, meeting ID, moderator and camera
setting so the existing Django join handler can verify the link.

Enable `bigbluebutton-link-map.conf` and `bigbluebutton-link-routes.conf`
together. Run `check_realm_domain_writes.py --bigbluebutton-link` to verify
API and browser responses, Django signature verification, Unicode meeting
names and routing rollback.

## Deactivate ordinary organizations through Rust

Set `ZULIP_RUST_REALM_DEACTIVATE_CONFIG` to a private JSON file with
`billing_enabled` and `push_bouncer` set to `false` and
`email_always_enqueued` set to `true`. Supply the effective Django
`support_email`, `installation_name`, `default_time_zone`, retention limits
`min_deletion_days` and `max_deletion_days`, and `tzdata_file` from Django's
time zone search path. Use the existing Django signing and user deactivation
cache settings and the effective session cache prefix.

An authenticated human owner can deactivate an ordinary organization with
a supported deletion delay through either HTTP alias. Rust records the role
counts and deactivation audit, removes scheduled email rows and signed
sessions, evicts profile and organization caches, and publishes the realm
event and the owners' localized email jobs. Demo organizations, immediate
data scrubbing, billing and push bouncer deployments use Django.

Enable `realm-deactivate-map.conf` and `realm-deactivate-routes.conf`
together. Run `check_realm_domain_writes.py --realm-deactivate` in the private
fixture. It checks both aliases, owner permissions, retention dates, audit,
session deletion, cached audience, queued emails and routing rollback.

## Deactivate ordinary accounts through Rust

Set `ZULIP_RUST_USER_DEACTIVATE_CACHE_MANIFEST` and
`ZULIP_RUST_USER_DEACTIVATE_SESSION_CACHE_PREFIX`. Use an empty prefix for
Django's database-only sessions and `django.contrib.sessions.cached_db`
for the standard cached session engine. This pilot uses the configured
Django signing key and serves deployments with billing, push bouncer
updates and session signing key fallbacks disabled.

Rust accepts selected administrator, self-service and bot deactivations
on the API and browser aliases. It records the audit, clears scheduled
mail recipients, expires outstanding invitations, removes signed
sessions and cache entries, and sends the subscription and user events.
Django handles channel privacy cases, ownership changes, bot cascades,
content removal and custom deactivation email.

Use `user-deactivate-map.conf` in place of the peer profile, own profile
and bot settings maps. Include those three route files and
`user-deactivate-routes.conf`. Run `check_realm_domain_writes.py
--user-deactivate` to compare the side effects and routing rollback.

## Reactivate human accounts through Rust

Set `ZULIP_RUST_USER_REACTIVATE_CACHE_MANIFEST` to enable POST on
`/api/v1/users/{id}/reactivate` and its browser alias for a self-hosted
deployment with billing and the push notification bouncer disabled.
An administrator can reactivate a human account, restore its active
subscriptions and subscriber counts, and log the updated role counts.
Rust refreshes the user caches and sends profile, export consent,
subscription and named group events to the corresponding audiences.
Django handles bots, active private channel subscriptions and anonymous
group memberships.

Enable `user-reactivate-map.conf` and `user-reactivate-routes.conf` together.
Run `check_realm_domain_writes.py --user-reactivate` in private staging to
verify both aliases, cache refresh, audit, subscriptions and routing rollback.

## Create email invitations through Rust

For a deployment with closed organization creation and billing disabled,
include `billing_enabled: false`, `initial_invitation_minutes` and
`reserved_system_bot_emails` in `ZULIP_RUST_INVITE_RESEND_POLICY`. Use the
effective Django invitation lifetime and cross-realm bot addresses. Supply
`disposable_domains` from Django's disposable-domain list after applying its
allow overrides to enable Rust for organizations that block disposable addresses.

Rust handles a single plain ASCII address, including selected channels and
groups and a supported invitation role. It stores the invitation and
confirmation, updates the daily counter, schedules an eligible reminder, and
publishes the initial email job and `invites_changed` event. Django handles
address lists, display-name email syntax, and deployment policies outside
that configuration.

Use `invite-create-map.conf` as the HTTP map for `invitation-list-routes.conf`
and run `check_realm_domain_writes.py --invite-create` in the private fixture.
The fixture keeps both the email queue and the database local and checks
permissions, confirmation, reminder, audience, and routing rollback.

## Resend email invitations through Rust

For a deployment with closed realm creation and development email
logging disabled, set `ZULIP_RUST_INVITE_RESEND_POLICY` and
`ZULIP_RUST_INVITATION_READ_POLICY`. The resend policy uses the following
fields from the effective Django settings and parsed sender addresses.

```json
{
  "open_realm_creation": false,
  "development_log_emails": false,
  "corporate_enabled": false,
  "from_address": "noreply@example.com",
  "tokenized_from_address": "noreply+{token}@example.com"
}
```

Use a null tokenized sender if Django disables tokens. Rust checks
access to the original invitation, preserves its confirmation URL,
increments the daily count, and replaces or clears any reminder according
to its remaining lifetime. It publishes the email job to the existing
`email_senders` queue. Keep Django routing for open realm creation.

Enable `invite-resend-map.conf` and `invite-resend-routes.conf` together.
Run `check_realm_domain_writes.py --invite-resend` with a private broker
and no email consumer to verify both aliases, scheduled reminder state,
the RabbitMQ job and routing rollback.

## Update bot default channels through Rust

Set `ZULIP_RUST_BOT_SETTINGS_CACHE_MANIFEST` and
`ZULIP_RUST_OWN_PROFILE_PILOT_DIR` to enable PATCH on
`/api/v1/bots/{id}` and its browser alias. Authorized users can set or
clear the bot's default sending and event registration channels and
update its public-channel setting. Each setting records an audit and
publishes a bot update. When a selected channel is private, only the bot
owner receives that update. Django handles other bot settings, avatar
uploads and channel access through permission groups.

Enable `bot-settings-write-map.conf` and `bot-settings-write-routes.conf`
together. Run `check_realm_domain_writes.py --bot-settings-write` in a
private fixture to rehearse both aliases, cache refresh, event audiences,
audits and routing rollback.

## Update organization settings through Rust

Set `ZULIP_RUST_REALM_SETTINGS_CACHE_MANIFEST` to opt in to
`PATCH /api/v1/realm` and `PATCH /json/realm` for supported boolean, text and numeric settings. The listener applies the
administrator, owner and plan checks,
records old and new values in the audit log, refreshes cached active
profiles and publishes realm events in Django's field order. Changes
to spectator access also invalidate the visibility of live and
archived attachments. Supported strings include the organization name,
default code language and welcome message. Digest weekday, GIF rating and
media preview size use Django's allowed values. Django handles requests
containing other settings.

Enable `realm-settings-write-map.conf` and
`realm-settings-write-routes.conf` together for private staging.
`check_realm_domain_writes.py --realm-settings-write` checks both aliases,
audit and event order, cache effects and routing rollback.

## Reset realm icons and logos through Rust

Configure `ZULIP_RUST_REALM_ASSET_POLICY` and
`ZULIP_RUST_REALM_ASSET_CACHE_MANIFEST` to enable DELETE on the icon and logo
endpoints and their `/json/` aliases. A realm administrator can reset the
icon or a selected day or night logo. The listener updates its source and
version, keeps the uploaded file available to clients with cached URLs,
invalidates active profile caches and publishes the updated realm asset.

Use `realm-asset-write-map.conf` with `realm-assets-routes.conf` for staging.
`check_realm_domain_writes.py --realm-asset-writes` verifies the versions,
audit records, events, accounting and rollback against Django.

## Upload PNG organization icons and logos through Rust

Configure `ZULIP_RUST_REALM_ASSET_POLICY`,
`ZULIP_RUST_REALM_ASSET_CACHE_MANIFEST` and `ZULIP_RUST_REALM_ASSET_UPLOAD_CONFIG`
for local uploads. The upload configuration supplies `local_root` for Django's
local avatar directory and `max_icon_bytes` and `max_logo_bytes` for the two
file size limits. Rust accepts one PNG from an organization administrator and
renders the icon or the day or night logo using libvips 42. It records the
version and audit, refreshes the profile cache and publishes the realm event.
Django handles other image formats and deployments using object storage.

Use `realm-asset-upload-map.conf` as the HTTP map for `realm-assets-routes.conf`.
The map enables reads, resets and uploads for the same staging organization.
Run `check_realm_domain_writes.py --realm-asset-upload` in the private fixture
for both aliases, browser multipart CSRF, file bytes, audits, event audiences
and routing rollback.

## Read organization icon and logo redirects through Rust

Set `ZULIP_RUST_REALM_ASSET_POLICY` to a JSON file on the Rust listener.
It enables GET and HEAD for `/api/v1/realm/icon`, `/api/v1/realm/logo`, and
the corresponding `/json/` paths. Configure the same PostgreSQL, signed
sessions, Redis quota and RabbitMQ activity as the other authenticated reads.
Copy the staging Django settings into the policy. This example uses local
storage and the default images.

```json
{
  "enable_gravatar": true,
  "default_icon_url": "/static/images/default-avatar.png?version=0",
  "default_logo_url": "/static/images/logo/zulip-org-logo.svg?version=0",
  "public_upload_base": "/user_avatars/"
}
```

Use the effective URLs from the staging Django staticfiles storage or
`DEFAULT_AVATAR_URI` and `DEFAULT_LOGO_URI`. For object storage, use the
matching public asset URL prefix, including its trailing slash. Uploaded
icons take precedence over Gravatar. Limited plans always use the default
logo. On the logo route, `night` is a required JSON boolean. The `302`
redirect preserves the original query, including repeated parameters.

To rehearse routing through nginx, scope `realm-assets-map.conf` to the
staging host and add `realm-assets-routes.conf` to its `app.d` directory.
The map sends GET and HEAD to Rust and uses Django for uploads and
deletions. To roll back, remove the route include, run `nginx -t`,
and reload nginx. The listener enables these reads only with the policy file.

```sh
ZULIP_RUST_HTTP_BIN="$PWD/rust-backend/target/debug/zulip-http" \
  ./tools/test-backend zerver.tests.test_realm_asset_redirect_rust
```

## Build an offline bundle for the staged read pilots

The Rust bundle tool builds and verifies the staged archive and can install
its executable into an existing directory. On Ubuntu 24.04 x86-64, build it
with the locked dependencies, then run it from a clean checkout:

```sh
cargo build --locked --manifest-path rust-backend/Cargo.toml \
    --no-default-features --features standalone-bundle --bin zulip-http-bundle
rust-backend/target/debug/zulip-http-bundle build . /path/to/bundle.tar.gz
```

Give the installer the full commit and archive SHA-256 obtained through a
trusted channel. It verifies the archive and publishes the executable at
the requested path only if that path is vacant. Use an install directory
controlled by the account performing the installation.

```sh
zulip-http-bundle verify /path/to/bundle.tar.gz "$EXPECTED_COMMIT" "$EXPECTED_BUNDLE_SHA256"
zulip-http-bundle install /path/to/bundle.tar.gz "$EXPECTED_COMMIT" "$EXPECTED_BUNDLE_SHA256" \
    /path/to/bin/zulip-http
```

This installs the staged listener executable. The
[native Compose profile](#run-the-native-listener-with-postgresql-and-nginx)
configures PostgreSQL and nginx for the staged routes. The Ubuntu build also
needs a C toolchain, pkg-config, and the OpenSSL and libcurl development
packages.

The Python wheel and ordinary Zulip release archive do not provide the
standalone HTTP executable. To prepare it separately from an exact clean
checkout on Ubuntu 24.04 x86-64, using an already provisioned Rust toolchain
and crate cache, run from the repository root:

```sh
python3 rust-backend/tools/build_standalone_bundle.py \
    --output /tmp/zulip-http-staged-reads.tar.gz
```

The archive contains the executable and existing read-only nginx examples
for twenty-seven families: saved snippets, scheduled messages, reminders, realm
domains, realm linkifiers, custom profile field definitions, channel folders,
attachments, custom emoji, channel lookups by name, channel details, channel
listing, channel members, subscribed channel IDs, channel subscription status,
user-group listing, user-group members and subgroups, one user's group membership,
user status, message read receipts, organization icons and logos,
authenticated API channel topic history, and
read-only navigation views, draft lists, personal alert words, and bot storage.
It contains an exact commit and SHA-256 manifest, but no settings, credentials,
service installation, or route activation. The executable still expects the matching Zulip environment and,
where needed, its compiled locale data.
Before using an artifact from elsewhere, verify it **without extracting it**.
Use the full commit and archive SHA-256 obtained through a trusted channel,
not a digest copied from the same unauthenticated download:

```sh
python3 rust-backend/tools/build_standalone_bundle.py --verify /path/to/bundle.tar.gz \
    --expected-commit "$EXPECTED_COMMIT" --expected-sha256 "$EXPECTED_BUNDLE_SHA256"
```

Verification checks the archive digest, commit and each expected file.
It checks consistency, not authorship, and never activates a route. Use the
verifier from the same source revision as the bundle, since the file list can
change between revisions.

This is a separate local artifact, not a change to the standard release
or default Django routing. The [Chrome rehearsal](#verify-a-browser-session-across-the-three-read-routes)
covers all twenty-three staged web families in one synthetic session, including
navigation views, draft lists, and personal alert words. Bot storage uses its own
synthetic TLS rehearsal with authenticated bots, rather than that human browser
session. These rehearsals do not enable writes.
[Channel topic history](#rehearse-authenticated-api-topic-history-and-rollback) is API-only;
its web route stays in Django. Generate its lowercase table from the matching
Django Python interpreter as described below; the archive does not include it.
The separate
[group-detail TLS rehearsal](#rehearse-opt-in-group-detail-routing-and-rollback-locally)
and [single-user membership rehearsal](#rehearse-one-users-group-membership-read-and-rollback)
also cover mobile API and web sessions, HEAD requests, and error responses.

## Back up and restore the PostgreSQL database

Build the Rust database utility with the locked dependencies:

```sh
cargo build --locked --manifest-path rust-backend/Cargo.toml \
    --no-default-features --features database-admin --bin zulip-db
```

Provide PostgreSQL client tools (`pg_dump` and `pg_restore`) on `PATH`
and set the connection parameters using the standard libpq environment
variables. Supply database names explicitly and use a PostgreSQL password
file if the server requires a password.

```sh
PGDATABASE=zulip zulip-db backup /path/to/zulip.dump
PGDATABASE=zulip_restore zulip-db restore /path/to/zulip.dump
```

The archive uses PostgreSQL's custom format. The utility publishes a private
file after a successful dump and refuses to replace an existing archive.
Create the restore database separately and provision the required PostgreSQL
roles and extension packages first. Use an empty target and a trusted archive.
Restore runs in one transaction and stops at the first error.

## Back up and recover a local site

`zulip-db backup-site` packages the PostgreSQL directory-format dump,
settings and local uploads into one private `tar.gz` file. Pause application
writes and keep the settings and upload directories stable until the
backup completes:

```sh
PGDATABASE=zulip zulip-db backup-site /path/to/site.tar.gz /etc/zulip /path/to/uploads
```

Use the settings and upload directories from the deployment being backed
up. The output must go outside those directories. The command stages its
database dump and publishes the archive after the whole backup succeeds.

Recover a trusted archive into a new private directory. Provision an empty
database and the PostgreSQL roles and extension packages required by the
archive, then restore its database component:

```sh
zulip-db unpack-site /path/to/site.tar.gz /path/to/recovered
PGDATABASE=zulip_restore zulip-db restore /path/to/recovered/database
```

This also reads existing Zulip site tarballs with regular files and
directories. The recovery directory is published only after the archive
has been read and validated. The directory uses mode `0700` and recovered
files use `0600`. Review and apply the recovered settings and uploads
to the new deployment before starting application services. PostgreSQL
restore uses one transaction.

## Package and check an organization export

The database utility can package an existing Zulip organization export
directory, unpack an export tarball produced by Zulip, and check its
compatibility with the destination database:

```sh
zulip-db pack-realm /path/to/realm-export /path/to/realm-export.tar.gz
zulip-db unpack-realm /path/to/realm-export.tar.gz /path/to/staged-realm
PGDATABASE=zulip zulip-db check-realm-import /path/to/staged-realm
```

Keep the input directory stable while packing. The commands validate the
realm and attachment metadata, the referenced files, and the contiguous
message batches. Output archives and directories are private and are
published after validation succeeds. Each command prints a JSON summary
with row counts.

`check-realm-import` compares the export's major version and migration rows
with the destination's migration status. By default the utility checks the
live PostgreSQL migration ledger against the embedded release baseline
before using its status. To compare with an explicitly provided
`migration_status.json` from another target, pass that file as the second
argument to `check-realm-import`. Export the status of an initialized
native database with:

```sh
PGDATABASE=zulip zulip-db export-realm-migration-status > /path/to/migration_status.json
```

To extract the public channel message batches from PostgreSQL, supply the
organization's subdomain (use an empty string for the root organization).
Use `ZULIP_SYSTEM_BOT_REALM` if the installation overrides the default
`zulipinternal` system organization.

```sh
PGDATABASE=zulip zulip-db export-public-messages example-org /path/to/new-message-directory
```

The command writes `messages-000001.json` and any subsequent batches in
message-ID order. It reads messages and their eligible user flags from one
database snapshot and publishes a private directory when the export succeeds.
Treat the output as sensitive because it contains per-user message flags.

Server operators can also extract published messages with member consent or
the full organization scope. Both commands write message batches and their
eligible user flags to a private directory. The consent export includes
direct conversations accessible to a consenting member and protected channel
messages that a consenting active subscriber received. The full scope also
includes private channel history and the organization's direct conversations.

```sh
PGDATABASE=zulip zulip-db export-consented-messages example-org /path/to/consented-message-directory
PGDATABASE=zulip zulip-db export-full-messages example-org /path/to/full-message-directory
```

On installations with local uploads, use `export-public-content` to include
`attachment.json`, `uploads/records.json`, the corresponding files, and
`message-metadata.json` with the message batches. The second argument is the
`files` subdirectory of `LOCAL_UPLOADS_DIR`.

```sh
PGDATABASE=zulip zulip-db export-public-content example-org /path/to/zulip-uploads/files /path/to/new-content-directory
```

The command selects attachments linked to the exported messages and retains
only those message references. It requires the referenced local uploads and
their paths must be regular files reached without symbolic links. Keep those
files stable while exporting. The arrays in `message-metadata.json` have the
same format as the client, reaction and submessage tables in Zulip's
`realm.json`. The client list only includes clients used by the exported
messages. For an S3 upload bucket, use `export-public-content-s3` with the
[S3 connection settings](#upgrade-a-database-from-zerver-migration-0728):

```sh
PGDATABASE=zulip zulip-db export-public-content-s3 example-org uploads-bucket /path/to/new-content-directory
```

`export-consented-content` and `export-full-content` use the same local
storage arguments and include media and metadata for their message scope.

The S3 export checks object ownership and size against the attachment table
and preserves the object's content type, modification time, ETag and metadata.
Other organization metadata and database insertion are tracked in the
[migration plan](https://github.com/mlkmhd/zulip-gold/blob/main/rust-backend/MIGRATION_PLAN.md#phase-6-operational-tools).

To extract the organization, user, and channel counts in Zulip's
`analytics.json` format, use:

```sh
PGDATABASE=zulip zulip-db export-realm-analytics example-org /path/to/analytics.json
```

The command reads the three count tables for the specified organization in
one database snapshot and writes a private file. Counts can include users
and private channels of that organization. The public message export
commands produce no analytics file.

### Export organization settings and channel structure

`zulip-db export-realm-settings REALM_SUBDOMAIN NEW_FILE` writes the
organization, realm defaults, channel folders, channels and their
recipients, group structure, group memberships, and related settings.
Use an empty subdomain for the root organization.

```sh
PGDATABASE=zulip zulip-db export-realm-settings example settings.json
```

The JSON uses Zulip archive table names, field names, and epoch timestamps.
It includes private channel structure and omits the realm owner secret,
accounts, and message content. This file is one component of an
administrative export. A complete organization archive also needs the
other required tables and files.

Pass `--scope=consent` or `--scope=full` to include eligible direct
conversation groups and their recipient IDs. Use the same scope when exporting
accounts and messages. The account export includes subscriptions to those
direct conversations alongside channel subscriptions.

### Export public organization accounts

`zulip-db export-public-accounts REALM_SUBDOMAIN NEW_FILE` writes five
account tables for a public archive. It includes ordinary and mirror-dummy
profiles, public custom profile values, channel subscriptions, and the IDs
of available cross-realm system bots. Configure `ZULIP_SYSTEM_BOT_REALM`
when the system organization uses a custom subdomain.

```sh
PGDATABASE=zulip zulip-db export-public-accounts example accounts.json
```

The export resets preferences with organization defaults to those defaults
and clears channel notification overrides. It assigns subscriptions a
neutral color. Profiles that hide their email from everyone are exported
as inactive mirror dummies with a fresh address under `example.invalid`.
The export preserves the email visibility choice, omits login credentials,
and updates exported subscription activity to match the scrubbed profiles.
Use this file as one component of an organization archive.

For a consent export, `export-consented-accounts` preserves preferences and
channel subscription settings for consenting members. Active members who
withhold consent become inactive mirror dummies in the export. Members who
hide their email from everyone receive a replacement address when withholding
consent. `export-full-accounts` preserves the organization's profile and
channel subscription settings. Both commands omit login credentials.

```sh
PGDATABASE=zulip zulip-db export-consented-accounts example consented-accounts.json
PGDATABASE=zulip zulip-db export-full-accounts example full-accounts.json
```

### Export local organization media

`zulip-db export-realm-media` writes the `avatars`, `emoji`, and
`realm_icons` directories, including their archive `records.json` files.
Pass Zulip's local avatars storage directory and a file containing the
installation's exact avatar salt. Use an empty subdomain for the root
organization.

```sh
PGDATABASE=zulip zulip-db export-realm-media example \
    /path/to/uploads/avatars /path/to/avatar-salt media-export
```

The export copies uploaded avatars, custom emoji, and the organization's
icons and logos. It uses only local storage. Generated avatars, medium
avatar thumbnails, and animated emoji still images can be regenerated by
the importer. Deactivated emoji records without a stored filename are
skipped. Message attachments use `export-public-content`.

### Export a public organization archive

`zulip-db export-public-realm` creates a compressed organization archive with
public channel messages, organization settings and history, scrubbed accounts,
analytics, attachments and local media. Use an empty subdomain for the root
organization. Set `ZULIP_SYSTEM_BOT_REALM` for installations with a custom
system organization subdomain.

```sh
PGDATABASE=zulip zulip-db export-public-realm example \
    /path/to/uploads/files /path/to/uploads/avatars \
    /path/to/avatar-salt example-export.tar.gz
```

Provide the exact installation avatar salt and keep the local upload directories
available throughout the export. For a point-in-time copy of the media files,
pause writes to those directories during the export. The database queries share
one read-only PostgreSQL snapshot. The command validates the archive contents
before publishing the new file with mode `0600`. Use `unpack-realm` and
`check-realm-import` to check the archive against the target database.

For S3, pass the private uploads bucket and the public avatars bucket to
`export-public-realm-s3`. Use the same S3 environment settings as
`export-public-content-s3`. Pause writes to the selected media while taking a
point-in-time archive. The archive can be imported into local storage with
`import-public-realm`, which regenerates medium avatars and still images.

```sh
PGDATABASE=zulip zulip-db export-public-realm-s3 example \
    example-uploads example-avatars /path/to/avatar-salt example-export.tar.gz
```

For local storage, `export-consented-realm` and `export-full-realm` accept
the same arguments as `export-public-realm`. The consent archive includes
eligible private account data, direct conversations and scheduled messages
from consenting members. The full archive uses the whole organization's
scope. Both include the uploads linked to the messages they carry.

```sh
PGDATABASE=zulip zulip-db export-consented-realm example \
    /path/to/uploads/files /path/to/uploads/avatars \
    /path/to/avatar-salt consented-export.tar.gz
```

Use `export-consented-realm-s3` or `export-full-realm-s3` with the same
bucket arguments and environment settings as `export-public-realm-s3`.

### Import a public organization archive

The native importer records an organization import audit event with the
source and the active accounts counted by role and workplace group.
If the archive does not contain an audit table, the importer reconstructs
user creation, inactive accounts, and channel subscriptions from the
imported records. It also supplies an organization creation event if needed.
It applies the self-hosted plan defaults and updates inactivity for channels
with no recent messages in an active organization. It clears moderation and
announcement settings that point to an archived channel and supplies missing
user preference defaults and presence sequence state. Archives that omit
user groups receive the standard role groups and permission defaults. Their
imported users are added to the groups corresponding to their roles.
Zero-based archive identifiers are remapped to new destination IDs.
If conversation records omit recipient links, the importer restores them
from the recipient table. It sets subscription activity from the imported
accounts. Messages with no organization identifier are assigned to the
imported organization. An archive may omit analytics. Existing mentions
in message bodies, revision history, and scheduled messages use the
remapped user, channel, and group identifiers.
The importer can regenerate missing avatar sizes from the original image.
It also accepts the blank avatar byte counts used by converted archives.
For archives without linkifiers, the importer restores missing message HTML
for supported text, emphasis, lists, and code that render without organization
context. It resolves user mentions by an exact archived name or ID and remaps
the rendered references to the destination accounts. It restores web links
that require no media preview when website previews are off, and handles
email and Bitcoin links without requiring previews. It also restores missing HTML for
plain channel descriptions. For archives without custom emoji, the importer
renders standard emoji using the bundled catalog. A custom emoji with only one archived image uses it as the
original. Emoji with no archived author are assigned to an imported organization
owner.

Initialize the destination server and unpack a trusted Zulip public archive.
Pass the extracted directory and an unused subdomain to the importer.

```sh
zulip-db unpack-realm example-export.tar.gz example-export
PGDATABASE=zulip zulip-db import-public-realm imported example-export
```

For an archive with message attachments, pass the destination's local files
directory as the last argument. Run the command as the Zulip service account
so the service can read the restored files.

```sh
PGDATABASE=zulip zulip-db import-public-realm imported example-export /path/to/uploads/files
```

For uploaded avatars, custom emoji, icons and logos, also pass the local
avatars directory and a file with the destination installation's exact avatar
salt. Install libvips 42 to generate the medium avatar and animated emoji still
images when importing those assets. With libvips, the importer also records image
dimensions and frame counts from the restored attachment files for thumbnailing. Legacy S3 archives can contain extensionless
avatar files and icons under a `realm` directory. When an S3 avatar record
supplies only the original image, the importer also generates the small avatar.

```sh
PGDATABASE=zulip zulip-db import-public-realm imported example-export \
    /path/to/uploads/files /path/to/uploads/avatars /path/to/avatar-salt
```

The importer checks migration compatibility, assigns new database IDs and
commits the organization and its public content in one transaction. It
copies attachment files into a new organization directory and updates links
in message text, rendered HTML and edit history. Avatar paths use the
destination user IDs and salt. Cross-realm bot avatars use the destination
server's system accounts. A rejected transaction removes the newly published
directories. If the database connection fails and the transaction's
outcome is uncertain, the utility reports the path of the retained files.
Accounts receive new API keys and start with unusable passwords. Use a
trusted archive from a Zulip installation you control.

For a destination using S3, provide its uploads bucket, avatars bucket and
avatar salt. Apply the same S3 environment settings as for
`export-public-content-s3`. The credentials need permission to check whether
keys exist, upload objects and delete objects created by a rejected import.
Allow version-specific deletes in versioned buckets. The endpoint must support
conditional writes and deletes when other processes can access the destination
object keys. The tool stages files in `TMPDIR`.

```sh
PGDATABASE=zulip zulip-db import-public-realm-s3 imported example-export \
    example-uploads example-avatars /path/to/avatar-salt
```

The importer uploads media under the reserved organization ID and checks for
existing objects before writing. If PostgreSQL rejects the transaction, the
importer removes the objects it created. If PostgreSQL disconnects before the
commit result is known, the tool retains the objects and prints their prefixes.

Use `import-private-realm` to restore a consent-based or full archive to local
storage. It accepts the same local storage arguments and restores private
account data, private channel and direct messages, scheduled messages and their
attachments. It rebuilds conversation identifiers from the imported profiles and
regenerates service tokens.

Use `import-private-realm-s3` with the destination buckets and avatar salt
when private archives will be restored to S3.

### Update channel subscriber counts

Run `zulip-native update-subscriber-counts` in a running Compose deployment, or
`PGDATABASE=zulip zulip-db update-subscriber-counts` with libpq, to reconcile
cached channel subscriber counts with active subscriptions. Use `--realm` with an
organization subdomain or ID to restrict the operation. Use `--since HOURS`
to visit channels whose subscribers or subscription states changed within that
period. The command locks each channel while it counts active subscriptions.

### Set a local account password

Use the account's delivery email and the organization subdomain. Pass an
empty subdomain for the root organization. The command accepts a private
password file or reads the password on standard input when the last
argument is `-`.

```sh
PGDATABASE=zulip zulip-db set-user-password imported owner@example.test /path/to/private-password
```

The command supports active human accounts, including an owner restored
from an organization archive. It records a password-change audit event.
Email password sign-in requires the organization's Email authentication
method and a configured listener for the destination host.

<a id="upgrade-a-database-from-zerver-migration-0553"></a>

<a id="upgrade-a-database-from-zerver-migration-0552"></a>

<a id="upgrade-a-database-from-zerver-migration-0546"></a>

<a id="upgrade-a-database-from-zerver-migration-0543"></a>

<a id="upgrade-a-database-from-zerver-migration-0540"></a>

<a id="upgrade-a-database-from-zerver-migration-0535"></a>

<a id="upgrade-a-database-from-zerver-migration-0531"></a>

<a id="upgrade-a-database-from-zerver-migration-0530"></a>

<a id="upgrade-a-database-from-zerver-migration-0524"></a>

<a id="upgrade-a-database-from-zerver-migration-0518"></a>

<a id="upgrade-a-database-from-zerver-migration-0515"></a>

<a id="upgrade-a-database-from-zerver-migration-0511"></a>

<a id="upgrade-a-database-from-zerver-migration-0509"></a>

<a id="upgrade-a-database-from-zerver-migration-0508"></a>

<a id="upgrade-a-database-from-zerver-migration-0504"></a>

<a id="upgrade-a-database-from-zerver-migration-0502"></a>

<a id="upgrade-a-database-from-zerver-migration-0500"></a>

<a id="upgrade-a-database-from-zerver-migration-0497"></a>

<a id="upgrade-a-database-from-zerver-migration-0494"></a>

<a id="upgrade-a-database-from-zerver-migration-0490"></a>

<a id="upgrade-a-database-from-zerver-migration-0486"></a>

<a id="upgrade-a-database-from-zerver-migration-0483"></a>

<a id="upgrade-a-database-from-zerver-migration-0480"></a>

<a id="upgrade-a-database-from-zerver-migration-0478"></a>

<a id="upgrade-a-database-from-zerver-migration-0475"></a>

<a id="upgrade-a-database-from-zerver-migration-0471"></a>

<a id="upgrade-a-database-from-zerver-migration-0468"></a>

<a id="upgrade-a-database-from-zerver-migration-0464"></a>

<a id="upgrade-a-database-from-zerver-migration-0461"></a>

<a id="upgrade-a-database-from-zerver-migration-0460"></a>

<a id="upgrade-a-database-from-zerver-migration-0459"></a>

<a id="upgrade-a-database-from-zerver-migration-0458"></a>

## Upgrade a database from zerver migration 0456

Use the `zulip-db` build above with PostgreSQL's `psql` on `PATH`.
Stop application services and other migration runners during the upgrade.
Point libpq at an existing database with zerver migration
`0456_alter_usergroup_can_mention_group` or later applied.
The upgrade renames queued wildcard mention triggers and adds the audit
log reference to the affected user group. It normalizes historical group names and preserves group IDs and
memberships. It carries historical audit metadata forward from JSON text and
Python literals, preserving earlier values when the sources disagree.
It initializes unset code-block languages and preserves explicit
language choices. It converts playground URL prefixes to templates and
preserves literal braces. It preserves audit metadata and linkifier order, and updates queued direct
message and onboarding email names. It initializes reusable invitation
permissions for organization administrators.
It creates organization-scoped message indexes and initializes unread badge
and Jitsi settings. It adds automatic topic preferences and enables guest
indicators where the setting did not exist. It assigns UUIDs and owner keys to organizations that lack them. It preserves existing
organization identities and home-view preferences and applies the historical
automatic topic visibility defaults. It initializes the registration language, clears
stale per-user message flags, and restores the mention index. It initializes
the organization member-access group and carries forward
desktop badge preferences using the current option numbers. It preserves
completed onboarding steps, adds the push notification
settings, and enables automatic following for mentioned topics by default.
It restores the sender's read preference for
scheduled messages and corrects recent edit history ordering. It preserves the
announcement channel selections and initializes the update channel from the
new-channel announcement setting. It applies the historical message-access repair and marks the inbox and recent
view introductions as seen for existing users. It adds the update
announcement level and keeps existing profile fields optional. It applies the
historical profile defaults for text size and typing notifications. It also adds
the unique-name policy and the optional custom upload quota.
For an S3 avatar bucket, the upgrade fills missing emoji realm and uploader
metadata and preserves existing object metadata. The upgrade restores channel creators
from the audit log and builds the channel creator and audit indexes. It preserves user group IDs,
names, descriptions and mention permissions while moving them to named groups.
It keeps the earliest confirmation record on
duplicate legacy invitations and removes invited registrations without a
confirmation. It also preserves default-channel
subscriptions for pending registrations and adds archive and attachment indexes.
The upgrade initializes user presence cursors and organization presence
sequences, and widens the PostgreSQL search queue and user activity IDs.
The upgrade widens the affected primary keys, foreign keys and sequences
to PostgreSQL bigint. It also converts public and private channel creation policies to
organization role groups and preserves existing messages as ordinary messages.
The upgrade creates the onboarding message table and keeps referrer
notifications enabled for invitations that predate the preference.
For a database at 0552 or earlier with custom emoji or at 0543 or earlier
with uploaded user avatars, install libvips 42 and point the upgrade at the
original avatar storage. Set
`ZULIP_NATIVE_LEGACY_AVATAR_SALT_FILE` to a protected file containing the exact
legacy `AVATAR_SALT`, without a trailing newline. For local storage, the
upgrade also accepts the existing `.avatar-salt` file in the avatar directory.
The upgrade copies originals and generates new thumbnails using names derived
from this salt. The old objects remain available through the upgrade.
Databases before zerver 0750 need confirmation migration
`0015_alter_confirmation_object_id` or a later confirmation migration.
If the legacy Django installation customized `EMAIL_GATEWAY_BOT`, set
`ZULIP_NATIVE_LEGACY_EMAIL_GATEWAY_BOT` to the same email address so the
upgrade can preserve the sender for existing channel email addresses.
For migration 0564, set the corresponding `ZULIP_NATIVE_LEGACY_NAGIOS_SEND_BOT`,
`ZULIP_NATIVE_LEGACY_NAGIOS_RECEIVE_BOT`, `ZULIP_NATIVE_LEGACY_NAGIOS_STAGING_SEND_BOT`
or `ZULIP_NATIVE_LEGACY_NAGIOS_STAGING_RECEIVE_BOT` variable if the original
installation customized those bot addresses. The migration purges messages
between the configured monitoring bots in the system organization.
If the legacy Django installation customized `CAN_CREATE_REALM_LINK_VALIDITY_DAYS`,
set `ZULIP_NATIVE_REALM_CREATION_LINK_VALIDITY_DAYS` to that value before
running either upgrade command. It defaults to seven days.
For a database before zerver 0743, set
`ZULIP_NATIVE_LEGACY_PUSH_REDACT_CONTENT` to `true` or `false` to match
`PUSH_NOTIFICATION_REDACT_CONTENT` in the legacy Django installation.

```sh
PGDATABASE=zulip zulip-db upgrade
```

The command applies pending zerver migrations from 0479 through 0822 and records
them in the existing migration ledger. For a database with pending migration
0622 and legacy image attachments, set `ZULIP_NATIVE_LOCAL_FILES_DIR` to the
original attachment directory or `ZULIP_NATIVE_S3_UPLOADS_BUCKET` to the
original attachment bucket. Both paths use libvips 42 to read image headers
and retain existing image metadata. The Compose upgrade mounts a local
attachment directory read-only. For S3, provide the same AWS connection
settings used for avatar upgrades below.

For migration 0615, set `ZULIP_NATIVE_LEGACY_NOTIFICATION_BOT` and
`ZULIP_NATIVE_LEGACY_WELCOME_BOT` if the legacy installation customized those
bot email addresses. The migration uses those identities and the configured
email gateway to restore system bot avatars.

The upgrade restores export history from audit entries, maps legacy group
membership permissions and preserves the organization policy for adding custom emoji,
initializes user group leave permissions and records the topic
resolution introduction as seen for accounts with a history of editing messages.
It preserves channel and topic movement permissions,
removes legacy archived-channel prefixes where names are available, and keeps organization invitation
permissions and existing channel email tokens, supports large organization
export sizes,
initializes invitation group associations, migrates legacy locale settings and
initializes channel administration and group member removal permissions.
It preserves channel posting, channel
invitation and bot creation permissions by mapping legacy policies to their
corresponding groups, and updates the historical channel activity markers.
It restores image content types from attachment
metadata, clears organization settings that reference deactivated channels, and
initializes the archive retention and guest warning preferences. It initializes
topic summarization permissions
and translates the organization's wildcard mention policy to the equivalent system
user group. It repairs the organization associated with
legacy cross-organization bot uploads, initializes channel subscription permissions,
and carries forward the existing edit history policy. It moves legacy `general chat` topics
and their preferences to empty topics and carries existing billing administrator
permissions into the organization’s billing group. It initializes topic resolution permissions
from the organization’s existing topic movement permissions and records the
navigation tour as seen for existing users. It classifies live and archived messages
by recipient type and builds the channel topic indexes and planner statistics.
It migrates legacy `(no topic)` messages
and preferences in channels where there is no distinct empty topic. It records
live and archived topic changes in message edit history. A deployment with a
custom notification bot can set `ZULIP_NATIVE_LEGACY_NOTIFICATION_BOT` to the
legacy bot email. The default is `notification-bot@zulip.com`.
The upgrade initializes scheduled-message request
timestamps and reminder targets, and reconciles older role group memberships
with the stored user roles. It renames the legacy data import client,
initializes the resolved-topic read preference, counts active channel subscribers,
and creates channel folders and navigation views. It carries forward the organization's
mandatory topic policy, initializes channel topic policies, and updates legacy
direct-message topics in live, archived and scheduled messages. It fills in policy
group defaults for message movement, topic resolution, and deletion, and enables
the unread summary preference for older databases. It deduplicates APNs tokens
using the most recent timestamp and carries forward the legacy push notification policy.
It preserves legacy organization creation links and their expiration dates
while migrating them to confirmations.
It initializes channel folder order by name,
copies reused anonymous channel permissions into their own groups, and migrates
legacy Google emoji preferences. Migration
0758 requires an empty legacy push device table. The upgrade also sets channel folder preferences,
classifies existing accounts and invitations, and preserves channel event messages
for existing organizations. For a database before 0792 with organization
emoji in local storage, run `zulip-db upgrade LOCAL_AVATARS_DIR` with libvips
42 available. It regenerates the still PNGs before applying the database
migrations. A repeated upgrade can regenerate those PNGs after a database
rollback. For S3 avatar storage, run `zulip-db upgrade-s3 AVATAR_BUCKET`
with libvips 42 and curl with AWS Signature Version 4 support. Set the region
with `S3_REGION` or `AWS_REGION` and supply `S3_KEY` and `S3_SECRET_KEY`,
or the standard AWS credential environment variables. `AWS_SESSION_TOKEN`
can accompany temporary credentials. Set `S3_ENDPOINT_URL` and
`S3_ADDRESSING_STYLE` when using a custom endpoint or addressing style.
The command reads originals and writes still images in the configured
avatar bucket, preserving object metadata.

For the combined Compose deployment, set `ZULIP_NATIVE_S3_AVATAR_BUCKET`
and the same S3 environment variables before running `zulip-native upgrade`.
The media maintenance image includes the curl and libvips dependencies.

The upgrade updates GIF ratings and channel permissions, moves existing Zoom
tokens into the provider configuration, and updates audit and profile fields.
It restores missing organization emoji from audit records and assigns
missing emoji authors to organization owners. It deletes
image preview records that have no current or archived attachment. It updates
organization and navigation settings, replaces the legacy
device table, and applies Zilencer migrations 0065 through 0071. It consolidates
case variants of legacy APNs tokens using the most recent registration time.
Zilencer migration 0068 requires the older remote device table to be empty.
The upgrade backfills workplace group permissions, sets the initial media
preview size, and adds linkifier metadata. It adds external authentication
fields to pending registrations and drops superseded single-column message
history indexes. It moves messages,
archived messages, scheduled messages, and drafts from legacy personal
recipients into direct conversations. It uses PostgreSQL's `pgcrypto` extension
to derive the conversation identifiers. If needed, it installs the extension
for that transaction and removes it after use.

The upgrade updates recipient indexes, renames the built-in social profile
field, repairs cross-organization group creator references, and adds account
deletion status. It removes redundant emoji audit data and
matched legacy APNs registrations. It corrects organization export status and
cleans up orphan message recipients and their dependent data. It backfills
audit records, updates the message indexes, and removes unused anonymous
groups and inaccessible topic preferences. It also backfills deletion status for eligible
users with matching audit records, updates existing full-width preferences,
and preserves Django's distinction between one-time values for existing rows
and database defaults for later inserts.
The upgrade uses one transaction and can be rerun after success. This
upgrade starts from an already provisioned database.
Returning to Django requires a manual reconfiguration; a stopped Rust
listener returns the normal proxy error instead of switching back automatically.
A local rehearsal is not a production readiness gate.

## Run the native listener with PostgreSQL and nginx

The Compose profile in `rust-backend/staging/native` runs the Rust listener,
PostgreSQL 17 and nginx. The published HTTP port defaults to
`127.0.0.1:8089`. nginx forwards `/compatibility`,
`/health/rust-alert-words` and the read methods on
`/api/v1/users/me/alert_words`. The latter accepts Zulip's API Basic
authentication for users in the recovered database. The listener and
administration utility connect to PostgreSQL over an authenticated Unix
socket. The listener runs as an unprivileged user with a read-only database
role for the routed operations.

Set `ZULIP_NATIVE_FILES` to an absolute directory outside the Compose build
context. Prepare these inputs:

| Path under `ZULIP_NATIVE_FILES`                                 | Input                                                                                                                                                                       |
| --------------------------------------------------------------- | --------------------------------------------------------------------------------------------------------------------------------------------------------------------------- |
| `bin/zulip-http`                                                | Executable installed by the verified bundle tool above.                                                                                                                     |
| `bin/zulip-db`                                                  | Executable built with the `database-admin` feature.                                                                                                                         |
| `locale/`                                                       | Compiled message catalogs, or an empty directory for English.                                                                                                               |
| `backups/`                                                      | A directory for logical backups. It can start empty.                                                                                                                        |
| `tsearch_data/en_us.dict`, `en_us.affix`, `zulip_english.stop`  | The PostgreSQL text-search dictionary files. Use the English dictionary and affix files from `hunspell-en-us` and Zulip's stopword file in `puppet/zulip/files/postgresql`. |
| `secrets/database_password`, `listener_password`, `session_key` | Three private files, each containing one value. Use distinct database passwords and a private signing key.                                                                  |

Make the binaries executable, the dictionary and locale files readable,
and the locale directories traversable by their service users. Set
`ZULIP_NATIVE_HOST` to the installation's base hostname and use the
organization's subdomain in HTTP requests once an organization exists.
Set `ZULIP_NATIVE_PORT` when you need a different local port.

### Install the combined native Compose profile

On a Linux host with Docker Compose and `flock`, `zulip-native` starts the
password, browser, messaging, events and search overlays described below.
From the repository root, `scripts/setup/install --native` accepts the same
subcommands as `rust-backend/staging/native/zulip-native`. Run it as a user
with access to the Docker daemon and to the deployment files.

For a fresh deployment, set `ZULIP_NATIVE_FILES` to a new directory outside
the Compose build context. Pass a directory containing the native executables
listed below, the Hunspell directory containing `en_US.dic` and `en_US.aff`,
and the deployment's PEM certificate chain and unencrypted private key.
The host needs OpenSSL to prepare the files and generate credentials.
Build the executables on a compatible Linux system with a Rust and C
toolchain, `pkg-config`, and OpenSSL and libcurl development libraries.
Build the database and search executables separately so they can run in
the PostgreSQL image without the HTTP services' libcurl dependency.

```sh
cargo build --release --locked --manifest-path rust-backend/Cargo.toml \
    --no-default-features --features database-admin,search-worker \
    --bin zulip-db --bin zulip-search-worker
cargo build --release --locked --manifest-path rust-backend/Cargo.toml \
    --no-default-features --features http,event-notice-worker \
    --bin zulip-http --bin zulip-activity-worker --bin zulip-event-notice-worker \
    --bin zulip-scheduled-worker
export ZULIP_NATIVE_FILES=/path/to/new-runtime-directory
scripts/setup/install --native prepare \
    rust-backend/target/release /usr/share/hunspell /path/to/fullchain.pem /path/to/privkey.pem
```

You can also supply executables from a verified runtime bundle. Build the
archive from a clean checkout on Debian 13 (x86-64 or ARM64) with the locked
Cargo dependencies available locally. Build for the deployment's container
architecture.

```sh
cargo build --locked --manifest-path rust-backend/Cargo.toml \
    --no-default-features --features standalone-bundle --bin zulip-http-bundle
rust-backend/target/debug/zulip-http-bundle build-runtime . /path/to/zulip-runtime.tar.gz
```

On a Linux deployment host of the same architecture, pass the full Git
commit and SHA-256 from a trusted source. The installer verifies the bundle
before preparing the runtime directory.

```sh
export ZULIP_NATIVE_FILES=/path/to/new-runtime-directory
scripts/setup/install --native prepare-bundle \
    zulip-http-bundle /path/to/zulip-runtime.tar.gz \
    "$EXPECTED_COMMIT" "$EXPECTED_BUNDLE_SHA256" \
    /usr/share/hunspell /path/to/fullchain.pem /path/to/privkey.pem
```

For an existing deployment, use `install-bundle` with the same four bundle
arguments and your existing runtime settings. The command stages all
verified executables as one release. Run the existing `upgrade` command to
apply any schema changes and restart the services.

`prepare` copies the input files, generates separate service credentials and
creates the backup and locale directories. Add compiled catalogs to
`locale/` if needed. The command requires a new destination and preserves
existing runtime files on a retry.

When supplied, `prepare` also installs `zulip-scheduled-worker`. The combined
profile exposes the authenticated scheduled-message API to create, list,
reschedule, and cancel supported channel and direct messages. The worker
delivers due messages and publishes their events to RabbitMQ. It also removes
expired browser sessions and reconciles channel subscriber counts on startup
and once a day. Large deployments can set
`ZULIP_NATIVE_SUBSCRIBER_COUNT_SINCE_HOURS` to a lookback of at least 25 hours
to reconcile channels affected by recent changes. The default of zero
reconciles all channels. On startup and once a week, the worker marks
channels without messages in the past 180 days as inactive and notifies
viewers who can see those channels. Every hour the worker updates full
membership for organizations with a waiting period and notifies clients
when channel access changes. Each day the worker also marks eligible
accounts idle based on their most recent recorded visit and catches up missed
channel history for idle accounts. The same profile supports reminders in
English-language organizations and accounts. The worker sends them from the built-in
Notification Bot.
Jobs that require unsupported delivery behavior remain pending and are reported by ID
in the worker log while subsequent jobs continue processing.

Set `ZULIP_NATIVE_HOST` and `ZULIP_NATIVE_BROWSER_ORIGIN` for the deployment.
The HTTPS gateway listens on `127.0.0.1:8443` by default. To serve browsers
directly, set `ZULIP_NATIVE_HTTPS_BIND_IP` to the host's listening address
and `ZULIP_NATIVE_HTTPS_PORT` to the public port, typically `443`. Include a
nonstandard public port in `ZULIP_NATIVE_BROWSER_ORIGIN` and use a certificate
valid for its hostname. The separate HTTP endpoint uses a loopback address.
Set `COMPOSE_PROJECT_NAME` to select an existing Compose installation.

```sh
scripts/setup/install --native install \
    "Example organization" owner@example.com "Organization Owner" /path/to/owner-password
```

The installer prepares the message assets when their directory is absent.
It initializes an empty database, creates the root organization and grants
the native services their database permissions. Repeating installation for
the same owner resumes setup with the existing organization. Use
`zulip-native stop` to stop the services and `zulip-native start` to
bring them back online with the existing database and attachment volumes.

When renewing the server certificate, publish the certificate chain and its
private key together with `zulip-native install-tls FULLCHAIN KEY`. Then run
`zulip-native start` to use the new pair. The installer verifies that the key
matches the certificate before selecting the new files.

Set `ZULIP_NATIVE_ENABLE_ATTACHMENTS=1` to enable local attachments in the
native profile. The profile stores original files on the Compose `attachments`
volume and supports multipart API uploads, temporary download links, signed-in
browser downloads, image previews, and deletion
of supported unclaimed files. The same volume
stores PNG profile avatars, their original uploads and the data used to keep
their URLs stable after site recovery. The gateway also serves organization
branding and local custom emoji, including still images of animated emoji.
Channel administrators can upload PNG or JPEG channel icons and remove them
through the API and browser. Users who can see the channel metadata can
fetch the current icon as a PNG. Keep the same setting for later
`zulip-native` commands and include the volume when backing up the
deployment. The site archive utility
accepts `/opt/zulip/native-uploads` as the upload directory with
`compose.attachments.yaml` enabled.
The same profile runs the pinned `tusd` service for resumable browser
uploads, with Rust handling upload authorization and attachment records.
Message sends in channels that require sign-in and in direct messages can
claim local files owned by the sender. Uploaded media is available from the
attachment link in the message.

With the database running, use `zulip-native backup site.dump` to create a
logical dump in `$ZULIP_NATIVE_FILES/backups`. Use a new file name for each
backup. The database can continue serving requests during the dump.

To recover into an empty Compose database, put a trusted database archive in
`$ZULIP_NATIVE_FILES/backups` and use `zulip-native restore site.dump`.
Then use `zulip-native start` for the current schema or `zulip-native upgrade`
for a supported older schema. The installer configures the destination's
service accounts when it starts the runtime.

For a site with local attachments, put the deployment settings you want to
archive in a subdirectory of `$ZULIP_NATIVE_FILES/backups`. Use
`zulip-native backup-site site.tar.gz SETTINGS_DIRECTORY` to archive them
with PostgreSQL and the attachment volume. The command pauses the upload
and HTTP services during the archive and resumes services that were running.
Use `zulip-native restore-site site.tar.gz` in a newly prepared installation
with attachments enabled. It restores the database and original files into
empty volumes. Then run `zulip-native start` with the destination's settings
and credentials. Use the `unpack-site` utility to retrieve copies of the
archived settings.

`restore-site` also accepts a production `manage.py backup` archive with a
compatible PostgreSQL database and local uploads. It imports the original
attachments and avatars, using the avatar salt from the archived
`zulip-secrets.conf`. Use the destination configuration for credentials,
TLS, and mail. Restart any resumable uploads that were in progress when the
archive was taken. Run `zulip-native upgrade` after restoring an older
supported schema. For legacy emoji migrations that need the avatar files,
prepare the local avatar directory from the archive and set
`ZULIP_NATIVE_LOCAL_AVATARS_DIR` before running the upgrade.

Use `zulip-native set-user-password SUBDOMAIN EMAIL PASSWORD_FILE` to reset
an active human account's password. Pass an empty subdomain for the root
organization, and use `-` as the password file to read from standard input.

For a supported upgrade of an existing database or a database already
restored into the Compose volume, prepare the original message assets and
stop any external application writers. Then run
`rust-backend/staging/native/zulip-native upgrade`. To prepare a new version,
first verify the runtime bundle for that revision and use
`zulip-native install-binaries BINARY_DIR` to publish its executables. Include
all workers used by the current installation. The next `start` or `upgrade`
selects the complete replacement directory. `upgrade` stops the profile's
database writers, applies the schema migrations, and starts the services
after the database passes the migration check. By default, the
listener derives message origins for the active organizations from the
canonical HTTPS origin. Set `ZULIP_NATIVE_MESSAGE_REALM_URLS` to supply
installation-specific organization origins.

For a database before 0792 with organization emoji in local storage, set
`ZULIP_NATIVE_LOCAL_AVATARS_DIR` to the existing avatar directory before
running `zulip-native upgrade`. This mounts the directory in the
maintenance container with libvips for the legacy emoji migration.

The browser sign-in page serves the active root organization by default.
For an existing subdomain organization, set `ZULIP_NATIVE_BROWSER_REALM`
to its subdomain before `zulip-native start`. Keep the base HTTPS origin
in `ZULIP_NATIVE_BROWSER_ORIGIN` and supply a certificate valid for the
selected subdomain. Browsers sign in at the selected organization's hostname.

After sign-in to the combined profile, the root organization opens a native
messaging page. It lists subscribed channels, loads recent and older
messages, and uses the native event queue for live delivery. The composer
sends messages to a topic in the selected channel. Choose **Direct messages**
to browse direct-message history or **New message** to find active organization
members by name and start a direct conversation. You can select one or several
recipients, including yourself for notes. Recipient search returns names and
IDs for accounts supported by the native member-to-member send path. The
history displays Markdown source as text. Use **Edit** on a direct message
you sent to change supported text within the organization's edit window.
The editor checks that the message has not changed since it was opened,
and browser queues that opt in receive the updated message live. The
native editor covers the direct-message text [supported by the Rust writer](#edit-direct-message-content-through-rust).
Use **Delete** on a channel or direct message you sent and confirm the
action. The server checks organization and channel permissions, archives
supported messages and their dependent records, and notifies browser
queues that opt in so recipients see the removal live.

### Start only the base listener

From `rust-backend/staging/native`, create a fresh database volume,
initialize it, and grant the listener its read permissions:

```sh
docker compose up -d --wait database
docker compose run --rm database-admin initialize-server
docker compose run --rm -T database-admin create-first-realm "$ZULIP_NATIVE_HOST" \
    "Example organization" owner@example.com "Organization Owner" - < /path/to/owner-password
docker compose run --rm database-admin configure-listener
docker compose up -d --build --wait gateway listener
curl -fsS http://127.0.0.1:8089/health/rust-alert-words
```

The database utility embeds a schema and framework seed data for migration
`0822_userprofile_web_left_sidebar_show_avatars`. `initialize-server` also
creates Zulip's internal organization, groups, authentication methods and
system bots. It generates new credentials for each installation and
sets unusable passwords for the bots. Set `ZULIP_SYSTEM_BOT_REALM` in the
utility's environment to override the default `zulipinternal` subdomain.
Use `initialize` if you only need
the schema and framework data. Both initialization commands require an
empty database and run in one transaction. If a command fails, correct
the inputs and retry. On subsequent starts, run `docker compose up -d --wait`.

The `create-first-realm` command creates the first organization at the
installation's root hostname and creates its owner and three subscribed
default channels. Run it while the internal organization is the only one
in the database. The last argument takes a private password file or `-`
to read from standard input. The password uses Zulip's Argon2id format.
The default channels use plain HTML descriptions. Welcome messages,
welcome emails and generated avatar images are pending.

To recover an existing deployment, restore a trusted, compatible custom
archive into a separate empty volume with
`docker compose run --rm database-admin restore /backups/initial.dump`,
then configure the listener. Run `docker compose run --rm database-admin
prepare-listener` before restoring a dump that grants privileges to
`zulip_listener`. Use `docker compose run --rm database-admin backup
/backups/current.dump` for a logical backup. To apply a supported schema
upgrade, stop the listener, run `docker compose run --rm database-admin
upgrade`, and start the listener again.

For a site archive, place the settings and upload input directories under
the mounted `backups/` directory and run `backup-site` through the same
utility. To recover the archive into a fresh Compose volume:

```sh
docker compose run --rm database-admin unpack-site /backups/site.tar.gz /backups/recovered
docker compose run --rm database-admin prepare-listener
docker compose run --rm database-admin restore /backups/recovered/database
docker compose run --rm database-admin configure-listener
```

Apply the recovered files to the new deployment and then start the services.

The profile runs without a Python runtime or an upstream Django service and
covers the listener routes listed above. A full web and worker deployment
remains part of
[the migration plan](https://github.com/mlkmhd/zulip-gold/blob/main/rust-backend/MIGRATION_PLAN.md#phase-6-operational-tools).

### Enable native password authentication

The optional `compose.password-auth.yaml` overlay adds
`POST /api/v1/fetch_api_key`, Redis for rate limits, RabbitMQ for the activity
queue, and the Rust activity worker. Use both Compose files for this
deployment. The overlay supports Zulip's email authentication with Argon2id
and legacy Django PBKDF2-SHA256 passwords. Existing Argon2id accounts can
also sign in with the shorter salts generated by older Django releases.
New passwords use Argon2id, including the first owner created by
`create-first-realm`. Login email delivery is disabled in this profile.

Build the activity worker with `cargo build --locked --no-default-features
--features activity-worker --bin zulip-activity-worker` from `rust-backend`.
Place the executable in `$ZULIP_NATIVE_FILES/bin/zulip-activity-worker`.
Create three separate private secret files in `$ZULIP_NATIVE_FILES/secrets`
named `activity_database_password`, `activity_broker_password`, and
`password_redis_password`. Use a separate `openssl rand -hex 32` value
for each. The Redis and RabbitMQ ports are on an internal container network.

After initializing the database and configuring the listener, run:

```sh
docker compose -f compose.yaml -f compose.password-auth.yaml run --rm database-admin configure-password-auth
docker compose -f compose.yaml -f compose.password-auth.yaml up -d --build --wait
```

In an isolated installation, run `rust-backend/tests/check_native_password_auth.sh`
with the gateway URL, organization hostname, disposable owner's email, and
password file. The check uses `curl` and `jq` and intentionally exhausts the
disposable account's password quota. To verify that activity has been
consumed, inspect its `/api/v1/fetch_api_key` entry in
`zulip.zerver_useractivity`.

### Enable native browser authentication

Add `compose.browser-auth.yaml` on top of the base and password-auth
Compose files. The browser overlay serves an HTTPS sign-in form and a
signed-in landing page for the root organization. It also exposes the
session-authenticated alert-word read and handles sign-out.

Put a certificate and private key for the organization hostname in
`$ZULIP_NATIVE_FILES/secrets/browser_tls_certificate` and
`$ZULIP_NATIVE_FILES/secrets/browser_tls_key`. Set
`ZULIP_NATIVE_BROWSER_ORIGIN` to the canonical HTTPS origin, including
the port if applicable. Set `ZULIP_NATIVE_HTTPS_PORT` when you need a
different loopback port from the default `8443`. Use a signing key
from the base profile and create the root organization before startup.

```sh
export COMPOSE_FILE=compose.yaml:compose.password-auth.yaml:compose.browser-auth.yaml
docker compose run --rm database-admin configure-browser-auth
docker compose up -d --build --wait
```

In an isolated installation, run `rust-backend/tests/check_native_browser_auth.sh`
with the HTTPS origin, trusted certificate or CA bundle, disposable owner's
email, and password file. The check connects to the gateway on loopback,
uses HTTP cookies, and verifies that a revoked session cannot be reused.
The deployment uses PostgreSQL-backed sessions and secure host-only cookies.
The browser-auth overlay provides sign-out from its landing page. The
combined profile opens the native messaging page after sign-in.

### Enable native messaging reads

Add `compose.messaging-read.yaml` on top of the three browser profile
Compose files. The HTTPS gateway then exposes the API and signed-session
GET and HEAD routes for channel listings, channel details, topics, message
pages and individual messages. The API and browser aliases for `get_stream_id`
look up active channels by name using the same content-access policy.
Organization administrators can read their members' export-consent flags
over the API and browser aliases.
Forms or narrow expressions outside the supported
[message read contract](#read-message-pages-through-rust) can return HTTP 501
in this profile.

From `rust-backend/staging/native`, prepare the presentation data and grant
the listener access to the messaging tables:

```sh
./prepare-message-assets.sh "$ZULIP_NATIVE_FILES/message-profile"
export COMPOSE_FILE=compose.yaml:compose.password-auth.yaml:compose.browser-auth.yaml:compose.messaging-read.yaml
docker compose run --rm database-admin configure-messaging-read
docker compose up -d --build --wait
```

The asset preparation script uses the release's static avatars, a
precomputed Unicode lowercase table, and the system `tzdata.zi`. If needed,
point `ZULIP_NATIVE_TZDATA_FILE` at another `tzdata.zi` file. For a restored
database, pass the existing avatar salt file as the second argument to
preserve the stored avatar URLs. The gateway serves the bundled static
avatars. Local uploaded and generated avatar storage still needs its own
serving configuration.

For an isolated desktop or CI fixture, seed an empty test organization with
`rust-backend/tests/seed_native_messaging_read.sql` and capture the resulting
JSON. Pass that JSON file as the fifth argument to
`rust-backend/tests/check_native_browser_auth.sh`. The test uses the
authenticated browser session to check that a private channel stays
hidden and that a message in that channel stays inaccessible even with
an old receipt.

### Enable native messaging writes

The messaging-write overlay adds the supported Rust sends to
`POST /api/v1/messages` with an API key and `POST /json/messages` with
an HTTPS session and CSRF token. It uses Memcached on the gateway's
loopback interface and publishes events to RabbitMQ.

With the messaging-read profile configured, run the following from
`rust-backend/staging/native`. Use the deployment's HTTPS origin from the
browser-auth profile:

```sh
realm_id=$(docker compose run --rm -T database-admin root-realm-id)
test -n "$realm_id"
export ZULIP_NATIVE_MESSAGE_REALM_URLS="{\"$realm_id\":\"$ZULIP_NATIVE_BROWSER_ORIGIN\"}"
export COMPOSE_FILE="$COMPOSE_FILE:compose.messaging-write.yaml"
docker compose run --rm database-admin configure-messaging-write
docker compose up -d --wait
```

The overlay supports the existing Rust message send contract for channel
messages and numeric direct-message recipients. Unsupported message forms
and authorization paths can return HTTP 501. Uploaded attachments are
outside this profile. For a disposable organization, pass `send` as the
sixth argument to `check_native_browser_auth.sh` after the fixture path.
That check writes test messages. The event consumer and packaged web app
described below deliver the messages live in browser sessions.
Active generic bots can send and receive supported direct messages in
their own organization. Their direct messages use the regular API key and
delivery receipts, and bots are excluded from email and push notifications.
They can also send supported channel messages where the bot or its owner
has posting access. A bot posting through its owner's membership can
receive a link containing only the channel ID if the name is private.
Subscribed generic bots receive messages through the usual channel queues.
Native message history also opens conversations with the provisioned system
bots, including unread welcome messages that the account may see.
Senders can edit supported channel message text through the API and the
packaged app. The edit appears in subscribed browser sessions.

With native events enabled, the HTTPS gateway also serves existing
missed-message, digest, login and marketing email unsubscribe links.
The link selects the account and notification preference. Unsubscribing
from digests clears queued digest deliveries for that account.
With SMTP configured, set `ZULIP_NATIVE_ENABLE_DIGEST_DELIVERY=1` to
send already queued digests in English or a language with a compiled
`django.mo` catalog. Place the compiled catalogs under
`$ZULIP_NATIVE_FILES/locale`. The mail worker checks the current digest
preferences and verifies that the recipient can still read the channels
and topics included in the message. It includes the one-click
unsubscribe headers.
Set `ZULIP_NATIVE_ENABLE_DIGEST_ENQUEUE=1` to queue digests on each
organization's configured weekday. The scheduler checks
recent activity, account preferences, and the digest audit log. It queues
digests in English or a language with a compiled catalog, using the
recipient's message-content preference. Digests with excerpts rank eligible
channel topics by participation and message count and redact spoilers.

The overlay also exposes saved snippets over `/api/v1/saved_snippets` and
`/json/saved_snippets`. Authenticated clients can list and create snippets
or edit and delete them by ID. The event overlay delivers those changes
to the owner's subscribed clients.
Clients with draft synchronization enabled can list, create, edit, and
delete drafts through `/api/v1/drafts` or `/json/drafts`.
The overlay also exposes navigation views through
`/api/v1/navigation_views` and `/json/navigation_views`.
Clients can update and poll presence through `/api/v1/users/me/presence`
and `/json/users/me/presence`. The activity interval worker records user
input from presence pings. With the event overlay, queue registration can
fetch the initial presence state and subscribe to online events in the
legacy, slim, or simplified format. Pings from accounts with presence
disabled skip presence updates and online events.
Clients can update message flags and mark messages read through the API
and browser aliases. Registration can include unread conversations and
starred message IDs, and subscribed clients receive their flag changes.
Clients can also set topic visibility through `/api/v1/user_topics`
and `/json/user_topics`. Both current and legacy clients can receive their
stored preferences and subsequent updates from the event queue.
Event registration can also list recent direct conversations, including
older pinned conversations. The pin endpoint updates the list across a
user's subscribed clients.
Clients can list user groups and channel folders over HTTPS and request
their initial state and updates when registering an event queue.
Clients can read their own profile and register for personal settings or
organization defaults. Organization administrators can update supported
default preferences and clients receive those changes through their queues.
Clients can list their channel subscriptions and update per-channel
preferences. Event registration can return the initial subscription lists,
default channels, and the subscriber information the client requests.
Clients can also list, add, and remove their alert words over HTTPS and
subscribe to changes from their own queues.
Clients can mute and unmute users. Muting marks unread messages from the
muted user as read. Request `muted_users` at event registration for the
current mute list and subsequent changes.
Clients can read visible user statuses and update status text and emoji.
Organization administrators can update another member's status. Request
`user_status` at event registration for visible statuses and updates.
Organization administrators can configure allowed email domains, linkifiers,
and code playgrounds. Clients can request their current values and updates at
registration. Linkifiers require `linkifier_url_template` in `client_capabilities`.
Clients can change supported personal notification and display preferences.
Changes to general preferences are delivered to the account's event queues.
Request `realm_user` at event registration for the visible user directory,
shared system bots and the current account's channel and invitation permissions.
Registration also returns custom profile fields, account devices, default
channel groups, search stop words, and connected video-call provider flags.
Organization administrators can configure supported custom profile fields,
and clients can subscribe to their changes.
Request `realm` for the organization's settings, server limits and permission
catalog in the native registration response.
Browser sessions can register with `fetch_event_types` alone. Registration
includes custom emoji, the bots the account can manage, and its onboarding
steps. Users can mark a step as seen and receive the revised list through
their event queue.
Organization administrators can configure default channels, create and
edit default channel groups, and manage their memberships over HTTPS.
The associated event subscriptions receive the updated defaults.
They can also create, rename, reorder, and archive channel folders.
Channel folder changes are delivered to subscribed clients.
With the required permissions, clients can create channels without initial
subscribers, change their descriptions, and archive eligible channels.
Event queues deliver the changes using the client's archive capability.
API clients can also subscribe to live message edits and deletions.
Clients can add and remove reactions and write supported submessages over
the API and browser aliases. Clients registered for `reaction` or
`submessage` receive live updates through the event overlay.
Members can join existing public channels through the subscription API.
The operation updates the subscriber count and sends subscription events.
Users with the required permissions can create groups, edit their metadata,
and deactivate or reactivate them. Subscribed clients receive the changes.
With the required group permissions, users can also join and leave groups
and manage subgroups. The API can read direct and inherited memberships.

### Install the production web assets

Build the production frontend and run `tools/compile-native-locales` before
exporting the web assets. The Rust locale compiler uses GNU `msgfmt` to
compile backend catalogs and writes the language metadata for the web app.
Pass `--metadata-only` to refresh the web metadata without compiling catalogs.

Run `tools/export-native-web-assets` with a new destination directory. The
tool builds the Rust exporter with Cargo and packages the modern and classic
app templates, static assets and available translation catalogs.

Use `zulip-native install-web-assets PACKAGE_DIR` to publish an exported
package in an existing native runtime directory. The next `start`, `install`,
or `upgrade` serves the package's static files over HTTPS. Existing tabs
can still load versioned Webpack files from previous packages.

The native runtime loads the production app after browser sign-in when
both exported app templates are installed. Set `ZULIP_NATIVE_ENABLE_WEB_APP=0`
to use the built-in messaging page. The production app selects the account's
modern or classic interface and registers its initial state with the Rust listener.
With a translation catalog installed, users can change their language in
the account settings. The native app also applies the saved color scheme.

### Enable native API message events

The messaging-events overlay runs the existing Rust RabbitMQ consumer in
the gateway's network namespace. The consumer forwards notices to the
Rust listener over loopback. The listener authenticates clients with API
keys and checks current message visibility before delivering message events.

Build the consumer with
`cargo build --locked --no-default-features --features event-notice-worker --bin zulip-event-notice-worker`
from `rust-backend` and install the executable as
`$ZULIP_NATIVE_FILES/bin/zulip-event-notice-worker`. Rebuild the HTTP
listener from the same release. From `rust-backend/staging/native`, with
the messaging-write overlay configured, run:

```sh
test -s "$ZULIP_NATIVE_FILES/secrets/event_notice_secret" ||
  (umask 077; openssl rand -hex 32 > "$ZULIP_NATIVE_FILES/secrets/event_notice_secret")
export COMPOSE_FILE="$COMPOSE_FILE:compose.messaging-events.yaml"
docker compose up -d --build --wait
```

Clients register with `POST /api/v1/register` using
`event_types=["message","heartbeat"]`. Pass `fetch_event_types=[]` for
queue-only registration or request `message` and `alert_words` to get
the current account's `max_message_id` and `alert_words`. Poll
`GET /api/v1/events` with the returned queue and last event ID. Polling
accepts `dont_block=true`. Delete a queue with `DELETE /api/v1/events`.
Clients of the scheduling APIs can request `scheduled_messages` and
`reminders` in `event_types` and `fetch_event_types` to receive their
pending jobs and subsequent changes.
Request `saved_snippets` in `event_types` and `fetch_event_types` to receive
the current account's snippets and their subsequent changes.
The `drafts` event type delivers draft changes and can be requested in
`fetch_event_types` for up to 1,000 drafts, ordered by most recent edit.
Use `navigation_view` in `event_types` for live navigation changes and
`navigation_views` in `fetch_event_types` for the current views.
Subscribe to `typing` for direct-message composition notifications. To also
receive channel typing notifications, set `stream_typing_notifications` in
`client_capabilities`. Clients can set `empty_topic_name` there to receive
the empty channel topic as an empty string. Publish composition changes with
`POST /api/v1/typing` or the signed-session `POST /json/typing`.
Browser sessions can use the corresponding `/json/register` and
`/json/events` endpoints. Queue registration and deletion require CSRF.
Queues expire after ten idle minutes or when they exceed 256 pending events.
Clients must also register again after the listener restarts. The queues are
in memory and deliver events to the subscribed accounts. Other event types,
additional initial state fields for the full web client, and downstream
notification delivery still require separate support.

Run `rust-backend/tests/check_native_messaging_events.sh` with the HTTPS
origin, trusted certificate or CA bundle, disposable owner email, and
password file. The check sends a channel message and verifies delivery
through a waiting API request.
To test the browser event endpoints, pass an empty fifth argument and
`events` as the sixth argument to `check_native_browser_auth.sh`.

### Process pending PostgreSQL search updates

Run this maintenance command against the native PostgreSQL text-search
schema to index up to 1,000 queued updates per invocation:

```sh
docker compose run --rm database-admin process-search-batch
```

The command reports the number of queue entries consumed and distinct
messages indexed. It commits index updates and removes their queue entries
in the same transaction. An entry for a deleted message is consumed without
indexing a message. The command can be run again until the queue is empty.
It uses the embedded schema's PostgreSQL text-search configuration.

For continuous indexing, build `zulip-search-worker` with
`cargo build --locked --no-default-features --features search-worker --bin zulip-search-worker`
from `rust-backend` and install the executable as
`$ZULIP_NATIVE_FILES/bin/zulip-search-worker`. Append
`compose.search-worker.yaml` to the active Compose profile. From
`rust-backend/staging/native`, create a distinct database credential and
start the worker:

```sh
test -s "$ZULIP_NATIVE_FILES/secrets/search_database_password" ||
  (umask 077; openssl rand -hex 32 > "$ZULIP_NATIVE_FILES/secrets/search_database_password")
export COMPOSE_FILE="${COMPOSE_FILE:-compose.yaml}:compose.search-worker.yaml"
docker compose run --rm database-admin configure-search-worker
docker compose up -d --wait search-worker
```

The worker connects over the PostgreSQL socket with a dedicated role, drains
existing queue entries at startup, and wakes on new writes. It rechecks
periodically for work skipped while another transaction held a lock.
On a disposable native messaging installation, run
`rust-backend/tests/check_native_search_worker.sh` with the HTTPS origin,
trusted certificate or CA bundle, owner email, and password file. It sends
two messages and restarts the worker to exercise startup recovery.

### Regenerate the embedded PostgreSQL baseline

Use the release's source checkout and an isolated reference database
prepared by its Django migrations and `createcachetable third_party_api_results`.
The reference configuration uses PostgreSQL's English full-text search.
Set the libpq connection parameters for that reference database, then
generate a candidate SQL file with the exact reference commit as its label:

```sh
rust-backend/tools/generate_native_database_baseline.sh "$REFERENCE_COMMIT" \
    > /path/to/bootstrap_postgresql.sql
```

The generator takes the `zulip` schema and limits row data to the three
framework seed tables listed above. Compare a fresh initialization with the
reference schema and seed rows before replacing
`rust-backend/sql/bootstrap_postgresql.sql`. Generating the reference
database is a release-time step. Deployment uses the embedded SQL.

For the system realm template, use a separate database prepared in the
same way, with the default production self-hosted settings and an isolated
cache. Invoke `zerver.lib.server_initialization.create_internal_realm()`
in the release's Django shell, then generate and compare the template:

```sh
rust-backend/tools/generate_native_system_realm.sh > /path/to/system_realm_template.json
```

The template omits credentials, UUIDs and installation timestamps.

Generate the matching realm migration manifest from the same reference
database, using that checkout's Django shell:

```sh
./manage.py shell -c "import runpy; runpy.run_path('rust-backend/tools/generate_native_realm_migrations.py', run_name='__main__')" \
    > /path/to/bootstrap_realm_migrations.json
```

Store the verified manifest as `rust-backend/sql/bootstrap_realm_migrations.json`.

### Regenerate the native realm registration catalog

Run `tools/generate-native-realm-bootstrap` after changing the shared server
limits, group permission metadata, or release version. The Rust tool reads
the source definitions and updates `rust-backend/data/realm_bootstrap.json`.
Pass `--check` to compare the bundled catalog with the current source.

## Stage saved-snippet reads in nginx

Start `zulip-http` on `127.0.0.1:9997` with the saved-snippet read settings,
`ZULIP_RUST_CLIENT_IP_SOURCE=proxy`, and the staging Redis and RabbitMQ
settings. The nginx `proxy` include supplies `X-Real-IP` from
`$trusted_remote_addr`, the same address sent to Django. For a staging
instance that accepts requests directly, set `$trusted_remote_addr` from
`$remote_addr`.

1. Include `saved-snippets-map.conf` from `rust-backend/staging/nginx/` in
   nginx's HTTP context. The sample verifies `zulip.testserver` with or
   without `:8880`. Substitute the hostname and port that select the same
   organization in Rust and Django.
2. Verify an authenticated `GET /api/v1/saved_snippets` directly on the
   Rust listener using the staging hostname. Place `saved-snippets-routes.conf`
   in the staging `zulip-include/app.d/` directory, run `nginx -t`, and reload.
3. Check `GET` and `HEAD` through nginx. Use `OPTIONS` and a test write on a
   disposable database to check the Django route. Compare an authenticated
   ordinary request, a loopback `internal` request, and a nonlocal `internal`
   request against the same quota. The nonlocal request remains subject to
   the quota even when it sends its own loopback `X-Real-IP`.

To roll back, remove `saved-snippets-routes.conf` from `app.d/`, run `nginx -t`,
and reload. While the Rust route is active, an unreachable Rust listener
produces the existing nginx JSON error response. nginx keeps the request on
the selected upstream to avoid duplicating quota and activity side effects.

### Enable saved-snippet creation

Set `ZULIP_RUST_SAVED_SNIPPET_WRITES=1` on `zulip-http` with the staging
`ZULIP_RUST_AMQP_URL`. For multiple processes, configure
[Tornado routing](#route-write-events-to-multiple-tornado-processes).
Use `ZULIP_RUST_MAX_MESSAGE_LENGTH` if Django's
`MAX_MESSAGE_LENGTH` differs from `10000`. The PostgreSQL role also needs
`INSERT` on `zulip.zerver_savedsnippet` and `zulip.zerver_realmauditlog`,
`SELECT` on the returned columns, and `USAGE` on both ID sequences.

To route `POST /api/v1/saved_snippets` on the verified staging host, replace
the read-only HTTP map with `saved-snippets-write-map.conf`, keep
`saved-snippets-routes.conf` installed, run `nginx -t`, and reload. In the
development proxy, use `--rust-http-port 9997 --rust-saved-snippet-writes`.
The `--rust-saved-snippets` option controls reads independently.

Rust commits the snippet and audit row together, then publishes the
`saved_snippets/add` event for the owner to RabbitMQ. If RabbitMQ cannot
confirm the publication after commit, the endpoint returns `503` and logs
the saved snippet ID. Check whether the snippet exists before resubmitting
an ambiguous result.

To roll back writes while keeping Rust reads, reinstall the read-only map
and reload nginx, or remove `--rust-saved-snippet-writes` from the development
proxy. The item routes have separate routing from the collection route.

Use the dedicated RabbitMQ vhost described in the alert-word instructions
to compare PostgreSQL rows and events from both implementations:

```sh
ZULIP_RUST_HTTP_BIN="$PWD/rust-backend/target/debug/zulip-http" \
    ZULIP_RUST_ACTIVITY_TEST_VHOST=zulip-rust-test-alert-words \
    ./tools/test-backend zerver.tests.test_saved_snippets.SavedSnippetWriteHTTPTest
```

### Enable saved-snippet editing

The same `ZULIP_RUST_SAVED_SNIPPET_WRITES=1` setting enables `PATCH` on the
Rust listener. Grant the PostgreSQL role `UPDATE` on the `title` and
`content` columns of `zulip.zerver_savedsnippet`. A request can set either
field or both. Sending neither succeeds without changing the snippet or
sending a `saved_snippets/update` event. A committed update
publishes the full snippet to the owner's Tornado queue.

For nginx staging, include `saved-snippet-edit-map.conf` in the HTTP
context and add `saved-snippet-edit-routes.conf` to `zulip-include/app.d/`.
Use the verified realm hostname and port in the map, run `nginx -t`, and
reload. This map selects `PATCH /api/v1/saved_snippets/{id}`. Remove the
detail routes include and reload to return item requests to Django
independently of GET and POST on the collection.

For the development proxy, use `--rust-http-port 9997 --rust-saved-snippet-edits`.
The comparison command above also checks that patches preserve omitted fields,
deny edits to another user's snippet, and publish the same event as Django.

### Enable saved-snippet deletion

`ZULIP_RUST_SAVED_SNIPPET_WRITES=1` enables `DELETE` on the Rust listener.
Grant the PostgreSQL role `DELETE` on `zulip.zerver_savedsnippet`. Only the
authenticated owner's row is eligible for deletion. After PostgreSQL
commits, Rust publishes `saved_snippets/remove` with the deleted ID to the
owner's Tornado queue. A repeated deletion returns `404`. An existing
creation audit record is retained.

For nginx staging, replace `saved-snippet-edit-map.conf` with
`saved-snippet-delete-map.conf`, retaining the detail routes include. The
new map selects both PATCH and DELETE for the verified host. Run `nginx -t`
and reload. To roll back only DELETE, restore the edit map and reload.
For the development proxy, use `--rust-http-port 9997 --rust-saved-snippet-deletes`.

The HTTP comparison above also checks the deleted row, event payload,
and response for repeated or competing delete requests.

### Enable saved-snippet web reads

Configure the Django secret, authentication backends, and cookie names as
described in [Read alert words with a Django session](#read-alert-words-with-a-django-session).
The PostgreSQL role needs `SELECT` on `zulip.django_session` and
`zulip.zerver_savedsnippet`. Rust reads the signed session from PostgreSQL
and returns the authenticated user's snippets. GET and HEAD use the usual
Django behavior for safe methods, including replacement of a malformed
CSRF cookie. The read-only map sends writes and `OPTIONS` to Django.

For nginx staging, include `saved-snippets-web-map.conf` in the HTTP
context and add `saved-snippets-web-routes.conf` to `zulip-include/app.d/`.
Use the verified realm hostname and port in the map, run `nginx -t`, and
reload. The map selects `GET` and `HEAD` on `/json/saved_snippets`. Remove
the web routes include and reload to return reads to Django independently
of the API routes.

For the development proxy, pass `--rust-http-port 9997 --rust-saved-snippets-web`.
The HTTP comparison in `zerver.tests.test_saved_snippets` also checks
session authentication, requester isolation, and CSRF cookie behavior.

### Rehearse saved-snippet read routing and rollback locally

Use a fresh, owner-private temporary Django test fixture with canonical
`zulip` tables, populated synthetic users, and PostgreSQL listening only on
its private Unix socket. The fixture must run with `TEST_SUITE` and without
Tornado or RabbitMQ. Do not point this harness at a shared or production
database. Have the cached `zulip-http`, nginx, and uWSGI available.

From the fixture's project directory, with its isolated settings and
PostgreSQL socket environment selected:

```sh
env -i HOME="$HOME" PATH="$PATH" PYTHONDONTWRITEBYTECODE=1 \
  DJANGO_SETTINGS_MODULE="$DJANGO_SETTINGS_MODULE" \
  ISOLATED_PG_ROLE="$ISOLATED_PG_ROLE" ISOLATED_PG_SOCKET="$ISOLATED_PG_SOCKET" \
  PYTHONPATH="$PWD" ZULIP_RUST_HTTP_BIN="$checkout/rust-backend/target/debug/zulip-http" \
  "$venv/bin/python" "$checkout/rust-backend/tests/check_saved_snippets_read_proxy.py" \
  --fixture-root "$fixture_root" --nginx /usr/sbin/nginx \
  --uwsgi "$venv/bin/uwsgi" --venv "$venv" --requests 32
```

The harness uses the checked-in read maps and route files, the normal
uWSGI transport over a private Unix socket, and an ephemeral loopback
nginx listener. The process and log fixture is independent of the
saved-snippet request cases. It validates direct Rust responses, reads
through nginx with and without the opt-in, and returns to Django by
removing each route include, validating nginx, and reloading. An
unavailable Rust process returns the existing JSON `502` for GET and
an empty `502` response for HEAD. There is no automatic failover to Django.

Request counts and timings describe only the local fixture. Conditions
include four client workers, three short samples per backend and path,
one uWSGI process with four threads, and no Redis, RabbitMQ, or external
load balancer. Treat them as a baseline, not production capacity.

#### Verify the local TLS readiness gate

For either the saved-snippet or scheduled-message rehearsal, add
`--openssl /usr/bin/openssl` (OpenSSL 3) to terminate TLS at the private
nginx listener. The harness generates a disposable certificate for
`127.0.0.1`, trusts it only in the test client, and checks that a client
without that trust rejects it. It does not change system trust or use host
certificates. Both upstream transports remain private: uWSGI on a Unix
socket and Rust HTTP on loopback. To mirror production cookie naming,
the isolated Django settings can use `__Host-sessionid` and
`__Host-csrftoken` and set `SESSION_COOKIE_SECURE` and
`CSRF_COOKIE_SECURE` to true.

Passing this gate demonstrates local TLS read and rollback parity for
the selected cases. It is not a deployment approval. Before any
production opt-in, verify the intended proxy and certificate chain,
production Redis integration, RabbitMQ activity and its routing, and
rehearse rollback on the intended topology. These
TLS transport checks alone do not test public ingress, browser login, or production load.
The timed requests open a new connection each time, so the TLS samples
include connection setup and should not be compared to production capacity.

#### Verify shared quota accounting for successful reads

From the same private fixture, invoke `check_read_proxy_quota.py` instead
of the saved-snippet script, replace `--requests 32` with
`--redis-server /usr/bin/redis-server`, and optionally keep
`--openssl /usr/bin/openssl`. The harness starts a new Redis process
on a private loopback port and observes its bucket through an owner-only
Unix socket. It never connects to an existing Redis service.

A fresh synthetic member, using Basic Auth and a Django session, makes
12 successful GET/HEAD requests per state across saved snippets,
scheduled messages, and realm domains. The harness checks each advances
the same real Redis bucket exactly once and returns matching remaining
and reset headers. The bucket is not reset when nginx opts into Rust or
when Django is restored with Rust stopped. A separate synthetic account
performs the bounded readiness probes.

This gate tests ordinary successful requests well below the fixture
limit. It does not test exhaustion, rejection or exceptional traffic,
RabbitMQ activity, public ingress, or production Redis configuration.

#### Verify activity delivery for successful reads

From the same private fixture, invoke `check_read_proxy_activity.py`
instead of the saved-snippet script. Replace `--requests 32` with
`--rabbitmq-server /usr/lib/rabbitmq/bin/rabbitmq-server --epmd /usr/bin/epmd`
(on Ubuntu, use the package's server script, not its system-service wrapper).
The optional `--openssl /usr/bin/openssl` tests client-to-nginx TLS.
The harness starts its own unprivileged broker and Erlang port mapper,
checks they listen only on loopback, and removes their scratch data. It
does not use the host broker, configuration, or credentials.

Across three route states, 36 ordinary successful GET/HEAD reads cover
saved snippets, scheduled messages, and realm domains using Basic Auth and
Django sessions. Two synthetic members exercise different activity shards.
The harness verifies the expected endpoint, user, client and timestamp in
each persisted event and checks there are no extra queued events. Manual
rollback restores Django while Rust remains stopped.

This checks the healthy local broker path. It does not guarantee
exactly-once delivery during failures, run production activity workers,
or exercise the production broker or ingress.

#### Verify quota and activity together over private HTTPS

Add `--redis-server /usr/bin/redis-server --openssl /usr/bin/openssl`
to the activity rehearsal. This runs the same six read routes with
Redis and RabbitMQ enabled together. For each of 36 healthy GET and HEAD
requests, the harness verifies one Redis charge in the requesting user's
bucket and one matching activity event on that user's shard. JSON and
empty HEAD responses are checked before, during and after the route change.
Each synthetic account uses 18 of its 100 test requests.

While the Rust process is stopped but the route includes still point to
it, one authenticated Basic GET and one session GET return the standard
JSON `502`. Neither Redis bucket changes and neither activity queue receives
an event. Removing the includes and reloading restores Django without
resetting the accounting.

This gate is local. It does not test real ingress or browser login,
deployed workers, production load, or broker/cache failures. Confirm
those separately on the intended staging topology before production opt-in.

#### Verify a browser session across the three read routes

Use the private fixture with `check_read_proxy_browser.py` instead of the
saved-snippet script. The entire fixture must run in a separate, unprivileged
Linux network namespace with only loopback enabled and no external routes.
Use a cached Chrome, Node and Puppeteer with their ordinary browser security
settings. The launcher uses only explicit headless/profile arguments and
rejects security-disabling browser flags. Replace `--requests 32` with
absolute `--chrome`, `--node`, and
`--puppeteer` paths, and specify `--openssl /usr/bin/openssl`. Use the secure
cookie settings from the TLS rehearsal.

The script creates a temporary NSS profile trust store for the disposable
certificate and uses the existing `zulip.testserver:8880` allowlist in the
private namespace. The real Django password form and CSRF token issue the
signed session. Chrome checks the Secure and HttpOnly host cookie and uses
it without another login for three web reads in each nginx state. The
script compares the JSON and checks the upstream from the private routing
log. When Rust stops, the same session sees the standard `502` on each
route and then reads successfully after manual rollback.

This does not exercise SSO, actual ingress, real user accounts, production
browser assets or load. It never changes the user's Chrome profile or
system trust. The test browser, temporary credentials, database and proxy
are discarded after the rehearsal. For the combined evidence and the
remaining go/no-go checks, see the [three-pilot staging readiness guide](https://github.com/mlkmhd/zulip-gold/blob/main/rust-backend/STAGING_READINESS.md).

### Enable saved-snippet web creation

Configure [Django sessions](#read-alert-words-with-a-django-session) and the
[write settings and database grants](#enable-saved-snippet-creation) for
`zulip-http`. Set `ZULIP_RUST_WEB_POST_SCHEME` to the scheme browsers use
to reach this listener through the proxy. Use `https` for a TLS-terminating
proxy and `http` for local HTTP development. Use one public scheme per
listener and redirect HTTP to HTTPS at the proxy for a TLS deployment.

This route targets Zulip's cookie-based CSRF settings, the default
`X-CSRFToken` header, and same-origin requests. Keep POST on Django for
deployments that use cross-origin CSRF trust, a custom CSRF header,
session-backed CSRF, or a shared CSRF cookie domain. Rust checks the Django
session before comparing the CSRF cookie with the form or header token.
It requires a matching Origin when present and a same-host HTTPS Referer
when Origin is absent on HTTPS. The configured scheme controls this check.

Replace `saved-snippets-web-map.conf` with
`saved-snippets-web-write-map.conf` in the nginx HTTP context. Keep the
same verified host and port and the same `saved-snippets-web-routes.conf`
include. Run `nginx -t` and reload. This map selects the collection route.
To return only POST to Django, restore the read-only map and
reload. nginx returns its JSON upstream error if Rust is unavailable.

With the development proxy, add `--rust-saved-snippets-web-writes` to
`--rust-http-port 9997`. Use `--rust-saved-snippets-web` for web reads.
Remove the write flag to return POST to Django.

Compare session and CSRF handling, the committed rows, and the
owner-only notification with the dedicated RabbitMQ test vhost.

```sh
ZULIP_RUST_HTTP_BIN="$PWD/rust-backend/target/debug/zulip-http" \
    ZULIP_RUST_ACTIVITY_TEST_VHOST=zulip-rust-test-alert-words \
    ./tools/test-backend zerver.tests.test_saved_snippets.SavedSnippetWriteHTTPTest.test_saved_snippet_web_post_http_and_event_parity
```

### Enable saved-snippet web editing

Use the [web creation settings](#enable-saved-snippet-web-creation),
including `ZULIP_RUST_WEB_POST_SCHEME`, and grant the Rust database role
`UPDATE` on `zulip.zerver_savedsnippet`. For
`PATCH /json/saved_snippets/{id}`, Rust checks the Django session and
compares the CSRF cookie with the `X-CSRFToken` header before applying
the quota, recording activity, or updating the snippet. Django's PATCH
contract uses the header token. A committed edit publishes the full
snippet to the owner through Tornado.

In nginx staging, include `saved-snippet-web-edit-map.conf` in the HTTP
context and install `saved-snippet-web-edit-routes.conf` in
`zulip-include/app.d/`. Use the verified hostname and port, run
`nginx -t`, and reload. The edit map selects PATCH on the numeric detail
path. Django serves OPTIONS and POST method overrides on that path. An
unavailable Rust listener returns nginx's JSON upstream error. To return
all web detail methods to Django, remove the detail routes include and
reload.

In the development proxy, use
`--rust-http-port 9997 --rust-saved-snippets-web-edits`. Remove the edit
flag to return web PATCH to Django.

```sh
ZULIP_RUST_HTTP_BIN="$PWD/rust-backend/target/debug/zulip-http" \
    ZULIP_RUST_ACTIVITY_TEST_VHOST=zulip-rust-test-alert-words \
    ./tools/test-backend zerver.tests.test_saved_snippets.SavedSnippetWriteHTTPTest.test_saved_snippet_web_patch_http_and_event_parity
```

### Enable saved-snippet web deletion

Use the [web creation settings](#enable-saved-snippet-web-creation) and
grant the Rust database role `DELETE` on `zulip.zerver_savedsnippet`.
`DELETE /json/saved_snippets/{id}` requires a Django session and the
`X-CSRFToken` header. After removing the owner's row, Rust publishes the
deleted ID to the owner's Tornado queue. The creation audit entry is
retained. A repeated deletion returns `404`.

For nginx staging, replace `saved-snippet-web-edit-map.conf` with
`saved-snippet-web-delete-map.conf` and retain the detail routes include.
The new map selects PATCH and DELETE for the verified host and port. Run
`nginx -t` and reload. Restore the edit map and reload to return DELETE
to Django while keeping PATCH on Rust.

In the development proxy, use
`--rust-http-port 9997 --rust-saved-snippets-web-deletes`. Remove the
delete flag to return DELETE to Django.

```sh
ZULIP_RUST_HTTP_BIN="$PWD/rust-backend/target/debug/zulip-http" \
    ZULIP_RUST_ACTIVITY_TEST_VHOST=zulip-rust-test-alert-words \
    ./tools/test-backend zerver.tests.test_saved_snippets.SavedSnippetWriteHTTPTest.test_saved_snippet_web_delete_http_and_event_parity
```

## Stage alert-word reads in nginx

Start `zulip-http` on `127.0.0.1:9997` with PostgreSQL, session settings, and
the staging Redis and RabbitMQ settings. Use the snippets under
`rust-backend/staging/nginx/` in the staging instance:

1. Include `alert-words-map.conf` in nginx's HTTP context. The sample allows
   `zulip.testserver` with or without port `8880`. Replace this with the exact
   staging host and port after confirming that Django and Rust resolve it to
   the same organization.
2. Place `alert-words-health.conf` in the staging `zulip-include/app.d/`
   directory. Validate and reload nginx, then probe
   `GET /health/rust-alert-words` from loopback. Expect `200` with
   `{"ready":true}` before enabling the routes. The probe checks session
   configuration, reads the relevant PostgreSQL tables, pings Redis when
   configured, and checks the RabbitMQ connection and channel when configured.
   `503` indicates a running but unready service. Django's `/health` remains
   available separately.
3. Place `alert-words-routes.conf` in the same `app.d/` directory. Run
   `nginx -t` and reload the staging instance. The two alert-word routes
   send `GET` and `HEAD` to Rust for the allowed host. Every other method
   follows the existing Django uWSGI route.

To roll back, remove `alert-words-routes.conf` from the staging `app.d/`
directory, validate the configuration, and reload nginx. The readiness probe
can stay installed during rollback. An upstream failure uses the existing
API error response and requires an explicit routing rollback. This avoids
replaying a read that may already have updated quota or activity.

The smoke test above also runs against nginx with
`ZULIP_RUST_PROXY_PORT=8880`. Use `ZULIP_RUST_PROXY_EXPECT_RUST=1` with the
routing include installed, then `0` after removing it and reloading. During
testing, use a disposable Django database and dedicated dependency instances
when exercising outages.

### Stage alert-word deletion in nginx

Start Rust with the [alert-word DELETE settings](#delete-alert-words-through-rust)
and verify readiness. Keep the health and route includes from the read setup.
Replace `alert-words-map.conf` with `alert-words-delete-map.conf` in nginx's HTTP
context, using the same verified host and port. Run `nginx -t` and reload.
The replacement map also routes physical DELETE to Rust on both alert-word
paths. POST and OPTIONS follow the Django route. A Rust upstream failure uses
the API error response.

To restore only DELETE to Django, reinstall `alert-words-map.conf` in place of
the replacement, run `nginx -t`, and reload. To remove all alert-word routing,
remove `alert-words-routes.conf` and reload after validation.

### Stage alert-word POST in nginx

Start Rust with [alert-word POST enabled](#add-alert-words-through-rust).
Replace `alert-words-delete-map.conf` with `alert-words-write-map.conf` using
the same verified host and port. Validate with `nginx -t` and reload. The map
sends `GET`, `HEAD`, `DELETE`, and physical POST to Rust. `OPTIONS` continues
through Django. Reinstall the delete map and reload to roll back POST while
still serving reads and physical DELETE through Rust.

## Migration sequence

1. Port backend logic that does not depend on services. For each component,
   compare Rust and Python on the same inputs and rerun its existing Zulip
   integration tests against both paths.
2. Move whole API operations to Rust and replay the same HTTP requests against
   both servers using equivalent database snapshots. Compare responses,
   database writes, and emitted events. Keep API paths and behavior stable so
   existing clients and tests continue to work while routes move.
3. Move long polling, background workers, and integrations. Verify event
   ordering, retries, and cross-organization isolation before switching traffic.
4. Replace the Python deployment tooling, management commands, and test runner.
   Preserve both fresh installs and upgrades from supported releases: verify the
   Rust migration runner against the schemas and data produced by Django's
   historical migrations before retiring them. Remove each Python reference
   only after the equivalent Rust path is in place and its expected results
   are recorded in tests that run without Python.

## Parse Markdown headings through Rust

Rebuild and install the Python extension, then set
`ZULIP_RUST_MARKDOWN_HEADINGS=1` in Django processes to parse hash headings
through Rust. The parser returns the heading level, trimmed text, and the
surrounding blocks. Django constructs the elements and runs inline rendering.
Python handles strings containing lone surrogates. Unset the flag and restart
the processes to roll back independently of the other Markdown flags.

Run the same collections with the flag unset and set:

```bash
./tools/test-backend --parallel 1 zerver.tests.test_markdown_headings \
    zerver.tests.test_markdown zerver.tests.test_reminders
```

This bridge preserves the existing whitespace, escaped hash, closing hash,
and loose list continuation rules. It does not implement a standalone
Markdown renderer or route scheduled writes to the Rust HTTP listener.

## Parse Markdown horizontal rules and paragraphs through Rust

Rebuild and install the Python extension, then enable either flag in
Django processes:

- `ZULIP_RUST_MARKDOWN_HORIZONTAL_RULES=1` recognizes horizontal rules
  and splits the surrounding blocks, preserving the Python-Markdown
  marker count, indentation, and ASCII spacing rules.
- `ZULIP_RUST_MARKDOWN_PARAGRAPHS=1` drops blank blocks and prepares
  paragraph text, including text and sibling tails in tight lists.

Django constructs the elements and runs inline rendering. Both bridges
preserve Python whitespace semantics and delegate lone surrogates to Python.
Unset either flag and restart the processes to roll back that bridge
independently. The flags do not enable standalone scheduled message writes.

Run the same collections with both flags unset and set, then repeat the
first two collections with only one flag enabled at a time:

```bash
./tools/test-backend --parallel 1 zerver.tests.test_markdown_horizontal_rules \
    zerver.tests.test_markdown_paragraphs zerver.tests.test_markdown \
    zerver.tests.test_reminders
```

## Parse Markdown blockquotes and lists through Rust

Rebuild and install the Python extension, then enable any of these independent
flags in Django processes:

- `ZULIP_RUST_MARKDOWN_BLOCKQUOTES=1` locates blockquote boundaries and removes
  quote markers. It preserves empty quote detection, lazy continuations,
  nested quotes, separate quote blocks, and the existing recursion guard.
  Mention silencing still has its own `ZULIP_RUST_MARKDOWN_QUOTE_MENTIONS` flag.
- `ZULIP_RUST_MARKDOWN_LIST_BLOCKS=1` recognizes ordered and unordered lists
  and splits blocks into items, preserving start numbers and nested item
  grouping. This is separate from the `ZULIP_RUST_MARKDOWN_LISTS` preprocessor.
  Decimal digits added after Unicode 13.0 delegate the block to Python.
- `ZULIP_RUST_MARKDOWN_LIST_INDENT=1` calculates the indentation level and
  selects the parent along the last-child path, then removes complete
  two-space indentation while preserving dedented lines.

All three flags default to disabled. Strings containing lone surrogates use
Python. Negative detab levels also use Python. Django retains tree traversal,
element construction, recursive parsing, inline rendering, and serialization.
Unset any flag and restart the processes to roll back independently. These
bridges do not enable standalone scheduled message writes.

Run these collections with the flags unset and set, then repeat the fixture
and targeted rendering tests in all eight flag combinations:

```bash
./tools/test-backend --parallel 1 zerver.tests.test_markdown_blockquotes \
    zerver.tests.test_markdown_list_blocks zerver.tests.test_markdown_list_indent \
    zerver.tests.test_markdown zerver.tests.test_reminders
```

## Parse Markdown inline code through Rust

Rebuild and install the Python extension, then set
`ZULIP_RUST_MARKDOWN_INLINE_CODE=1` in Django processes. Rust finds backtick
spans and escaped backslash pairs, preserves Python character offsets and
capture groups, and escapes code text without trimming its whitespace.
The adapter implements the match methods used by Python-Markdown. Django
constructs code elements and continues the remaining inline/tree rendering.

The flag defaults to disabled. Lone surrogates, positions outside the Rust
integer range, and custom backtick patterns use Python. Unset the flag and
restart the processes to roll back independently of the block parser flags.
This bridge does not enable standalone scheduled message writes.

Run the same collections with the flag unset and set:

```bash
./tools/test-backend --parallel 1 zerver.tests.test_markdown_inline_code \
    zerver.tests.test_markdown zerver.tests.test_scheduled_messages \
    zerver.tests.test_reminders
```

## Plan Markdown indented code blocks through Rust

Rebuild and install the Python extension, then set
`ZULIP_RUST_MARKDOWN_CODE_BLOCKS=1` in Django processes. Rust removes the
configured indentation, splits off dedented text, escapes code, merges
adjacent code blocks, and restores blank lines after code siblings.
Django constructs elements and preserves `AtomicString` text. The email
gateway continues to omit the indented code processor.

The flag defaults to disabled. Lone surrogates and unsupported indentation
values delegate to Python. Unset the flag and restart the processes to roll
back independently of inline code and the other block parser bridges.
This bridge does not enable standalone scheduled message writes.

Run the same collections with the flag unset and set, then repeat both new
code collections with only one code flag enabled at a time:

```bash
./tools/test-backend --parallel 1 zerver.tests.test_markdown_code_blocks \
    zerver.tests.test_markdown_inline_code zerver.tests.test_markdown \
    zerver.tests.test_reminders
```

## Parse Markdown tables through Rust

Rebuild and install the Python extension, then set
`ZULIP_RUST_MARKDOWN_TABLES=1` in Django processes. Rust validates table
headers and separators, tracks border flags, and splits rows while
preserving escaped pipes and the table parser's backtick pairing rules.
Django retains table element construction, alignment, and inline rendering.

The flag defaults to disabled. Lone surrogates delegate to Python. Unset
the flag and restart the processes to roll back independently of inline
code and indented code blocks. This bridge does not enable standalone
scheduled message writes.

Run the same collections with the flag unset and set:

```bash
./tools/test-backend --parallel 1 zerver.tests.test_markdown_tables \
    zerver.tests.test_markdown zerver.tests.test_scheduled_messages \
    zerver.tests.test_reminders
```

## Parse Markdown text emphasis through Rust

Rebuild and install the Python extension, then set
`ZULIP_RUST_MARKDOWN_EMPHASIS=1` in Django processes to parse bold, italic,
combined bold/italic, and strikethrough markers in Rust. The bridge preserves
Python's capture groups, Unicode whitespace rules, marker boundaries, and
existing processor priorities. Django still builds the elements, renders
nested inline content, and escapes and serializes the result. Strings with
lone surrogates use the Python regular expression.

The flag defaults to disabled and is independent of the other Markdown
bridges. Unset it and restart the processes to roll back. This bridge does
not enable standalone scheduled message writes.

Run these collections with the flag unset and set, and repeat with the other
Markdown bridges enabled to check the independent rollback:

```bash
./tools/test-backend --parallel 1 zerver.tests.test_markdown_emphasis \
    zerver.tests.test_markdown zerver.tests.test_scheduled_messages \
    zerver.tests.test_reminders
```

## Build Markdown channel link fields through Rust

Rebuild and install the Python extension, then set
`ZULIP_RUST_MARKDOWN_CHANNEL_SPANS=1` in Django processes to build URLs,
attributes, and display text for channel, topic, and message links in Rust.
Channel visibility, empty-topic-only channel policy, and topic anchor lookup
stay in Django. Empty-topic labels and child elements, atomic text and tails,
HTML escaping, and serialization stay in the existing Python rendering path.
The bridge preserves message ID strings, including leading zeroes.

The flag defaults to disabled and is independent of the channel reference
scanner, topic anchor lookup, and URL fragment bridges. Lone surrogates and
identifiers outside the supported integer range use the Python builder.
Unset the flag and restart the processes to roll back. This bridge does not
enable standalone scheduled message writes.

Run these collections with the flag unset and set, then test independent
rollback with `ZULIP_RUST_MARKDOWN_EMPHASIS` enabled and disabled:

```bash
./tools/test-backend --parallel 1 zerver.tests.test_markdown_channel_links \
    zerver.tests.test_markdown_emphasis zerver.tests.test_markdown \
    zerver.tests.test_scheduled_messages zerver.tests.test_reminders
```

## Plan Markdown table layout through Rust

Rebuild and install the Python extension, then set
`ZULIP_RUST_MARKDOWN_TABLE_LAYOUT=1` in Django processes to compute column
alignment, trim cell spaces, and pad or truncate table rows in Rust. The
planner reuses the Rust table splitter and preserves code spans and escaped
pipes. A table without body rows still produces the reference's empty row
without alignment attributes; a supplied empty row retains column alignment.
Only ASCII spaces are trimmed. Django still creates elements, processes inline
content, escapes HTML, and serializes the table.

The flag defaults to disabled and is independent of
`ZULIP_RUST_MARKDOWN_TABLES`, which selects recognition and individual row
splitting. Strings with lone surrogates use the Python table processor before
blocks or elements are changed. Unset the flag and restart Django processes
to roll back. This bridge does not enable standalone scheduled message writes.

Run these collections with both table flags disabled and enabled, then with
only one enabled at a time:

```bash
./tools/test-backend --parallel 1 zerver.tests.test_markdown_tables \
    zerver.tests.test_markdown zerver.tests.test_scheduled_messages \
    zerver.tests.test_reminders
```

## Plan Markdown list execution through Rust

Rebuild and install the Python extension, then set
`ZULIP_RUST_MARKDOWN_LIST_LAYOUT=1` in Django processes to choose a list's
parent, continuation of a matching sibling, first loose item, nested item
actions, and ordered start attribute in Rust. The planner reuses the Rust
list splitter and preserves start strings, including Persian digits and
leading zeroes. It also decides when previous text and child tails become
paragraphs, using Python's whitespace rules for trimming the tail. Django
preserves atomic text, creates elements, recursively parses items, and updates
the parser state in the existing order.

The flag defaults to disabled. It is independent of the list block parser,
indentation, and preprocessing flags. Lone surrogates, Unicode decimal digits
outside the parser's supported version, and nonstandard processor settings
use the Python runner before any mutation. Invalid list blocks retain the
reference's errors and block consumption. Unset the flag and restart Django
processes to roll back. This bridge does not enable standalone rendering or
scheduled message writes.

Run these collections with the flag disabled and enabled, then repeat with the
list block and indentation flags independently enabled and disabled:

```bash
./tools/test-backend --parallel 1 zerver.tests.test_markdown_list_layout \
    zerver.tests.test_markdown_list_blocks zerver.tests.test_markdown_list_indent \
    zerver.tests.test_markdown zerver.tests.test_scheduled_messages \
    zerver.tests.test_reminders
```

## Plan Markdown list indentation through Rust

Rebuild and install the Python extension, then set
`ZULIP_RUST_MARKDOWN_LIST_INDENT_LAYOUT=1` in Django processes to choose the
parent and parsing method for indented list blocks. Rust finds the matching
list depth, removes complete two-space indentation, and decides whether an
existing item's text needs a paragraph. Django preserves atomic text, mutates
the tree, recursively parses the block, and updates the `detabbed` state in
the reference order, including when recursive parsing raises an error.

The flag defaults to disabled and is independent of list execution, list
splitting, and indentation helper flags. Unsupported processor configuration
and lone surrogates in the block or tree tags use Python before any mutation.
Unset the flag and restart Django processes to roll back. This bridge does
not enable standalone rendering or scheduled message writes.

Run these collections with the flag disabled and enabled, then with each
combination of the list execution and indentation helper flags:

```bash
./tools/test-backend --parallel 1 zerver.tests.test_markdown_list_indent_layout \
    zerver.tests.test_markdown_list_layout zerver.tests.test_markdown_list_indent \
    zerver.tests.test_markdown zerver.tests.test_scheduled_messages \
    zerver.tests.test_reminders
```

## Serialize Markdown HTML through Rust

Rebuild and install the Python extension, then set
`ZULIP_RUST_MARKDOWN_SERIALIZATION=1` in Django processes to serialize the
Markdown element tree in Rust. The serializer preserves attribute ordering,
HTML boolean attributes, entity spelling (including unrecognized names),
comments, processing instructions, tagless containers, raw script/style text,
empty elements, and escaped tails. HTML attribute newlines remain literal.
The empty-element set comes from the running Python version, retaining its
version-specific treatment of tags such as `source`.
Element construction, inline processing, HTML stash restoration, and other
postprocessors still run in Python. This is serialization, not sanitization.

The flag defaults to disabled and is independent of every other Markdown
bridge. Qualified names, custom element/string classes, invalid Unicode,
nonstring values, and trees deeper than 100 levels use the Python serializer,
preserving its results and errors without mutating the tree. XHTML and other
Markdown instances retain their existing serializers. Unset the flag and
restart Django processes to roll back. This bridge does not enable standalone
rendering or scheduled message writes.

Run these collections with the flag disabled and enabled, then repeat with
the other Markdown bridges enabled to check independent rollback:

```bash
./tools/test-backend --parallel 1 zerver.tests.test_markdown_serialization \
    zerver.tests.test_markdown zerver.tests.test_scheduled_messages \
    zerver.tests.test_reminders
```

## Restore Markdown HTML placeholders through Rust

Rebuild and install the Python extension, then set
`ZULIP_RUST_MARKDOWN_POSTPROCESSING=1` in Django processes to recursively
restore stashed HTML and replace ampersand placeholders in Rust. This stage
restores rendered code, math, and entities after tree serialization. It
preserves paragraph-wrapper removal, nested replacement order, leading-zero
indices, and unmatched placeholders. Python still produces the stashed HTML
and classifies block-level tags using the current Markdown configuration.
The bridge does not change HTML sanitization or the order of postprocessors.

The flag defaults to disabled and is independent of serialization and other
Markdown bridges. Custom callbacks, custom objects, inconsistent stash
counters, lone surrogates, and unusually long indices use Python. Cycles,
deep recursion, and excessive expansion also use the reference processor;
partial native output is discarded, and the stash is never mutated. Python's
configured integer-string limit and existing exceptions remain in effect.
Unset the flag and restart Django processes to roll back. This bridge does
not enable standalone rendering or scheduled message writes.

Run these collections with the flag disabled and enabled, then with each
combination of serialization and postprocessing:

```bash
./tools/test-backend --parallel 1 zerver.tests.test_markdown_postprocessing \
    zerver.tests.test_markdown_serialization zerver.tests.test_markdown \
    zerver.tests.test_scheduled_messages zerver.tests.test_reminders
```

## Restore escaped Markdown characters through Rust

Rebuild and install the Python extension, then set
`ZULIP_RUST_MARKDOWN_UNESCAPE=1` in Django processes to restore numeric
character placeholders in Rust. The existing tree processor still visits
elements in order, skips code-element text, and updates tails and attributes.
Atomic code text remains atomic; restored text follows the reference's string
types. An invalid later attribute retains the same earlier tree mutations.

The flag defaults to disabled and is independent of serialization,
postprocessing, and the other Markdown bridges. Non-ASCII placeholder
candidates use Python's Unicode digit rules; ordinary Unicode text stays in
Rust. Custom callbacks and patterns, lone surrogates, surrogate results,
out-of-range code points, and long integer strings use the reference method,
including its configured integer-string limit and errors. Replacement is a
single pass: newly formed placeholders are not expanded again.

Unset the flag and restart Django processes to roll back. This bridge does
not enable standalone rendering or scheduled message writes. Run these
collections with the flag disabled and enabled, then with each combination
of serialization and postprocessing:

```bash
./tools/test-backend --parallel 1 zerver.tests.test_markdown_unescape \
    zerver.tests.test_markdown_postprocessing zerver.tests.test_markdown_serialization \
    zerver.tests.test_markdown zerver.tests.test_scheduled_messages \
    zerver.tests.test_reminders
```

## Prettify Markdown trees through Rust

Rebuild and install the Python extension, then set
`ZULIP_RUST_MARKDOWN_PRETTIFY=1` in Django processes to plan block newlines,
line-break tails, and trailing code whitespace in Rust. Python applies the
changes to the existing elements. The three passes preserve their reference
order, Python whitespace rules, and atomic code text. Unchanged text retains
its original type. Block classification uses Python's Unicode lowercase rules
and the configured block-element list.

The flag defaults to disabled and is independent of the other Markdown
bridges. Custom callbacks, unusual element or string types, shared nodes,
surrogates, and trees deeper than 100 levels use the reference processor before
any tree mutation. Errors in that path retain the original partial mutations.
Unset the flag and restart Django processes to roll back. This does not enable
standalone rendering or scheduled message writes.

Run these collections with the flag disabled and enabled, including independent
combinations with serialization and character restoration:

```bash
./tools/test-backend --parallel 1 zerver.tests.test_markdown_prettify \
    zerver.tests.test_markdown_unescape zerver.tests.test_markdown_serialization \
    zerver.tests.test_markdown zerver.tests.test_scheduled_messages \
    zerver.tests.test_reminders
```

## Resolve Markdown inline placeholders through Rust

On Ubuntu 24.04 x86-64, install a Python extension with the inline stash
contract. Rust scans inline
placeholders and selects the text consumed after each accepted or rejected
identifier. Python looks up each identifier in the live stash and performs the
existing recursive element updates. This stash contains inline elements and
strings; it is separate from the raw HTML stash used by postprocessing.

The scanner preserves leading-zero identifiers, unknown placeholders, the
reference's search beyond malformed prefixes, Unicode text, and atomic trailing
text. Stash lookups remain interleaved with callbacks, so recursive mutations
and exceptions retain their original order. Custom search or element-processing methods, custom patterns or string
classes, and surrogates use the reference processor.

This stage is independent of prettification, serialization, and the other
bridges. Set `ZULIP_RUST_MARKDOWN_INLINE_STASH=0` and restart Django processes to
use the Python reference. Inline pattern matching, tree construction, highlighting, and the
other rendering callbacks still require Python. Run these collections in both
flag modes and with independent combinations of prettification and restoration:

```bash
./tools/test-backend --parallel 1 zerver.tests.test_markdown_inline_stash \
    zerver.tests.test_markdown_prettify zerver.tests.test_markdown_unescape \
    zerver.tests.test_markdown zerver.tests.test_scheduled_messages \
    zerver.tests.test_reminders
```

## Dispatch inline Markdown patterns through Rust

A compatible extension on Ubuntu 24.04 x86-64 runs the inline pattern
dispatch loop in Rust. Use `ZULIP_RUST_MARKDOWN_INLINE_PATTERNS=0` and restart
Django processes to use the Python reference for this stage independently of
`ZULIP_RUST_MARKDOWN_INLINE_STASH`.

The loop retains the initial registry length, looks up each pattern in the
live registry, and retries a matched pattern at the returned search position.
Recursive calls from the Python pattern handlers use the same Rust dispatcher.
`AtomicString` inputs remain untouched; unusual starting indices use the Python
reference. Text, including lone surrogates, remains a Python object without
UTF-8 conversion. Callback exceptions propagate with their existing partial
stash and tree mutations.

Without the separate match-application flag below, regex matching,
`handleMatch`, ancestor exclusions, placeholder creation, and tree mutation
still use Python. This is an incremental migration of control flow, not a
native AST or independent renderer, and does not establish a speedup.

After installing the wheel, run the regression tests in all four combinations
of the two flags:

```bash
ZULIP_RUST_MARKDOWN_INLINE_PATTERNS=1 ZULIP_RUST_MARKDOWN_INLINE_STASH=1 \
    ./tools/test-backend zerver.tests.test_markdown_inline_patterns \
    zerver.tests.test_markdown_inline_stash zerver.tests.test_markdown
```

## Apply inline Markdown matches through Rust

With a compatible extension on Ubuntu 24.04 x86-64, new-style inline match
application runs in Rust. Set `ZULIP_RUST_MARKDOWN_INLINE_APPLY=0` and restart
to use the Python reference independently of inline dispatch and stash
scanning. Legacy `Pattern` instances retain the Python implementation.

Rust checks ancestor exclusions, iterates the existing compiled Python regex,
handles rejected matches, and recursively updates node text and tails before
stashing the result. Text and slice bounds stay Python objects, preserving
Unicode, lone surrogates, string subclasses, and Python indexing errors.
Child traversal uses a snapshot while callbacks and stash lookups remain live.
Exceptions preserve earlier mutations, including an ancestor pushed before a
failed recursive callback and a node stashed before an invalid output slice.

Regex engines, pattern handlers, placeholder creation, and the elements
themselves still require Python. This does not supply a native AST, retire
Python modules, change sanitization, or establish a performance improvement.
Run these tests in all eight independent flag combinations:

```bash
ZULIP_RUST_MARKDOWN_INLINE_APPLY=1 ZULIP_RUST_MARKDOWN_INLINE_PATTERNS=1 \
    ZULIP_RUST_MARKDOWN_INLINE_STASH=1 ./tools/test-backend --parallel 1 \
    zerver.tests.test_markdown_inline_apply \
    zerver.tests.test_markdown_inline_patterns \
    zerver.tests.test_markdown_inline_stash zerver.tests.test_markdown
```

## Traverse inline Markdown trees through Rust

With a compatible extension on Ubuntu 24.04 x86-64, `InlineProcessor.run`
runs in Rust. Set `ZULIP_RUST_MARKDOWN_INLINE_TREE=0` and restart to use the
Python reference independently of pattern dispatch, match application, and
stash scanning.

The runner resets the stash, copies supplied ancestors, builds the initial
parent map, and processes the live child iterator and pending insertion queue.
It retains the distinct handling of text and tails, `AtomicString` values,
and callbacks selected before recursive processing. Updates to the parent map
and ancestors remain visible to later callbacks. Exceptions leave the same
partial text, tail, parent-map, and stash changes as the reference runner.

Elements, regexes, handlers, ancestor reconstruction, and recursive placeholder
resolution still use Python. This transfers traversal control without creating
a native AST or independent renderer. It does not establish a speedup. Run the
following collections in all sixteen combinations of the four inline flags:

```bash
ZULIP_RUST_MARKDOWN_INLINE_TREE=1 ZULIP_RUST_MARKDOWN_INLINE_APPLY=1 \
    ZULIP_RUST_MARKDOWN_INLINE_PATTERNS=1 ZULIP_RUST_MARKDOWN_INLINE_STASH=1 \
    ./tools/test-backend --parallel 1 zerver.tests.test_markdown_inline_tree \
    zerver.tests.test_markdown_inline_apply \
    zerver.tests.test_markdown_inline_patterns \
    zerver.tests.test_markdown_inline_stash zerver.tests.test_markdown
```

## Run the coordinated inline Markdown engine

Set `ZULIP_RUST_MARKDOWN_INLINE_ENGINE=1` after rebuilding the Python
extension, then restart Django processes. This default-off flag selects one
runtime for inline traversal, pattern dispatch, match application, ancestor
reconstruction, placeholder creation, and recursive placeholder restoration.
Default internal methods call each other directly in Rust, rather than
returning through the individual Python bridge wrappers.

Each callback is still selected at its original point in execution. Only a
bound method belonging to the current processor and matching the original
implementation uses native dispatch. Overrides and callbacks replaced during
rendering stay live, including custom placeholder search, stash access, and
legacy patterns. The runtime preserves Python strings and Element identities;
surrogates, `AtomicString`, shared stashed nodes, text/tail insertion order,
and partial changes before callback errors retain the reference behavior.
After 64 nested native calls, execution delegates to the selected Python
method so Python can enforce its recursion limit without exhausting the native
stack. Exact recursion-limit depth and traceback frames are not preserved.

Unset the engine flag and restart Django to restore the four independently
selected inline bridges. The engine flag does not change their settings.
Regex matching, handlers, Elements, and the surrounding rendering pipeline
still require Python. This is a coordinated migration of execution, not native
tree ownership, an independent renderer, or evidence of a speedup.

Run these tests with the engine alone, with it disabled, and with all 32
combinations of the five inline flags. The profile test requires the default
traversal and mutation methods to execute without entering their Python
implementations.

```bash
ZULIP_RUST_MARKDOWN_INLINE_ENGINE=1 ./tools/test-backend --parallel 1 \
    zerver.tests.test_markdown_inline_engine \
    zerver.tests.test_markdown_inline_tree \
    zerver.tests.test_markdown_inline_apply \
    zerver.tests.test_markdown_inline_patterns \
    zerver.tests.test_markdown_inline_stash zerver.tests.test_markdown \
    zerver.tests.test_scheduled_messages zerver.tests.test_reminders
```

## Run the native inline Markdown planner

Set `ZULIP_RUST_MARKDOWN_NATIVE_INLINE=1` after installing a fresh Python
extension wheel, then restart Django processes. This default-off flag runs a
native tree, text, and placeholder planner for the built-in backtick, emphasis,
strike-through, newline, named-emoji, emoticon, Unicode emoji, and supported
explicit link patterns. Named emoji uses the
current catalog and active realm overrides, including overrides of Unicode
names and `:zulip:`. Unknown names remain text. It preserves the existing Element
objects and their attributes when applying the completed plan.

Rust constructs ordered attributes and atomic display text for new emoji
nodes. The host continues to serialize and escape attributes. Non-ASCII
characters encountered in a colon-name candidate delegate the entire run;
this includes the catalog's non-ASCII aliases. This avoids depending on a
different Unicode word-character database from the running Python version.
Custom emoji helpers, renderer configuration, or catalog values also delegate
before mutation. Catalogs are read on every run, so edits and deactivations
remain visible; their validation and transfer have a cost even for plain text.
This extension does not establish a rendering speedup.

Emoticons use the renderer's current ordered conversions and the sender's
`translate_emoticons` setting. Only the existing ASCII terminal characters
form boundaries; Unicode whitespace is not interchangeable with a space.
Translation inside code remains protected, and emoticons use Unicode emoji
even when a realm emoji overrides the translated name. Custom conversion
keys, replacement escapes, helpers, or unsupported target names delegate
the whole run before mutation.

Unicode emoji uses the reference renderer's emoji grammar, including skin
tones, regional pairs, tag sequences, variation selectors, and ZWJ sequences.
Text-presentation characters remain text unless qualified, and unknown
clusters remain intact. The current codepoint-to-name catalog supplies the
display text. The property tables are generated from Python `regex` version
`2026.9.29`; other versions delegate before mutation. Custom matching patterns,
normalization helpers, or catalog values also delegate. Regenerate or verify
the tables in the provisioned environment without fetching Unicode data:

```bash
python rust-backend/tools/generate_markdown_emoji_data.py --check
```

After updating the reference regex dependency, run the command without
`--check`, review the generated property changes, and repeat the complete
state comparison below before enabling this path.

Before changing the tree, the planner checks the processor, pattern registry,
regular expressions, callbacks, string types, and input depth. Other syntax,
custom handlers, and unsupported input use the existing inline engine or
Python path. Unsupported syntax found after an earlier supported match also
uses that fallback before mutating the tree. The Python renderer remains the
default and the reference for output and metadata.

Run the native planner tests with the flag both off and on, and with the
coordinated inline engine flag on to check fallback between the two paths:

```bash
ZULIP_RUST_MARKDOWN_NATIVE_INLINE=1 ./tools/test-backend --parallel 1 \
    zerver.tests.test_markdown_native_inline zerver.tests.test_markdown \
    zerver.tests.test_markdown_inline_engine
```

### Use the planner from Rust

The `native-markdown` Cargo feature exposes the same planner as
`_zulip_backend::markdown_native_inline`, without linking Python. Both the
`python` and `http` features include it. Callers supply an indexed graph,
ordered patterns, ancestor names, and a guard for unsupported handlers.
`Node.attributes` vector retains attribute order. A named-emoji pattern uses
kind `8` and a `NamedEmoji` catalog with Unicode codepoints and active realm
source URLs; other patterns use `emoji: None`. Kind `9` uses an `Emoticons`
catalog of ordered literal conversions and Unicode names; `emoticons: None`
disables translation. Kind `10` uses `unicode_emoji: Some(UnicodeEmoji { ... })`
with the reference regex version and codepoint-to-name catalog. The type and
`REGEX_VERSION` constant are in `markdown_unicode_emoji`. The guard must have no side
effects on the host renderer and accept only handlers
that would leave both text and renderer state unchanged. A rejected plan
returns `None`; callers must retain their original tree until the entire plan
succeeds. The returned
graph includes temporary and detached stash nodes, so its vector order is
not an HTML serialization order. This interface does not yet provide a
standalone Markdown renderer or migrate another HTTP operation.

Kind `11` uses `links: Some(markdown_links::Policy { ... })` with the live
allowed schemes, urllib authority schemes, file-link setting and optional
realm URL. Other patterns use `links: None`. URL policy rejection leaves the
candidate unconsumed so a later or nested valid link can still be found.

Run the public interface tests without Python or HTTP dependencies:

```bash
cargo test --locked --offline --manifest-path rust-backend/Cargo.toml \
    --no-default-features --features native-markdown
```

### Parse inline link and image syntax from Rust

The `native-markdown` feature also exposes `markdown_link_syntax::parse`
and `parse_image` for the shared link, image, and audio grammar. Pass the
input and the UTF-8 byte offset of its opening `[` or `!`. A successful
result contains ranges for the label, destination, and optional title,
and the byte offset immediately after the link. Nested brackets,
parentheses, angle destinations, Unicode whitespace, and the reference
parser's primary and secondary title quotes retain their existing rules.

`Ok(None)` means no complete match. `Err(ParseError::InvalidEnd)` requires
delegation to the reference handler: some unclosed title inputs cause
Python-Markdown to return a negative end index. Treating this error as a
missing link would change how the rest of the input is processed.

These ranges contain raw Markdown placeholders. `prepare_text` restores
the destination and title from a `TextStash` snapshot and normalizes them
in the reference parser's order. Snapshot element entries with their full
`itertext()` content, including descendant tails and excluding the root's
tail. Pass `None` when the inline treeprocessor is absent; an empty map
instead removes unknown placeholders. Substitution is one pass, preserves
exact identifier strings, and leaves numeric escape placeholders alone.
The destination is stripped after substitution. The title is stripped
before substitution, dequoted, then has each Python whitespace character
replaced by one space without collapsing runs. The label remains raw.
Invalid destination or title ranges return `None`.

The resulting destination is still untrusted. The caller must sanitize
the URL and apply realm-local rewriting before constructing an element.
Image and audio
callers also retain media selection and attachment checks. This is a
preparatory API for native rendering. The native link handler below uses it;
media handlers continue through their existing paths.

The differential compares the raw strings passed to the installed
Python-Markdown parser's unescape callback, along with labels and end
offsets. It records source, reference-module, and probe-binary hashes.
Run it in the provisioned environment using the Cargo-built probe:

```bash
cargo build --locked --offline --manifest-path rust-backend/Cargo.toml \
    --no-default-features --features native-markdown --example link_syntax
for mode in link image; do
    python rust-backend/tests/check_link_syntax_parity.py \
        --probe "${CARGO_TARGET_DIR:-rust-backend/target}/debug/examples/link_syntax" \
        --mode "$mode" --cases 100000 --exhaustive-depth 5 \
        --report "var/link-syntax-$mode-parity.json"
done
```

The text differential also compares the real `getLink` output with absent,
empty, and mixed text/element stashes. It covers restored quotes and
whitespace, nonrecursive replacements, unknown identifiers, nested element
text, and malformed links. It verifies destination/title text, raw labels,
and end offsets, rather than complete rendered HTML or metadata:

```bash
cargo build --locked --offline --manifest-path rust-backend/Cargo.toml \
    --no-default-features --features native-markdown --example link_text
python rust-backend/tests/check_link_text_parity.py \
    --probe "${CARGO_TARGET_DIR:-rust-backend/target}/debug/examples/link_text" \
    --cases 100000 --report var/link-text-parity.json
```

### Snapshot native inline stash text

`markdown_native_inline::snapshot_text_stash(&state.nodes, &state.stash)`
constructs the `TextStash` needed by `prepare_text` directly from the native
arena. Stash identifiers use the planner's decimal format (at least four
digits). Node entries concatenate text and descendant tails in document
order, excluding the stashed root's tail, as ElementTree's `itertext()`
does. Shared children contribute on every occurrence. Plain and atomic
text are copied verbatim; nested placeholders are left for the caller's
next unescape pass.

The snapshot borrows its input and returns `None` for invalid indices,
cycles, more than 100,000 traversal/stash visits, or more than 8 MiB of
combined output text. The pending traversal is bounded by the same work
budget, and deep trees do not use recursion. A caller must delegate its
whole plan on rejection. The native link handler uses this helper before
unescaping destinations; the snapshot itself does not sanitize them.

The differential requires native acceptance for every generated acyclic
arena, including shared children, and compares every stash value with
Python's actual ElementTree traversal. The report records source and
probe hashes. No third-party Python package is needed:

```bash
cargo build --manifest-path rust-backend/Cargo.toml --locked --offline \
    --no-default-features --features native-markdown --example stash_text
python rust-backend/tests/check_stash_text_parity.py \
    --probe "${CARGO_TARGET_DIR:-rust-backend/target}/debug/examples/stash_text" \
    --cases 100000 --seed 962823 --report var/stash-text-parity.json
```

### Render supported explicit links natively

On CPython 3.12, the existing `ZULIP_RUST_MARKDOWN_NATIVE_INLINE` flag also
runs explicit Markdown links inside the native arena. The handler joins the
raw parser, current stash snapshot, destination/title preparation, Zulip's
second unescape, URL policy and local rewriting. It preserves empty titles,
atomic labels, whitespace-only label replacement, attribute order and
message-reply sender/excerpt children. ElementTree still escapes and
serializes the completed tree.

`markdown_links::sanitize` and `prepare` are also available without Python
under `native-markdown`. `Ok(None)` rejects a candidate without consuming
it. `Err(Unsupported)` requires delegation of the entire plan before any
host mutation. Authorities with non-ASCII characters or square brackets
always delegate, retaining Python's Unicode normalization and bracketed IP
validation, including malformed-URL empty results. Unicode paths, queries,
fragments, labels and mail addresses remain supported. Invalid parser ends
and stash resource limits also delegate.
Candidate parsing shares an 8 MiB suffix-scan budget for the entire plan,
including failed openers; exhausting it delegates without changing the host
tree. This bounds repeated scans of inputs containing many unmatched `[`.

The adapter reads allowed schemes, urllib's `uses_netloc`, file policy and
realm URL on every run. Changed helpers, regexes or unsupported configuration
delegate before mutation. The registered inline processor must own the
stash; otherwise links remain guarded host handlers. Other Python versions
keep guarded host links while supported native formatting remains available.
No new flag or default activation is involved. Images, audio, automatic
links, attachment policy and preview metadata remain separate work.

Compare sanitizer and link preparation with the actual checked-in Python
helpers and installed Python-Markdown in the provisioned environment:

```bash
cargo build --locked --offline --manifest-path rust-backend/Cargo.toml \
    --no-default-features --features native-markdown --example links
python rust-backend/tests/check_links_parity.py \
    --probe "${CARGO_TARGET_DIR:-rust-backend/target}/debug/examples/links" \
    --cases 50000 --seed 962824 --report var/links-prepared-parity.json
```

This comparison varies file policy, allowed schemes and stash presence. It
checks URL text, label, title, reply children and byte end offsets, and
requires both native acceptance and delegation for fixed cases. Reports
record source, reference and real Cargo probe hashes. It does not replace
the complete-state comparison below or full rendering-result tests.

### Compare complete native and Python state

The state comparison tool also checks shared element identity, atomic text,
stash order, parent mappings, ancestor state, registry sorting, errors, and
the absence of changes before fallback. Use the provisioned environment
and an installed extension wheel, with all `ZULIP_RUST_*` flags unset:

```bash
python rust-backend/tests/check_native_inline_parity.py \
    --cases 20000 --seed 962817 --report var/native-inline-parity.json
```

Add `--unicode-scalars` to compare all 1,112,064 Unicode scalar values in
isolated Unicode-handler batches, each requiring native acceptance. The
ordinary cases also exercise complete registries, malformed clusters, and
enabled/disabled emoticon translation.

The report records accepted and delegated cases separately, source and
extension hashes, and complete failing inputs and states. Fixed cases require
both native acceptance and fallback, so an extension delegating every input
cannot pass. Generated placeholder inputs use absent or malformed keys;
arbitrary valid keys can create self-referential state in the Python reference.

## Prepare uploaded images and attachment effects natively

With `native-markdown`, `markdown_media::prepare_image` combines the shared
image parser, stash restoration, URL sanitizer, local rewriting, authorized
preview lookup and ordered placeholder-image attributes without Python.
`ImageOutcome` keeps a rejected image distinct from an unsupported plan, and
returns the attachment path to append even when media policy rejects display.
Commit this pending effect in candidate order, preserving duplicates. Set
`has_image` only when an image is returned; preserve existing rendering metadata.
Values are unescaped ElementTree attributes, never ready-to-insert HTML.

Preview keys use the entire raw `/user_uploads/` suffix, including query and
fragment. Attachment paths instead follow `urlsplit(urljoin("/", src))`, including
relative dot-segment resolution, semicolon parameters, Unicode and empty paths.
Absolute local links rewritten to `user_uploads/…` can record an attachment while
failing the image rule's leading-slash requirement. Missing and empty preview
snapshots are separate inputs. Dimensions use decimal strings to preserve
Python's unbounded integers, and empty content types do not add an attribute.

`markdown_media::attachment_path` exposes the same path extraction separately.
It and image preparation require CPython 3.12's standard `urljoin` scheme lists;
future host adapters must guard those lists and all live helpers. Unicode or
bracketed authorities and invalid parser ends return `Err(Unsupported)`, requiring
whole-plan delegation before host mutation. Image rejection is `Ok` with no image
and can still carry an attachment effect. Preview snapshots must contain only
authorized metadata; this API does not establish attachment permissions.

This is a standalone preparatory API, not live handler dispatch. Django still
handles image/audio matching and metadata updates. Native integration must
preserve audio-before-image priority and commit tree and metadata together.
There is no new flag, default change or standalone HTTP operation.

Compare with the actual Python image handler and attachment helper in the
provisioned environment, without Rust feature flags:

```bash
cargo build --locked --offline --manifest-path rust-backend/Cargo.toml \
    --no-default-features --features native-markdown --example media
python rust-backend/tests/check_media_parity.py \
    --probe "${CARGO_TARGET_DIR:-rust-backend/target}/debug/examples/media" \
    --cases 50000 --seed 962826 --report var/media-parity.json
```

The report records actual Cargo probe, source and reference hashes, native
acceptance/delegation, ordered attributes, UTF-8 end offsets and pending
attachment/image state. Cases vary file policy, absent/empty/nested stashes,
preview availability, non-ASCII paths and pre-existing rendering metadata.
This does not establish complete-renderer, media authorization or performance
parity. Audio MIME selection, camo, live-helper guards and atomic planner
integration remain separate work.

### Prepare mention syntax and notification fields natively

The `native-markdown` feature exposes `markdown_mention_syntax::find` and
`markdown_inline_mentions` without Python dependencies. The candidate scanner
returns UTF-8 byte ranges for the complete match and its name, plus the silent
flag. Its boundary check includes the character before the search offset;
invalid byte offsets return `Err(InvalidStart)`. It shares the implementation
used for possible mentions and quote silencing. A syntax match does not resolve
a user, interpret code/quotes, or grant permission to mention a group.

`prepare_user` resolves the reference handler's `name|id` syntax, including
Unicode decimal digits and the regex anchor's final-newline behavior. An
explicit name must exactly equal the resolved user's canonical name. Unknown
users and IDs outside the database integer range return no span. Supply the
current renderer's complete non-ASCII decimal-digit map and live
`sys.get_int_max_str_digits()` value in `UserPolicy`; exceeding that limit
delegates so the reference renderer preserves its exception behavior.

The lookup callback receives `UserReference::Name` or `UserReference::Id` and
must read an authorized snapshot without mutating host state. Preserve the
host's lowercase rules and duplicate-name ordering; this API does not substitute
Rust's Unicode case conversion. Group display names, including translated
system-group names, are also supplied by the caller to `group_mention_span`.

The returned `MentionSpan` contains ordered attributes, atomic text and a pending
`MentionNotification`. The caller must HTML-escape the attribute values and text
when serializing, and commit notification effects only with the complete native
plan. Silent syntax and inactive users/groups suppress notifications; wildcard
names remain case sensitive. A silent or rejected mention must not clear an
earlier notification. There is no new flag, live planner dispatch, HTTP route,
permission lookup or default activation in this preparatory API.

Build and compare offline with the reference checkout:

```bash
cargo build --locked --offline --manifest-path rust-backend/Cargo.toml \
    --no-default-features --features native-markdown \
    --example mention_syntax --example inline_mentions
python rust-backend/tests/check_mention_syntax_parity.py \
    --probe "${CARGO_TARGET_DIR:-rust-backend/target}/debug/examples/mention_syntax" \
    --all-boundaries --cases 100000 --report var/mention-syntax-parity.json
python rust-backend/tests/check_inline_mentions_parity.py \
    --probe "${CARGO_TARGET_DIR:-rust-backend/target}/debug/examples/inline_mentions" \
    --cases 100000 --report var/mention-fields-parity.json
```

Both drivers use only Python's standard library. The syntax oracle reads the
actual regex assignments. The field oracle executes the selected reference
handler definitions with snapshot lookups, capturing ordered attributes, atomic
text and notification effects. It does not run the whole Markdown engine or
exercise database authorization. Reports include source/probe hashes and a
digest of the input and expected output corpus. `--reference-only` computes
that digest without a probe; `--source` (and the field driver's
`--mention-source`) can select a reference checkout on another Python runtime.
Corpora involving decimal digits vary with the runtime's Unicode database.

Native planner integration still requires guarding live helpers and snapshot
ownership, preserving registry priority and quote/code behavior, and committing
tree and notification metadata atomically. Full rendering, notification delivery
and performance parity remain separate work.

## Prepare audio and Camo attributes natively

With `native-markdown`, `markdown_media::prepare_audio` prepares the shared
image/audio syntax, sanitized source, ordered audio attributes and pending
attachment effect without Python. It does not modify a tree or rendering result.
An explicit link title rejects audio before URL processing or attachment
recording. The audio title instead comes from the stripped raw label, preserving
literal formatting and stash placeholders. Rejected audio can still record an
attachment; return `Err(Unsupported)` only for whole-plan delegation.

An absent preview snapshot uses MIME lookup for all sources. A present snapshot
uses authorized audio IDs for sources beginning with `/user_uploads/`, even if
the filename has an audio extension. Lookup uses the full raw suffix, including
query and fragment. Absolute local uploads rewritten to `user_uploads/…` use
MIME lookup instead. Audio never changes `has_image` or other message metadata.
Previews must already be authorized; this API does not grant attachment access.

`MimePolicy` snapshots the initialized CPython 3.12 POSIX strict MIME tables,
encoding suffixes, suffix aliases, `urlparse` parameter schemes and supported
audio types. `mime_type` preserves query/parameter parsing differences between
relative paths and URLs, case-sensitive compression suffixes, dotfiles and data
URLs. Non-ASCII extensions and cyclic/excessive suffix expansion delegate.
Unicode filename stems remain supported. The Rust host MIME database is unused.

`AudioPolicy` snapshots static and current-realm exemptions, the optional public
upload root (ending in `/`), and Camo settings. `is_static_url` retains the
reference netloc, scheme and prefix checks; an apparent static host prefix does
not exempt another host. `camo_url` implements the existing UTF-8 HMAC-SHA1/hex
protocol with the already-cached SHA1 dependency. Empty Camo URI preserves the
URL; enabled Camo without a key delegates. Ordered attributes remain unescaped
ElementTree values, not HTML. Unicode/bracketed authorities delegate.

This is a preparatory API. Live audio/image dispatch still uses Django. A future
adapter must guard the reference helpers, POSIX/Python version, live MIME and
URL tables, settings and authorized previews before committing the whole tree
and rendering state atomically. Preserve audio-before-image registry priority
and duplicate attachment effects across rejected candidates and handlers. No
new flag, default activation or standalone HTTP operation is involved.

Compare the actual Cargo probe with the reference MIME, static, Camo and audio
handlers in the provisioned environment, without Rust feature flags:

```bash
cargo build --locked --offline --manifest-path rust-backend/Cargo.toml \
    --no-default-features --features native-markdown --example media
python rust-backend/tests/check_audio_parity.py \
    --probe "${CARGO_TARGET_DIR:-rust-backend/target}/debug/examples/media" \
    --cases 20000 --seed 962827 --report var/audio-parity.json
```

The report records actual probe, source and reference hashes, native/delegated
counts, UTF-8 end offsets, ordered attributes and the full rendering-result
state. It varies absent/empty/authorized previews, stashes, static and public
upload policy, Camo URI and key lengths, file links and a custom MIME type.
Native acceptance/delegation is mandatory for fixed cases. This is not a
complete-renderer, attachment-authorization or performance comparison.

## Plan native media with pending metadata

`markdown_native_inline::run_with_media` extends the Python-independent arena
planner with audio and image handler kinds 12 and 13. Supply their existing URL
policy through `Pattern.links` and authorized preview/settings snapshots through
`Media`. The registry order controls audio/image selection. The existing `run`
entry point supplies no media snapshot. The guarded Django adapter uses the
separate PyO3 media entry point described below.

The returned `State.attachment_paths` and `State.has_image` are pending effects.
Append paths without deduplication and OR `has_image` with the previous value,
only after the whole plan succeeds. Rejected candidates still record attachment
paths; rescanning from the beginning after each successful substitution can
record the same rejected candidate again. An image followed by accepted audio
can therefore record the image path three times across both handlers. Do not
replace this with a single left-to-right media pass.

Guards, unsupported authorities/parser ends, graph/work limits, the shared
8 MiB candidate-suffix budget, and the separate 8 MiB combined media attribute
and attachment budget discard the whole plan. A late failure returns `None`,
including when an earlier candidate already produced an image or attachment.
Atomic strings and ancestor exclusions bypass their handlers normally.

Adapters must validate live helper identity, URL/MIME tables, settings,
authorized snapshots and resource limits before committing the tree and all
metadata together. This API does not enable live media dispatch, establish
attachment permissions, replace the complete renderer or change an HTTP route.

Compare native graph, stash, parent-map ordering, ancestors, ordered attributes
and the complete rendering result with Python-Markdown's actual inline engine:

```bash
cargo build --locked --offline --manifest-path rust-backend/Cargo.toml \
    --no-default-features --features native-markdown --example media_plan
python rust-backend/tests/check_media_plan_parity.py \
    --probe "${CARGO_TARGET_DIR:-rust-backend/target}/debug/examples/media_plan" \
    --cases 20000 --seed 962828 --report var/media-plan-parity.json
```

The fixed-policy probe uses link/audio/image registries in normal and reversed
media order, absent/empty/authorized previews, atomic/plain text, Unicode labels,
nested links, rejected candidates and existing rendering metadata. Both native
acceptance and delegation are required by fixed cases. The report records source,
reference and actual Cargo binary hashes. Other handlers, arbitrary graph shapes,
live adapter guards, full rendering and performance are outside this comparison.

## Measure Markdown rendering bridges

Use the provisioned development environment and a release wheel to measure
bridge overhead. Once dependencies are cached, build offline and install only
the local wheel:

```bash
CARGO_NET_OFFLINE=true CARGO_BUILD_JOBS=1 CARGO_INCREMENTAL=0 \
    maturin build --release --manifest-path rust-backend/Cargo.toml \
    --out var/markdown-release-wheels
pip install --no-index --no-deps --upgrade --target var/markdown-release-python \
    var/markdown-release-wheels/*.whl
PYTHONPATH="$PWD/var/markdown-release-python:$PWD" \
    python rust-backend/tests/benchmark_markdown_rendering.py \
    > var/markdown-rendering-benchmark.json
```

Run without Rust feature flags in the environment. The script compares the
Python fallback with each of serialization, prettification, inline stash
resolution, inline pattern dispatch, inline match application, inline tree
traversal, the coordinated inline engine, the native inline planner,
postprocessing, and character restoration. It also measures the four separate
inline bridges together and
then enables all ten bridges.
It asserts equality of the complete `MessageRenderingResult` before timing
short, emoji, rich, and long messages without previews or organization data.

Results report median microseconds per conversion and elapsed-time ratios
relative to Python; a ratio above one is slower. `--iterations` and `--repeats`
control sampling. Separate serializer measurements compare the full bridge
with a prebuilt snapshot, which excludes Python snapshot construction and
validation. These measurements do not model database traffic, preview fetches,
concurrent requests, or deployment capacity. Wait for other builds and tests
to finish before measuring, and retain the JSON with its Python version and
extension path.

Use a Maturin wheel for Python imports. A plain Cargo library on macOS may link
a particular `libpython` and is not a substitute for an ABI-compatible wheel.
Keep Cargo registry and Python package caches when reclaiming build space;
compiled outputs can be rebuilt offline, while deleted package caches may
require another download.

### Prepare channel, topic and message links without Python

With `native-markdown`, `markdown_channel_syntax::find` locates channel,
topic and message syntax independently using UTF-8 byte offsets. Supply the
current host Unicode database's complete non-ASCII decimal-digit set for
message IDs. Channel/topic names remain untrimmed; message IDs retain their
original Unicode digits and leading zeroes. Invalid offsets return
`Err(InvalidStart)` and require delegation. An absent match is `Ok(None)`.
The caller controls resumption after rejecting an unresolved candidate and
must preserve registry priority and code/quote handling. Unlike user
mentions, channel links do not allow `[` immediately before the hash.

`markdown_channel_spans::channel_link` now exposes the existing shared field
builder without a Python dependency. Resolve names and topic-history anchors
from an already-authorized snapshot, and reject nonempty topics in
empty-topic-only channels before calling it. The API neither grants access
nor checks that a message ID exists. Message links take precedence over the
optional topic-history `with` operand.

Escape attribute values and text during serialization. Root text and the
optional child tail are atomic Markdown text. For `empty_topic`, append an
`em` child with the host's localized empty-topic fallback as plain text; the
returned tail belongs to that child. Preserve attribute order. These field APIs do not mutate host trees or change live handler dispatch,
rollout flags or HTTP routing.

Build and compare the actual Cargo probe using cached dependencies:

```sh
cargo build --manifest-path rust-backend/Cargo.toml --locked --offline \
  --features native-markdown --example channel_links
python3 rust-backend/tests/check_channel_links_parity.py \
  --probe rust-backend/target/debug/examples/channel_links --cases 100000 \
  --all-boundaries --report /tmp/channel-links-parity.json
```

The standard-library-only oracle extracts the actual channel regexes,
handler bodies, display template and URL encoders from the reference
checkout. It uses snapshot lookup protocols, checks ordered fields and
atomic text, and includes all Unicode scalar boundary characters. It does
not run the complete renderer, live database lookups or channel visibility
checks. `--reference-only` emits a reproducible reference corpus digest
without invoking Cargo.

### Plan channel links with authorized snapshots

`markdown_native_inline::run_with_inputs` accepts `Inputs` containing optional
`Channels` and `Media` snapshots. Existing `run` and `run_with_media` remain
compatible wrappers. Pattern kinds 14, 15 and 16 represent channel, topic and
message links respectively; the supplied registry order controls priority.

Channel names map to visible IDs and the resolved empty-topic-only policy.
Topic-history anchors use exact channel/topic keys; absent anchors omit the
`with` operand. Unknown channels and disallowed nonempty topics are skipped
without consuming later candidates of the same handler. Message IDs remain
unmodified syntax text. Labels and message suffixes are atomic, while the
localized empty-topic `em` child remains plain text as in Python.

The caller must validate the live regexes, lookup methods, authorized data,
realm topic policy, fallback text, encoders and Unicode snapshot before using
these handlers. The API performs no database lookup and grants no access.
The host must commit the complete graph and any pending media metadata
atomically. Unsupported handlers, missing required snapshots, invalid graphs
or resource limits discard the entire plan.

Channel candidate searches share the existing 8 MiB suffix-work budget with
links/media. Channel field and fallback text have an additional 8 MiB combined
budget. Long rejected-candidate inputs therefore delegate safely to Python.
No live adapter, bridge signature, feature flag, deployment default or HTTP
route is changed by this preparatory planner API.

```sh
python3 rust-backend/tests/check_channel_plan_parity.py \
  --probe rust-backend/target/debug/examples/channel_links --cases 20000 \
  --report /tmp/channel-plan-parity.json
```

Run this oracle inside the provisioned development environment with Rust flags
unset. It uses the actual Python inline engine and channel handlers with
snapshot-backed data, comparing graph structure, ordered attributes, atomic
text, stash, parent maps, ancestors and unchanged rendering metadata. The
restricted registry includes code, explicit links, emphasis and line breaks,
with normal/reversed channel priority, absent/populated channel data,
atomic/plain input and excluded ancestors. This is not a complete renderer,
live permission test or deployment benchmark.

### Render channel links through the guarded native inline bridge

After installing a fresh wheel, `ZULIP_RUST_MARKDOWN_NATIVE_INLINE=1` also
runs the channel, topic and message handlers in Rust. The existing flag
remains off by default. Unset it to return the complete inline run to Python.
There is no new HTTP route or independent rollout flag for these handlers.

`native_channels` snapshots only `DbData.stream_names`, cached channel topic
policies and `DbData.topic_info`. It reads the loaded realm policy directly
from the model's fields; a deferred field delegates without fetching it.
Missing cache entries preserve the reference's permissive topic-policy
fallback, while missing visible channel names remain unresolved. Native
rendering does not change channel access or validate message existence.

The adapter guards the original compiled regex objects, channel lookup and
formatting methods, topic-key class, URL encoders and their mutable settings,
realm field descriptor, host Unicode digits and localized empty-topic text.
Custom handlers, nonstandard data, surrogate strings, out-of-range IDs,
more than 100,000 entries or more than one million combined snapshot
characters delegate before any tree/registry/processor mutation. The Unicode
decimal snapshot is cached per interpreter and is created only when needed.
The additional optional PyO3 argument leaves earlier direct calls compatible.

The channel helper snapshot is built after the input graph is validated and
only when channel syntax occurs in its text. The existing atomic commit
applies the planned tree, stash, parents, ancestors and registry together;
channel rendering leaves notification and attachment metadata unchanged.
Media preparation APIs still require their own live adapter.

Run `zerver.tests.test_markdown_native_inline` with coverage for the guard and
state-preservation regressions, then run the Markdown, scheduled-message and
reminder collections with the native flag off and on. The existing
`check_native_inline_parity.py` additionally covers authorized channel
snapshots, inherited topic policy, mixed/shared graphs and prior rendering
metadata. Run it with Rust flags unset and the fresh wheel on `PYTHONPATH`;
it invokes the native planner directly and checks every delegated plan for
unchanged input state before running Python's fallback.

### Plan native mentions with pending notification effects

`markdown_native_inline::run_with_inputs` accepts user and group mention
handlers as kinds 17 and 18 through `Inputs.mentions`. This is an independent
arena API also used by the guarded live adapter described below.
The existing native renderer remains off by default.

`Mentions.data = None` represents a renderer without database context, where
user, group and wildcard syntax remains unresolved. `Inputs.mentions = None`
means no snapshot is available and delegates mention candidates. With database
context, `MentionData` contains a complete authorized user-ID map and raw-name
lookup results for users and groups. Supply the exact host lookup results,
including its lowercase rules and duplicate-name ordering. Store a known
lookup miss as a `None` map value. An absent raw-name
key delegates the entire plan: earlier handlers can introduce syntax that was
not present in the initial snapshot. The planner never performs database reads
or grants mention permissions.

Supply localized group display names and the current interpreter's Unicode
decimal properties and integer conversion limit through `UserPolicy`.
Conversion-limit failures delegate before returning a plan. Exact `name|id`
checks, silent and inactive mentions, case-sensitive wildcards and the given
registry priority are preserved. Mention span text is atomic; attribute order
and text still need the normal serializer's escaping.

On success, union `State.mentions.users` and `.groups` into the existing host
notification sets and OR `.channel` and `.topic` into their existing flags.
Commit these effects together with the graph, stash, parent map, ancestors,
registry and pending media effects. Never clear prior notifications. Missing
snapshots, late guards, unsupported inputs and graph/work/output limits discard
all effects. Candidate scanning shares the existing 8 MiB suffix budget with
links, channels and media; mention text and attributes have a separate 8 MiB
output budget.

```bash
cargo test --manifest-path rust-backend/Cargo.toml --locked --offline \
  --features native-markdown --test native_inline_mentions
cargo build --manifest-path rust-backend/Cargo.toml --locked --offline \
  --features native-markdown --example mention_plan
python rust-backend/tests/check_mention_plan_parity.py \
  --probe rust-backend/target/debug/examples/mention_plan --cases 5000 \
  --report /tmp/mention-plan-parity.json
```

Run the oracle with Rust flags unset and the project's Python-Markdown installed.
It executes the actual reference mention methods, code handler and rendering
result definition extracted from trusted checkout source, together with the
real Python inline engine and configured emphasis/line-break handlers. Raw
candidate snapshots come from the reference regexes. It compares the complete
graph, attribute order, atomic strings, stash, parent-map order, ancestors and
all rendering metadata after merging pending notifications with existing state.
Normal/reversed registry order, missing/empty/populated context, active/inactive
users and groups, excluded ancestors and live digit limits are varied. This is
not full-renderer, live lookup, notification delivery or benchmark coverage.

### Render mentions through the guarded native inline bridge

Rebuild and install the extension before using
`ZULIP_RUST_MARKDOWN_NATIVE_INLINE=1`. The existing default-off flag now
includes user, group and wildcard mentions. Unset it to return the whole
inline run to Python. No new HTTP route, independent flag or default is added.

`native_mentions` takes a read-only snapshot of the renderer's existing
`MentionData`: user IDs, raw-name lookup results including explicit misses,
and localized group display names. Names use the host's lowercase and existing
duplicate-name ordering. It never queries Django, expands visibility or grants
permission to mention a group. Deferred group fields delegate without fetching.
The current interpreter's decimal digits and live integer conversion limit
preserve mixed Unicode IDs and Python's conversion errors.

The adapter guards regex objects, handlers, name/ID/group lookup methods,
wildcard helpers and sets, span/field helpers, system-group translations,
renderer/data types and the integer-limit getter before planning. Snapshots
are needed only for actual syntax, so an ordinary `@` requires no mention
context. Syntax introduced by an earlier handler without a cached raw-name
lookup delegates the complete run. Missing database context leaves even
wildcards unresolved.

Nonstandard data, surrogate strings, IDs outside PostgreSQL's integer range,
more than 100,000 entries or more than one million combined source/output
snapshot characters delegate. Output accounting includes repeated canonical
names under distinct raw aliases, before PyO3 copies those strings. Pending
Rust notification sets are unioned into the existing Python set objects and
wildcard flags are ORed into prior flags only after the complete plan succeeds.
A late failure preserves the graph, registry, processor state and all previous
rendering metadata. HTML escaping remains in the existing serializer.

The optional final PyO3 input carries the authorized mention snapshot and
policy. The plan's final result field carries pending user IDs, group IDs and
two wildcard flags. Reinstall the wheel when updating the Python adapter.

```bash
ZULIP_RUST_MARKDOWN_NATIVE_INLINE=1 ./tools/test-backend \
  zerver.tests.test_markdown_native_inline
python rust-backend/tests/check_native_inline_parity.py --cases 30000 \
  --seed 962833 --report /tmp/mention-live-parity.json
```

Run the differential with Rust flags unset and the fresh wheel on `PYTHONPATH`.
It executes the actual Django handlers and Python-Markdown engine with
snapshot-backed user/group/channel data and compares the complete graph,
ordered attributes, atomic text, stash, parent maps, ancestors, registry and
all rendering metadata. Every delegated plan is checked for unchanged state
before fallback. It varies active/inactive data, absent context, shared graphs,
code/atomic input, channel combinations and unknown syntax. Unit tests also
cover translation, conversion limits, resource guards, existing set identity
and accepted execution without Python mention handlers or lookup callbacks.
This is not a complete standalone renderer, notification-delivery benchmark or
proof of a general speedup; the default remains off.

## Transport native media plans through PyO3

`plan_markdown_native_inline_media` accepts the same graph, registry, guards,
channel and mention inputs as `plan_markdown_native_inline`, plus optional
`media_inputs`. It returns `(inline_result, attachment_paths, has_image)`, or
`None` when the entire plan must be delegated. The existing entry point retains
its signature and six-field result. Both use the same planner implementation.

`media_inputs` is `(realm_host, audio_previews, image_previews, audio_policy)`.
Preview snapshots distinguish `None` (no message data) from an empty collection
(an authorized lookup with no previewable uploads). Audio previews are a set of
exact path suffixes. Image previews map exact suffixes to
`(width, height, content_type)`; dimensions remain decimal strings to preserve
Python integers without an i64 conversion. Query and fragment suffixes remain
part of preview keys, while attachment effects use the parsed path.

`audio_policy` contains `(mime, static_url, external_uri_scheme,
public_upload_root, camo_uri, camo_key)`. `mime` contains, in order, the suffix
map, encoding-extension set, strict MIME map, supported audio MIME set, and
URL parameter-scheme set. These are snapshots of the reference runtime's live
settings and initialized MIME database, rather than the Rust host's defaults.

The caller must first validate the snapshot and guard the live URL, MIME,
static, Camo and parser helpers. This transport performs no database lookups or
permission checks. Its output is pending: append attachment paths in order,
including duplicates and rejected candidates, and OR `has_image` into the
existing rendering result only when committing the complete graph and pending
mention notifications. A late unsupported candidate discards all those effects.

The guarded Django adapter uses this entry point under the existing
`ZULIP_RUST_MARKDOWN_NATIVE_INLINE=1` flag, as described below. The flag remains
off by default; no HTTP route or deployment default changes here.

Using an offline release wheel installed into `var/media-bridge-python`:

```bash
PYTHONPATH="$PWD/var/media-bridge-python:$PWD" \
    python rust-backend/tests/test_native_media_bridge.py
PYTHONPATH="$PWD/var/media-bridge-python:$PWD" \
    python rust-backend/tests/check_media_plan_parity.py \
    --extension var/media-bridge-python/_zulip_backend/_zulip_backend.abi3.so \
    --cases 10000 --report var/media-bridge-parity.json
```

The differential uses the actual extension and Python-Markdown with the
reference link, image and audio handlers. It compares the whole graph, ordered
attributes, atomic text, stash, parent-map order, ancestors and all rendering
metadata across absent, empty and populated previews, reversed media priority
and atomic input. It also retains the existing `--probe` mode for testing the
standalone Cargo example. This is neither complete renderer coverage nor a
performance measurement.

## Render media through the guarded native inline bridge

The existing default-off `ZULIP_RUST_MARKDOWN_NATIVE_INLINE=1` path now includes
Markdown audio and uploaded-image handlers on CPython 3.12 POSIX installations
with local uploads or an already-initialized standard S3 backend. `native_media` validates the already-loaded `DbData`
preview collections and copies the initialized runtime MIME tables. It does
not initialize the MIME database, query attachments or authorize new previews.
Absent data and a present empty preview collection retain distinct behavior.

Parser, URL, attachment helper, Camo, MIME and realm descriptors are guarded.
The shared link-policy validation also applies to audio and images, including
when the link handler is absent from the registry. Static/Camo settings and
MIME mappings are read for each media plan. Changed supported types and strict
MIME mappings therefore take effect without restarting the renderer. Custom
helpers, unsupported runtime versions and uninitialized MIME data delegate the
entire plan to the existing Python engine.

For cloud uploads, the adapter snapshots `public_upload_url_base` from the
existing standard `S3UploadBackend`, after guarding the public-root helpers,
method and field descriptors. It never constructs a backend, invokes its
public-root helper or starts an S3 request. An uninitialized/custom backend,
changed helper, non-string root or root without a trailing slash delegates the
whole plan. The cached public root retains the reference's Camo exemption;
similar URL prefixes outside that root remain proxied.

Snapshot inputs are limited to 100,000 preview entries, 100,000 MIME/policy
entries and one million combined source/output characters. Image dimensions
must be plain integers of at most 2,000 bits; they cross PyO3 as decimal strings.
This conservative bound also avoids CPython's minimum configurable integer
conversion limit. Unusual values, surrogates, unloaded realm fields and
unsupported plans delegate before changing any graph or rendering metadata.

On success, the host applies the complete tree, stash, parent map, ancestors,
registry state and pending mention notifications, then extends the existing
attachment list in place and ORs `has_image`. Attachment order and duplicates
are preserved, including effects from rejected candidates and rescans. A late
failure preserves all previous objects and metadata before Python executes.

Using the cached wheel containing `plan_markdown_native_inline_media`:

```bash
PYTHONPATH="$PWD/var/media-bridge-python:$PWD" \
    ZULIP_RUST_MARKDOWN_NATIVE_INLINE=1 \
    ./tools/test-backend zerver.tests.test_markdown_native_inline
PYTHONPATH="$PWD/var/media-bridge-python:$PWD" \
    python rust-backend/tests/check_native_inline_parity.py \
    --cases 30000 --seed 962834 --report var/media-live-parity.json
```

The actual-extension differential compares the entire graph, attribute order,
atomic text, stash, parent-map order, ancestors, registry and rendering metadata.
It combines media with formatting, channels and mentions and checks that
fallback preserves input state before the reference engine runs. Dedicated
regressions cover live MIME/Camo changes, preview absence, query suffixes,
attachment-list identity, source budgets, parser/helper guards and late failure.
This does not establish a complete Rust renderer, attachment authorization,
notification delivery, HTTP coverage or a performance improvement.

## Render calendar timestamps without Python

`ZULIP_RUST_MARKDOWN_NATIVE_INLINE=1` also handles calendar timestamps with
extended (`2024-01-01T12:34:56Z`) or basic (`20240101T123456Z`) dates and times,
ISO week dates (`2020-W53-7`, `2020W537`), decimal fractions and UTC offsets.
Date, time and offset separators are independent. An omitted weekday means Monday.
Week dates can cross Gregorian years; nonexistent week 53 and dates outside years
1 through 9999 produce escaped source. CPython's separator choice is preserved
even with digit and hyphen separators. For example, `2024-W01-1123` means
Monday at 11:23, while `2024W0112345` means Monday at 23:45.
It preserves the source as atomic display text and normalizes the `datetime`
attribute to UTC with CPython 3.12 microsecond precision. A naive timestamp
means UTC. Invalid calendar values and UTC overflow produce the existing
escaped source. Offset minutes and seconds retain CPython's normalization,
including its treatment of fractional offsets with zero whole seconds.

The adapter guards the timestamp pattern, regex flags, handler methods, datetime
types and element/text constructors. Other runtimes, mixed separators within one
date or clock, and unrecognized syntax retain the Python fallback. A late
unsupported timestamp discards the entire plan, including prior graph, mention
and attachment effects.
Shared nodes can revisit escaped invalid dates and require the existing HTML
handler; that also delegates the whole plan. No HTML is inserted by this
parser; the existing serializer still escapes attributes and display text.
Timestamp scans share an 8 MiB work budget. Exceeding it delegates before any
host mutation, including when earlier timestamps were already planned.

Install a fresh offline release wheel before running the full-state comparison:

```bash
PYTHONPATH="$PWD/var/timestamp-week-python:$PWD" \
    python rust-backend/tests/check_native_inline_parity.py \
    --cases 10000 --timestamp-cases 25000 --week-timestamp-cases 50000 \
    --seed 962838 \
    --report var/timestamp-inline-parity.json
```

The added corpus varies calendar and week dates, separators, offset normalization,
fractions, invalid and unsupported inputs, shared nodes and atomic text. The comparison
includes ordered attributes, stash, parent mappings, ancestors, registry,
HTML stash and all rendering metadata. It is not a benchmark or an exhaustive
test of CPython's ISO parser.

## Plan HTML entities without Python handlers

`ZULIP_RUST_MARKDOWN_NATIVE_INLINE=1` also plans the registered HTML entity
processor in Rust. The supported pattern is Python-Markdown's `ENTITY_RE`:
named ASCII alphanumeric entities, decimal references and hexadecimal references
with a lowercase `x`. Raw spelling is retained, including unknown names and
out-of-range numeric references. Decoding and final serialization continue to
follow the existing renderer. This does not enable raw HTML tags.

`plan_markdown_native_inline_html` returns `(plan, paths, has_image, html_blocks)`.
It takes the same arguments as the media planner plus an optional `html_counter`.
Kind 20 requires a counter; the older entrypoints reject that kind rather than
silently discarding HTML effects. Their signatures and result shapes are
unchanged. A previous wheel without the new entrypoint retains the Python
fallback. The Python-independent `Inputs::html_counter` and `State::html_blocks`
provide the same pending-stash contract to Rust callers.

The adapter verifies the entity expression, flags, handler/unescape methods,
standard HTML stash methods, placeholder constants, unescape regex and host
registry before planning. The current stash counter must be a nonnegative exact
integer no greater than one million. Existing blocks and their list identity
are preserved; the counter need not equal the number of existing blocks.
Entities, graph changes, mentions and attachments commit only after the entire
plan succeeds. A cumulative 8 MiB scan budget bounds repeated entity processing;
unsupported syntax or exhausted budgets retain all original host state.

Using a fresh offline wheel containing the new entrypoint:

```bash
PYTHONPATH="$PWD/var/entity-python:$PWD" \
    ZULIP_RUST_MARKDOWN_NATIVE_INLINE=1 ZULIP_RUST_MARKDOWN_UPLOAD_PATHS=1 \
    ./tools/test-backend zerver.tests.test_markdown_native_inline
PYTHONPATH="$PWD/var/entity-python:$PWD" \
    python rust-backend/tests/test_native_html_bridge.py
PYTHONPATH="$PWD/var/entity-python:$PWD" \
    python rust-backend/tests/check_native_inline_parity.py \
    --cases 10000 --entity-cases 20000 --timestamp-cases 5000 \
    --week-timestamp-cases 5000 --seed 962839 --report var/entity-inline-parity.json
```

The oracle compares the complete graph, ordered attributes, atomic text, inline
stash, parent order, ancestors, registry, HTML stash and all rendering metadata.
It checks original HTML-stash list identity and pre-fallback immutability too.
Entity cases vary counter offsets, shared graphs, excluded ancestors, handler
priority, malformed references, media and mentions. This remains an opt-in
Django bridge; TeX, highlighting, previews and standalone scheduled
message orchestration remain dependencies before Python renderer retirement.

## Match automatic links without Python callbacks

`ZULIP_RUST_MARKDOWN_NATIVE_INLINE=1` also handles `AutoLink` in the native
arena. The matcher uses the live ordered TLDs and scheme expressions, the file
links setting, and CPython 3.12's Unicode 15.0 word class. Its reference data can
be regenerated offline with `tools/generate_markdown_autolink_data.py`.
The adapter checks the complete expression and flags against those settings,
together with the handler, URL helpers, constructors and renderer policy. A
stale cached reference expression or changed helper delegates the whole plan.

The scanner preserves start boundaries, email and bitcoin alternatives, greedy
file paths, lazy URL paths, punctuation and the reference's parenthesis expansion
(the initial group plus six nested expansions). The legacy suffix's `$` may
exclude a final LF after a successful match; this is retained too. A query such
as `https://host?.` has an atomic label ending in `?`; the existing sanitizer
removes the empty query from its `href`. URL sanitization and local upload/narrow
rewrites use the existing Rust implementation. Unsupported Unicode or bracketed
authorities retain reference handling. Schemes with additional regular
expression operators also delegate, rather than being interpreted differently.

`markdown_autolinks::Matcher` has no Python dependency and returns UTF-8 byte
ranges. Up to four compiled snapshots are cached. Compilation and live
configuration sizes are bounded; an 8 MiB cumulative scan budget bounds candidate
searches and repeated substitutions. This is a compatibility boundary, not a
benchmark or a claim of exhaustive URL grammar support.

`plan_markdown_native_inline_autolinks` returns the same four-item result as the
HTML planner and accepts an additional `autolink_spec`: the Unicode version,
ordered TLDs, ordered schemes and file-links flag. Kind 21 requires that snapshot
and the existing link policy. All three older entrypoints retain their signatures
and result shapes and reject the new kind. Old wheels continue to use guarded
Python autolinks. Graph changes, ordered attributes, atomic labels, HTML stash,
notifications and attachment effects commit together after the entire plan
succeeds. No flag, default, HTTP route or Python file retirement changes here.

Using a fresh wheel built with `maturin build --release --locked --offline`
and installed with `pip --no-index --no-deps`:

```bash
PYTHONPATH="$PWD/var/autolink-python:$PWD" \
    ZULIP_RUST_MARKDOWN_NATIVE_INLINE=1 ZULIP_RUST_MARKDOWN_UPLOAD_PATHS=1 \
    ./tools/test-backend zerver.tests.test_markdown_native_inline
PYTHONPATH="$PWD/var/autolink-python:$PWD" \
    python rust-backend/tests/test_native_autolink_bridge.py
PYTHONPATH="$PWD/var/autolink-python:$PWD" \
    python rust-backend/tests/check_native_inline_parity.py \
    --cases 10000 --autolink-cases 20000 --entity-cases 5000 \
    --timestamp-cases 5000 --week-timestamp-cases 5000 --seed 962840 \
    --report var/autolink-inline-parity.json
cargo build --manifest-path rust-backend/Cargo.toml --release --locked --offline \
    --features native-markdown --example autolinks
python rust-backend/tests/check_autolink_parity.py \
    --probe rust-backend/target/release/examples/autolinks \
    --cases 100000 --unicode-scalars --report var/autolink-ranges-parity.json
```

The graph oracle compares all rendering metadata as well as the tree, ordered
attributes, atomic text, inline/HTML stashes, parent order, ancestors and registry.
It checks pre-fallback immutability, shared graphs, reordered/excluded handlers,
file links and combinations with entities, timestamps, mentions and media. The
range oracle compares the actual reference expression, including every Unicode
scalar in four contexts, independently of the sanitizer. TeX, highlighting,
previews and the rest of the renderer and scheduled delivery orchestration remain
before Python renderer retirement.

## Run local KaTeX processes through Rust

`ZULIP_RUST_MARKDOWN_TEX=1` moves the local KaTeX subprocess into
`markdown_tex::run_cli` on Linux. It uses the installed `node` and KaTeX
script, without a shell or additional packages. Both inline and display
rendering retain the same command arguments and HTML output. The native
function accepts encoded bytes and returns `(success, stdout_bytes)`;
Python retains locale encoding, universal-newline decoding and stripping.
Output is decoded even after an unsuccessful exit, preserving decode errors.

The writer and output reader run concurrently to avoid pipe deadlocks.
Broken stdin pipes do not override the child exit status; other process I/O
errors propagate. The PyO3 call releases the GIL, preserves spawn errno and
filename, and discards stderr. Before exec, Linux `close_range` marks all
nonstandard descriptors close-on-exec, and SIGXFSZ is restored along with
Rust's normal SIGPIPE reset. Unsupported process isolation delegates before
KaTeX executes. Additional open descriptors remain unchanged in the parent.

The flag is off by default and independent of the native inline planner.
Other platforms, old wheels, encoding-warning mode and replaced subprocess
helpers use the Python path. `KATEX_SERVER=True` retains its existing HTTP
client, timeout and failure handling. Production bundle selection and missing
script logging also retain their existing behavior. KaTeX itself remains
JavaScript; this is process orchestration, not a native TeX implementation.

Build one release wheel offline and install it into a separate directory:

```bash
maturin build --manifest-path rust-backend/Cargo.toml --release --locked --offline \
    --out var/tex-cli-wheels
python -m pip install --no-index --no-deps --target var/tex-cli-python \
    var/tex-cli-wheels/*.whl
PYTHONPATH="$PWD/var/tex-cli-python:$PWD" \
    python rust-backend/tests/test_tex_bridge.py
PYTHONPATH="$PWD/var/tex-cli-python:$PWD" ZULIP_RUST_MARKDOWN_TEX=1 \
    ./tools/test-backend zerver.tests.test_tex_rust zerver.tests.test_markdown
PYTHONPATH="$PWD/var/tex-cli-python:$PWD" \
    python rust-backend/tests/check_tex_cli_parity.py \
    --katex node_modules/katex/cli.js --cases 200 --seed 962841 \
    --report var/tex-cli-parity.json
```

The differential compares raw output and success against the same installed
KaTeX through Python subprocesses. Dedicated tests also cover inherited
file descriptors, signal restoration, GIL release, large bidirectional
pipes, encoding failures, old-wheel fallback and complete Markdown render
metadata. This does not retire `zerver/lib/tex.py`: the service client,
encoding boundary and raw-LaTeX conversion still need migration. Inline
TeX handler orchestration has a separate opt-in bridge described below.

## Scan inline TeX delimiters through Rust

`ZULIP_RUST_MARKDOWN_TEX_SYNTAX=1` replaces the inline `Tex` pattern's
delimiter scanning with `markdown_tex_syntax::find_tex`. It preserves
Python's word boundaries, first-body-character restrictions, escaped-dollar
alternative and greedy backtracking, including the last repeated capture.
The full legacy Pattern captures and offsets include trailing newlines.
The matcher reuses the generated CPython 3.12 Unicode 15.0 word class.

The PyO3 entrypoint `find_markdown_tex(data, unicode_version)` returns
`((before, body, last_capture, after),)` for a match and `(None,)` for a
missing match. `None` delegates unsupported Unicode versions, surrogate
strings and inputs exceeding 8 MiB. The adapter also delegates other
Python runtimes, changed pattern text or flags and older wheels.

The flag is off by default and independent of `ZULIP_RUST_MARKDOWN_TEX`
and `ZULIP_RUST_MARKDOWN_NATIVE_INLINE`. The native planner recognizes
the wrapper and retains its guarded Python regex for unsupported TeX.
A matching TeX expression still rejects that entire plan before rendering;
the existing inline engine then invokes the renderer once in registry
order. HTML stash writes, error spans, KaTeX service/CLI selection and
all rendering metadata retain their existing behavior. This is a syntax
migration, not full native TeX handling or a Python file retirement.

Build and install one offline release wheel into `var/tex-syntax-python`
using the preceding section's commands with separate wheel/output paths:

```bash
PYTHONPATH="$PWD/var/tex-syntax-python:$PWD" \
    python rust-backend/tests/test_tex_syntax_bridge.py
PYTHONPATH="$PWD/var/tex-syntax-python:$PWD" \
    ZULIP_RUST_MARKDOWN_TEX_SYNTAX=1 ZULIP_RUST_MARKDOWN_NATIVE_INLINE=1 \
    ./tools/test-backend zerver.tests.test_markdown_tex_syntax \
    zerver.tests.test_markdown zerver.tests.test_markdown_native_inline
PYTHONPATH="$PWD/var/tex-syntax-python:$PWD" \
    python rust-backend/tests/check_tex_syntax_parity.py \
    --max-length 8 --cases 100000 --unicode-scalars --seed 962842 \
    --report var/tex-syntax-parity.json
```

Unset Rust feature flags for the differential. It loads the live Python
`Tex` expression and compares all captures against the actual extension,
using exhaustive short strings over six characters, seeded random inputs
and every Unicode scalar in four contexts. It does not render KaTeX,
exhaust all strings or measure performance. Dedicated rendering tests
also check renderer call order, errors, HTML escaping, complete metadata,
pre-fallback immutability and native acceptance of graphs without TeX.

## Orchestrate TeX handlers through Rust

A compatible extension on Ubuntu 24.04 x86-64 uses Rust for inline TeX
result handling and fenced math paragraph rendering. The handlers work with
either the service or CLI renderer without changing renderer choice, the
syntax rules, or native inline planner. Older wheels retain the Python
handlers. Set `ZULIP_RUST_MARKDOWN_TEX_HANDLERS=0` to use the reference.

The inline bridge calls the live `render_tex` at the handler's existing
registry position. Successful output, including an empty string, goes through
the current HTML stash. Failure creates an atomic `tex-error` span whose body
is escaped by ElementTree during serialization. The display bridge splits on
exactly two LF characters, renders paragraphs in order with `is_inline=False`,
escapes unsuccessful paragraphs with Django's existing helper, and joins with
the same separator. Empty paragraphs and surrogate strings are preserved.
Global callbacks and the HTML stash are resolved at the same points as in
Python, including changes made during rendering. Exceptions propagate without
retrying rendering or stash writes. Finding unclosed fences still skips TeX.

These are PyO3 orchestration bridges using Python renderer and tree callbacks,
not a standalone TeX renderer or a performance claim. The native graph planner
continues to delegate matching TeX before any render callback. This avoids an
eager KaTeX execution followed by another execution after a later plan rejection.
Deferred TeX result effects in the standalone planner, the service HTTP client,
raw-LaTeX conversion and complete Markdown rendering still require migration.
No Python file can be retired based on this flag alone.

Build and install a cached wheel into a separate target directory:

```sh
maturin build --manifest-path rust-backend/Cargo.toml --release --locked --offline \
    --out var/tex-handlers-wheels
python -m pip install --no-index --no-deps --target var/tex-handlers-python \
    var/tex-handlers-wheels/*.whl
PYTHONPATH="$PWD/var/tex-handlers-python:$PWD" ZULIP_RUST_MARKDOWN_TEX_HANDLERS=1 \
    ./tools/test-backend zerver.tests.test_markdown_tex_handlers \
    zerver.tests.test_markdown zerver.tests.test_scheduled_messages zerver.tests.test_reminders
PYTHONPATH="$PWD/var/tex-handlers-python:$PWD" DJANGO_SETTINGS_MODULE=zproject.test_settings \
    python rust-backend/tests/check_tex_handlers_parity.py \
    --cases 20000 --seed 962843 --report var/tex-handlers-parity.json
```

The differential compares both live handlers with their Python fallbacks.
It checks result types, atomic error strings, ordered HTML stash contents and
counter values, callback order, renderer exceptions and unchanged list identity.
The corpus uses controlled renderer results rather than invoking KaTeX for each
input. Separate full-render tests and real CLI probes cover composition with
the renderer and all message rendering metadata.

## Convert KaTeX HTML to raw LaTeX through Rust

On Ubuntu 24.04 x86-64, a wheel with RAW_LATEX_NOTIFICATION_API provides
the PyO3 conversion used by mobile push content and email HTML. The
bridge uses the existing lxml tree, XPath engine and element factory.
It does not parse HTML in Rust or change the notification format.

It retains the absolute `//span[@class='katex']` selection, including siblings
outside a selected subtree and exact class equality. Each original match uses
the first descendant `application/x-tex` annotation's direct text. Empty text
keeps the existing `$$None$$` representation. Replacements discard math markup,
preserve their tails and escape formula text during lxml serialization. Nested
matches use the original XPath snapshot even after an ancestor is detached.
Missing annotations and missing parents propagate their existing errors; prior
replacements remain applied. Exceptions never trigger a second conversion.
Older wheels and other platforms keep the previous behavior, including
the legacy opt-in via ZULIP_RUST_RAW_LATEX=1.

Build and install once from cached dependencies:

```sh
maturin build --manifest-path rust-backend/Cargo.toml --release --locked --offline \
    --out var/raw-latex-wheels
python -m pip install --no-index --no-deps --target var/raw-latex-python \
    var/raw-latex-wheels/*.whl
PYTHONPATH="$PWD/var/raw-latex-python:$PWD" ZULIP_RUST_RAW_LATEX=1 \
    ./tools/test-backend zerver.tests.test_raw_latex_rust \
    zerver.tests.test_push_notifications.TestPushNotificationsContent \
    zerver.tests.test_email_notifications
PYTHONPATH="$PWD/var/raw-latex-python:$PWD" DJANGO_SETTINGS_MODULE=zproject.test_settings \
    python rust-backend/tests/check_raw_latex_parity.py \
    --cases 20000 --seed 962844 --report var/raw-latex-parity.json
```

The differential compares serialized trees, original node references and their
parents, element factory order, partial changes and exceptions. It includes
nested math, namespace and class differences, empty annotations, tails and
controlled factory failures. The focused tests also compare real KaTeX fixtures
and mobile push text. This is an orchestration migration, not an independent
HTML renderer or a performance claim; no whole Python file is retired.

## Handle KaTeX service responses through Rust

`ZULIP_RUST_KATEX_RESPONSE=1` independently opts into the PyO3 response handler
for `KATEX_SERVER=True`. It is off by default. HTTP still uses `KatexSession`,
the fixed localhost URL, existing form fields, shared secret, explicit proxy
bypass and 0.5-second timeout. Request exceptions and their logging stay in
Python, preserving the handled exception context. This is not a native HTTP
client, and no Python file is retired.

The response bridge decodes successful bodies as strict UTF-8 and applies
Python's Unicode `strip`. Status 400 returns `None` without decoding. Other
statuses log their unstripped decoded body once and return `None`. Status
attributes are read at the same decision points as the reference. Decode,
property and logging failures propagate without retrying the request or response
handler. Older wheels retain Python response handling. Local CLI rendering is
independent of this flag.

```sh
maturin build --manifest-path rust-backend/Cargo.toml --release --locked --offline \
    --out var/katex-response-wheels
python -m pip install --no-index --no-deps --target var/katex-response-python \
    var/katex-response-wheels/*.whl
PYTHONPATH="$PWD/var/katex-response-python:$PWD" ZULIP_RUST_KATEX_RESPONSE=1 \
    ./tools/test-backend zerver.tests.test_katex_response_rust \
    zerver.tests.test_tex_rust zerver.tests.test_markdown_tex_handlers
PYTHONPATH="$PWD/var/katex-response-python:$PWD" DJANGO_SETTINGS_MODULE=zproject.test_settings \
    python rust-backend/tests/check_katex_response_parity.py \
    --cases 20000 --seed 962845 --report var/katex-response-parity.json
```

The offline differential compares complete `render_tex` outcomes with controlled
HTTP responses, request failures and warning calls, including invalid UTF-8,
Unicode whitespace, exact POST arguments and error bodies. It does not contact a
KaTeX server or benchmark the transport.

## Normalize KaTeX CLI output through Rust

The existing `ZULIP_RUST_MARKDOWN_TEX=1` opt-in also uses `finish_katex_cli`
when the installed wheel provides it. Valid UTF-8 stdout is decoded in Rust,
CRLF and CR are converted to LF, and successful output is stripped using
Python's Unicode whitespace rules. Empty successful output remains an empty
string. Unsuccessful output is decoded before returning `None`, preserving
encoding errors rather than hiding them behind the process exit status.

Other codecs and malformed UTF-8 use Python's decoding and normalization to
retain exact codec errors, BOM behavior and surrogate results.
[Input encoding](#select-and-encode-katex-cli-input-through-rust) has independent
capability checks. Older wheels use the existing Python output handling after
a single native process execution. Service response handling and
planner fallback are unchanged. No additional flag or dependency is needed.

```sh
maturin build --manifest-path rust-backend/Cargo.toml --release --locked --offline \
    --out var/katex-output-wheels
python -m pip install --no-index --no-deps --target var/katex-output-python \
    var/katex-output-wheels/*.whl
PYTHONPATH="$PWD/var/katex-output-python:$PWD" ZULIP_RUST_MARKDOWN_TEX=1 \
    ./tools/test-backend zerver.tests.test_katex_output_rust zerver.tests.test_tex_rust
PYTHONPATH="$PWD/var/katex-output-python:$PWD" \
    python rust-backend/tests/check_katex_output_parity.py \
    --cases 20000 --seed 962846 --report var/katex-output-parity.json
```

The offline differential checks every Unicode scalar in a fixed newline context,
random bytes across six codecs and focused codec cases. It compares complete
results and exception arguments. This is not an exhaustive test of all byte
strings or a performance benchmark. The renderer, locale boundary and HTTP
transport still prevent retiring `zerver/lib/tex.py`.

## Orchestrate fenced code highlighting through Rust

`ZULIP_RUST_CODE_HIGHLIGHT=1` opts into PyO3 configuration discovery,
`CodeHilite` construction and language metadata serialization. It is off by
default and independent of the block planner. The first `CodeHiliteExtension`
configuration is cached on the preprocessor, including a missing extension.
Constructor options retain their evaluation order and PHP `startinline=True`.
Language aliases use the current Pygments lexer name; unknown languages retain
the requested name for custom playgrounds.

Pygments tokenization, header parsing, lxml parsing/serialization and HTML escaping
still use Python libraries. Highlight execution and its exception handler stay in
Python to retain the active exception context in logs. Constructor, lexer and HTML
errors propagate at their original boundaries without retry. Both native exports
must be present; an older or partially upgraded wheel uses the Python path before
any work. This does not retire a Python file or replace the complete renderer.

```sh
maturin build --manifest-path rust-backend/Cargo.toml --release --locked --offline \
    --out var/code-highlight-wheels
python -m pip install --no-index --no-deps --target var/code-highlight-python \
    var/code-highlight-wheels/*.whl
PYTHONPATH="$PWD/var/code-highlight-python:$PWD" ZULIP_RUST_CODE_HIGHLIGHT=1 \
    ./tools/test-backend zerver.tests.test_code_highlight_rust zerver.tests.test_markdown
PYTHONPATH="$PWD/var/code-highlight-python:$PWD" DJANGO_SETTINGS_MODULE=zproject.test_settings \
    python rust-backend/tests/check_code_highlight_parity.py \
    --report var/code-highlight-parity.json
```

Use a fresh target directory when installing a newly built wheel. pip leaves an
existing target package unchanged unless explicitly asked to upgrade it. The
seeded offline differential compares real Pygments output, complete exception
arguments and cached configuration, including disabled highlighting, aliases,
Unicode, malformed text and custom languages. It is not exhaustive or a benchmark.

## Parse fenced code headers through Rust

`ZULIP_RUST_CODE_HEADER=1` opts into native first-line header matching in
`CodeHilite._parseHeader`. It is off by default and independent of
`ZULIP_RUST_CODE_HIGHLIGHT`. `markdown_code_header::parse_header` preserves
shebang/path greediness, two-or-more colons, the exact CPython Unicode word
and whitespace classes, and matching single/double quotes around `hl_lines`.
The header stays in the displayed source; only leading/trailing LF characters
are removed, as in the original split/join/strip sequence. CR characters and
all other whitespace are retained.

`parse_fenced_code_header(source, unicode_version)` returns
`(normalized_source, optional_header)`, where the header is
`(language, shebang, optional_highlight_lines)`. `None` delegates before any
mutation when Unicode differs from 15.0.0, UTF-8 conversion fails (including
surrogates), or source exceeds 8 MiB. The adapter also delegates for runtimes
other than CPython 3.12, string subclasses and older wheels without the export.
The optional [header value exports](#normalize-fenced-code-header-values-through-rust)
normalize ASCII language names and bounded ASCII line numbers. Other values
retain Python Unicode lowercase, arbitrary precision, digit limits and custom
helper failures. Language, line-number and highlight-line assignments
retain their original order; a failure does not normalize the source or retry.
Pygments, lxml and exception logging remain in their existing paths.

Using cached dependencies in the provisioned Linux development environment:

```bash
maturin build --manifest-path rust-backend/Cargo.toml --release --locked --offline \
    --out var/code-header-wheels
python -m pip install --no-index --no-deps --target var/code-header-python \
    var/code-header-wheels/*.whl
PYTHONPATH="$PWD/var/code-header-python:$PWD" ZULIP_RUST_CODE_HEADER=1 \
    ./tools/test-backend zerver.tests.test_code_header_rust zerver.tests.test_markdown
PYTHONPATH="$PWD/var/code-header-python:$PWD" DJANGO_SETTINGS_MODULE=zproject.test_settings \
    python rust-backend/tests/check_code_header_parity.py --unicode \
    --report var/code-header-parity.json
```

Use a fresh installation target when changing a wheel; retain previous targets
for fallback checks. The parity oracle reads the original regex from the Python
method's AST, checks all Unicode scalars in three fixed contexts, enumerates
short strings and compares randomized complete highlighter state and errors.
It checks that every supported input actually used the native parser. The
`--mutant-remove-header` option deliberately removes the displayed first line
and must produce differences. This is a compatibility corpus, not exhaustive
string coverage or a performance benchmark. Full renderer and TeX deferred
planner effects still need migration before Python files can be retired.

## Escape fenced code HTML through Rust

On Ubuntu 24.04 x86-64, the fenced code renderer uses
`escape_exact_fenced_code(source)` when the wheel has
`FENCED_CODE_ESCAPE_API`. The transformation changes only ampersands,
angle brackets and double quotes, including ampersands in existing
entities. It preserves lone surrogates and the original string object
when nothing changes, and covers both disabled highlighting and the
logged highlighter-error path.

String subclasses keep their custom `replace` behavior in Python.
Older wheels and other platforms keep the previous behavior, including
the legacy opt-in via `ZULIP_RUST_CODE_HIGHLIGHT=1`. Pygments and lxml
remain external Python runtime dependencies.

With a fresh cached wheel installed into a separate target:

```bash
PYTHONPATH="$PWD/var/code-escape-python:$PWD" ZULIP_RUST_CODE_HIGHLIGHT=1 \
    ./tools/test-backend zerver.tests.test_code_escape_rust \
    zerver.tests.test_code_highlight_rust zerver.tests.test_markdown
PYTHONPATH="$PWD/var/code-escape-python:$PWD" DJANGO_SETTINGS_MODULE=zproject.test_settings \
    python rust-backend/tests/check_code_escape_parity.py --unicode \
    --report var/code-escape-parity.json
```

Build with `maturin build --release --locked --offline` and install with
`pip --no-index --no-deps` as above, retaining earlier wheel targets. The oracle
uses the unchanged Python fallback as its reference, checks every Unicode
code point (including surrogates) in a fixed HTML context, enumerates short
strings, randomizes bodies and exercises both sides of the legacy byte-size
limit. It verifies both native interfaces against the Python reference. `--mutant-unescaped-quotes` must report
differences. This is neither exhaustive string testing nor a benchmark.

## Choose unused quote fences through Rust

On Ubuntu 24.04 x86-64, a wheel with FENCED_QUOTE_DELIMITER_API selects
the outer quote fence in Rust for exact Python strings. This reuses
`reminder_quote::unused_fence_length`, the same native scanner already used by
reminder quote construction. It finds backtick runs of at least three at the
start of a line after zero to three ASCII spaces and returns one more backtick
than the longest such run, with a minimum of three. Only LF starts a new line;
CR, Unicode line separators, tabs and other spaces retain their existing
Python regex behavior. Tildes and inline backticks do not affect the result.

The helper's consumers include quote replies, reminders, moderation reports,
onboarding and GitHub/GitLab webhook content. Their imports and formatting stay
unchanged. The matching wheel handles surrogates and large text.
Older wheels and other platforms keep the previous behavior, including
the optional legacy export. String subclasses and a customized regex
stay on their existing paths. A native exception propagates
without retrying. There is no new dependency, routing change or Python-file
retirement, and this does not replace `close_unclosed_fences`.

With a fresh cached wheel in `var/unused-fence-python`:

```bash
PYTHONPATH="$PWD/var/unused-fence-python:$PWD" ZULIP_RUST_MARKDOWN_FENCES=1 \
    ./tools/test-backend zerver.tests.test_unused_fence_rust \
    zerver.tests.test_compose_reply zerver.tests.test_message_report zerver.tests.test_reminders
PYTHONPATH="$PWD/var/unused-fence-python:$PWD" DJANGO_SETTINGS_MODULE=zproject.test_settings \
    python rust-backend/tests/check_unused_fence_parity.py --unicode \
    --report var/unused-fence-parity.json
```

Use the locked/offline build and no-index/no-dependency installation commands
above, retaining earlier targets. The oracle compares the original Python
helper with the native scanner, checks actual acceptance and delegation,
enumerates short strings, tests every Unicode code point in three fixed contexts
and includes both sides of the legacy size limit. `--mutant-short-fence` must report
differences. This is a compatibility corpus rather than exhaustive testing or
a performance benchmark. Deferred TeX, previews and complete renderer/listener
orchestration remain separate migration work.

## Close unclosed quote fences through Rust

`ZULIP_RUST_MARKDOWN_BLOCKS=1` additionally opts `close_unclosed_fences` into
`close_unclosed_markdown_fences(content, default_language=None)` when exported
by the wheel. It composes the existing whitespace normalizer (tab width four)
and block planner, then appends the remaining fences in reverse nesting order.
The original source is preserved byte for byte. CR/CRLF, tabs and stripped
Markdown control characters affect fence detection only. Quotes inherit the
default language, spoilers reset it, and code/math blocks do not nest.

This bypasses construction of Python Markdown handlers for supported inputs.
It does not render code, TeX or spoilers. The existing flag stays off by default.
Older wheels, string subclasses, surrogate-containing source or default
languages, and source over 8 MiB use the Python path before native effects.
Other Unicode defaults use Python's lowercase rules, while the original
default spelling remains part of the plan for Python callbacks.
Native exceptions propagate without retry. No dependencies, HTTP routes or
Python file retirements are added.

Build with the existing `--locked --offline` wheel commands and install with
`--no-index --no-deps` into a fresh `var/close-fences-python` target:

```bash
PYTHONPATH="$PWD/var/close-fences-python:$PWD" ZULIP_RUST_MARKDOWN_BLOCKS=1 \
    ./tools/test-backend zerver.tests.test_close_fences_rust \
    zerver.tests.test_compose_reply zerver.tests.test_markdown
PYTHONPATH="$PWD/var/close-fences-python:$PWD" DJANGO_SETTINGS_MODULE=zproject.test_settings \
    python rust-backend/tests/check_close_fences_parity.py \
    --report var/close-fences-parity.json
```

The seeded differential disables the reference's Rust block/fence/whitespace
bridges. It compares complete strings, verifies acceptance and delegation, and
covers nested fences, default languages, whitespace and size boundaries.
`--mutant-reverse-order` must report differences. This is a compatibility
corpus, not exhaustive testing or a performance benchmark. Whole-graph TeX
preflight, deferred rendering effects and full renderer/listener orchestration
remain separate work.

## Normalize fenced code header values through Rust

The existing default-off `ZULIP_RUST_CODE_HEADER=1` bridge also uses
`normalize_fenced_code_language` and `parse_fenced_highlight_lines` when
available. Rebuild the wheel to enable these exports. ASCII language names
use ASCII lowercase; non-ASCII names retain Python's contextual Unicode
lowercase. Line numbers accept signed ASCII decimal integers and Python's
underscore separators, preserving duplicates, order, zero and negative values.
Invalid accepted syntax produces an empty list, including a valid prefix
followed by an invalid token.

Non-ASCII expressions, numbers outside signed 64-bit range, tokens of 640 or
more bytes, surrogates and expressions above 8 MiB delegate to Python. The token
limit preserves CPython's configurable decimal conversion limit, including long
runs of leading zeros. A replaced `parse_hl_lines` helper always runs in Python.
Missing exports in older wheels delegate independently. Language assignment,
line-number options, highlight options and source assignment retain their
existing order, including partial state on an exception. Native exceptions
propagate without retrying the Python parser.

```bash
ZULIP_RUST_CODE_HEADER=1 ./tools/test-backend zerver.tests.test_code_header_rust
python rust-backend/tests/check_code_header_values_parity.py \
  --report /tmp/code-header-values-parity.json
```

The deterministic oracle compares actual extension results with Python-Markdown,
including short syntax combinations, random signed integers, every Unicode
scalar and surrogate in separator position, and size/digit boundaries. Delegated
cases are counted separately. `--mutant-drop-sign` must reject a deliberately
incorrect sign conversion. The existing header oracle additionally compares
complete highlighter states and exceptions. Neither oracle is a benchmark or an
exhaustive test of all strings. Pygments, lxml and the fallback header methods
remain Python dependencies; this bridge does not retire a Python module.

## Issue KaTeX service requests through Rust

The existing default-off `ZULIP_RUST_KATEX_RESPONSE=1` bridge also uses
`request_katex_service` when available. Request and response exports are checked
independently, so an older wheel retains its existing response bridge and the
Python request path. The request bridge constructs the fixed localhost URL,
form data and proxy override and invokes the live `KatexSession().post` once.
It keeps the existing `OutgoingSession` timeout, HTTP policy and connection
handling; no new HTTP client or dependency is introduced.

Session construction, method lookup, port formatting, inline-mode truthiness,
secret lookup and the request retain Python's evaluation order. Content is
passed without encoding or normalization, including surrogate strings. The
service secret remains in form data, and the fixed localhost request retains
`proxies={"http": ""}` to bypass Smokescreen intentionally. This bridge never
retries a failed request or falls back after a request has begun.

The `try`/`except` and warning calls stay in Python. This preserves the active
handled exception visible to logging callbacks and the request exception as
`__context__` if logging itself fails. Response decoding remains outside the
request catch. CLI selection and native planner delegation are unchanged.
This is request orchestration through the existing Python HTTP client, not a
standalone Rust transport or a Python module retirement.

Build a fresh wheel with `maturin build --release --locked --offline` and install
it into a separate target with `pip install --no-index --no-deps --target`:

```bash
PYTHONPATH="$PWD/var/katex-request-final-python:$PWD" \
    ZULIP_RUST_KATEX_RESPONSE=1 ./tools/test-backend \
    zerver.tests.test_katex_request_rust zerver.tests.test_katex_response_rust
PYTHONPATH="$PWD/var/katex-request-final-python:$PWD" \
    DJANGO_SETTINGS_MODULE=zproject.test_settings \
    python rust-backend/tests/check_katex_response_parity.py \
    --require-request-bridge --seed 962853 --cases 20000 \
    --report /tmp/katex-request-parity.json
```

The offline oracle compares results, exceptions, request arguments and warnings
with the live Python implementation, and requires exactly one native request
call per native case. `--mutant-display` must reject an inverted display-mode
field. Tests additionally cover factory failures, exception context, live
settings, callback evaluation order, partial wheel capabilities and CLI
isolation. Controlled sessions avoid network traffic; this is not an HTTP
transport benchmark or exhaustive input coverage.

## Select and encode KaTeX CLI input through Rust

The default-off `ZULIP_RUST_MARKDOWN_TEX=1` CLI bridge independently checks
`select_katex_encoding` and `encode_katex_input`. The selector honors UTF-8 mode
before reading the live locale encoding. Exact strings with canonical UTF-8
codec names are copied into bytes in Rust. Other codecs, string subclasses and
surrogate errors use the original Python `encode` method. No newline, NUL or
Unicode normalization is performed on stdin.

Encoding selection stays outside the `NotImplementedError` process fallback;
input encoding stays inside it, at the original point before process creation.
An unavailable locale therefore propagates, while an encoder that explicitly
raises `NotImplementedError` retains the existing subprocess fallback. Ordinary
encoding errors propagate without starting or retrying a process. Missing
exports delegate independently, including with wheels that already support
native process creation and output normalization. Linux, encoding-warning and
subprocess callback guards remain in force.

Using a locked offline wheel installed with `--no-index --no-deps` into
`var/katex-input-python`:

```bash
PYTHONPATH="$PWD/var/katex-input-python:$PWD" \
    ZULIP_RUST_MARKDOWN_TEX=1 ./tools/test-backend \
    zerver.tests.test_katex_input_rust zerver.tests.test_katex_output_rust \
    zerver.tests.test_tex_rust
PYTHONPATH="$PWD/var/katex-input-python:$PWD" \
    python rust-backend/tests/check_katex_input_parity.py \
    --unicode-scalars --seed 962854 --cases 20000 \
    --report /tmp/katex-input-parity.json
```

The oracle compares encoded bytes and complete error arguments against Python
for every Unicode code point, including surrogates, in a fixed stdin context,
plus seeded random strings across twelve codecs. `--mutant-newlines` must reject
a deliberately normalized CRLF sequence. Focused tests cover live encoding
selection, independent wheel capabilities, custom encoders and fallback/error
boundaries. These checks do not exhaust all strings or benchmark encoding.
Python codec fallbacks, CLI selection and exception handling remain dependencies;
this bridge does not retire `tex.py` or activate standalone HTTP routes.

## Decode successful KaTeX HTTP responses through Rust

With the existing default-off `ZULIP_RUST_KATEX_RESPONSE=1`, successful
responses containing exact `bytes` with valid UTF-8 now decode and strip in
Rust. The shared Python whitespace predicate includes U+001C through U+001F.
Internal CRLF, CR, NUL and other characters remain unchanged; HTTP responses
do not use the CLI's universal newline conversion. Empty bodies and bodies
larger than 8 MiB keep the original behavior.

Invalid UTF-8 delegates to the original decoder to preserve the complete
`UnicodeDecodeError`. Bytes subclasses, bytearrays and custom content objects
retain their live `decode().strip()` methods, including their exceptions.
Response attributes are read at the same decision points. Error statuses,
request handling, logging, the disabled flag and older wheels keep their
existing behavior. No request or renderer callback is retried.

After an offline wheel build and installation into `var/katex-http-text-python`:

```bash
PYTHONPATH="$PWD/var/katex-http-text-python:$PWD" \
    ./tools/test-backend zerver.tests.test_katex_response_rust
PYTHONPATH="$PWD/var/katex-http-text-python:$PWD" \
    python rust-backend/tests/check_katex_http_text_parity.py \
    --report /tmp/katex-http-text-parity.json
```

The differential checks every Unicode scalar at the boundaries and inside a
fixed body, all byte strings of length zero through two, seeded random bytes,
and size boundaries. It compares exception types and full arguments. The
`--mutant-ascii-strip` control must fail on Unicode whitespace. This is a
finite corpus, not exhaustive string coverage or a performance benchmark.
This computation remains a PyO3 bridge; HTTP transport, renderer orchestration
and Python module retirement remain separate migration work.

## Preflight deferred TeX outcomes without rendering

`markdown_tex_preflight::preflight` is a pure Rust preparation API for the
native inline planner. Pattern kind 22 uses the existing native TeX matcher.
Before exposing renderer arguments, preflight checks the entire graph for
every combination of successful and failed formulas. Each branch keeps its
own error spans, inline stash variants, HTML counter, link destinations and
titles. All branches must agree on the ordered renderer arguments, including
duplicates. A late unsupported URL, guard, or resource limit rejects the
whole preflight without renderer callbacks or host mutations.

The bounds are six formulas, 64 outcome combinations, 100,000 retained graph
items and 8 MiB of retained text. Larger inputs delegate. Guards must be pure
and may run repeatedly. Callers must validate the live handler registry,
CPython/Unicode syntax compatibility, authorized snapshots and HTML stash
semantics before supplying inputs. `calls()` exposes the certified arguments;
`into_plan()` selects an existing branch and fills its reserved raw HTML
blocks. An empty successful rendering is distinct from failure. Selection
does not run handlers, reparse rendered HTML or retry an unsupported plan.
A result-count mismatch is a caller protocol error and must propagate.

This API is **not connected to the Python adapter**. The default and opt-in
native planners still delegate matching TeX before rendering. The prefix
checkpoints below prepare exception-state handling. Applying them to the host
and measuring enumeration cost remain prerequisites for a separate opt-in
adapter; a final-state certificate alone cannot retire any Python module.

With the existing cached Rust dependencies and provisioned Python environment:

```bash
cargo test --manifest-path rust-backend/Cargo.toml --locked --offline \
    --features native-markdown --test tex_preflight
cargo build --manifest-path rust-backend/Cargo.toml --locked --offline \
    --features native-markdown --example tex_preflight
python rust-backend/tests/check_tex_preflight_parity.py \
    --probe rust-backend/target/debug/examples/tex_preflight \
    --seed 962856 --cases 2000 --report /tmp/tex-preflight-parity.json
```

The oracle compares graphs, shared stash and parent identities, atomic text,
ancestors, renderer argument order, raw HTML blocks and counters with the live
Python handlers. It varies registry precedence, nested nodes, tails, atomic
input and mixed normal outcomes. `--mutant-error-class` must reject a changed
error-span class. These finite checks do not cover renderer exceptions or
benchmark the branch enumeration; no runtime activation or speedup is claimed.

## Checkpoint deferred TeX before each renderer call

`TexPreflight::begin()` returns the certified state immediately before the
first renderer call and a single-use `TexPending` continuation. Apply that state
before invoking the renderer with `body()` and `is_inline=True`. On a normal
return, `complete(Some(html))` or `complete(None)` consumes the continuation and
selects the next checkpoint, or the final state with no pending call. Empty
successful HTML remains distinct from failure. Selection neither invokes guards
nor searches Markdown, and renderer HTML stays raw. A continuation cannot be
cloned or completed twice.

If rendering raises, retain the applied state and any changes made by that
callback, drop the continuation and propagate the original exception. Never
complete it, fall back, or render again after an exception. Preflight retains
one checkpoint for each distinct prefix of normal outcomes, under the same
100,000-item and 8 MiB budgets as the final plans. Rejection still occurs before
any renderer effect. Original tails remain present while their inline handlers
run; paragraph text has already been cleared. Detached stash nodes, ancestor
stacks, parent order, preceding entities and successful HTML all reflect the
original callback position.

Checkpoint metadata contains cumulative effects **only up to that call**.
Host integration must preserve arena identities across checkpoints, apply
attachment suffixes once, union mention sets, reconcile raw HTML counters and
preserve existing metadata. It must also guard the live registry and helpers
and account for renderer mutations before replacing subsequent host state.
This pure Rust protocol does not apply host checkpoints or catch exceptions.
It has no Python adapter, new flag, default routing change or Python retirement.

The existing oracle can raise a sentinel exception at every possible callback
position, after mixtures of normal success and failure:

```bash
python rust-backend/tests/check_tex_preflight_parity.py \
    --probe rust-backend/target/debug/examples/tex_preflight \
    --seed 962857 --cases 2000 --checkpoints \
    --report /tmp/tex-checkpoint-parity.json
python rust-backend/tests/check_tex_preflight_parity.py \
    --probe rust-backend/target/debug/examples/tex_preflight \
    --cases 0 --checkpoints --mutant-clear-tail \
    --report /tmp/tex-checkpoint-mutant.json
```

The mutant command must fail. The oracle compares exception arguments, partial
graphs, stash and parent identities, atomic text, ancestors, HTML blocks and
counters, registry sorting and preservation of seeded rendering metadata.
Rust tests also exercise every outcome prefix through six formulas and check
that later attachment and mention effects have not been committed early.
These finite comparisons do not test a live Python commit adapter, arbitrary
callback mutations or production performance.

## Apply cumulative inline checkpoints to Python objects

The internal PyO3 `MarkdownInlineCheckpoint(processor, originals, ordered)`
committer prepares host application separately from renderer execution. Pass
the original Elements in the planner's arena order and the sorted registry
priority snapshot. Construction records the HTML counter and stash length
without changing the graph, registry or rendering metadata.

`apply(plan, paths, has_image, html_blocks)` accepts the existing native inline
plan tuple and cumulative effects from a certified prefix or final state. It
retains original Element and attribute-dictionary identities, creates new
arena Elements once, and reuses those Elements in later trees, stashes and
parent maps. Shared and detached nodes remain shared. Stash and parent-map
dictionaries are initialized on first application and updated in place on
later applications. Atomic strings and dictionary insertion order are restored.
The registry priority list is updated in place only when the plan uses it.

For deferred TeX, pass the state's `ancestor_history` as the optional fifth
argument. Each entry is the final value of a previous traversal's ancestor
list; `plan` contains the current list's value. Repeated checkpoints in the
same traversal update one Python list in place, including nested push/pop.
Moving to another traversal finishes earlier lists and selects a distinct
list, even when its value is equal. References retained by earlier callbacks
therefore observe the same later values and identities as Python-Markdown.
Skipped traversals are included. Histories cannot shrink or rewrite retired
lists, and applications cannot switch between history and legacy mode.
The pure preflight retains histories under its existing shared text/item
budget and separate per-pass limits; ordinary planners do not retain them.

HTML and attachment paths append only their new suffixes, including repeated
paths and empty successful HTML. Mention sets receive new IDs without losing
existing entries; flags preserve previous true values. HTML counters advance
from the captured counter independently of the initial raw-block list length.
Before modifying the host, inconsistent graph indices, stash variants,
shrinking effect prefixes, changed new-node definitions, and unexpected HTML
lengths or counters raise `ValueError`. An error during host mutation preserves
the original exception and partial state and permanently poisons the committer;
another application raises `RuntimeError`. Python reference cycles through the
processor, Elements, ancestor lists or priority snapshot participate in garbage
collection.

This is an **unconnected internal building block**, with no new flag, production
consumer, default activation or Python retirement. Callers must still guard
the live registry, helpers, runtime and snapshots before any effect. They must
certify the entire graph, apply a checkpoint before each original callback,
and propagate renderer exceptions without fallback or retry. It does not guard
renderer mutations to the graph or ancestor lists, preserve identity for
immutable strings (including the strings inside ancestor lists), or bind the
Rust continuation to the Python committer.
Those contracts and enumeration benchmarks remain prerequisites for activation.

The host differential applies whole chains of prefixes and final states to
real Python-Markdown processors. It compares live graphs, shared/stashed node
identities, atomic text, parents, ancestors, HTML and counters with snapshots
taken at the reference renderer's original callback positions. Seeded original
attributes and rendering metadata remain intact. The diagnostic transport omits
the registry-used bit, so that decision is supplied by the reference here and
tested separately by the existing native engine suites. Retained ancestor
aliases are compared at every callback and completion, including their values
and pairwise identities. The probe's optional `history` field exposes retired
lists without changing its original transport.

```bash
PYTHONPATH="$PWD/var/ancestor-history-final-python:$PWD" \
    python -m unittest zerver.tests.test_markdown_inline_checkpoint
cargo build --manifest-path rust-backend/Cargo.toml --locked --offline \
    --release --features native-markdown --example tex_preflight
PYTHONPATH="$PWD/var/ancestor-history-final-python:$PWD" \
    python rust-backend/tests/check_inline_checkpoint_parity.py \
    --probe "$CARGO_TARGET_DIR/release/examples/tex_preflight" \
    --seed 962859 --cases 2000 --report /tmp/ancestor-history-parity.json
PYTHONPATH="$PWD/var/ancestor-history-final-python:$PWD" \
    python rust-backend/tests/check_inline_checkpoint_parity.py \
    --probe "$CARGO_TARGET_DIR/release/examples/tex_preflight" \
    --cases 0 --mutant-duplicate-html --report /tmp/host-checkpoint-mutant.json
PYTHONPATH="$PWD/var/ancestor-history-final-python:$PWD" \
    python rust-backend/tests/check_inline_checkpoint_parity.py \
    --probe "$CARGO_TARGET_DIR/release/examples/tex_preflight" \
    --cases 0 --mutant-replace-ancestors --report /tmp/ancestor-history-mutant.json
```

Both mutant commands must fail. These finite tests do not establish production
renderer integration or performance.

## Locate the KaTeX CLI through Rust

With the existing opt-in `ZULIP_RUST_MARKDOWN_TEX=1`, wheels exporting
`locate_katex_cli` select the packaged production script or development
script in Rust. The resolver calls the live Python path helpers and
returns the original path object after its file check, preserving
platform behavior, exceptions, and evaluation order. Missing scripts
still log once and return without spawning a process. Wheels exporting
`katex_native_cli_allowed` also evaluate the Linux, encoding warning,
and subprocess identity guards in Rust. Guard evaluation still short
circuits in the original order, and replacing either subprocess hook
still selects the Python runner. Older wheels can support either
capability independently. The HTTP service, encoding, and fallback
policies are unchanged.

A targeted check uses the actual Python dispatch and a fresh extension
with controlled settings and storage resolution. It covers the two
paths, missing files, resolver and filesystem errors, and a local
Node.js pipe fixture. From a shell with the Python test dependencies:

```sh
cargo build --manifest-path rust-backend/Cargo.toml --locked --offline --features python --lib
extension_dir=$(mktemp -d)
ln -s "$PWD/rust-backend/target/debug/lib_zulip_backend.so" "$extension_dir/_zulip_backend.so"
PYTHONPATH="$extension_dir:$PWD" python rust-backend/tests/check_katex_cli_location.py -v
```

This Linux check does not require Django services or verify the real
production static-file manifest.

## Transfer deferred TeX checkpoints to Python

The internal `preflight_markdown_tex_checkpoint` export accepts a graph
snapshot and a registry limited to native HTML entities and TeX. It
returns no plan for unsupported or over-budget inputs, before any
callback or host mutation. A returned `MarkdownTexCheckpoint` exposes
the next renderer argument as `body` and transfers a checkpoint once
with `take_checkpoint()`. The tuple and ancestor history are accepted
by the existing `MarkdownInlineCheckpoint.apply` committer.

Only after applying the checkpoint and receiving a normal renderer
result may a caller use `complete(result)`. It consumes one continuation
and returns the next checkpoint. `None` is ordinary failure; an empty
string is a successful rendering. If the renderer raises, the caller
must discard the continuation and propagate the original exception after
preserving its effects. This transport checks ownership and sequencing,
not whether the caller actually applied the checkpoint or ran a callback.

With the same Linux extension setup as the previous section:

```sh
PYTHONPATH="$extension_dir:$PWD" python rust-backend/tests/check_tex_checkpoint_transport.py -v
PYTHONPATH="$extension_dir:$PWD" python -m unittest zerver.tests.test_markdown_inline_checkpoint
```

This interface is not connected to the live renderer or any feature flag.
Live registry and helper guards, immutable object identity, callback
mutation handling, and cost bounds require further verification before
activation. This is not a replacement for the Python renderer.

## Format fenced block quotes through Rust

With `ZULIP_RUST_MARKDOWN_FENCES=1`, a capable extension prefixes every
LF-separated line with `> `. LF, including terminal LF, is the only
separator. Empty lines are still quoted, and CR, NUL, and Unicode are
preserved. The path delegates subclasses, invalid UTF-8 from Python
surrogates, and output larger than 8 MiB without altering the fallback.
Wheels without the formatter and disabled flags retain the Python path.

Using the same Linux extension setup:

```sh
PYTHONPATH="$extension_dir:$PWD" python rust-backend/tests/check_fenced_quote_parity.py -v
```

This check extracts the actual source method and compares opt-in and
old-wheel dispatch with Python. It does not exercise the complete
provisioned Django Markdown stack.

## Assemble fenced spoilers through Rust

On the same opt-in path, a capable extension assembles spoiler fragments
and invokes the current Python placeholder method at each of the original
three call sites. A callback can replace the method for the next call.
The original error types and side effects remain observable. If fragments
are not exact UTF-8 strings or exceed the native join budget, Python joins
the already-collected fragments without invoking any callback again.
A missing export selects the original implementation.

The fenced-quote parity script also tests these contracts, including
all three throwing positions and an invalid fragment discovered at join.

## Preserve untouched Python text identities at TeX checkpoints

The experimental `take_checkpoint_with_text()` path also transfers the
planner's original text/tail provenance bits. Pass them as the optional
`untouched_text` argument of `MarkdownInlineCheckpoint.apply` after the
ancestor history. Only slots that have never been rewritten in the plan
can retain their original Python object; equal text is not evidence of
provenance. A slot still visible at a renderer boundary keeps its exact
string or `AtomicString` identity even when another slot has changed.

The committer rejects an inconsistent slot or a replacement of a
previously protected object before performing any new host writes.
This includes an equal-valued replacement by a callback. This is stale
snapshot detection, not recovery from arbitrary callback mutations:
after a renderer effect, do not switch to the legacy renderer or retry.
The older two-item transport and existing callers without provenance
continue to work. The live renderer and its feature flags are unchanged.

## Detect stale Python registries between TeX checkpoints

An experimental caller can call `protect_registry()` before planning and
before applying any checkpoints. The committer then checks the exact
Python-Markdown registry, its handler mapping, priority list and
entries, and sorted flag before each apply. Its own successful
in-place sort updates the expected order. A later change is rejected
before additional host writes, without undoing the earlier renderer
callback. Callers must not retry or switch the renderer after effects.

This is a structural identity check, not a proof that a mutable handler
or helper has retained its behavior. A live adapter still must certify
the registry semantics, helpers, and callback effects before enabling
the checkpoint path.

## Finalize fenced blocks through Rust

A compatible wheel on Ubuntu 24.04 x86-64 runs shared fenced block
completion in Rust. Set `ZULIP_RUST_FENCED_BLOCK_COMPLETION=0` to use
the reference when the broader fenced Markdown flag is not active. It still looks up the formatter, placeholder, output and pop
callbacks at their original call positions. Python performs the string
join and split so custom objects, lone surrogates, and errors retain
their original behavior. A failure stops at the first unsuccessful
operation and preserves any preceding writes without retry or fallback.
An empty block only pops its handler. Disabled flags and older wheels
run the existing Python implementation.

The fenced-quote parity script exercises the source completion method
with dynamic output replacements and a failure injected at each stage.

## Dispatch fenced block lines through Rust

A compatible wheel on Ubuntu 24.04 x86-64 prepares each line in the
base fenced block handler in Rust. Set `ZULIP_RUST_FENCED_BASE_LINE=0` to use
Python unless the broader fenced Markdown opt-in is enabled. It preserves dynamic Python
`rstrip` and rich comparison (including the comparison's truth test).
On a closing marker it calls the live `done` method. Otherwise it resolves
the live append method and only then performs the second `rstrip`,
matching Python's evaluation order. Specialized quote and spoiler
handlers and old wheels keep their existing behavior.

The fenced-quote parity script tests Unicode whitespace, lone surrogates,
dynamic equality and exact error propagation at each dispatch stage.

## Dispatch nested quote and spoiler lines through Rust

A compatible wheel on Ubuntu 24.04 x86-64 shares Rust's closing marker
check across the base, quote, and spoiler handlers. Set
`ZULIP_RUST_FENCED_NESTED_LINE=0` to use Python for nested lines unless the
broader fenced Markdown opt-in is enabled. A nested line is
passed unchanged to the live `check_for_new_fence` callback with its
original processor and output. Quotes pass their current
`default_language` keyword; spoilers do not pass that keyword. The
handler resolves the callback and the arguments in Python's original
order and propagates exceptions without repeating an effect. Older wheels
and disabled flags keep the Python handlers.

The fenced-quote parity script exercises both source methods, the
specialized language behavior, and callback failures without starting a
Django test database.

## Dispatch new fenced blocks through Rust

On Ubuntu 24.04 x86-64 a compatible wheel handles the result from the
original fence parser in Rust. Set `ZULIP_RUST_FENCED_NEW_DISPATCH=0` to use
Python unless the broader fenced Markdown opt-in is enabled. On the Rust path, it appends an unmatched line unchanged, or
selects the default language, calls the live handler factory, and pushes
the handler. Python overrides of the parser stay on the Python path
before parsing begins, preserving custom return values and exceptions.
Wheels without this export and disabled flags keep the legacy dispatch.

The fenced-quote parity script now runs the actual handler stack with
a real Markdown HTML stash, deterministic code/math formatters, and no
Django services. It checks nested quotes and spoilers, inherited
languages, unfinished fences and validator errors.

## Select fenced block handlers through Rust

A compatible wheel on Ubuntu 24.04 x86-64 selects the quote, math,
spoiler, or code handler for an exact Python string or `None` in Rust.
Set `ZULIP_RUST_FENCED_HANDLER_FACTORY=0` to use Python unless the broader
fenced Markdown opt-in is enabled. It keeps
Python Unicode lowercasing for the code language passed to the factory,
including lone surrogates. Factories are resolved at the original call
site, retain their original arguments and exceptions, and run only once.
A string subclass or another custom language object is delegated
before lowercasing; wheels without the new export use Python.

The fenced-quote parity script tests live replacement factories, all
four choices, Unicode lowercasing, and a subclass with an overridden
`lower` method.

## Finish fenced input through Rust

A compatible wheel on Ubuntu 24.04 x86-64 uses Rust to drain the
current parser stack with Python's live `done` methods, then applies the existing
trailing-empty-line compatibility rule. It rereads the stack after
each callback and preserves dynamic length, indexing, comparison,
and append behavior. Any exception stops the sequence without retry.
Disabled flags and older wheels retain the Python path.

The fenced-quote parity script uses the source EOF method in the real
nested handler fixture and checks stack replacement, padding, and errors.

## Dispatch fenced input lines through Rust

A compatible wheel on Ubuntu 24.04 x86-64 dispatches the unplanned
stream of input lines through Rust. Set `ZULIP_RUST_FENCED_INPUT_DISPATCH=0`
to use the reference unless the broader fenced Markdown opt-in is enabled. It advances the Python iterator once
per line and resolves the current handler at index `-1` after each advance.
Line objects are passed unchanged; a handler can replace the stack and an
exception stops dispatch without retry. The existing block planner keeps
priority and its materialized lines still feed the ordinary dispatch if it
declines. Disabled flags and older wheels retain the Python loop.

The parity script covers the real nested Markdown stack, successful and
declined plans, iterator and callback failures, and line lifetime across
iterator advances.

## Validate fenced curl examples through Rust

When the existing fenced Markdown opt-in is enabled and the installed
extension supports this validator, Rust finds the first invalid curl line
in an ordinary list of strings. It preserves the legacy substring rule,
including the optional literal `sS` pair, not separate `s` or `S`.
Python still constructs the exact original rendering error and trims the
original line. Custom containers and strings, lone surrogates encountered
before any error, a replaced regex search, old wheels, and the default
configuration keep the Python validation path.

The parity script compares the source validator across historical flag
and quoting cases, 2,000 seeded input sets, and real Markdown fenced
handler success and failure.

## Measure fenced Markdown parity and performance without Django setup

With the local PyO3 extension importable (prefer an optimized build for
timings), run these from the repository root:

```sh
CARGO_NET_OFFLINE=true cargo build --manifest-path rust-backend/Cargo.toml --locked --release --features python --lib
python rust-backend/tests/check_fenced_quote_parity.py
python rust-backend/tests/benchmark_fenced_markdown.py --iterations 200 --repeats 7
```

The fixture loads the source fenced extension, preprocessor and code
formatter into Python-Markdown. It compares final HTML, stash contents
and validation errors across Python, opt-in Rust and a wheel without the
new entry points. The rendering test covers 88 inputs with and without
Pygments and with and without a realm default. The benchmark interleaves
Python and Rust, checks parity first, and reports median per-conversion
times and Rust/Python ratios. The fixture supplies a realm setting and
a deterministic TeX stub; it does not exercise full Zulip rendering,
production traffic or the actual TeX service.

To isolate the net cost of optional line dispatch and handler adapters,
run the same optimized extension with fixture-only omissions. Each mode
must match Python's HTML and stash before being timed.

```sh
python rust-backend/tests/benchmark_fenced_markdown.py --isolate-exports --samples plain code nested batch \
  --highlight off --iterations 240 --repeats 10 --report fenced-no-highlight.json
python rust-backend/tests/benchmark_fenced_markdown.py --isolate-exports --samples plain code nested batch \
  --highlight on --iterations 240 --repeats 10 --report fenced-with-highlight.json
```

The JSON includes the omitted exports, timing order, and paired ratios
within each repeat. The numerator and denominator are named in each key.
Use a multiple of ten repeats for equal position counts in the five-mode
experiment. The [recorded sample](https://github.com/mlkmhd/zulip-gold/blob/main/rust-backend/tests/fenced_markdown_export_omission_sample.json)
shows a net contribution for both omissions on the batched fixture, but
does not measure individual call cost. Interactions and measurement noise
remain; this is not a production performance or compatibility result.

### Isolate the fenced parser and handler factory

Use `--isolate-parser-factory` instead of `--isolate-exports` to
compare six modes: all Python, all Rust, and four Rust modes with the
line adapters held off. Those four switch the parser and handler factory
independently between Rust and their source Python implementations.
The new-block dispatcher stays Rust in all four: the Python parser
override changes only the fixture's parser namespace and preserves the
original-parser guard.

```sh
python rust-backend/tests/benchmark_fenced_markdown.py --isolate-parser-factory \
  --samples plain code nested batch --highlight both --iterations 240 --repeats 12 \
  --report fenced-parser-factory.json
```

Use a multiple of twelve repeats for equal timing-order position counts.
The [recorded sample](https://github.com/mlkmhd/zulip-gold/blob/main/rust-backend/tests/fenced_markdown_parser_factory_sample.json)
shows no consistent stand-alone parser or factory improvement in the
batch, and a residual Python/Rust gap after both omissions. There is no
basis here to change the production dispatch or defaults.

### Compare one batch planner call with per-line crossings

The fixture can exercise the existing opt-in `plan_markdown_blocks`
route with the per-line Rust adapters disabled, or together with the
rest of the fenced bridge. In the isolated planner-only mode, native
planning runs once per supported input, then Python performs the actual
formatting. A declined plan stays on the Python path.

```sh
python rust-backend/tests/benchmark_fenced_markdown.py --compare-planner \
  --samples plain code nested batch --highlight both --iterations 240 --repeats 8 \
  --report fenced-batch-planner.json
```

The [recorded sample](https://github.com/mlkmhd/zulip-gold/blob/main/rust-backend/tests/fenced_markdown_batch_planner_sample.json)
shows the planner-only mode about 12% faster than scalar Rust without
Pygments and 7% faster with Pygments on the batched fixture. The advantage
over Python on that fixture was smaller (about 2%); plain highlighted
input was slower than Python. The Python formatter and validators
remain active. This is service-free evidence, not end-to-end Zulip
parity or a basis for enabling a default.

### Check planner parity through the actual Zulip Django renderer

The integration check is separate from the service-free fixture. It
compares complete `do_convert` results for fenced Markdown cases in the
repository's Markdown fixtures, plus three targeted inputs, with and
without a persisted synthetic realm. It also requires real KaTeX
output and the realm's default code language. Only the planner varies;
the synthetic rows are rolled back.

The check also invokes the actual message-rendering entry point for five
unsent direct-message examples in the synthetic realm. It compares the
rendered HTML and metadata using persisted users, a recipient group, a
realm linkifier and an alert word. Positive assertions cover the mention,
alert and link outside the fence, and make sure the same content inside
code is not interpreted as active metadata. It does not send messages or
notifications.

Use a **disposable** checkout and cached matching dependencies. In the
snapshot, generate fresh development settings with
`scripts/setup/generate_secrets.py --development`; do not copy actual
settings or credentials. Provide the generated emoji data matching
`generate_sha1sum_emoji` and the KaTeX package version pinned in the lockfile.
Put the locally built optimized extension on `PYTHONPATH`.

Start a disposable PostgreSQL cluster with peer authentication, an
owner-only (0700) Unix socket directory and `listen_addresses=''`.
Create only its `zulip_test` database, load the existing `pgroonga`
extension, and apply the real Django migrations. Use a local settings
module inheriting `zproject.test_settings` and override only the test
database connection to that socket, its port, the peer role and an
empty password. Do not use an existing database or change any host
service or global settings. Stop the cluster after the check.

With that settings module and no Rust flags set, run:

```sh
DJANGO_SETTINGS_MODULE=isolated_test_settings PYTHONPATH="$NATIVE_EXTENSION_DIR:$PWD" \
  python rust-backend/tests/check_fenced_django_parity.py --socket-directory "$PG_SOCKET_DIR"
```

The check refuses non-test settings or a PostgreSQL listener on TCP,
and blocks Python socket connections other than the guarded libpq
connection. It does not exercise the complete Zulip test suite, client
requests, or deployment-level performance.

### Replay fenced block plans in Rust

When `ZULIP_RUST_MARKDOWN_BLOCKS=1`, a wheel with the new replay export
can execute the plan inside Rust for standard fenced preprocessors and
plain output lists. It applies text, open and close operations without
building a Python tuple for every line. Adjacent text lines are appended
in bulk only for standard handlers and exact list destinations. Custom
destinations are appended one line at a time against the live stack.
Python still owns handler creation, content validation, HTML stash,
formatting (including Pygments and TeX), and EOF behavior. Unsupported
input declines before replay effects; callback exceptions propagate
without retry. Old wheels and custom preprocessors retain scalar replay.

The optimized sample comparison uses identical code and disables only
the replay export for the scalar reference:

```sh
python rust-backend/tests/benchmark_fenced_markdown.py --compare-native-replay \
  --samples plain code nested batch long-code --highlight both \
  --iterations 360 --repeats 12 --report fenced-native-replay.json
```

On one local run, the 100-line non-highlighted code sample took about 6%
less time than the old Rust planner with scalar Python replay. Its
highlighted counterpart was effectively unchanged and the mixed batch
took about 1% more time. This is a migration behind the existing flag,
not a general performance improvement or a change to production defaults.

## Render plain reply links for mobile clients through Rust

With `ZULIP_RUST_PLAIN_REPLY_LINKS=1`, the PyO3 extension checks the
existing mobile client names, renders plain reply-link HTML, and selects
the requested HTML fields in one batch for ordinary dictionaries.
This is a delivery-side transformation; stored HTML and web rendering
are unchanged. Exact client names remain case-sensitive and are not
version strings. The transformation preserves search highlights,
entities, multiline excerpts, and HTML outside the matched links.
Missing exports, custom Python types, and strings that cannot be
represented as UTF-8 use the Python implementation. The flag is off by
default and can be removed to roll back.

Test the reference and native paths with a fresh offline extension:

```sh
cargo build --manifest-path rust-backend/Cargo.toml --locked --offline --features python --lib
extension_dir=$(mktemp -d)
ln -s "$PWD/rust-backend/target/debug/lib_zulip_backend.so" "$extension_dir/_zulip_backend.so"
PYTHONPATH="$extension_dir:$PWD" python rust-backend/tests/test_mobile_reply_links.py -v
```

The focused check invokes the actual compatibility module with no Django
services. Use `GetEventsTest.test_message_reply_html_compatibility` in
the backend suite to verify the live delivery and fetch surfaces.

## Plan external Markdown preview URLs through Rust

Set `ZULIP_RUST_MARKDOWN_PREVIEW_URLS=1` to use the PyO3 planners in the
existing preview treeprocessor on CPython 3.12. They select YouTube and
Vimeo video IDs, rewrite GitHub, Wikipedia, and linx.li image sources,
and recognize Dropbox paths and prepare raw file URLs. Dropbox query
duplicates keep their first position and their last nonblank value.
The Django renderer still controls whether previews are enabled, checks
MIME types and attachments, builds the HTML, and queues deferred
metadata requests. The existing URL sanitizer and preview fetchers are
unchanged. The planners never perform I/O.

Older wheels, unavailable exports, and unsupported inputs use the
Python path. These include nonstandard GitHub paths requiring
`urljoin`, bracketed or non-ASCII authorities, Vimeo's Unicode pattern
cases, undecodable form data, and nonstandard Python strings. Leave the
flag unset to use only Python.

With a freshly compiled offline extension on `PYTHONPATH` (see the
previous section), run:

```sh
python rust-backend/tests/test_preview_url_parity.py -v
```

The seeded differential compares the actual Python preview methods,
including the order and arguments of Dropbox's MIME checks. To compare
full HTML and metadata in the project's renderer, use the disposable
Django/PostgreSQL setup described in
[the fenced parity section](#check-planner-parity-through-the-actual-zulip-django-renderer):

```sh
DJANGO_SETTINGS_MODULE=isolated_test_settings PYTHONPATH="$NATIVE_EXTENSION_DIR:$PWD" \
  python rust-backend/tests/check_preview_django_parity.py --socket-directory "$PG_SOCKET_DIR"
```

That check blocks live network access, uses supplied preview metadata,
and rolls back its synthetic realm. It also compares the prior mobile
reply-link migration at the production Tornado event and message-fetch
payload builders, including rich web HTML, Markdown clients, search
matches, and edit history. It does not start a web server.

## Resolve topic link candidates through Rust

With `ZULIP_RUST_MARKDOWN_TOPIC_LINKS=1`, supported topics use the
PyO3 planner to scan the same segments for raw URLs, apply the existing
scheme defaults, and merge them with expanded realm linkifier matches.
Rust selects nonoverlapping candidates in stable priority order and
returns them in topic order. It preserves Python code-point indices,
including the legacy rule that a raw match starts at its segment's
index for overlap purposes even if its text begins later.

Django still loads and caches linkifiers, runs RE2, expands URI
templates, and caches the final result for the request. The planner
checks the active autolink regex and file-link policy before scanning.
If scanning is unsupported, Django finds raw URLs and the Rust
selector can still merge them. When either native export is absent or
its inputs are unsupported, the corresponding Python path is used.
The switch is off by default; removing it rolls back both steps.

Use a fresh cached PyO3 build and the Python dependencies used by the
repository (including `tlds`) for the focused differential check:

```sh
PYTHONPATH="$NATIVE_EXTENSION_DIR:$PWD" \
  python rust-backend/tests/test_topic_link_parity.py -v
```

For application verification, run `MarkdownLinkifierTest` and the
message-event reply regression in a disposable backend database in
both modes. For the native mode, set `ZULIP_RUST_MARKDOWN_TOPIC_LINKS=1`
with the same extension on `PYTHONPATH`. These tests do not follow any
matched URLs.

## Assemble message payload content and annotations through Rust

On Ubuntu 24.04 x86-64 a wheel exporting `MESSAGE_CONTENT_FINALIZER_API = 1`
uses Rust for content finalization without a flag. It selects HTML or
Markdown, removes internal edit rendering versions, and applies the empty
topic label when needed. The earlier explicit
`ZULIP_RUST_MESSAGE_PAYLOAD=1` option still enables the broader assembly,
including reaction and submessage arrays from Django rows. The existing lazy reaction query still runs only after message
buckets are initialized. Stable order, shared annotation objects,
repeated message IDs, and the distinct handling of missing reaction
versus submessage targets follow the Python behavior.

Django still chooses and authorizes messages, hydrates users and
recipients, applies sender redaction and avatar policy, and removes
private internal payload fields. The content finalizer receives only
requested rendered content and the fields it needs from already
selected edit history or search matches. It gets a presence marker
rather than the edit-rendering version, and only empty topic placeholders
are needed for legacy substitution. Django keeps the full card, raw
Markdown and identity fields, and applies only the expected content
changes back to that card. The existing plain reply-link
helper runs when requested and retains its separate flag. Neither
cached message HTML nor database contents are changed by the formatter.

The existing shallow-copy and in-place mutation semantics stay the
same for ordinary dictionaries and lists. Old wheels,
custom callbacks and unsupported shapes use the Python path. Native
declines happen before any writing to caller containers; an exception
after the callback has started propagates without retry. The broader
assembly still requires the explicit flag. The narrower interface adds a
small allocation and copying cost; it is an input boundary, not a
performance improvement or a new authorization boundary.

With the new extension available on `PYTHONPATH`, run:

```sh
PYTHONPATH="$NATIVE_EXTENSION_DIR:$PWD" \
  python rust-backend/tests/test_message_payload_parity.py -v
```

For actual application checks, run `test_message_dict`, the fetch and
event regressions, and the mocked outgoing-webhook payload test in a
disposable test database with the flag off and on. Include both the
Python and Rust plain reply-link modes while the payload flag is on.
With the extension available, run
`zerver.tests.test_message_payload_boundary_rust` through
`tools/test-backend` to compare exact Basic, Django session, and
web-public spectator responses across the three edit-history policies.
It also checks the projected input allowlist at the real native call,
raw and rendered output, and disabled, older-wheel, and decline paths.

### Assemble cache frames and adapt queued mobile events

With the same `ZULIP_RUST_MESSAGE_PAYLOAD=1` switch, a wheel exporting
`assemble_cached_message_frame` assembles the client-neutral message
dictionary before it is cached or finalized. Rust retains field
insertion order, identifies `/me ` messages and projects the ordered
reaction fields without changing identity of passed-through fields.
Timestamp calculation, realm-scoped topic links, edit JSON decoding,
and stale render lookup and persistence still run once in Django.

The `adapt_mobile_message_events` export traverses an ordinary list of
already-authorized Tornado events. It replaces only rows that need the
existing mobile reply-link compatibility update, copying a nested
message only when needed. Non-mobile clients, plain Markdown message
bodies, unrelated event fields, and queued source objects are not
changed. The existing plain reply-link renderer remains independently
configurable. Eligibility checks can fall back before any list
mutation; callback errors are propagated without a second pass.

Older wheels or unsupported payloads retain the relevant Python path.
The switch is still off by default. Compare both message paths with:

```sh
PYTHONPATH="$NATIVE_EXTENSION_DIR:$PWD" \
  python rust-backend/tests/test_cached_message_parity.py -v
```

In an isolated Django test database, the existing message dictionary,
fetch and event tests and the mocked outgoing-webhook payload test can
exercise all three flag combinations from the previous section.

## Format presence snapshots and events through Rust

Set `ZULIP_RUST_PRESENCE_FORMAT=1` to format already-filtered presence
rows and event details through PyO3. Rust implements the slim and
legacy shapes, missing active/connected times using the join date,
and the inclusive legacy activity cutoff at microsecond precision.
It also finalizes the single-user presence response, where only the
aggregate legacy status changes to `offline` after the existing
threshold and the old client/pushable fields are removed.

Django still selects and authorizes users, queries the database,
manages update cursors and history limits, obtains the current time,
and decides when and to whom events are published. The same preference
and visibility policies apply in either mode.

The datetime bridge accepts ordinary datetime objects using
`timezone.utc`. It limits timestamp conversion to the region where
CPython's float-based conversion cannot round across a second boundary;
the final integer truncation also preserves pre-epoch fractional
seconds. Unsupported dates, unusual rows, replaced callbacks,
nonstandard offsets, and older wheels use the Python implementation.
Unsetting the flag restores the Python path.

With the cached extension on `PYTHONPATH`:

```sh
PYTHONPATH="$NATIVE_EXTENSION_DIR:$PWD" \
  python rust-backend/tests/test_presence_format_parity.py -v
```

Use the ordinary presence tests and legacy/modern presence-event
tests in a disposable test database to verify both modes. Freshly
seeded fixture users should have an older join time to exercise
the legacy idle cases; this is a test fixture requirement, not a
change to production data or settings.

## Format unread snapshots and flag event details through Rust

Set `ZULIP_RUST_UNREAD_PAYLOAD=1` to format already-selected unread
rows through PyO3. The register/bootstrap snapshot groups and orders
one-to-one direct messages, channel topics, and group direct messages.
It keeps the first topic spelling, supports the legacy empty-topic
substitution and `sender_id` alias, preserves mention iteration order,
and uses the existing unmuted result set to calculate the displayed count.
Rust retains CPython's Unicode lowercasing for non-ASCII topic keys.

The message-flag path produces the per-message metadata needed to mark a
message unread on clients. It preserves self-DMs, sorts group recipients
without the current user, and uses the same Python event schema.
Django remains responsible for authorization, row selection, muting and
visibility, database writes, and event dispatch.

The switch is off by default. Unsupported Python object shapes and older
extensions fall back to the original formatter. With the freshly built
extension available:

```sh
PYTHONPATH="$NATIVE_EXTENSION_DIR:$PWD" \
  python -m unittest discover -s rust-backend/tests -p test_unread_payload_parity.py
./tools/test-backend zerver.tests.test_event_system.EventsEndpointTest.test_events_register_unread_topic_compatibility \
  zerver.tests.test_message_flags.GetUnreadMsgsTest zerver.tests.test_message_flags.MarkUnreadTest
```

## Assemble recent direct-message conversations through Rust

Set `ZULIP_RUST_RECENT_CONVERSATIONS=1` to assemble the intermediate
conversation state from the eligible recent/pinned rows and to format the
final `recent_private_conversations` register or browser bootstrap field.
Rust excludes the current user from each participant set (self-DMs have
no other participants), reads the pin from the current user's subscription,
and sorts the final conversation list by descending message ID, preserving
insertion order for equal IDs. It does not move pinned rows out of their
existing recency order.

Django still selects the current user's visible messages, applies the
recent-message window, loads older pinned conversations and applies event
updates. Neither authorization nor the API contract changes. The switch is
off by default, with Python fallback for older wheels and unusual object
shapes.

```sh
PYTHONPATH="$NATIVE_EXTENSION_DIR:$PWD" \
  python -m unittest discover -s rust-backend/tests -p test_recent_conversations_parity.py
./tools/test-backend zerver.tests.test_direct_message_groups.DirectMessageConversationPinTest
```

## Finalize register user lists and legacy client fields through Rust

Set `ZULIP_RUST_REGISTER_STATE=1` to process already-selected register
and browser bootstrap rows. Rust partitions the user directory by activity
and stably sorts both lists by user ID, dropping only the redundant
`is_active` field on the original rows.

Legacy clients still inherit null per-channel notification settings from
the user's defaults, or `false` for spectators. Explicit preferences are
unchanged. Legacy clients continue to receive the existing fallback name
for empty topics in `user_topics`; modern clients receive the original
nullable settings and names. Django still selects the visible rows and
decides which compatibility paths run. These formatters do not modify
persisted settings. Older wheels and unusual inputs use Python; the switch
is off by default.

```sh
PYTHONPATH="$NATIVE_EXTENSION_DIR:$PWD" \
  python -m unittest discover -s rust-backend/tests -p test_register_state_parity.py
./tools/test-backend zerver.tests.test_event_system.EventsEndpointTest.test_events_register_legacy_subscription_and_topic_fields
```

## Assemble channel subscriptions and calculate activity through Rust

Set `ZULIP_RUST_CHANNEL_PAYLOAD=1` to format the existing 41-field
channel subscription payload for register, GET subscriptions and
unsubscribe state replay. The Rust formatter uses the same explicit
field allowlist and insertion order, retains nullable notification
preferences and existing group objects, and computes legacy
`in_home_view` as the inverse of `is_muted`.

The same switch moves the weekly activity calculation shared by
channel response shapes to Rust. It preserves the seven- and
28-day age boundaries, positive nonzero floor, Python integer
division and half-even significant-digit rounding. Django still
chooses the visible channels, queries traffic, checks authorization,
reads the current time and augments subscribers. The default stays
Python; an old wheel or unsupported object shape falls back.

```sh
PYTHONPATH="$NATIVE_EXTENSION_DIR:$PWD" \
  python -m unittest discover -s rust-backend/tests -p test_channel_payload_parity.py
./tools/test-backend zerver.tests.test_subs.SubscriptionAPITest.test_subscriptions_list_keeps_muting_compatibility_and_weekly_traffic \
  zerver.tests.test_subs.StreamTrafficTest
```

### Batch the personal subscription response through Rust

Set `ZULIP_RUST_OWN_SUBSCRIPTIONS=1` to batch the 41-field active
subscription projection and its sorted order for the existing Django
GET/HEAD handler. Rust also plans which of those channels use partial
rosters. Django passes the threshold resolved in that request process
and the exact counts from its existing stream read. Django still
authenticates, selects all rows, authorizes and reads subscriber IDs,
and adds the roster fields to the response. The register path and the
default stay unchanged; missing exports and unsupported input use
the existing Python projection.

In the existing private Django fixture and loopback-only namespace,
build the locked Python extension and run:

```sh
ZULIP_RUST_OWN_SUBSCRIPTIONS=1 PYTHONPATH="$NATIVE_EXTENSION_DIR:$PWD" \
  "$venv/bin/python" "$checkout/rust-backend/tests/check_own_subscriptions_django_parity.py" \
  --fixture-root "$fixture_root"
```

This checks both signed sessions and Basic Auth with the default option,
`false`, `true` and `partial`, and an old extension or a declined batch.
This is not a standalone HTTP route and does not expand its coverage.

## Calculate thumbnail readiness through Rust

Set `ZULIP_RUST_THUMBNAIL_STATUS=1` to check the format metadata for the
existing Django thumbnail-status GET/HEAD handler. Django still authorizes
the attachment, fetches its metadata, resolves its MIME policy, and supplies
the permitted output formats. Rust checks whether the still, animated and
orientation-specific results are present. It reads no image data or storage
and does not change thumbnail generation, settings or routes. Older wheels
and unsupported historical rows use the existing Python calculation.

After building the locked Python extension, run from the existing
private Django fixture in its loopback-only namespace:

```sh
ZULIP_RUST_THUMBNAIL_STATUS=1 PYTHONPATH="$NATIVE_EXTENSION_DIR:$PWD" \
  "$venv/bin/python" "$checkout/rust-backend/tests/check_thumbnail_status_django_parity.py" \
  --fixture-root "$fixture_root"
```

This is a default-off in-process bridge, not an independent HTTP route.

### Verify thumbnail Content-Type normalization

The standalone `ThumbnailReadinessConfig::ready` calculation also accepts
ASCII media types with surrounding spaces or tabs and ordinary MIME
parameters such as `IMAGE/JPEG; charset=UTF-8` or `image/jpeg; name="a;b.jpg"`.
Missing or empty types keep the historical no-transcode decision.
Unsupported headers return `None` for the caller to defer to Django.
Exported configuration still
requires bare lowercase types. The Django extension keeps its existing
bare-type contract.

From the repository root, use Rust 1.97 or later for the temporary
rust-anything 6.1.0 scaffold. The backend's own Rust minimum is unchanged.

```sh
bash rust-backend/tests/check_bare_content_type.sh
cargo test --locked --manifest-path rust-backend/Cargo.toml --features http --lib
```

The script prints the temporary directory containing the reference copy,
generated PyO3 scaffold, recording and verification results. It compares
the core parser with Python, including exception messages. The Rust tests
also check the stricter thumbnail input policy and fallback cases. Neither
check requires serving requests or installing the scaffold into Django.

### Batch transcoded preview selection through Rust

Set `ZULIP_RUST_TRANSCODE_SELECTION=1` to select transcoded thumbnail
metadata in one optional batch for manifests with at least four image rows.
Rust receives only existing eligible metadata and selects the largest actual
pixel area in one pass. Equal areas choose the last stored variant, as in
Python's stable sort. Django still owns queries and locking, MIME policy,
thumbnail paths, and enqueuing pending images. No image decoding moves.

An older extension or an unsupported row makes Django use the original
selection for the entire batch. Smaller manifests and the default flag-off
path use Python. The focused backend tests compare the manifest, fallback,
and rendered HTML (including a four-image TIFF message):

```sh
for flag in 0 1; do
    ZULIP_RUST_TRANSCODE_SELECTION=$flag ./tools/test-backend \
        zerver.tests.test_thumbnail.TestStoreThumbnail.test_transcoded_manifest_parity \
        zerver.tests.test_markdown_thumbnail.MarkdownThumbnailTest.test_batched_transcoded_preview_rendering
done
```

The local benchmark showed a speedup for metadata selection in larger
batches. Selected-row manifest timing excluded SQL and does not estimate
request or production latency.

### Plan missing thumbnail variants in the Django worker

Set `ZULIP_RUST_THUMBNAIL_PLAN=1` on the Django thumbnail worker to plan
the missing positions in its configured output list through Rust, when at
least two variants are already stored. The worker keeps the same format
objects, order, options, still/animated rules, and portrait transcode.
Python still owns MIME policy, locking, decoding, encoding, and storage.

An older extension, a small metadata list, or an unsupported row uses the
existing Django planner. The flag is independent of readiness and preview
selection and defaults off; restart the worker with it unset to roll back.

```sh
for flag in 0 1; do
    ZULIP_RUST_THUMBNAIL_PLAN=$flag ./tools/test-backend \
        zerver.tests.test_thumbnail.TestStoreThumbnail.test_worker_plan_parity \
        zerver.tests.test_thumbnail.TestStoreThumbnail.test_worker_resume_generates_only_missing_output
done
```

The retry fixture loses one of three ordinary PNG derivative metadata rows,
then verifies that Django writes only the missing variant and that a second
retry writes none. Local timings compare metadata planning only, not
storage, encoding, or worker throughput.

### Match stored thumbnail variants through Rust

Set `ZULIP_RUST_THUMBNAIL_STORED_VARIANT=1` to compare a Django-parsed
request format with already-selected stored metadata. For two or more
metadata rows, Rust reports whether the exact width, height, extension,
and animation variant is present. It validates the whole list before
returning, so a match cannot hide unsupported later metadata.

Django retains attachment access, current and legacy format policy,
Accept negotiation, on-demand generation, paths, and responses. Small
lists, older extensions, and unsupported metadata use the Python path.
The flag defaults off and is independent of the worker and preview flags.

```sh
for flag in 0 1; do
    ZULIP_RUST_THUMBNAIL_STORED_VARIANT=$flag ./tools/test-backend \
        zerver.tests.test_thumbnail.TestThumbnailRetrieval.test_native_stored_variant_probe \
        zerver.tests.test_thumbnail.TestThumbnailRetrieval.test_native_stored_variant_retrieval \
        zerver.tests.test_thumbnail.TestThumbnailRetrieval.test_get_thumbnail
done
```

The private tests compare the returned file and MIME type and keep
Django's closest-format and generation paths. Local microbenchmarks
measure metadata matching, not request or storage latency.

## Assemble user settings and preference catalogs through Rust

Set `ZULIP_RUST_SETTINGS_PAYLOAD=1` to build the personal and realm
default settings objects used by register and browser bootstrap. Rust
reads only the existing ordered Django property schema, preserves Python
values, and assembles the emoji choice and notification sound catalogs.
The sound catalog still includes only plain `.ogg` basenames, excludes
hidden and production-hashed variants, and sorts the result.

Django continues to select the user or spectator defaults and eligible
realm, read the static directory, canonicalize timezone aliases,
translate policy enums, and decide which setting changes are permitted.
The switch is off by default. An older extension or unsupported object
shape falls back to Python.

```sh
PYTHONPATH="$NATIVE_EXTENSION_DIR:$PWD" \
  python -m unittest discover -s rust-backend/tests -p test_settings_payload_parity.py
./tools/test-backend zerver.tests.test_event_system.EventsEndpointTest.test_register_separates_personal_and_realm_settings_payloads
```

## Consume user activity through Rust

Build `zulip-activity-worker` with the `activity-worker` feature. Set
`ZULIP_RUST_DATABASE_URL` to the local writable PostgreSQL database and
`ZULIP_RUST_AMQP_URL` to the RabbitMQ vhost used by the activity publisher.
For a sharded deployment, set `ZULIP_RUST_USER_ACTIVITY_SHARDS` to the
publisher's shard count and `ZULIP_RUST_USER_ACTIVITY_SHARD` to the
one-based shard number. Both settings default to 1.

The worker consumes the durable activity queue in batches of up to 100,
with a one-second wait after the first delivery. Its atomic upsert adds
the number of visits for each user, client, and endpoint and keeps the
latest timestamp. It sends a batch acknowledgment after the upsert
commits. A failed upsert closes the broker connection and leaves the
batch available for redelivery. A malformed delivery also stops the
worker with that batch unacknowledged. As with the Django worker, a
connection loss between the database commit and broker acknowledgment
can cause redelivery and count the batch twice.

Run `zulip-activity-worker intervals` in a separate process to consume
`user_activity_interval`. It applies each delivery in queue order,
extending the user's latest interval if it overlaps or creating a new
15-minute interval. It serializes concurrent writes for the same user
and acknowledges each delivery after the transaction commits.

In staging, stop the Python consumer for the selected shard before
starting the Rust consumer. To return to Python, send the Rust worker
SIGTERM, wait for the in-flight batch and connection closure, then
start the original worker for that shard. The queue and message format
are shared. The existing worker statistics file and error-file
reporting are provided by the Python worker.

The integration replay uses the same two connection variables with a
fresh disposable PostgreSQL database and RabbitMQ vhost.

```sh
cargo build --locked --manifest-path rust-backend/Cargo.toml --features activity-worker --bin zulip-activity-worker
python rust-backend/tests/check_user_activity_worker.py rust-backend/target/debug/zulip-activity-worker
```

## Consume soft reactivation through Rust

The `zulip-soft-reactivation-worker` binary consumes the dedicated
`soft_reactivation` queue. For staging, set
`application_server.dedicated_soft_reactivation_queue` to true and use
the Rust binary in place of its Django consumer. Set
`ZULIP_RUST_DATABASE_URL` and `ZULIP_RUST_AMQP_URL` to match Django and
use the [profile cache manifest](#rotate-api-keys-through-rust) through
`ZULIP_RUST_API_KEY_CACHE_MANIFEST`.

The worker checks channel subscription history before backfilling
receipts. Each batch of up to 10,000 receipts commits with the user's
checkpoint. The worker locks the user row across each update and
records the reactivation audit entry with the change to active status.
It acknowledges the RabbitMQ job after invalidating the profile and
realm-user caches. Redelivery resumes from the committed checkpoint
and repeats cache invalidation for a job that already committed.

The worker finishes an outstanding delivery on SIGTERM. To return to
the Django consumer, stop the Rust process and start the dedicated
Django worker against the same queue. The mixed `deferred_work` queue
uses the Django worker.

```sh
cargo build --locked --manifest-path rust-backend/Cargo.toml --features activity-worker --bin zulip-soft-reactivation-worker
```

In the owner-private Django fixture with a disposable RabbitMQ vhost,
replay with [check_soft_reactivation_worker.py](https://github.com/mlkmhd/zulip-gold/blob/main/rust-backend/tests/check_soft_reactivation_worker.py).

## Schedule missed-message email notifications through Rust

The `zulip-missed-email-worker` consumes `missedmessage_emails` and stores
the delivery deadline in PostgreSQL. Set `ZULIP_RUST_DATABASE_URL` and
`ZULIP_RUST_AMQP_URL` to the same database and broker vhost Django uses.
The worker locks the recipient while it reads the current batching
preference and reuses the first pending deadline. It acknowledges a
RabbitMQ event after committing, skips deliveries for removed messages
or mention groups, and discards duplicates while the identical
notification is pending. A redelivery after the pending row has been
removed can schedule it again. A database error leaves the delivery
available for retry.

Stop the existing Django `missedmessage_emails` consumer and run the
Rust worker together with the Django delivery command below. Route the
existing `email_senders` queue as usual. The Django delivery process
checks for due rows every five seconds, evaluates recipient settings
and message visibility, and prepares mail for the existing sender.
To roll back, stop the Rust and Django delivery processes and restart
the original Django consumer against the same queue and database.

```sh
cargo build --locked --manifest-path rust-backend/Cargo.toml --features activity-worker --bin zulip-missed-email-worker
./manage.py process_queue --queue_name missedmessage_emails --missed-email-delivery-only
```

In the owner-private Django fixture with a disposable RabbitMQ vhost,
replay with [check_missed_email_worker.py](https://github.com/mlkmhd/zulip-gold/blob/main/rust-backend/tests/check_missed_email_worker.py).

## Deliver notification email through Rust SMTP

Build the extension with SMTP support and set the flag in the processes
that send email, including the `email_senders` and `deferred_email_senders`
workers.

```sh
maturin develop --manifest-path rust-backend/Cargo.toml --release --locked --features smtp-transport
export ZULIP_RUST_SMTP_TRANSPORT=1
```

The standard Django SMTP backend can send a single-recipient message with
Rust when it opens a new connection to an unauthenticated relay. The
transport uses the configured host, port and timeout and preserves
Django's rendered MIME and envelope. It supports plaintext,
certificate-verified STARTTLS and implicit TLS. The usual email backoff
and RabbitMQ retry policy apply. Once the SMTP server accepts DATA, a
failed QUIT does not cause the delivery to be retried.

Authenticated relays, persistent or custom backends, custom client
certificates, and multi-recipient messages continue through Django.
Legacy HELO fallback and messages requiring capabilities unavailable
in the native session return to Django before attempting delivery.
Unset the flag to restore Django SMTP on all sends.

The private replay in
[`tests/check_smtp_transport.py`](https://github.com/mlkmhd/zulip-gold/blob/main/rust-backend/tests/check_smtp_transport.py) verifies
the transport and replays accepted and retried notification messages
through the existing email worker and a disposable RabbitMQ vhost.

## Consume email jobs through Rust

`zulip-email-worker` consumes either the durable `email_senders` queue
or `deferred_email_senders`. A private Django job processor renders
the template and delivers the email with the configured backend. It
keeps a persistent SMTP connection open when the backend calls for one.
The Rust SMTP transport flag is independent of the queue consumer.

Set `ZULIP_RUST_AMQP_URL` to the RabbitMQ vhost configured for Django
and pass the same queue name to the Rust worker and the job processor.
The worker publishes retries with broker confirmation before it
acknowledges the original delivery. If the processor exits during a job,
RabbitMQ can redeliver it. Mail delivery remains at least once.

```sh
cargo build --locked --manifest-path rust-backend/Cargo.toml --features email-worker --bin zulip-email-worker
rust-backend/target/debug/zulip-email-worker email_senders -- .venv/bin/python ./manage.py process_email_jobs --skip-checks email_senders
```

On SIGTERM, the worker finishes the active delivery and closes the
processor's input so it can also close its SMTP session. To roll back,
stop the Rust process and resume `process_queue --queue_name email_senders`
or its deferred counterpart. The [SMTP fixture](https://github.com/mlkmhd/zulip-gold/blob/main/rust-backend/tests/check_smtp_transport.py)
accepts `--rust-worker` to replay both queues and the Django consumer.

## Deliver queued mail from the native profile

Build `zulip-native-email-worker` with the `native-email-worker` feature
and include it in the binary directory passed to `zulip-native prepare`.
Set `ZULIP_NATIVE_MAIL_CONFIG` to the SMTP configuration file to start the
worker in the native profile.

```json
{
  "smtp": {
    "host": "relay.example.com",
    "port": 587,
    "hello_name": "zulip.example.com",
    "timeout": 15,
    "starttls": true,
    "implicit_tls": false
  },
  "from_address": "zulip@example.com"
}
```

Configure a trusted SMTP relay. The worker accepts single-recipient
plain-text messages from the durable `native_transactional_email` queue.
The JSON job contains `recipient`, `subject` and `body` strings. It sends Unicode
text through the configured relay and retries temporary delivery failures.

For a relay that requires authentication, add `authentication` with
`username` and `password` strings to the private mail configuration file.
Set `starttls` or `implicit_tls` to require an encrypted connection before
the worker authenticates. The worker keeps queued messages for retry when
the relay rejects authentication.

Accounts that use email and password can change their password from account
settings. The listener verifies the current password and checks the new one
against the standard strength policy. A browser keeps its current sign-in
through a replacement session cookie. Other sessions using the previous
password expire. Changing a password from settings works without SMTP.

Set `ZULIP_NATIVE_ENABLE_MISSED_EMAIL=1` alongside the native SMTP settings to
schedule offline reminders for unread direct messages, individual and user
group mentions, channel and topic wildcard mentions, and channel topics with email
notifications enabled. Topic wildcard notifications apply to people who sent
messages or reacted in the topic. Wildcard notifications honor channel
preferences, topic visibility and the recipient's offline mention setting.
The worker groups due messages by recipient, rechecks unread state and access,
and includes a short message preview only if
both the account and organization allow message content in email. This profile
currently delivers English notifications.

Set `ZULIP_NATIVE_ENABLE_PASSWORD_RECOVERY=1` with
`ZULIP_NATIVE_MAIL_CONFIG` when running `zulip-native start` or `install`
to add browser password recovery to the active root organization.
The sign-in page links to the reset form. Accounts eligible for email
authentication receive a link at their delivery address. Links expire
after three days and become invalid after a successful password change.
A password change invalidates sessions authenticated with the old password.
Keep the same setting when managing the installation with `zulip-native`.

Set `ZULIP_NATIVE_ACCOUNT_CREATION_CONFIG` to a private account-creation
policy file to enable `POST /api/v1/users` alongside native SMTP.
The account policy uses the fields from
[`create_user_environment`](tests/check_user_create.py).
Point its `profile_cache_manifest` to `/run/zulip-message-cache.json`
and configure the built-in `welcome-bot@zulip.com`.

In a supported English-language organization, administrators with
account-creation permission can create password accounts. The native profile
applies the organization's email visibility policy. New accounts join the default
channels and receive the welcome direct message and their account details by email.
The organization can use Gravatar or generated default avatars. With local
attachments enabled, the native listener generates and stores both PNG sizes
using the organization's UUID and the account ID. In an organization that
uses generated avatars, removing an uploaded avatar restores the account's
identicon. The profile supports the standard welcome direct message in
organizations with signup announcements disabled.

With local attachments enabled, administrators can upload and remove the
organization icon and its light and dark logos. Local account avatars, icons,
and logos accept PNG and JPEG files. The native gateway serves the
current public renditions and restores the default artwork after removal.
Administrators can upload static PNG custom emoji and deactivate them. The
existing rendition remains available for messages that already use the emoji.
Account holders can update or remove supported custom profile values through the
native gateway. Clients receive the profile update event after the database change.

Set `ZULIP_NATIVE_ENABLE_WELCOME_EMAILS=1` alongside native accounts and SMTP to
support organizations that schedule welcome emails. The listener schedules the
English onboarding series and the mail worker delivers due messages. The
unsubscribe link clears the account's remaining welcome emails. Set an optional
`support_address` in the mail configuration for onboarding messages that include
administrator contact details.

Set `ZULIP_NATIVE_ENABLE_SIGNUP=1` alongside the native SMTP settings to enable
browser signup for an open root organization that accepts email and password
authentication and allows duplicate full names. The installer generates an
account creation policy with the standard password settings and the native
site's HTTPS origin. Set `ZULIP_NATIVE_ACCOUNT_CREATION_CONFIG` to supply a
custom policy.
Native signup checks allowed email domains and subdomains, including the
restriction on plus-addresses in organizations with an allowed-domain list.
Configure `ZULIP_NATIVE_SIGNUP_DOMAIN_CONFIG` with the effective disposable-domain
list if the organization blocks disposable addresses outside an allowed-domain
list. Export the policy with `manage.py export_rust_disposable_email_domains`.
Pass that file to `tools/export-native-web-assets --signup-domain-policy` to
include it in the web asset package. Native signup uses the packaged policy by
default when available, and `ZULIP_NATIVE_SIGNUP_DOMAIN_CONFIG` can select an
installation-specific file. New users confirm their email address with a link valid for one day, choose a
name and password, and receive a signed-in session. New accounts join the default
channels and receive the built-in welcome message.
When the organization has a waiting period, new members join provisionally.
The native membership worker grants full membership when the waiting period ends.
Organization owners can update the waiting period through the native realm
settings API. The update reconciles full membership and channel access in the
same transaction.

The same signup profile accepts existing direct email invitations in an
invitation-only root organization. It preserves the assigned organization
role and public channel selections, uses the standard welcome message,
and sends the acceptance notice when requested by the inviter. Each link
is checked for expiry and revocation when the recipient finishes signup.

Set `ZULIP_NATIVE_INVITATION_CONFIG` to the email invitation policy and
`ZULIP_NATIVE_INVITATION_BRANDING_CONFIG` to the server settings export to
let the native profile send, resend, list, and revoke email invitations.
Enable native browser signup and use its HTTPS origin as `root_domain_uri`
in the branding policy. The email policy uses a fixed sender and a default
lifetime of ten days. Set `initial_invitation_minutes` to override that lifetime.
The native SMTP worker delivers single-recipient invitations with the standard
welcome message and public channel assignments. Invitations valid for at least
four days schedule one reminder two days before expiry. The worker checks that
the invitation is still active before sending the reminder. Reminder delivery
works independently of the welcome email setting.
Native invitations support the configured signup domain policy, generated default
avatars with local uploads, and the optional welcome email series.
See [the email invitation policy](#create-email-invitations-through-rust).

The native invitation profile also creates, lists, and revokes reusable invitation
links for an eligible root organization. A recipient opens `/join/` using the
shared link, confirms their own email address, and signs up with the link's role
and public channel assignments. The shared link remains valid for additional
recipients until its expiry or revocation. Set `ZULIP_NATIVE_INVITATION_LINK_MINUTES`
to change the default lifetime from 14,400 minutes (ten days).

## Send message summary requests through Rust

Build the Python extension with the `summary-provider` feature and set
`ZULIP_RUST_SUMMARY_PROVIDER=1` on Django. Both summary routes can use
Rust to send the configured chat completion POST and read the provider
response. Rust also builds the system and user messages and calculates
token charges when the inputs fit checked integer arithmetic. The
OpenAI client serializes the request, handles redirects and retries,
and validates the response. Django checks access and monthly limits,
selects the messages, records the charge, and renders the summary.

The transport supports buffered HTTPS chat completions and loopback HTTP
for local providers. It uses the SDK's connect timeout and applies the
read timeout as the overall request deadline. It caps raw responses at
8 MiB. Deployments using environment proxies or custom certificate
settings use the SDK transport. Unset the flag and restart Django to
roll back.

```sh
maturin develop --manifest-path rust-backend/Cargo.toml --release --locked --features summary-provider
ZULIP_RUST_SUMMARY_PROVIDER=1 ./tools/test-backend zerver.tests.test_message_summary zerver.tests.test_summary_messages_rust
```

## Serve message summaries through Rust HTTP

Build `zulip-http` with the `http` feature, provide the provider credential
in `ZULIP_RUST_SUMMARY_API_KEY`, and set `ZULIP_RUST_SUMMARY_CONFIG` to an
object with the matching Django provider and accounting settings:

```json
{
  "base_url": "https://api.openai.com/v1",
  "model": "configured-chat-model",
  "parameters": {},
  "ca_bundle": "/etc/ssl/certs/ca-certificates.crt",
  "input_cost": 0,
  "output_cost": 0,
  "monthly_cost": 0.5,
  "render_command": ["/srv/zulip/.venv/bin/python", "/srv/zulip/manage.py", "render_message_summary", "--skip-checks"]
}
```

`input_cost` and `output_cost` are the configured cost per gigatoken.
Use `null` for `monthly_cost` when Django's monthly limit is disabled.
The database role needs read access to messages and permission groups
and read and write access to `zulip.analytics_usercount`. The usual API
auth, browser session, activity and quota settings apply.

The listener serves `/api/v1/messages/summary` and, with signed sessions,
`/json/messages/summary`. It checks topic-summary permissions and
monthly usage, selects up to 100 accessible messages for supported
narrows, and posts a buffered chat completion over HTTPS or loopback
HTTP. It records successful usage through the existing PostgreSQL
counter. A persistent Django child receives the completed text and
realm ID over its private pipes. It renders Markdown using the existing
realm settings. An unsupported narrow or viewer delegates before
sending anything to the provider. A render failure returns an error
after recording usage. It does not repeat the provider call.

The [nginx staging example](https://github.com/mlkmhd/zulip-gold/blob/main/rust-backend/staging/nginx/message-summary-routes.conf)
pairs with [the host map](https://github.com/mlkmhd/zulip-gold/blob/main/rust-backend/staging/nginx/message-summary-map.conf).
Route both aliases to Django to roll back. The
[summary replay](https://github.com/mlkmhd/zulip-gold/blob/main/rust-backend/tests/check_message_summary.py) uses a local provider
and the private Django PostgreSQL fixture.

### Serve web-public message history in native Compose

Set `ZULIP_NATIVE_ENABLE_WEB_PUBLIC_STREAMS=1` and restart with
`zulip-native start`. Organizations must enable spectator access and have
a web-public channel with public history. Anonymous requests can use
`/json/messages` and `/api/v1/messages` with `channels:web-public`, an
optional channel or topic, and a message range or explicit message IDs.

### Enable website previews for native messages

Set `ZULIP_NATIVE_WEBSITE_PREVIEW_PROXY` to an HTTP Smokescreen origin and
`ZULIP_NATIVE_WEBSITE_MEDIA_POLICY` to a private JSON file with the media
proxy settings. The worker requests HTML with the Smokescreen `preview` role
and uses the configured Camo endpoint for the card image. Enable website
previews in the organization settings.

Native messages show a card after the worker reads Open Graph tags or
the page's generic title, description and image. Editing a message refreshes
its cards. The worker preserves the message text and sends subscribers a
rendering-only event after the send or edit event.
The compose preview requests the same cards asynchronously and updates only
the authenticated user's draft. When image previews are enabled, YouTube
links show an inline thumbnail from the configured Camo endpoint. With
website previews enabled, the worker can update bare YouTube links with
the page title while preserving link labels supplied by the sender. Public
Vimeo video links can also show a playable thumbnail from page metadata.
Named Dropbox shared image and video links preview the original media URL with
`raw=1`. The message keeps the link the author entered.
Shared Dropbox folders and other files can also display cards with their
OpenGraph images when the organization enables inline image previews.
GitHub repository image previews use the raw image host and keep the
repository link in the message.
Wikipedia file links and linx.li image links use their direct image URLs
for the preview.
Named Markdown links to supported external images and videos use Camo
when the organization enables inline image previews.

### Enable outgoing webhook direct messages in native Compose

Generic replies can include a choice widget in `widget_content`. The worker
saves it with the reply, and the same format is available when sending
messages through the native API.

Set `ZULIP_NATIVE_OUTGOING_WEBHOOK_PROXY` to the HTTP origin of a reachable
Smokescreen proxy with the `webhook` role configured. Run the native
installer's `start` command with that setting to enable the outgoing webhook
worker and grant its database access. The worker uses the same service
definitions as existing Zulip installations.

The native worker accepts personal and group direct messages from people to
configured Generic webhook bots. Group conversations follow the organization's
direct-message permissions. It queues service calls alongside the
message transaction and sends supported text replies to the same conversation.
It returns the standard failure message for direct messages to Slack webhook
bots. Generic and Slack webhook bots receive explicit mentions in public
channels and in private channels they subscribe to. The worker sends
supported text replies to the original topic after rechecking posting access. Use the Django worker for rich
webhook responses. Configure webhook bot services in the existing Django
deployment before enabling this native worker.

### Run embedded bots in native Compose

Set `ZULIP_NATIVE_ENABLE_EMBEDDED_BOTS=1` and run the native installer's
`start` command to enable the embedded bot worker. It uses the existing
Hello World service definitions and sends its reply in the same private
conversation or channel topic. Personal and group direct messages and
explicit channel mentions trigger replies. With native bot creation
enabled, members allowed to create bots can create Hello World and
Followup and VirtualFs through the standard bot settings or API. Followup
posts to its configured channel, using the original sender's address as
the topic. VirtualFs uses the existing bot storage for each conversation.
Create Giphy bots through the standard bot settings or API with a Giphy
API key. Giphy bots use their saved keys to request GIFs over HTTPS.
Set `ZULIP_NATIVE_GIPHY_ORIGIN` to use a deployment-managed HTTPS Giphy
endpoint. Other installed embedded bot
services still require their Python worker.

### Enable message summaries in native Compose

Create an owner-only JSON file with `api_key` and `settings`. Set `settings`
to the provider and accounting options above. Set `ZULIP_NATIVE_SUMMARY_POLICY`
to the file and run `zulip-native start`.

The HTTPS listener checks the organization's summary permission and the
viewer's access to the selected messages before sending a provider request.
It supports channel topics and direct conversations. When organization
policy permits a guest to summarize messages, the listener replaces names
of senders the guest cannot access before calling the provider.
The listener tracks the configured usage cost and renders summaries with
the built-in Rust Markdown renderer.

## Send outgoing webhooks through Rust

Build the Python extension with the `outgoing-webhook` feature and set
`ZULIP_RUST_OUTGOING_WEBHOOK=1` on the Django `outgoing_webhooks` worker.
Rust can send buffered JSON and form POSTs through the configured
Smokescreen proxy. It uses the proxy selected by Requests, forwards
the webhook role, verifies TLS and observes the configured connection
and inactivity timeout. Requests still handles redirects and cookies.
Django selects the bot, posts replies, marks the source message
processed and schedules retries through RabbitMQ.

The pilot uses the Python HTTP adapter for direct connections, custom
certificate settings, or request options outside the supported
configuration. Unset the flag and restart the worker to return to the
Python transport.

```sh
maturin develop --manifest-path rust-backend/Cargo.toml --release --locked --features outgoing-webhook
ZULIP_RUST_OUTGOING_WEBHOOK=1 ./tools/test-backend zerver.tests.test_outgoing_webhook_system zerver.tests.test_outgoing_webhook_interfaces
```

In the owner-private Django fixture with a disposable RabbitMQ vhost,
replay with [check_outgoing_webhook_transport.py](https://github.com/mlkmhd/zulip-gold/blob/main/rust-backend/tests/check_outgoing_webhook_transport.py).

## Send mobile notifications to the push bouncer through Rust

Build the extension with push bouncer transport support and set the flag in
the processes that deliver mobile notifications.

```sh
maturin develop --manifest-path rust-backend/Cargo.toml --release --locked --features push-bouncer-transport
export ZULIP_RUST_PUSH_BOUNCER=1
```

HTTPS JSON POST requests to `push/notify` and `push/e2ee/notify` can use Rust
over the existing Smokescreen proxy. Requests prepares the installation
credentials and follows redirects. Smokescreen sees the `push_bouncer`
role on CONNECT. The tunneled HTTPS connection carries the credentials
and notification payload. Django retains response handling, retry policy,
device state and notification accounting.

The browser and JSON self-hosted billing views can also send their
`server/billing` form POSTs through Rust. Set the same flag in the Django
processes serving those views. Django retains billing permissions and the
organization registration and retry after `MISSING_REMOTE_REALM`.

Other bouncer endpoints and custom proxy or trust settings use the existing
Requests transport. Unset the flag to restore Requests for delivery.
[`tests/check_push_bouncer_transport.py`](https://github.com/mlkmhd/zulip-gold/blob/main/rust-backend/tests/check_push_bouncer_transport.py)
replays notification and billing HTTPS requests through a private loopback
CONNECT proxy.

## Consume mobile notification jobs through Rust

`zulip-mobile-notification-worker` consumes the existing durable
`missedmessage_mobile_notifications` queue. For a sharded deployment,
run it on the configured `missedmessage_mobile_notifications_shardN`
queues. The Django processor checks its configured shard and performs
the same startup checks, payload handling, device updates and notification
accounting as the original worker. The Rust bouncer transport flag is
independent of the queue consumer.

Set `ZULIP_RUST_AMQP_URL` to Django's broker vhost and pass the same
queue name to the Rust worker and the child command. Rust confirms every
retry before acknowledging the original job. It drains the active job
on SIGTERM, including direct push delivery with no per-job timeout.
To roll back, resume the original Django worker with
`process_queue --queue_name missedmessage_mobile_notifications` and the
existing `--worker_num` when shards are configured.

```sh
cargo build --locked --manifest-path rust-backend/Cargo.toml --features mobile-notification-worker --bin zulip-mobile-notification-worker
rust-backend/target/debug/zulip-mobile-notification-worker missedmessage_mobile_notifications -- .venv/bin/python ./manage.py process_mobile_notification_jobs --skip-checks missedmessage_mobile_notifications
```

Pass `--rust-worker` to the [push bouncer replay](https://github.com/mlkmhd/zulip-gold/blob/main/rust-backend/tests/check_push_bouncer_transport.py)
to exercise the unsharded and sharded queues and the Django consumer.

## Consume outgoing webhook jobs through Rust

The `zulip-outgoing-webhook-worker` consumes the existing durable
`outgoing_webhooks` queue. It passes each delivery over private pipes to
a managed Django job processor, which applies the usual bot rules and
records the result. Rust publishes any returned retries with RabbitMQ
publisher confirmation before acknowledging the original delivery.
Messages remain available for redelivery if the job processor exits or
RabbitMQ refuses a retry. Delivery remains at least once.

Set `ZULIP_RUST_AMQP_URL` to the RabbitMQ vhost Django uses and stop the
original consumer before starting the Rust worker. Set
`ZULIP_RUST_OUTGOING_WEBHOOK=1` with the extension above to enable the
Rust HTTP transport inside the job processor. On SIGTERM, the Rust
worker completes the active delivery and closes the processor's input.
To roll back, stop the Rust worker and start the original Django
consumer on the same queue.

```sh
cargo build --locked --manifest-path rust-backend/Cargo.toml --features webhook-worker --bin zulip-outgoing-webhook-worker
rust-backend/target/debug/zulip-outgoing-webhook-worker -- .venv/bin/python ./manage.py process_outgoing_webhook_jobs --skip-checks
```

In the private fixture, pass `--rust-worker` to
[check_outgoing_webhook_transport.py](https://github.com/mlkmhd/zulip-gold/blob/main/rust-backend/tests/check_outgoing_webhook_transport.py)
to verify the Rust consumer and Django rollback with the same broker.

## Consume the other single-job queues through Rust

`zulip-django-queue-worker` handles `deferred_work`,
`deferred_work_high_latency`, `digest_emails`, `email_mirror`,
`embed_links`, `embedded_bots`, and `thumbnail`. The process connects to
the existing durable queue and waits for a job to finish before
acknowledging it. Django executes each job with the normal time limit,
including the unbounded deferred work handlers. Rust confirms any
retry returned by Django before acknowledging the original job.

Set `ZULIP_RUST_AMQP_URL` to the RabbitMQ vhost configured for Django
and pass the queue name to both processes. For example, to consume the
thumbnail queue, run the following command.

```sh
cargo build --locked --manifest-path rust-backend/Cargo.toml --features django-queue-worker --bin zulip-django-queue-worker
rust-backend/target/debug/zulip-django-queue-worker thumbnail -- .venv/bin/python ./manage.py process_rust_queue_jobs --skip-checks thumbnail
```

For a TLS-enabled RabbitMQ listener, use an `amqps://` URL with the
broker's certificate hostname. The Rust AMQP client uses the system
trust store and validates the certificate and hostname.

Keep the deployment's existing choice of whether to run the dedicated
high-latency queue. On SIGTERM, the worker finishes the active delivery
and closes the processor's input. To roll back, resume the corresponding
`process_queue --queue_name` worker on the same queue. The
[private replay](https://github.com/mlkmhd/zulip-gold/blob/main/rust-backend/tests/check_django_queue_worker.py) checks job results
against the Django consumers using PostgreSQL and RabbitMQ.

## Serve long-poll connections through Rust

The `zulip-event-http` binary serves `/api/v1/events` and `/json/events`
on a loopback port. Tornado authenticates each incoming request and owns
the queues, event fanout and heartbeat schedule. For a deferred poll,
Tornado returns a short handoff response and closes its request. Rust
holds the client connection, forwards cancellation to the owning shard,
and returns the result after Tornado applies Django response middleware.

Set `ZULIP_RUST_EVENT_PORT` and `ZULIP_RUST_EVENT_TRANSPORT_SECRET` on
the Rust listener and every participating Tornado process. Set
`ZULIP_RUST_EVENT_TORNADO_PORTS` on Rust to a comma-separated list of the
local Tornado shard ports. Rust starts at the first port and follows
shard redirects to configured ports for the same request. Cross-shard
queue deletion uses the existing RabbitMQ route.

For the default development server, run the following in a shell and
start `tools/run-dev --rust-event-http-port 10001` with the same secret
in its environment. In staging, point the two existing exact Nginx
event locations at the Rust listener and keep their headers,
method handling and timeouts. Keep the internal callback and
cancellation routes on loopback.

```sh
export ZULIP_RUST_EVENT_PORT=10001
export ZULIP_RUST_EVENT_TORNADO_PORTS=9993
export ZULIP_RUST_EVENT_TRANSPORT_SECRET="$(openssl rand -hex 32)"
cargo run --locked --manifest-path rust-backend/Cargo.toml --features event-http --bin zulip-event-http
```

For rollback, send requests for both aliases directly to Tornado or
remove the development flag. Existing queue IDs and cursors can be
used immediately. The gateway waits up to 65 seconds for a deferred
result. If the callback is unavailable, the client can poll again
using its previous cursor.

Replay against the owner-private Django fixture with
[check_event_lifecycle.py](https://github.com/mlkmhd/zulip-gold/blob/main/rust-backend/tests/check_event_lifecycle.py) using
`--gateway`. Use [check_event_shards.py](https://github.com/mlkmhd/zulip-gold/blob/main/rust-backend/tests/check_event_shards.py)
with a disposable RabbitMQ vhost and Memcached for the two-shard replay.

## Consume Tornado event notifications through Rust

The `zulip-event-notice-worker` can consume a shard's existing classic
RabbitMQ queue. It holds an exclusive consumer with one delivery in flight and
hands each notice to its owning Tornado process on loopback. Tornado
applies recipient and client policy, updates the queues and wakes waiting
polls. The worker confirms any retry publication before acknowledging the
original notice. If Tornado is unavailable, the broker retains the notice
for redelivery.

Set `ZULIP_RUST_EVENT_NOTICE_SECRET` to the same 32-byte hexadecimal
secret on the worker and the Tornado shard it serves. Tornado keeps its
RabbitMQ connection for publishing and delegates consumption of its
notification queue. The private handler checks the secret and queue name.
Start the Tornado shard before starting its worker, and provide the
installation's existing broker URL in `ZULIP_RUST_AMQP_URL`.

```sh
cargo build --locked --manifest-path rust-backend/Cargo.toml --features event-notice-worker --bin zulip-event-notice-worker
rust-backend/target/debug/zulip-event-notice-worker 9993
```

In a multi-shard deployment, run one worker per participating Tornado
port with `--sharded` to consume `notify_tornado_port_<port>`. Unset the
secret and restart a shard after stopping its Rust worker to resume
consumption in Tornado. Queued notifications remain in the same RabbitMQ
queue. Delivery is at least once, including when a process stops after
processing a notice and before its acknowledgment reaches RabbitMQ.

Pass `--notice-worker` to
[`check_event_shards.py`](https://github.com/mlkmhd/zulip-gold/blob/main/rust-backend/tests/check_event_shards.py) to verify exclusive
consumption, ordering, retries, shard unavailability and rollback.

## Select event recipients through Rust

Set `ZULIP_RUST_EVENT_FANOUT=1` on Tornado with the current Python
extension. Rust selects clients for prepared events using the current
user index, event subscriptions, and the stream typing, group and
channel capabilities. This covers ordinary events and selection before
client-specific compatibility handling for presence, emoji and other
variants.

For message events, Rust can select direct recipients and public
channel watchers using the existing user and realm indexes. It
preserves guest visibility, per-user flags, recipient order and the
identity of the sending queue. Rust also evaluates the client's message
narrow, including legacy channel and direct-message aliases and topic
field names. Tornado renders the payload and updates or wakes queues.

Both selection paths use the existing Python implementation for input
shapes outside their Rust contracts. Unset the flag and restart
Tornado to restore Python selection. The queues and snapshots use the
same formats in either mode.

Pass `--exercise-message-fanout` to
[`check_event_shards.py`](https://github.com/mlkmhd/zulip-gold/blob/main/rust-backend/tests/check_event_shards.py) to replay a real
direct-message notice and check recipient access, message narrows, and
the jobs queued for offline email and mobile notifications. With the
fanout flag set, Rust selects the notification triggers in the same
priority order. Tornado publishes the resulting jobs to the configured
queues and tracks which notifications it already sent.

## Store queued events through Rust

Set `ZULIP_RUST_EVENT_STORAGE=1` on Tornado with the current Python
extension. Rust stores the event payloads, sequence numbers and pending
flag updates for newly created and restored queues. It merges virtual
events, prunes acknowledged events and removes notification metadata
from the payloads returned to clients. Queues receiving the same prepared
message can share its Rust payload.

The queue snapshot uses the existing JSON format, including older
snapshots without a saved cursor. Unset the flag and restart Tornado
to restore the same snapshots with Python. A queue switches to the
Python implementation when it encounters a value outside the Rust
representation or a caller accesses its mutable Python containers.

```sh
ZULIP_RUST_EVENT_STORAGE=1 ./tools/test-backend zerver.tests.test_event_queue zerver.tests.test_event_system
```

Run [the queue comparison](https://github.com/mlkmhd/zulip-gold/blob/main/rust-backend/tests/test_event_queue_parity.py) with the
current extension to compare restored snapshots and cursor behavior.
[The two-shard replay](https://github.com/mlkmhd/zulip-gold/blob/main/rust-backend/tests/check_event_shards.py) restarts the owner
of a populated queue. Pass `--restore-with-python` to test rollback.

### Run a separate Rust storage process

Build the worker and pass its path to each Tornado shard:

```sh
cargo build --locked --manifest-path rust-backend/Cargo.toml \
  --features event-storage-worker --bin zulip-event-storage-worker
./manage.py runtornado 9993 --rust-event-storage "$PWD/rust-backend/target/debug/zulip-event-storage-worker"
```

Each shard starts a child over a private Unix socket. The child owns
queued payloads, sequence numbers and pending flag updates. Tornado
keeps client authentication, subscriptions and poll handlers, and sends
generic broadcasts to the child in a single batch when possible.
On shutdown, Tornado writes the existing snapshot format before stopping
its child. A child failure stops the shard and preserves the previous
snapshot. A queue whose contents the worker cannot represent uses
Python storage.

Pass `--storage-worker` to the two-shard replay to test the separate
process. To roll back, remove `--rust-event-storage` and restart the
shards to read their latest snapshots.

## Classify, fold and merge Tornado event queues through Rust

Set `ZULIP_RUST_EVENT_QUEUE=1` to classify queued events, fold later
message IDs into an existing compatible flag event, and weave pending
virtual events into the real queue. The bridge also removes internal
notification data from the copies of message events sent to clients,
keeping that data on the queued originals. The opt-in preserves event order,
event and list identity, timestamps, and duplicate-ID behavior for
restored queues. Unusual Python values and older wheels use the Python
implementation.

Tornado selects recipients and queues, assigns IDs, decides which flag
events can collapse, and controls delivery. Separately, set
`ZULIP_RUST_EVENT_ACKNOWLEDGMENT=1` on Tornado to enable Rust cursor
validation and pruning for both polling aliases. The bridge preserves
pruning after an unknown cursor, retrying the most recently acknowledged
cursor, and queues restored from snapshots without a cursor. Disable
the flag and restart Tornado to use Python cursor handling with the
same queue snapshots.

Set `ZULIP_RUST_EVENT_POLLING=1` to use Rust for queue ownership checks,
active poll bindings, and the decision to return events immediately or
wait. Both the API and browser endpoints use these operations. An invalid
cursor leaves the pending poll attached. A late close or heartbeat from
an earlier handler cannot detach a newer poll. Django authenticates the
requests and Tornado manages the HTTP connections and heartbeat timers.

Set `ZULIP_RUST_EVENT_QUEUE_GC=1` to use Rust to select expired and
long-idle queues and remove queues from Tornado's registry. This applies
to periodic eviction and explicit queue deletion. Rust removes the
secondary index entries before invoking the existing notification hooks.
Tornado marks long-idle queues offline and runs the notification hooks.

```sh
PYTHONPATH="$NATIVE_EXTENSION_DIR:$PWD" \
  python -m unittest discover -s rust-backend/tests -p test_event_queue_parity.py
PYTHONPATH="$NATIVE_EXTENSION_DIR:$PWD" \
  ZULIP_RUST_EVENT_POLLING=1 ZULIP_RUST_EVENT_QUEUE_GC=1 \
  ./tools/test-backend \
  zerver.tests.test_event_queue.OfflineEventQueueTest \
  zerver.tests.test_event_queue.MissedMessageHookTest \
  zerver.tests.test_event_queue.EventQueueTest zerver.tests.test_event_system.GetEventsTest
```

In the owner-private Django fixture, replay the loopback HTTP connections
with [check_event_lifecycle.py](https://github.com/mlkmhd/zulip-gold/blob/main/rust-backend/tests/check_event_lifecycle.py). Set
`ZULIP_RUST_EVENT_POLLING` to `0` and `1` in separate runs.

## Assemble user group memberships and responses through Rust

Set `ZULIP_RUST_GROUP_PAYLOAD=1` to bucket and sort already-selected
membership rows, and build the ordered user-group payload used by
GET user groups, register and browser bootstrap. The same membership
helper serves channel settings. It preserves empty groups, direct
membership and subgroup arrays, system names, and the distinction
between a named setting group ID and its expanded unnamed member data.

Django still decides who may list groups, which realm and deactivated
groups are included, and which membership rows to read. This is a
prerequisite for the standalone route, not an independent route.
The switch is off by default; an older extension or unsupported shape
uses the Python implementation.

```sh
PYTHONPATH="$NATIVE_EXTENSION_DIR:$PWD" \
  python -m unittest discover -s rust-backend/tests -p test_group_payload_parity.py
./tools/test-backend zerver.tests.test_user_groups.UserGroupAPITestCase.test_user_group_get
```

### Compare the standalone user-group database query locally

The HTTP feature now builds a Rust query for the list data, but the listener
does not use it. Django still authenticates and authorizes the current
endpoint. Rust loads the selected realm's named groups and their settings,
then reads membership in a second query. It retains the Django filter for
active users, uses bigint group IDs, sorts membership and group arrays, and
preserves both a named setting's ID and the inline form for unnamed settings.

Use the [owner-private PostgreSQL fixture](#rehearse-saved-snippet-read-routing-and-rollback-locally)
with fresh synthetic records. From its project directory, with the fixture's
Django settings and socket environment selected, generate the reference
using Django with all Rust bridges off:

```sh
PYTHONPATH="$PWD" "$venv/bin/python" \
  "$checkout/rust-backend/tests/seed_user_group_listing.py" --fixture-root "$fixture_root"
```

The seeder modifies only the disposable synthetic database. It stores four
Django list responses and 30 request cases from the real Basic and session
Django endpoints. These cover both realms, guest rejection before parameter
validation, the default and explicit filter, the last duplicate value, and
the normal error and ignored-parameter shapes. The reference contains
synthetic IDs and responses, not credentials or cookies. Run the Rust
comparison on that same database:

```sh
ZULIP_GROUP_FIXTURE_ROOT="$fixture_root" ISOLATED_PG_PORT="$port" \
  ISOLATED_PG_ROLE="$ISOLATED_PG_ROLE" ISOLATED_PG_SOCKET="$ISOLATED_PG_SOCKET" \
  CARGO_NET_OFFLINE=true cargo test --manifest-path "$checkout/rust-backend/Cargo.toml" \
  --locked --features http --test group_listing_postgres -- --ignored
```

The Rust test uses only the private Unix socket in a read-only transaction.
The new operation takes a principal that has already passed the existing
authentication and realm checks. It reads the role for that user in that
realm and applies the existing non-guest restriction before validation.
This lower-level check does not exercise Rust HTTP authentication. The
separate direct pilot below covers the next layer.

### Verify the direct user-group read pilot locally

The Rust listener only attaches GET/HEAD for `/api/v1/user_groups` and
`/json/user_groups` when `ZULIP_RUST_USER_GROUP_READ_PILOT=1`, with both the
database and signed Django session settings present. The switch is off by
default. The binary still binds only to loopback. The versioned proxy
templates below are not included by default; Django remains the served
fallback.

Build the HTTP binary offline and use the same owner-private database fixture
as above. Run its setup and the commands below inside a [private network
namespace with only loopback](#verify-a-browser-session-across-the-three-read-routes).
Keep the fixture's Django settings and socket environment, with no Rust
environment variables other than the test binary:

```sh
CARGO_NET_OFFLINE=true cargo build --manifest-path "$checkout/rust-backend/Cargo.toml" \
  --locked --all-features --lib --bin zulip-http
ZULIP_RUST_HTTP_BIN="$checkout/rust-backend/target/debug/zulip-http" \
  PYTHONPATH="$PWD" "$venv/bin/python" \
  "$checkout/rust-backend/tests/check_user_groups_direct.py" \
  --fixture-root "$fixture_root" --nginx "$nginx" --uwsgi "$uwsgi" --venv "$venv"
```

The script compares 24 direct Rust responses with real Django/uWSGI via a
disposable nginx left on Django. It covers Basic and signed session reads,
authorized users in two organizations, guest/localized errors, normal
parameter errors, unknown parameters, and empty HEAD bodies. It also checks
that the default Rust listener has no group route, that the pilot cannot
start without the database/session configuration, and that OPTIONS is not
part of the direct Rust pilot. This test does not exercise switching the
proxy to Rust, service accounting for this endpoint, or rollback.

### Rehearse opt-in user-group routing and rollback locally

In the same disposable fixture, first generate the group references above.
Then run the direct comparison command with
`--with-proxy --openssl "$openssl"`. It loads the versioned
`user-groups-map.conf` and `user-groups-routes.conf` templates only into the
private proxy. They select GET/HEAD on the two exact list paths on
`zulip.testserver` (with optional port 8880). Nonmatching hosts, other
methods and group detail routes stay with Django.

Run the combined accounting check in the same isolated namespace:

```sh
ZULIP_RUST_HTTP_BIN="$checkout/rust-backend/target/debug/zulip-http" \
  PYTHONPATH="$PWD" "$venv/bin/python" \
  "$checkout/rust-backend/tests/check_read_proxy_activity.py" --user-groups \
  --fixture-root "$fixture_root" --nginx "$nginx" --uwsgi "$uwsgi" --venv "$venv" \
  --openssl "$openssl" --redis-server "$redis_server" \
  --rabbitmq-server "$rabbitmq_server" --epmd "$epmd"
```

The private HTTPS rehearsal covers Django default, Rust opt-in, Rust
stopped, and explicitly restored Django. It compares 30 cases in each
serving state and validates matched upstreams, including the excluded
routes. There is no automatic fallback: requests still mapped to the
stopped Rust process receive 502. In the rehearsal, removing the private
route include, testing the config and reloading nginx restored Django while
Rust stayed stopped. The combined check observes one Redis charge and one
RabbitMQ activity event per normal GET/HEAD, and neither when Rust is down.

This verifies a local standalone operation, not a deployment. Production
ingress, credentials and role privileges, load, and service failure behavior
outside the tested Rust stop are not covered. Do not add the templates to
live nginx based on this rehearsal alone.

### Compare group member and subgroup reads before routing

The same reference and Rust PostgreSQL test in the
[group database section](#compare-the-standalone-user-group-database-query-locally)
also exercise two unrouted operations, the group members and group subgroups
reads. Both use the existing post-authentication non-guest check and typed
JSON boolean contract. They verify the named group belongs to the caller's
organization and is not deactivated before looking up its members or subgroups.

The references include 62 real Django Basic and session cases. The private
graph has direct members, a nested group reached by two branches, an inactive
member, and empty groups. Rust compares the same member and subgroup IDs
without assuming a wire order, since the Django comparisons treat both
arrays as unordered. Invalid query values, guest precedence, other-realm
and unnamed groups, and ordinary bot reads are covered as well.

The PostgreSQL check does not exercise the HTTP layer. The separate
direct pilot below covers transport. The single-user membership check
has an additional target-user visibility policy and is not included.

### Verify the direct user-group detail read pilot locally

The separate, default-off `ZULIP_RUST_USER_GROUP_DETAIL_READ_PILOT=1`
switch attaches only GET/HEAD for numeric
`/api/v1/user_groups/{id}/members`, `/api/v1/user_groups/{id}/subgroups`,
and their `/json/` counterparts to the loopback service. It requires
database and signed Django session settings. The list and detail pilot
flags are independent. The versioned proxy templates below are not included
by default.

From the same private namespace and synthetic database as the list pilot,
generate the reference fixtures and build the HTTP binary as above, then run:

```sh
ZULIP_RUST_HTTP_BIN="$checkout/rust-backend/target/debug/zulip-http" \
  PYTHONPATH="$PWD" "$venv/bin/python" \
  "$checkout/rust-backend/tests/check_user_group_details_direct.py" \
  --fixture-root "$fixture_root" --nginx "$nginx" --uwsgi "$uwsgi" --venv "$venv"
```

The check compares 98 direct responses with Django/uWSGI, including
16 empty HEAD responses. It covers the two authenticated surfaces,
standard group and parameter errors, French error messages, ordinary
numeric IDs including leading zeroes and a missing ID beyond bigint, and
the separate startup and opt-in guards. The comparison sorts ID arrays
whose existing Django tests treat order as unspecified. Other methods
still go to Django in the proxy; the direct pilot offers only GET/HEAD.

The direct check alone does not exercise the proxy, request accounting,
or rollback. The separate rehearsal below covers those layers.

### Rehearse opt-in group detail routing and rollback locally

After preparing the same disposable fixture, add
`--with-proxy --openssl "$openssl"` to the direct detail command. In this
mode, only the private proxy loads the versioned
`user-group-details-map.conf` and `user-group-details-routes.conf`. They select
GET/HEAD for the numeric member and subgroup list paths on
`zulip.testserver` (with optional port 8880). Other hosts, OPTIONS, POST and
the single-user membership endpoint are not forwarded to Rust.

The exact method map is also checked separately in a diagnostic nginx that
returns 204 without any upstream. No POST is sent to Django or Rust. The
private TLS parity check compares 66 cases per serving state. All eight
mapped GET/HEAD outage checks receive the expected 502 with Rust stopped.
Removing the private route include, checking the config and reloading nginx
restores Django while Rust remains stopped. There is no automatic fallback.

Run the combined accounting check in the same isolated namespace:

```sh
ZULIP_RUST_HTTP_BIN="$checkout/rust-backend/target/debug/zulip-http" \
  PYTHONPATH="$PWD" "$venv/bin/python" \
  "$checkout/rust-backend/tests/check_read_proxy_activity.py" --user-group-details \
  --fixture-root "$fixture_root" --nginx "$nginx" --uwsgi "$uwsgi" --venv "$venv" \
  --openssl "$openssl" --redis-server "$redis_server" \
  --rabbitmq-server "$rabbitmq_server" --epmd "$epmd"
```

For 24 normal reads across Django, Rust and restored Django, it verifies one
Redis charge and one RabbitMQ activity event per request. The two Rust-down
requests in that check have neither side effect. Production ingress,
credentials, application privileges, load and other failure modes are not
covered. No host or default configuration is changed.

### Compare the unrouted self-profile projection locally

The self-profile projection reads only the active account from the trusted
authenticated user and organization IDs. It keeps the account role and bot
fields, timestamp precision, own delivery email, and typed custom profile
values. The newest message ID comes from that account's user-message rows,
or is `-1` when there are none. The projection cannot select another target
user. Django still supplies the resolved avatar URL and trusted bot registry.
Rust classifies the avatar source and bot flag, reads aliases from the same
trusted tzdata source, and rejects an avatar resolved for another account,
organization, version or source. It does not perform storage lookups,
compute salted avatar paths or load deployment credentials.

With the private PostgreSQL fixture and Rust bridges disabled, generate
the synthetic references from the fixture's project directory and compare:

```sh
PYTHONPATH="$PWD" "$venv/bin/python" \
  "$checkout/rust-backend/tests/seed_own_profile.py" --fixture-root "$fixture_root"
ZULIP_OWN_PROFILE_FIXTURE_ROOT="$fixture_root" ISOLATED_PG_PORT="$port" \
  ISOLATED_PG_ROLE="$ISOLATED_PG_ROLE" ISOLATED_PG_SOCKET="$ISOLATED_PG_SOCKET" \
  CARGO_NET_OFFLINE=true cargo test --manifest-path "$checkout/rust-backend/Cargo.toml" \
  --locked --features http --test own_profile_postgres -- --ignored
```

The Rust test uses a read-only transaction and compares 11 actual Django
Basic/session responses including ordinary owners, admins, members, guests,
bots and a separate organization. It also verifies that mismatched
organization IDs do not return rows, and rejects mismatched avatar
presentation. The test also checks the entire alias map from the installed
tzdata source and 12 Django avatar and system-bot decisions without login
or storage calls. No HTTP adapter was added. Django still handles the route
and must remain the trusted avatar URL provider before an adapter can opt in.

### Format authenticated self-profile responses through Rust

On Ubuntu 24.04 x86-64, a compatible Python extension advertising
`OWN_PROFILE_PAYLOAD_API = 1` selects the Rust response composer inside
Django for `GET /users/me` and the web alias. Set
`ZULIP_RUST_OWN_PROFILE_PAYLOAD=0` to keep the Python formatter. The existing
explicit opt-in `ZULIP_RUST_OWN_PROFILE_PAYLOAD=1` remains available.
Authentication, the account snapshot, database connection, time zone
lookup and avatar URL stay in Django; Rust does not
obtain an avatar salt or call storage. The existing Django formatter is
used if the extension or function is unavailable or the helper does not
support the supplied values. No Rust listener or proxy route is added.

After generating the disposable PostgreSQL references above, expose the
matching locally built Python extension on the fixture's Python path and run:

```sh
PYTHONPATH="$native_extension_dir:$PWD" "$venv/bin/python" \
  "$checkout/rust-backend/tests/check_own_profile_bridge.py" --fixture-root "$fixture_root"
```

This compares 11 synthetic authenticated Django Basic/session GET cases in
each of five modes: compatible default, explicit opt-in, explicit rollback,
older extension, and native decline. The compatible default and enabled
requests cannot silently pass by using the old formatter.

### Rehearse one user's group membership read and rollback

`ZULIP_RUST_USER_GROUP_MEMBERSHIP_READ_PILOT=1` registers GET and HEAD for
`/api/v1/user_groups/{user_group_id}/members/{user_id}` and its `/json/`
alias on the loopback listener only. This option is off by default and
requires the existing database and signed Django session configuration.
It does not enable or depend on the separate list or group detail pilots.

Django's non-guest restriction still precedes boolean parameter validation.
The named group is checked before the active target user in the same
organization. The output is a single direct or recursive membership
boolean; Rust does not load other users' profiles. Bots can be targets or
API actors under the existing policy, and HEAD has no body.

After preparing the disposable group fixture above, run these two checks
in the same private loopback-only namespace:

```sh
ZULIP_RUST_HTTP_BIN="$checkout/rust-backend/target/debug/zulip-http" \
  PYTHONPATH="$PWD" "$venv/bin/python" \
  "$checkout/rust-backend/tests/check_user_group_membership.py" \
  --fixture-root "$fixture_root" --nginx "$nginx" --uwsgi "$uwsgi" --venv "$venv" \
  --openssl "$openssl"

ZULIP_RUST_HTTP_BIN="$checkout/rust-backend/target/debug/zulip-http" \
  PYTHONPATH="$PWD" "$venv/bin/python" \
  "$checkout/rust-backend/tests/check_read_proxy_activity.py" --user-group-membership \
  --fixture-root "$fixture_root" --nginx "$nginx" --uwsgi "$uwsgi" --venv "$venv" \
  --openssl "$openssl" --redis-server "$redis_server" \
  --rabbitmq-server "$rabbitmq_server" --epmd "$epmd"
```

The versioned staging map selects only the two numeric paths and the
synthetic host `zulip.testserver` (optional port 8880). OPTIONS and other
hosts stay in Django. A separate nginx with no upstream verifies the map
excludes POST. If Rust stops, selected requests return 502; removing the
route include and reloading nginx restores Django even while Rust is down.
There is no automatic failover. These tests do not validate production
ingress, privileges or load. Neither templates nor the listener change
the deployment default.

### Rehearse channel ID lookup and rollback

`ZULIP_RUST_CHANNEL_ID_READ_PILOT=1` adds the loopback-only GET and HEAD
for `/api/v1/get_stream_id` and `/json/get_stream_id` with a configured
database and signed Django sessions. Django remains the default. The lookup
uses PostgreSQL's case-insensitive name comparison and the same realm,
active-channel and content-access checks as the Django view. A channel
administrator without content access still cannot look up a private channel.

Use the same disposable group fixture above. Run the checks inside its
private loopback namespace:

```sh
ZULIP_RUST_HTTP_BIN="$checkout/rust-backend/target/debug/zulip-http" \
  PYTHONPATH="$PWD" "$venv/bin/python" "$checkout/rust-backend/tests/check_channel_id.py" \
  --fixture-root "$fixture_root" --nginx "$nginx" --uwsgi "$uwsgi" --venv "$venv" \
  --openssl "$openssl"
ZULIP_RUST_HTTP_BIN="$checkout/rust-backend/target/debug/zulip-http" \
  PYTHONPATH="$PWD" "$venv/bin/python" \
  "$checkout/rust-backend/tests/check_read_proxy_activity.py" --channel-id \
  --fixture-root "$fixture_root" --nginx "$nginx" --uwsgi "$uwsgi" --venv "$venv" \
  --openssl "$openssl" --redis-server "$redis_server" \
  --rabbitmq-server "$rabbitmq_server" --epmd "$epmd"
```

The staging map selects exactly these two read paths on the synthetic host.
OPTIONS and other hosts stay in Django; POST is checked in a separate nginx
with no upstream. If Rust stops, the selected requests return 502 until the
route include is removed and nginx is reloaded. There is no automatic
failover. Production routing, ingress and load are not covered by this test.

### Rehearse authenticated topic history and rollback

The loopback `GET` and `HEAD` for `/api/v1/users/me/{stream_id}/topics`
use Basic Auth. The `/json/` alias uses signed Django sessions and the
same channel-content policy. Anonymous requests use Django's web-public
access and IP limits. Public history is grouped over channel messages.
Restricted history uses only the caller's user-message rows. Archived
channels are readable when the caller has content access.

Generate a runtime lowercase table with the Python interpreter used by
the corresponding Django deployment. Regenerate it if that interpreter's
Unicode version changes. From the provisioned checkout:

```sh
./manage.py shell -c 'from pathlib import Path; from zerver.management.commands.export_rust_alert_word_cache import lowercase_tables, publish_json; publish_json(Path("var/rust-channel-topics-lowercase.json"), lowercase_tables())'
export ZULIP_RUST_CHANNEL_TOPICS_LOWERCASE_FILE="$PWD/var/rust-channel-topics-lowercase.json"
```

This setting registers the API read with a configured database. Configure
Django session signing to register the browser alias. The nginx opt-in uses
`channel-topics-map.conf` and `channel-topics-routes.conf` in
`rust-backend/staging/nginx/`; neither is installed by default.

Use the same private disposable fixture with `WEB_PUBLIC_STREAMS_ENABLED = True`
in its test-only Django settings to exercise the anonymous control.
The first check seeds synthetic topic history in the fixture; the second
uses its public test channel. Run them in the private loopback namespace:

```sh
ZULIP_RUST_HTTP_BIN="$checkout/rust-backend/target/debug/zulip-http" \
  PYTHONPATH="$PWD" "$venv/bin/python" "$checkout/rust-backend/tests/check_channel_topics.py" \
  --fixture-root "$fixture_root" --nginx "$nginx" --uwsgi "$uwsgi" --venv "$venv" \
  --openssl "$openssl"
ZULIP_RUST_HTTP_BIN="$checkout/rust-backend/target/debug/zulip-http" \
  PYTHONPATH="$PWD" "$venv/bin/python" \
  "$checkout/rust-backend/tests/check_read_proxy_activity.py" --channel-topics \
  --fixture-root "$fixture_root" --nginx "$nginx" --uwsgi "$uwsgi" --venv "$venv" \
  --openssl "$openssl" --redis-server "$redis_server" \
  --rabbitmq-server "$rabbitmq_server" --epmd "$epmd"
```

Removing the route include and reloading nginx restores Django while Rust
is offline. There is no automatic failover. Production ingress and load
were not tested; deployment routing remains unchanged.

### Format visible topic history inside Django

On Ubuntu 24.04 x86-64, wheels exporting `VISIBLE_TOPIC_HISTORY_API = 1`
use the Rust formatter by default after Django admits the request and runs
its existing query. Basic, signed web sessions, and web-public spectators
still use the same authorization, site and organization settings, and
channel-history rules. Only already-visible topics and newest message IDs
reach Rust.

The formatter keeps the newest spelling of each case-insensitive topic
and substitutes the legacy empty label only after grouping. This preserves
a distinct literal "general chat" topic. Non-ASCII casing uses the Python
interpreter's rules. Unsupported rows, older wheels and installations
without a wheel keep the previous behavior. The explicit
`ZULIP_RUST_TOPIC_HISTORY=1` opt-in remains available. This does not route the
JSON alias to the independent listener.

With the matching extension installed and a disposable Django database:

```sh
env -u ZULIP_RUST_TOPIC_HISTORY ./tools/test-backend \
    zerver.tests.test_message_topics.TopicHistoryTest \
    zerver.tests.test_topic_history_rust.TopicHistoryRustTest
```

For 256 synthetic rows already read from the database, the formatting
stage including FFI was about 1.5–1.6 times faster. SQL, authentication,
and end-to-end HTTP were not benchmarked. Independent coverage is
unchanged.

### Rehearse topic renames with the topic-history pilot

Use the [same private topic fixture](#rehearse-authenticated-api-topic-history-and-rollback),
adding `--workflow` to the call to `check_channel_topics.py`. The harness
creates a fresh synthetic channel and posts three messages through Django.

A Django session renames a two-message topic while Rust serves the opt-in
Basic API history. Both list surfaces must show the committed name, message
anchor, and order, while a separate topic remains unchanged. HEAD stays
empty. The browser's history and write requests stay on Django.

While Rust is stopped, the opted-in API reads return 502, but the session
can still rename the topic and read the new state. Removing the private
nginx include restores that same history to the API without restarting
Rust. This does not change route configuration, defaults, or independent
HTTP coverage.

### Convert emoji code points through Rust

Set `ZULIP_RUST_EMOJI_CODEPOINTS=1` to remove the emoji presentation
selector and convert already selected emoji text to or from its
hexadecimal code points in Rust. Markdown, notification preview text,
and the standalone emoji build helper keep their existing behavior.
Missing methods and values the extension declines, including legacy
numeric spellings and lone surrogates, use the original Python helpers.

The flag defaults to off. Unset it and restart the worker to return to
the Python helpers. With a locally built extension, test both modes:

```bash
ZULIP_RUST_EMOJI_CODEPOINTS=0 ./tools/test-backend zerver.tests.test_emoji_codepoints_rust
ZULIP_RUST_EMOJI_CODEPOINTS=1 ./tools/test-backend zerver.tests.test_emoji_codepoints_rust
```

### Normalize decoded import message bodies through Rust

Set `ZULIP_RUST_IMPORT_BODY=1` before starting a Django import to remove
NUL characters from already decoded message text and apply the existing
Unicode code point cutoff. The helper preserves whitespace and Python
slice behavior when the limit is shorter than the truncation suffix.
Import parsing, topic names, rendered content, storage, and normal
message sending are unchanged.

The flag defaults to off. An absent or older extension and values the
helper declines use the original Python implementation. With a locally
built extension, test both modes without importing any real records:

```bash
for enabled in 0 1; do
    ZULIP_RUST_IMPORT_BODY=$enabled ./tools/test-backend zerver.tests.test_import_body_rust
done
```

### Rank eligible digest topics through Rust

On Ubuntu 24.04 x86-64, a wheel with `DIGEST_TOPIC_RANK_API = 1`
orders topics after Django has selected eligible channels and
assembled scores. Rust preserves the diversity pass, count pass,
stable ties, and duplicate-object handling. Django still decides
what is eligible, builds the preview and email, selects recipients,
and schedules delivery.

Older or absent wheels and unsupported values keep the previous
behavior. `ZULIP_RUST_DIGEST_RANK=1` remains available to opt in.

```bash
env -u ZULIP_RUST_DIGEST_RANK ./tools/test-backend zerver.tests.test_digest_rank_rust zerver.tests.test_digest
```

### Format selected topic title text through Rust

On Ubuntu 24.04 x86-64 a wheel with `TOPIC_TITLE_API = 1` applies the
existing code point cutoff and recognizes the literal resolution marker
(`✔ `) through Rust without flags. The helper removes at most one marker,
preserves the original string when unchanged, and does not select or
rename topics.

Older wheels and absent extensions retain the original defaults.
`ZULIP_RUST_TOPIC_TEXT=1` still enables the earlier explicit opt-in.
Patched punctuation and unsupported Python values retain their
original behavior. With the matching wheel installed:

```bash
env -u ZULIP_RUST_TOPIC_TEXT ./tools/test-backend zerver.tests.test_topic_text_rust
```

### Size and clip prepared quote-and-reply text through Rust

Set `ZULIP_RUST_COMPOSE_QUOTE=1` before starting Django to allocate the
existing quote and reply length budget and clip the quote at the existing
Unicode code point limit. If clipping leaves fences open, the retry loop
calls the existing Python fence closer. The parser, translated templates,
quote context, links, and delivery remain in Python.

The switch defaults to off. Missing extension methods, unsupported
inputs, or a different Python minimum, suffix, or fence closer retain
the corresponding Python path. Test both modes using the current
extension and synthetic composition inputs:

```bash
for enabled in 0 1; do
    ZULIP_RUST_COMPOSE_QUOTE=$enabled ./tools/test-backend \
        zerver.tests.test_compose_quote_rust zerver.tests.test_compose_reply
done
```

### Decorate prepared email plaintext through Rust

On Ubuntu 24.04 x86-64 with `EMAIL_PLAIN_PREFIX_API = 1`, already
processed notification plaintext gets quote prefixes and a sender header
through Rust without a flag. Only LF splits lines; empty and trailing
lines keep their prefix, and CR is left in place. Django still controls
spoiler concealment, links, HTML, sender and recipient selection,
and delivery.

Older wheels and unsupported inputs retain their existing behavior.
`ZULIP_RUST_EMAIL_PLAIN_PREFIX=1` still opts into older wheels.
Run the formatting tests without sending mail:

```bash
env -u ZULIP_RUST_EMAIL_PLAIN_PREFIX ./tools/test-backend zerver.tests.test_email_plain_prefix_rust
```

### Format prepared onboarding text through Rust

On Ubuntu 24.04 x86-64, a wheel with `ONBOARDING_TEXT_API = 1` applies
the original single-newline cleanup and wraps a custom welcome quote
without a flag. Blank lines, list boundaries, and isolated surrogate
values are preserved. Django still selects mentions, the fence, and the
translated introduction, and handles scheduling and delivery.

Absent or older wheels and unsupported Python inputs keep the previous
behavior. `ZULIP_RUST_ONBOARDING_TEXT=1` remains an explicit opt-in.

```bash
env -u ZULIP_RUST_ONBOARDING_TEXT ./tools/test-backend zerver.tests.test_onboarding_text_rust
```

### Project a prepared private unread arrival through Rust

Set `ZULIP_RUST_PRIVATE_UNREAD_ARRIVAL=1` before starting Django to project
the display roster of an already selected private message to a direct
or group unread record. Rust receives only the account ID and roster IDs.
Group records keep sorted IDs and duplicates. Django still writes the
unread records and handles mentions, channels, visibility and muting.

This switch is off by default and independent of unread replay and
payload formatting. An absent or older extension or unsupported roster
keeps the Python projection. In isolated Django, test both modes:

```bash
for enabled in 0 1; do
    ZULIP_RUST_PRIVATE_UNREAD_ARRIVAL=$enabled ./tools/test-backend zerver.tests.test_unread_replay_rust
done
```

### Plan display text for prepared silent mentions through Rust

On Ubuntu 24.04 x86-64, a wheel with `DISPLAY_MENTION_API = 1` orders
and joins already constructed silent mention strings without a flag.
The presorted caller keeps its supplied order. Rust preserves Python
code-point order, including isolated surrogates, and retains the
original final string. Python still selects users, constructs mention
syntax, and renders the locale's joining template.

Missing or older wheels and unsupported Python inputs keep the old
behavior. `ZULIP_RUST_DISPLAY_MENTIONS=1` still opts into earlier wheels.
Test with the matching wheel in an isolated Django database:

```bash
env -u ZULIP_RUST_DISPLAY_MENTIONS ./tools/test-backend zerver.tests.test_display_mentions_rust
```

### Parse poll and todo commands through Rust

Native direct and channel messages save a poll or to-do widget when the
message begins with the corresponding command. The message and widget share
a database transaction and appear together in the message event. Poll and
to-do updates validate the supported operations and publish submessage events.

On Ubuntu 24.04 x86-64, a wheel exporting `WIDGET_PARSER_API = 1`
makes Rust the default for `/poll` and `/todo`. It recognizes commands and
extracts titles, options, tasks, and descriptions. Python still handles
validation, dataclass serialization where needed, persistence, and delivery.
The native parser preserves Unicode surrogates and Python string subclass
callbacks.

On a supported builder with the Rust packaging tools available,
`tools/build-release-tarball` attempts to build and bundle the matching wheel
without an extra flag. Use `--build-rust-wheel` to require that build, or
`--rust-wheel-dir` to supply an already staged wheel for the archived commit.
Archive installs and upgrades use the verified bundled wheel. Git upgrades
do not build or fetch one; use `upgrade-zulip-from-git --rust-wheel-dir` with
a verified wheel for the exact target commit. A missing or older wheel
does not enable the default.
On Ubuntu 24.04 x86-64, upgrades check a bundled wheel before system
package updates; fresh installs check it before repository updates when
system Python is already available. Normal verification still runs when
the production environment is prepared. The
`ZULIP_RUST_WIDGET_TEXT` and `ZULIP_RUST_WIDGET_SHORTHAND` switches still
support the earlier explicit opt-ins on installations without the default.

Test with the matching wheel installed and no widget flags:

```bash
env -u ZULIP_RUST_WIDGET_TEXT -u ZULIP_RUST_WIDGET_SHORTHAND \
    ./tools/test-backend zerver.tests.test_widget_text_rust zerver.tests.test_widgets
```

### Read prepared language catalog metadata through Rust

On Ubuntu 24.04 x86-64 a wheel exporting `LOCALE_CATALOG_API = 1`
uses Rust to look up a display name or collect available language codes
from the loaded catalog without a flag. It preserves exact code spelling
and order, including isolated surrogate values, and leaves logging of
unknown names, translations, and request language selection in Django.

An absent or older wheel or unconventional entries retain the existing
behavior. `ZULIP_RUST_LOCALE_CATALOG=1` still enables the earlier opt-in.
With the matching wheel and the generated language catalog:

```bash
env -u ZULIP_RUST_LOCALE_CATALOG ./tools/test-backend zerver.tests.test_locale_catalog_rust
```

### Format prepared analytics client chart series through Rust

On Ubuntu 24.04 x86-64 a wheel exporting `ANALYTICS_CLIENT_SERIES_API = 1`
renames and sums already computed client chart arrays without a flag.
It keeps first-seen order, copies arrays before returning them, and does
not alter the selected statistic, queries, visibility, or other charts.

Older or absent wheels, unsupported inputs, and sums outside Rust's
integer range retain the original behavior. The explicit
`ZULIP_RUST_ANALYTICS_CLIENT_SERIES=1` option remains available.

```bash
env -u ZULIP_RUST_ANALYTICS_CLIENT_SERIES ./tools/test-backend analytics.tests.test_client_series_rust
```

### Order prepared analytics chart labels through Rust

On Ubuntu 24.04 x86-64 a wheel exporting `ANALYTICS_CHART_ORDER_API = 1`
orders already computed chart labels without a flag. Rust preserves
ties by the original Unicode code-point order, including isolated
surrogates, and retains the first Python key object for shared labels.
Queries, authorization, client aliases and other chart stages remain
independent.

Unsupported inputs, sums outside the native integer range, and old or
absent wheels keep the previous behavior. The earlier explicit
`ZULIP_RUST_ANALYTICS_CHART_ORDER=1` option remains available.

```bash
env -u ZULIP_RUST_ANALYTICS_CHART_ORDER ./tools/test-backend analytics.tests.test_chart_order_rust
```

### Parse supplied timezone alias text through Rust

Set `ZULIP_RUST_TIMEZONE_ALIASES=1` before starting Django to parse
each already read alias line and look up an alias in the cached map.
Python still opens the timezone data, preserves stream and cache
behavior, and controls all timezone settings and conversions.

The switch defaults to off. Missing extension methods or unsupported
input keep Python's original parsing or lookup. Exercise both modes
with supplied synthetic lines, without changing timezone data:

```bash
for enabled in 0 1; do
    ZULIP_RUST_TIMEZONE_ALIASES=$enabled ./tools/test-backend zerver.tests.test_timezone_aliases_rust
done
```

### Normalize whitespace in extracted description text through Rust

Set `ZULIP_RUST_DESCRIPTION_TEXT=1` before starting Django to collapse
whitespace in text Python has already extracted for a description.
Python still parses HTML, selects and separates elements, enforces the
existing length cutoff, and escapes the result.

The switch defaults to off. A missing extension or symbol, or an
unsupported string, keeps Python's original split and join. Test both
modes using synthetic descriptions:

```bash
for enabled in 0 1; do
    ZULIP_RUST_DESCRIPTION_TEXT=$enabled ./tools/test-backend zerver.tests.test_description_text_rust
done
```

### Plan prepared analytics chart time buckets through Rust

On Ubuntu 24.04 x86-64 a wheel exporting `ANALYTICS_TIME_BUCKETS_API = 1`
plans hourly and daily buckets from selected built-in UTC dates without
a flag. Django still selects the range and creates datetime objects.
The shared time-range generator and database population are unchanged.

Unsupported values, older or missing wheels, and arithmetic outside
the native contract keep the original result or exception.
`ZULIP_RUST_ANALYTICS_TIME_BUCKETS=1` remains an explicit option.

```bash
env -u ZULIP_RUST_ANALYTICS_TIME_BUCKETS ./tools/test-backend analytics.tests.test_time_buckets_rust
```

### Join prepared Slack import text pieces through Rust

Set `ZULIP_RUST_SLACK_IMPORT_PIECES=1` before starting Django to trim,
drop empty pieces and join already formatted Slack import text. One or
two newlines are preserved, as chosen by the Python caller. Parsing,
block selection and markup formatting stay in Python.

The switch defaults to off. A missing native method or unsupported
input keeps the same Python strip and join. Test both modes without
importing records:

```bash
for enabled in 0 1; do
    ZULIP_RUST_SLACK_IMPORT_PIECES=$enabled ./tools/test-backend zerver.tests.test_slack_import_pieces_rust
done
```

### Format prepared plaintext digest lists through Rust

Set `ZULIP_RUST_PLAIN_DISPLAY_LIST=1` before starting Django to format
already selected plain names in the plaintext digest. The HTML
template and its existing filter stay unchanged.

The switch defaults to off. A missing method or unsupported input,
including markup and string subclasses, uses the existing Python
formatter. Test synthetic rendering without sending email:

```bash
for enabled in 0 1; do
    ZULIP_RUST_PLAIN_DISPLAY_LIST=$enabled ./tools/test-backend zerver.tests.test_plain_display_list_rust
done
```

### Format a prepared request duration through Rust

Set `ZULIP_RUST_DURATION_TEXT=1` before starting Django to format an
already computed duration with the existing seconds or milliseconds
suffix. Clock sampling, logger destinations and slow-request decisions
stay in Python.

The switch defaults to off. A missing method or an unsupported value,
including nonfinite or very large durations, uses the original Python
formatter. Test both modes with synthetic durations:

```bash
for enabled in 0 1; do
    ZULIP_RUST_DURATION_TEXT=$enabled ./tools/test-backend zerver.tests.test_duration_text_rust
done
```

### Format prepared mobile push text through Rust

Set `ZULIP_RUST_PUSH_TEXT=1` on a Django worker to prefix extracted
quote lines and apply the existing 200-code-point plaintext cutoff in
Rust. Django still extracts HTML text, selects language and recipients,
and owns the APNs/GCM payloads, encryption, and delivery. Either step
falls back individually to Python if the extension declines or does
not support it.

The flag defaults to off. Unset it and restart the worker to restore
the Python text helpers. To check both flags without sending pushes:

```bash
ZULIP_RUST_PUSH_TEXT=0 ./tools/test-backend zerver.tests.test_push_text_rust
ZULIP_RUST_PUSH_TEXT=1 ./tools/test-backend zerver.tests.test_push_text_rust
```

### Rehearse authenticated user status reads and rollback

`ZULIP_RUST_USER_STATUS_READ_PILOT=1` adds loopback-only GET and HEAD
for `/api/v1/users/{user_id}/status` and `/json/users/{user_id}/status`
with a configured database and signed Django sessions. Django stays the
default. The read uses the same realm, human-target and active-account
checks as Django. It preserves the Everyone/Members visibility setting
and reuses the shared-recipient check and Rust status formatter. No
status fields are returned for a target outside the caller's visibility.

Use a fresh disposable synthetic fixture in the private loopback
namespace. The first command seeds the ordinary status and recipient
cases; the second reuses the synthetic identities for accounting:

```sh
ZULIP_RUST_HTTP_BIN="$checkout/rust-backend/target/debug/zulip-http" \
  PYTHONPATH="$PWD" "$venv/bin/python" "$checkout/rust-backend/tests/check_user_status_read.py" \
  --fixture-root "$fixture_root" --nginx "$nginx" --uwsgi "$uwsgi" --venv "$venv" \
  --openssl "$openssl"
ZULIP_RUST_HTTP_BIN="$checkout/rust-backend/target/debug/zulip-http" \
  PYTHONPATH="$PWD" "$venv/bin/python" \
  "$checkout/rust-backend/tests/check_read_proxy_activity.py" --user-status \
  --fixture-root "$fixture_root" --nginx "$nginx" --uwsgi "$uwsgi" --venv "$venv" \
  --openssl "$openssl" --redis-server "$redis_server" \
  --rabbitmq-server "$rabbitmq_server" --epmd "$epmd"
```

The separate staging map and route include select only these two numeric
read paths on the test host. Status updates and OPTIONS stay in Django;
the POST selection check runs without forwarding to either application.
If Rust stops, remove the route include and reload nginx to restore
Django. There is no automatic failover. Live ingress and production load
were not tested and deployment routing is unchanged.

### Format visible user status reads through Rust

On Ubuntu 24.04 x86-64, a wheel advertising `USER_STATUS_READ_API = 1`
uses Rust for the single-user GET and for batching status fields during
registration. Django still applies the same organization, active-account,
and audience filters first. Rust receives only selected user IDs,
presence-enabled flags, and status fields. A compatible wheel also uses
native preparation for optional status input on the scoped platform;
Django still validates emoji and stores the update.

Without the compatible wheel, the unset flag leaves the old path.
A declined batch formats the same rows one at a time without rerunning
the authorization or database query. The explicit option still allows
older wheels that supply the earlier formatter.

With the matching wheel installed and a disposable Django database:

```sh
env -u ZULIP_RUST_USER_STATUS ./tools/test-backend \
    zerver.tests.test_user_status.UserStatusTest \
    zerver.tests.test_user_status_batch_rust.UserStatusBatchRustTest
```

For 256 already-selected synthetic rows, status formatting through
the Rust batch was about 1.8–2.6 times faster than calling the existing
Rust formatter for each row, and about 1.1–1.3 times faster than the
Python formatter. These are formatting measurements, not database or
whole registration timings. Independent HTTP coverage does not change.

### Replay selected user status events through Rust

Set `ZULIP_RUST_USER_STATUS_REPLAY=1` on a Django worker to replay
received status edits during registration through the Rust row reducer.
Django still selects the status row and owns the outer map. Visibility,
database queries, event ordering, and persistent writes are unchanged.
An older extension or a declined row uses the existing Python replay.

The flag defaults to off and is separate from status reads and writes.
Unset it and restart the worker to restore Python replay. With the
locally built extension, run both flag states in an isolated database:

```bash
ZULIP_RUST_USER_STATUS_REPLAY=0 ./tools/test-backend zerver.tests.test_user_status_batch_rust
ZULIP_RUST_USER_STATUS_REPLAY=1 ./tools/test-backend zerver.tests.test_user_status_batch_rust
```

### Persist an existing user status through Rust

The separate, default-off `ZULIP_RUST_USER_STATUS_PERSISTENCE=1` option
writes an existing status with one parameterized PostgreSQL UPDATE
on Django's transaction connection. Django retains authentication,
target selection, emoji and presence settings, timestamps, and
post-commit event recipients. An omitted field is not written;
explicit empty text and clearing an emoji still work.

Django still creates a first status and handles creation races.
An older extension, unsupported values or a model save hook uses
the original ORM path. SQL errors propagate without an ORM retry.
The Rust formatter and independent read routes do not change.

In a disposable Django database with the extension on `PYTHONPATH`:

```sh
for enabled in 0 1; do
    ZULIP_RUST_USER_STATUS_PERSISTENCE=$enabled ./tools/test-backend \
        zerver.tests.test_user_status.UserStatusTest \
        zerver.tests.test_user_status_persistence_rust.UserStatusPersistenceRustTest
done
```

For an existing synthetic status the update used one status-table SQL
statement rather than the ORM's locking SELECT and UPDATE. Initial
creation can do an extra no-match UPDATE before the unchanged ORM
creation. A separate local two-connection check preserved concurrent
text and emoji edits for first and existing statuses in both modes.
Statement counts are not HTTP latency measurements. Independent coverage
does not change.

### Rehearse status writes, reads, and independent rollback

This private rehearsal combines the two separate opt-ins without
changing either default. It compares a Django-only cycle with Django
Basic and signed-session writes using native persistence and Rust
GET/HEAD reads through the checked-in nginx map. The same synthetic user
sets text and an emoji, clears the emoji, and then clears the text.
A guest without access cannot read the status or receive its notice.
The private RabbitMQ queue must receive exactly one post-commit notice
per successful write, with the Django-selected recipients and fields.

With the Rust listener stopped, reads return 502 and the signed-session
Django writer can still commit. Removing the read-only nginx include
and reloading restores reads of that exact saved status. A separate
private Django restart without native persistence then reads the same
row and writes through the ORM, using the same session fixture. This
does not test Tornado's delivery to a browser or a live rollout.

From a fresh disposable Django fixture in its loopback-only namespace
with one Tornado queue, use the freshly built Rust listener and copy
the matching extension into the fixture as `_zulip_backend.so`:

```sh
ZULIP_RUST_HTTP_BIN=/absolute/path/to/zulip-http \
    ./.venv/bin/python rust-backend/tests/check_user_status_workflow.py \
    --fixture-root /absolute/path/to/disposable-fixture \
    --native /absolute/path/to/disposable-fixture/native/_zulip_backend.so \
    --nginx /usr/sbin/nginx --uwsgi /absolute/path/to/uwsgi \
    --venv /absolute/path/to/venv --openssl /usr/bin/openssl \
    --rabbitmq-server /usr/lib/rabbitmq/bin/rabbitmq-server --epmd /usr/bin/epmd
```

### Persist channel folder reordering through Rust

The opt-in, default-off `ZULIP_RUST_CHANNEL_FOLDER_ORDER=1` writes a
validated multi-folder order in one PostgreSQL statement on Django's
transaction connection. Django still checks administrator access and
the submitted order, selects only that organization's folders, and
publishes the original reorder event after commit. Archived folders
still receive their positions; duplicate IDs keep their last position,
and obsolete extra IDs do not write rows.

With the extension disabled or older, an empty or single-folder
organization, a different database/router, or a model save hook,
Django keeps its existing row-by-row behavior. If an attempted native
batch misses any previously selected row, it rolls back and is not
retried through the ORM. The HTTP routes and defaults do not change.

```sh
for enabled in 0 1; do
    ZULIP_RUST_CHANNEL_FOLDER_ORDER=$enabled ./tools/test-backend \
        zerver.tests.test_channel_folders.ReorderChannelFolderTest \
        zerver.tests.test_channel_folder_order_rust.ChannelFolderOrderRustTest \
        zerver.tests.test_events.ChannelFolderActionTest
done
```

In a synthetic eight-folder organization, both the Basic and session
reorders used one folder-table UPDATE instead of eight. The visible and
archived-inclusive lists, event audience and payload, and ORM fallback
matched. This is a statement count, not an HTTP latency measurement.
Independent HTTP coverage does not change.

### Rehearse a single channel subscription read and rollback

`ZULIP_RUST_SUBSCRIPTION_STATUS_READ_PILOT=1` enables only the loopback
GET and HEAD for `/api/v1/users/{user_id}/subscriptions/{stream_id}` and
its `/json/` alias, with a database and signed Django sessions. Django
remains the default. The target user must be active and visible to the
caller; bot targets are supported just as in Django. Only after the
target check does the route check active-channel metadata access,
including administrator and configured group access. It returns one
boolean, not a member list. Subscription changes are not routed to Rust.

From a fresh disposable fixture in its private loopback namespace:

```sh
ZULIP_RUST_HTTP_BIN="$checkout/rust-backend/target/debug/zulip-http" \
  PYTHONPATH="$PWD" "$venv/bin/python" "$checkout/rust-backend/tests/check_subscription_status.py" \
  --fixture-root "$fixture_root" --nginx "$nginx" --uwsgi "$uwsgi" --venv "$venv" \
  --openssl "$openssl"
ZULIP_RUST_HTTP_BIN="$checkout/rust-backend/target/debug/zulip-http" \
  PYTHONPATH="$PWD" "$venv/bin/python" \
  "$checkout/rust-backend/tests/check_read_proxy_activity.py" --subscription-status \
  --fixture-root "$fixture_root" --nginx "$nginx" --uwsgi "$uwsgi" --venv "$venv" \
  --openssl "$openssl" --redis-server "$redis_server" \
  --rabbitmq-server "$rabbitmq_server" --epmd "$epmd"
```

The first check prepares the synthetic users, channels, and subscriptions.
The second checks normal quota and activity for the same fixture.
The separate staging map and include match only the numeric read paths
on the test host. If Rust is stopped, removing the route include and
reloading nginx restores Django. There is no automatic failover. Neither
live ingress nor production load was tested.

### Rehearse subscribed-channel IDs and rollback

`ZULIP_RUST_SUBSCRIBED_CHANNELS_READ_PILOT=1` enables only loopback GET
and HEAD for `/api/v1/users/{user_id}/channels` and its `/json/` alias.
It requires a database and signed Django sessions. Django remains the
default. Rust applies the same target and channel metadata visibility
as the single-subscription read, but preserves archived channels when
their subscriptions are still active, as Django's list does. It returns
channel IDs only, in increasing order; OpenAPI does not prescribe order.

From a fresh disposable fixture in its private loopback namespace:

```sh
ZULIP_RUST_HTTP_BIN="$checkout/rust-backend/target/debug/zulip-http" \
  PYTHONPATH="$PWD" "$venv/bin/python" "$checkout/rust-backend/tests/check_subscribed_channels.py" \
  --fixture-root "$fixture_root" --nginx "$nginx" --uwsgi "$uwsgi" --venv "$venv" \
  --openssl "$openssl"
ZULIP_RUST_HTTP_BIN="$checkout/rust-backend/target/debug/zulip-http" \
  PYTHONPATH="$PWD" "$venv/bin/python" \
  "$checkout/rust-backend/tests/check_read_proxy_activity.py" --subscribed-channels \
  --fixture-root "$fixture_root" --nginx "$nginx" --uwsgi "$uwsgi" --venv "$venv" \
  --openssl "$openssl" --redis-server "$redis_server" \
  --rabbitmq-server "$rabbitmq_server" --epmd "$epmd"
```

The staging map and route include select only these numeric GET and HEAD
paths on the test host. Requests fail with 502 if Rust stops rather than
falling back automatically. Remove the route include and reload nginx to
restore Django. Deployment routing, live ingress and production load
were not changed or tested.

### Rehearse authenticated channel rosters and rollback

`ZULIP_RUST_CHANNEL_MEMBERS_READ_PILOT=1` enables only loopback GET and HEAD
for `/api/v1/streams/{stream_id}/members` and its `/json/` alias.
It requires a database and signed Django sessions. The caller must first
have channel metadata access and then pass Django's separate subscriber
check. Archived channels are supported, and both subscriptions and their
users must be active. The result contains only user IDs in increasing
order; OpenAPI does not prescribe order. Django remains the default.

From a fresh disposable fixture in its private loopback namespace:

```sh
ZULIP_RUST_HTTP_BIN="$checkout/rust-backend/target/debug/zulip-http" \
  PYTHONPATH="$PWD" "$venv/bin/python" "$checkout/rust-backend/tests/check_channel_members.py" \
  --fixture-root "$fixture_root" --nginx "$nginx" --uwsgi "$uwsgi" --venv "$venv" \
  --openssl "$openssl"
ZULIP_RUST_HTTP_BIN="$checkout/rust-backend/target/debug/zulip-http" \
  PYTHONPATH="$PWD" "$venv/bin/python" \
  "$checkout/rust-backend/tests/check_read_proxy_activity.py" --channel-members \
  --fixture-root "$fixture_root" --nginx "$nginx" --uwsgi "$uwsgi" --venv "$venv" \
  --openssl "$openssl" --redis-server "$redis_server" \
  --rabbitmq-server "$rabbitmq_server" --epmd "$epmd"
```

The separate staging map selects the numeric read paths only. Removing
the route include and reloading nginx restores Django while Rust is
stopped. There is no automatic failover, anonymous access, or change
to deployment routing. Live ingress and production load were not tested.

### Rehearse authenticated channel details and rollback

`ZULIP_RUST_CHANNEL_DETAILS_READ_PILOT=1` adds loopback-only GET and HEAD
for `/api/v1/streams/{stream_id}` and its `/json/` alias, with a database
and signed Django sessions. Django remains the default. The read keeps
the existing channel metadata permissions, including for archived channels.
It selects the documented projection rather than the full model. Anonymous
group settings, icon URLs, legacy posting and topic policy, and 28-day
traffic use the existing Django response contract.

From a fresh disposable fixture in its private loopback namespace:

```sh
ZULIP_RUST_HTTP_BIN="$checkout/rust-backend/target/debug/zulip-http" \
  PYTHONPATH="$PWD" "$venv/bin/python" "$checkout/rust-backend/tests/check_channel_details.py" \
  --fixture-root "$fixture_root" --nginx "$nginx" --uwsgi "$uwsgi" --venv "$venv" \
  --openssl "$openssl"
ZULIP_RUST_HTTP_BIN="$checkout/rust-backend/target/debug/zulip-http" \
  PYTHONPATH="$PWD" "$venv/bin/python" \
  "$checkout/rust-backend/tests/check_read_proxy_activity.py" --channel-details \
  --fixture-root "$fixture_root" --nginx "$nginx" --uwsgi "$uwsgi" --venv "$venv" \
  --openssl "$openssl" --redis-server "$redis_server" \
  --rabbitmq-server "$rabbitmq_server" --epmd "$epmd"
```

PATCH and DELETE remain on Django, as do the separate picture and email
address routes. No write requests are forwarded by the diagnostic map
check. Removing the route include and reloading nginx restores Django
while Rust is offline; there is no automatic failover. Live ingress,
production load and deployment routing are not part of this pilot.

### Rehearse authenticated message read receipts and rollback

`ZULIP_RUST_READ_RECEIPTS_READ_PILOT=1` adds loopback-only GET and HEAD
for `/api/v1/messages/{message_id}/read_receipts` and its `/json/` alias
using the existing Basic and signed Django session authentication. Django
remains the default. Rust reads the message access rule, organization's live
read-receipt setting, and each reader's sharing setting in one database
statement. It checks the applicable channel or direct-message access before
returning any IDs. The sender, inactive users, and users muted in either
direction remain excluded. OpenAPI does not prescribe an order for the IDs.

From a fresh disposable fixture in its private loopback namespace:

```sh
ZULIP_RUST_HTTP_BIN="$checkout/rust-backend/target/debug/zulip-http" \
  PYTHONPATH="$PWD" "$venv/bin/python" "$checkout/rust-backend/tests/check_read_receipts.py" \
  --fixture-root "$fixture_root" --nginx "$nginx" --uwsgi "$uwsgi" --venv "$venv" \
  --openssl "$openssl"
ZULIP_RUST_HTTP_BIN="$checkout/rust-backend/target/debug/zulip-http" \
  PYTHONPATH="$PWD" "$venv/bin/python" \
  "$checkout/rust-backend/tests/check_read_proxy_activity.py" --read-receipts \
  --fixture-root "$fixture_root" --nginx "$nginx" --uwsgi "$uwsgi" --venv "$venv" \
  --openssl "$openssl" --redis-server "$redis_server" \
  --rabbitmq-server "$rabbitmq_server" --epmd "$epmd"
```

The exact host/path/method map leaves writes and other message
routes on Django. Removing the read-receipts include and reloading nginx
restores Django while Rust is stopped. There is no automatic failover.
Live ingress, production load and deployment routing were not tested.

### Rehearse authenticated channel listings and rollback

`ZULIP_RUST_CHANNEL_LIST_READ_PILOT=1` adds loopback-only GET and HEAD for
`/api/v1/streams` and its `/json/streams` alias. The existing channel
projection is shared with the detail read. The list keeps the Django
visibility rules for metadata, content and active subscriptions, including
archive filtering and the default-channel marker. The owner-subscription
option reads the authenticated bot's recorded owner only. If an old bot
has no owner, that option returns the same generic error as Django and
never returns a partial list. The all-metadata options still take priority.

From a fresh disposable fixture in its private loopback namespace:

```sh
ZULIP_RUST_HTTP_BIN="$checkout/rust-backend/target/debug/zulip-http" \
  PYTHONPATH="$PWD" "$venv/bin/python" "$checkout/rust-backend/tests/check_channel_list.py" \
  --fixture-root "$fixture_root" --nginx "$nginx" --uwsgi "$uwsgi" --venv "$venv" \
  --openssl "$openssl"
ZULIP_RUST_HTTP_BIN="$checkout/rust-backend/target/debug/zulip-http" \
  PYTHONPATH="$PWD" "$venv/bin/python" \
  "$checkout/rust-backend/tests/check_read_proxy_activity.py" --channel-list \
  --fixture-root "$fixture_root" --nginx "$nginx" --uwsgi "$uwsgi" --venv "$venv" \
  --openssl "$openssl" --redis-server "$redis_server" \
  --rabbitmq-server "$rabbitmq_server" --epmd "$epmd"
```

The test uses Django's usual JSON error handling inside the disposable
uWSGI process for the ownerless-bot comparisons. The startup language for
typed-parameter errors is checked on a cold French request. The whitelist
does not match channel details, writes or other hosts. Remove the route
include and reload nginx to restore Django while Rust is stopped. There is
no automatic failover. Django remains the default. Live ingress and
production load were not tested.

### Rehearse administrator export-consent reads and rollback

`ZULIP_RUST_EXPORT_CONSENTS_READ_PILOT=1` adds loopback-only GET and HEAD
for `/api/v1/export/realm/consents` and its `/json/` alias.
The live owner or administrator role and same-organization records
are checked in one PostgreSQL statement. The response carries only
the documented numeric user ID, consent flag, and email visibility
setting for active users who are not bots. It never reads email
addresses or exported content. Non-administrators get Django's
existing error.

From a fresh disposable fixture in its private loopback namespace:

```sh
ZULIP_RUST_HTTP_BIN="$checkout/rust-backend/target/debug/zulip-http" \
  PYTHONPATH="$PWD" "$venv/bin/python" "$checkout/rust-backend/tests/check_export_consents.py" \
  --fixture-root "$fixture_root" --nginx "$nginx" --uwsgi "$uwsgi" --venv "$venv" \
  --openssl "$openssl"
ZULIP_RUST_HTTP_BIN="$checkout/rust-backend/target/debug/zulip-http" \
  PYTHONPATH="$PWD" "$venv/bin/python" \
  "$checkout/rust-backend/tests/check_read_proxy_activity.py" --export-consents \
  --fixture-root "$fixture_root" --nginx "$nginx" --uwsgi "$uwsgi" --venv "$venv" \
  --openssl "$openssl" --redis-server "$redis_server" \
  --rabbitmq-server "$rabbitmq_server" --epmd "$epmd"
```

Listing, creating, downloading or deleting exports is not part of this
pilot. This pilot does not change anyone's settings or consent. Remove the
route include and reload nginx to restore Django while Rust is stopped.
There is no automatic failover. Django remains the default; live ingress
and production load were not tested.

### Format message search highlights through Rust

Set `ZULIP_RUST_SEARCH_HIGHLIGHTS=1` on the Django worker to opt into
one batch projection of content and topic highlights for `GET /messages`
and `GET /messages/matches_narrow`, for both API and web requests. Django
still runs the original search, visibility checks, and SQL for PostgreSQL
text search or PGroonga. Rust only formats selected rows and their
character offsets. Django still applies the existing legacy mobile link
formatting and assembles the rest of the response.

The setting defaults to off. If the extension is absent or too old, or
if a range or row shape is unsupported, Django formats the whole batch
with the original Python implementation. Unset the flag and restart
the Django worker to return to Python without a routing change.

With the locally built extension on your Python path, run the targeted
Django tests in an isolated test database:

```bash
./tools/test-backend zerver.tests.test_search_highlights_rust
```

The differential test checks both HTTP handlers and both authentication
styles, and exercises PGroonga when enabled in the test configuration.
This bridge does not add independently served HTTP operations.

### Assemble user-directory cards through Rust

Set `ZULIP_RUST_USER_DIRECTORY=1` on the Django worker to assemble an
entire batch of already prepared user cards in Rust. This includes both
directory listings and single-user responses that use the same formatter.
Django still selects visible users and placeholders, checks delivery email
visibility, resolves the avatar and its omission, and sets date and
timezone disclosure. Rust assembles those prepared fields, preserving
absent versus null fields and the existing order.

The setting defaults to off. A missing or older extension, or an
unsupported row, uses the original Python formatter for the entire
batch. Unset the setting and restart the Django worker to return to
Python. There is no HTTP routing change.

With a locally built extension on the Python path, run
the directory differential tests against an isolated test database:

```bash
./tools/test-backend zerver.tests.test_user_directory_rust
```

This bridge does not add independently served HTTP operations.

### Replay scheduled-message and reminder state through Rust

Set `ZULIP_RUST_SCHEDULE_REPLAY=1` on the Django worker to reconcile the owner's already selected
scheduled-message and reminder events when constructing register state.
Rust applies add, update, and remove for scheduled messages, and add and
remove for reminders. Stable delivery order, unchanged edits, and row
and list identity follow the Python reference.

Django still selects the account, rows, events, and event types. The
bridge does not create, edit, remove, or deliver a scheduled database
row, or change HTTP routing. The default is off. Unsupported input or
an older extension uses the reference without a partial native update.

Run the Django reconciliation tests against an isolated test database,
with the locally built extension on your Python path:

```bash
./tools/test-backend zerver.tests.test_schedule_replay_rust
./tools/test-backend zerver.tests.test_events.ScheduledMessagesEventsTest zerver.tests.test_events.RemindersEventsTest
```

This bridge does not add independently served HTTP operations.

### Replay drafts, saved snippets, and navigation views through Rust

Set `ZULIP_RUST_PERSONAL_REPLAY=1` on the Django worker to reconcile
already selected personal-list events during register. Rust applies
the existing add, update, and remove operations to drafts, saved
snippets, and navigation views. Existing draft IDs, first-match
updates and removals, insertion order, and navigation in-place updates
retain their Python semantics.

Django still decides which user's records and events to load and
which event types to apply. Rust receives only one prepared list
and its event. It does not create or write database records, and
does not change the HTTP routes. The flag defaults to off. Unsupported
rows and older extensions use the unchanged Python reducer.

Run the differential tests in an isolated test database with the built
extension on the Python path:

```bash
./tools/test-backend zerver.tests.test_personal_replay_rust
```

This bridge changes no independent HTTP counts.

### Replay channel-folder changes through Rust

Set `ZULIP_RUST_CHANNEL_FOLDER_REPLAY=1` before starting Django to reconcile the
already-selected channel-folder add, update, and reorder events during
registration. The bridge preserves the order of equal IDs, updates
existing cards in place, and applies the requested positions. Django still
selects the organization and events, owns permissions and writes, and
handles HTTP. The default, an older extension, or a rejected input uses the
unchanged Python reducer.

In an isolated Zulip test environment with the Python extension built and
importable, run both paths:

```bash
for enabled in 0 1; do
    ZULIP_RUST_CHANNEL_FOLDER_REPLAY=$enabled ./tools/test-backend \
        zerver.tests.test_channel_folder_replay_rust \
        zerver.tests.test_events.ChannelFolderActionTest \
        zerver.tests.test_channel_folders.ChannelFolderCreationTest \
        zerver.tests.test_channel_folders.GetChannelFoldersTest \
        zerver.tests.test_channel_folders.UpdateChannelFoldersTest \
        zerver.tests.test_channel_folders.ReorderChannelFolderTest
done
```

This changes neither the default route nor independent HTTP coverage.

### Reconcile unread register state through Rust

Set `ZULIP_RUST_UNREAD_REPLAY=1` before starting Django. The optional extension applies
read and unread flags, deletions, and channel or topic moves to the
current account's already-selected unread state during registration.
It preserves channel, direct-message and group-message buckets,
mentions, and iteration order. Django still owns event selection,
authorization, the database and mute policy for newly arriving messages.
The original Python path handles an older extension or unsupported input.

In an isolated Zulip test environment with the Python extension built
and importable, exercise both flags independently:

```bash
for payload in 0 1; do
    for replay in 0 1; do
        ZULIP_RUST_UNREAD_PAYLOAD=$payload ZULIP_RUST_UNREAD_REPLAY=$replay \
            ./tools/test-backend \
            zerver.tests.test_unread_replay_rust \
            zerver.tests.test_events.NormalActionsTest.test_update_read_flag_removes_unread_msg_ids \
            zerver.tests.test_events.NormalActionsTest.test_stream_update_message_events \
            zerver.tests.test_events.NormalActionsTest.test_do_delete_message_stream \
            zerver.tests.test_events.NormalActionsTest.test_do_delete_message_personal \
            zerver.tests.test_message_flags.GetUnreadMsgsTest
    done
done
```

This is in-process register reconciliation, not a new HTTP route.

### Persist a direct-message pin through Rust

The optional, default-off `ZULIP_RUST_DM_PIN=1` uses one PostgreSQL
statement for the existing-conversation lookup, owner subscription lock,
and a changed pin value on Django's current transaction. Django still
authenticates, validates the request, and sends the same owner-only
event after commit. It never creates a conversation for a pin request
and an unchanged pin sends no event.

An older extension, nondefault write routing, model save hooks, or IDs
that do not fit the native storage type use the original ORM path.
Once the native statement is attempted, a database error is not
retried through the ORM. This does not expose a new HTTP route.

With the matching extension importable in a disposable fixture:

```sh
for enabled in 0 1; do
    ZULIP_RUST_DM_PIN=$enabled ./tools/test-backend \
        zerver.tests.test_direct_message_groups.DirectMessageConversationPinTest \
        zerver.tests.test_direct_message_pin_rust.DirectMessagePinRustTest
done
```

The synthetic changed and unchanged requests used one domain statement,
down from four and three respectively. Across three local rehearsals with
five paired batches each, median action-time speedups varied from about
1.3 to 2.6 times for changes and 1.2 to 2.3 times for no-ops. This includes
the Python bridge and database transaction, not HTTP or broker latency.
Independent HTTP coverage is unchanged.

### Pin direct-message conversations over Rust HTTP

Set `ZULIP_RUST_DM_PIN_WRITES=1` on `zulip-http` with its PostgreSQL,
RabbitMQ, and shared Redis configuration to serve
`POST /api/v1/users/me/dm_conversations/pin` via Basic Auth. With the
signed Django session and `ZULIP_RUST_WEB_POST_SCHEME` configuration, the
same pilot serves `POST /json/users/me/dm_conversations/pin` with CSRF
validation. This listener flag is independent of the Django extension
flag `ZULIP_RUST_DM_PIN`. Django is the default upstream.

The handler uses the existing conversation membership hash and locks
only the authenticated user's subscription. A changed pin produces
one owner-only event after commit. Repeating the same value sends no
event. A failed broker confirmation after commit returns a service
error. An identical retry succeeds without republishing the event.

Run the parity test in a configured Zulip development environment with
`ZULIP_RUST_HTTP_BIN` pointing to the locked HTTP build and
`ZULIP_RUST_ACTIVITY_TEST_VHOST` set to a dedicated `zulip-rust-test-*`
RabbitMQ vhost:

```sh
cargo build --locked --manifest-path rust-backend/Cargo.toml --features http --bin zulip-http
./tools/test-backend zerver.tests.test_direct_message_pin_rust.DirectMessagePinHTTPTest
```

For rollback, route the two POST paths back to Django before disabling
`ZULIP_RUST_DM_PIN_WRITES`. Both handlers use the same subscription
column and event format.

### Replay recent direct-message conversations through Rust

Set `ZULIP_RUST_RECENT_CONVERSATION_REPLAY=1` before starting Django to
apply selected message-arrival and pin/unpin events during registration.
The reducer groups the caller's existing participant IDs without self,
keeps conversation order and existing pins when a new message arrives,
and updates the pin in place only for a known conversation. Django still
selects visible messages and events and queries the current rows again
after a deletion. No message content, write, or HTTP path moves to Rust.

This switch is independent of `ZULIP_RUST_RECENT_CONVERSATIONS`. Older
extensions and unsupported inputs use the unchanged Python reducer. Run
in an isolated test environment with the extension built and importable:

```bash
for assemble in 0 1; do
    for replay in 0 1; do
        ZULIP_RUST_RECENT_CONVERSATIONS=$assemble ZULIP_RUST_RECENT_CONVERSATION_REPLAY=$replay \
            ./tools/test-backend \
            zerver.tests.test_recent_conversation_replay_rust \
            zerver.tests.test_events.NormalActionsTest.test_pm_send_message_events_via_direct_message_group \
            zerver.tests.test_events.NormalActionsTest.test_direct_message_group_send_message_events \
            zerver.tests.test_events.NormalActionsTest.test_pinned_direct_message_conversation_events \
            zerver.tests.test_direct_message_groups.DirectMessageConversationPinTest
    done
done
```

This does not change the independent HTTP inventory.

### Prune stale custom profile fields during registration

Set `ZULIP_RUST_REGISTER_PROFILE_PRUNE=1` on a Django worker to prune
obsolete custom profile field values from the already-selected user cards
when a profile-fields event is replayed during registration. Django retains
the event, profile visibility, field metadata, queries, and writes. The
native reducer preserves card identity and the order of remaining fields.
An older extension or a declined snapshot uses the original Python replay.

The flag defaults to off and is independent of the other register flags.
Unset it and restart the worker to restore Python replay. Test both flag
states with the locally built extension and an isolated test database:

```bash
ZULIP_RUST_REGISTER_PROFILE_PRUNE=0 ./tools/test-backend zerver.tests.test_register_rust_replay
ZULIP_RUST_REGISTER_PROFILE_PRUNE=1 ./tools/test-backend zerver.tests.test_register_rust_replay
```

### Replay selected user-group rosters through Rust

Set `ZULIP_RUST_GROUP_ROSTER_REPLAY=1` to apply queued member and subgroup
ID list edits to user-group cards already selected by Django during
registration. Appends preserve the existing list and its stable ordering;
removals replace it with the same sorted set difference as Python. An
unsupported list or older extension returns just that card to Python.
Visibility, permissions, group membership writes and event order stay in
Django.

The flag defaults to off. Unset it and restart the worker to restore
the Python roster replay. Test both flags with the local extension and
an isolated test database:

```bash
ZULIP_RUST_GROUP_ROSTER_REPLAY=0 ./tools/test-backend zerver.tests.test_user_group_roster_replay_rust
ZULIP_RUST_GROUP_ROSTER_REPLAY=1 ./tools/test-backend zerver.tests.test_user_group_roster_replay_rust
```

### Verify combined register replay and its rollback

Run this in an isolated Zulip test environment with the current Python
extension built and importable. The two tests use Django Basic and
session requests and a private test database. Real actions enqueue
draft, snippet, navigation, scheduled-message, reminder, folder,
direct-message, pin, and read-flag updates while the view is between
its initial snapshot and queue read. Only the queue transport is
stubbed; Tornado's event queue and Django's access checks, database
queries, and response processing run in the test process.

The raced response must match a fresh snapshot apart from the expected
queue cursor, and must not contain another account's private changes.
Each invocation starts a new process. The final invocation verifies
rollback by leaving the flags unset before process startup:

```bash
run_register_replay() (
    for flag in \
        ZULIP_RUST_PERSONAL_REPLAY ZULIP_RUST_SCHEDULE_REPLAY \
        ZULIP_RUST_CHANNEL_FOLDER_REPLAY ZULIP_RUST_UNREAD_REPLAY \
        ZULIP_RUST_RECENT_CONVERSATION_REPLAY \
        ZULIP_RUST_UNREAD_PAYLOAD ZULIP_RUST_RECENT_CONVERSATIONS; do
        if [ "$1" = 1 ]; then
            export "$flag=1"
        else
            unset "$flag"
        fi
    done
    ./tools/test-backend zerver.tests.test_register_rust_replay
)
run_register_replay 0 && run_register_replay 1 && run_register_replay 0
```

An older extension that supports projections but not replay continues
to use Python for replay. This verifies an in-process fallback, not a
production restart, network-proxy cutover, or independent Rust route.

### Label message receipt flags in batches through Rust

Set `ZULIP_RUST_USER_MESSAGE_FLAGS=1` before starting Django to label
already selected receipt masks in message send events and message list
responses. Django supplies its ordered public names and withholds
internal flag positions. Only identifiers and numeric masks reach the
extension; recipients, message selection and content, stored flags,
historical defaults, and spectator behavior are unchanged. This switch
is off by default and an older extension or unsupported batch uses the
original Python loops.

With the current extension built in an isolated test environment:

```bash
for enabled in 0 1; do
    ZULIP_RUST_USER_MESSAGE_`ZULIP_RUST_USER_MESSAGE_FLAGS=1`S=$enabled ./tools/test-backend \
        zerver.tests.test_user_message_flags_rust \
        zerver.tests.test_message_send.DoSendMessagesTest.test_events_for_several_messages \
        zerver.tests.test_message_fetch.GetOldMessagesTest.test_include_history
done
```

This changes no standalone HTTP ownership.

### Plan message-edit receipt changes through Rust

Set `ZULIP_RUST_MESSAGE_EDIT_FLAGS=1` before starting Django to
calculate which rendering-derived receipt bits change after a message
edit or embedded-content rewrite. Only receipt IDs, numeric masks and
the membership sets that Django already calculated enter the bridge.
Django decides who and what to edit and saves only the same changed
receipts in the same order. Read, starred, private and any other bits
are unchanged. Older extensions and unsupported batches use the original
Python path.

With the extension built in an isolated test environment, run both modes:

```bash
for enabled in 0 1; do
    ZULIP_RUST_MESSAGE_EDIT_`ZULIP_RUST_MESSAGE_EDIT_FLAGS=1`S=$enabled ./tools/test-backend \
        zerver.tests.test_message_edit_flags_rust \
        zerver.tests.test_alert_words.AlertWordTests.test_alert_flags \
        zerver.tests.test_message_edit.EditMessageTest.test_remove_topic_wildcard_mention \
        zerver.tests.test_events.NormalActionsTest.test_stream_update_message_events
done
```

The default and independent HTTP ownership are unchanged.

### Calculate initial message receipt masks through Rust

Set `ZULIP_RUST_MESSAGE_SEND_MASKS=1` before starting Django to calculate
initial read, mention and alert bits for recipients already selected
by Django. Rust gets ordered IDs, numeric masks, and ordinary membership
sets. No further recipients can be selected. Python still owns the
baseline channel/direct-message bits, which idle receipts can be
omitted, row objects, database writes, and event dispatch.

This switch is independent of the edit planner and public label switch.
Older extensions and unsupported batches use the Python calculation.
With the current extension built in an isolated test environment:

```bash
for enabled in 0 1; do
    ZULIP_RUST_MESSAGE_SEND_MASKS=$enabled ./tools/test-backend \
        zerver.tests.test_message_send_masks_rust \
        zerver.tests.test_message_send.DoSendMessagesTest.test_events_for_several_messages \
        zerver.tests.test_message_send.StreamMessagesTest.test_topic_wildcard_mentioned_flag \
        zerver.tests.test_soft_deactivation.SoftDeactivationMessageTest.test_reactivate_user_if_soft_deactivated
done
```

Default behavior and independent HTTP ownership are unchanged.

### Verify the combined message receipt lifecycle

Use an isolated Zulip test environment with the current extension
built and importable. The test runs an authenticated private channel
through Basic auth and a group direct message through a Django
session. It verifies stored receipt bits, public send/edit event flags,
and byte-identical authorized fetches before and after editing. Read
and starred bits survive, the private storage bit is not exposed, and
a former subscriber no longer sees the message or gets its edit event.

Run each independent startup combination, then a fresh process with
all three switches unset:

```bash
for send in 0 1; do
    for edit in 0 1; do
        for labels in 0 1; do
            ZULIP_RUST_MESSAGE_SEND_MASKS=$send \
                ZULIP_RUST_MESSAGE_EDIT_FLAGS=$edit \
                ZULIP_RUST_USER_MESSAGE_FLAGS=$labels \
                ./tools/test-backend zerver.tests.test_message_receipt_lifecycle_rust || exit 1
        done
    done
done
(
    unset ZULIP_RUST_MESSAGE_SEND_MASKS ZULIP_RUST_MESSAGE_EDIT_FLAGS ZULIP_RUST_USER_MESSAGE_FLAGS
    ./tools/test-backend zerver.tests.test_message_receipt_lifecycle_rust
)
```

A missing symbol in an older extension leaves its stage on Python.
The test uses Django's in-process HTTP client and synthetic database,
not a deployed listener or a production rollback.

### Plan visible message windows through Rust

Set `ZULIP_RUST_MESSAGE_WINDOW=1` before starting Django
to locate the anchor and requested window in rows already selected,
sorted and filtered for visible history by Django. The Rust planner
reads only message IDs, finds the stable boundaries, and returns
positions. Django slices the original rows and calculates the
completeness and history indicators as before. Permission checks,
explicit message-ID fetches and SQL are unchanged.

The switch is off by default. An older extension or an unsupported
input still uses the original Python page assembly.

In an isolated test environment with the extension built:

```bash
for enabled in 0 1; do
    ZULIP_RUST_MESSAGE_WINDOW=$enabled ./tools/test-backend \
        zerver.tests.test_message_window_rust \
        zerver.tests.test_message_fetch.PostProcessTest \
        zerver.tests.test_message_fetch.GetOldMessagesTest.test_get_visible_messages_with_anchor \
        zerver.tests.test_message_fetch.GetOldMessagesTest.test_use_first_unread_anchor_with_some_unread_messages
done
```

Independent HTTP ownership does not change.

### Opt-in fixed time display text

`ZULIP_RUST_TIME_DISPLAY=1` enables the two literal formatting steps in
`zerver.lib.timestamp`. They take the original Python ISO string or the
already-validated sign, hours, and minutes. Timezone selection, conversion,
minute validation, and ICU locale formatting are unchanged. Python remains the
default and retains its original formatting if the extension or either symbol is
missing, or if a native helper declines its input.

### Opt-in log display text

`ZULIP_RUST_LOG_DISPLAY=1` enables two literal calculations in
`zerver.lib.logging_util`: the four-codepoint fallback level prefix and the
standard format template with or without an already-selected PID placeholder.
The level map, Python logging formatter, record data and decoration, and
handlers are unchanged. Python is the default, and the original formatting
still runs if the extension or either symbol is missing or declines.

### Opt-in migration diagnostic text

`ZULIP_RUST_MIGRATION_DISPLAY=1` enables two cosmetics in
`zerver.lib.migration_status`: removing the existing narrowly defined SGR
spans from already-buffered output and formatting an already-selected
badge and title. Migration commands, data reads, traversal, state selection,
and squashed-title construction still run in Python. The original formatting
is the default and remains the fallback if either native symbol is missing
or declines.

### Opt-in API documentation type labels

`ZULIP_RUST_API_TYPE_DISPLAY=1` enables literal union, array, and nullable type
label assembly for the API documentation tables. Python retains schema
traversal, validation and error behavior, and all markup and escaping. Python is
the default and the fallback if the extension or an individual helper is missing
or declines an already-prepared value.

### Project already selected analytics subgroup series

On Ubuntu 24.04 x86-64 a wheel exporting `ANALYTICS_SUBGROUP_PROJECTION_API = 1`
fills chart arrays for selected labels and prepared UTC time keys without
a flag. It preserves missing buckets, duplicate-label precedence,
null versus empty keys, exact Unicode, and Python's original counts.
Django keeps queries, grouping, eligibility and the timestamp conversion.

Old or absent wheels and unsupported values keep the original Python
loop. The explicit `ZULIP_RUST_ANALYTICS_SUBGROUP_PROJECTION=1`
option remains available.

### Opt-in documentation tab text

`ZULIP_RUST_TABBED_TEXT=1` enables LF joining and the original outer Python
whitespace trimming for already-selected documentation tab lines, and LF
joining of already-formatted blocks. Python keeps directive parsing, tab
selection, labels, callbacks, templates, and Markdown behavior. Python is
the default and the fallback for unavailable or declined native helpers.

### Opt-in prepared commit display values

`ZULIP_RUST_COMMIT_DISPLAY=1` enables short SHA and first-LF subject extraction
at the existing display row, and ranking of already-extracted display names.
Python keeps the original field access order, URL lookup, row template,
committer extraction, and all notification behavior. Original Python runs
by default and when either native helper is unavailable or declines.

### Opt-in API return documentation indentation

`ZULIP_RUST_API_RETURN_INDENT=1` optionally replaces LF characters with the
original Python-prepared newline and spaces in a return-value description.
Python retains indentation choice, field selection, Markdown and markup. The
original replacement remains the default and handles unavailable or declined
native inputs.

### Opt-in API documentation enum examples

`ZULIP_RUST_API_ENUM_DISPLAY=1` optionally comma-joins already-formatted enum
examples in the API documentation argument and object tables. Enum selection,
JSON serialization, templates, and Markdown remain in Python. The original
Python join remains the default and the fallback for missing or declined
native input.

### Opt-in Slack import field display

`ZULIP_RUST_SLACK_FIELD_DISPLAY=1` optionally assembles a two-column section
table after the existing Python cleanup, and LF-joins prepared attachment field
rows with no trimming. Python retains field selection, cleanup, markup
decisions, and import behavior. The original assembly is the default and the
fallback for unavailable or declined native helpers.

On Ubuntu 24.04 x86-64 a wheel exporting `DISPLAY_RECIPIENT_ORDER_API = 1`
plans the display order of already selected direct-message group member IDs
without a flag. Django retains group membership, queries, cache, record
identity and permission handling. Rust only returns indices scoped to each
provided group; invalid or stale plans and absent/older wheels keep the
original sort. The explicit `ZULIP_RUST_DISPLAY_RECIPIENT_ORDER=1` remains available.

On Ubuntu 24.04 x86-64, a wheel exporting `UPDOWN_DURATION_DISPLAY_API = 1`
formats prepared integer seconds without a flag. Signed values use the
same duration wording. Django still selects notifications and controls
timestamp processing, routing and delivery. Unsupported values and
older or absent wheels retain the original behavior; the explicit
`ZULIP_RUST_UPDOWN_DURATION_DISPLAY=1` remains available.

On Ubuntu 24.04 x86-64 a wheel exporting `SONARQUBE_DISPLAY_API = 1`
formats prepared metric labels and joins condition lines without a flag.
All Python string code points and unchanged-value identity survive.
Django still validates fields, selects conditions and controls routing,
links and delivery. Older or absent wheels and unsupported inputs use the
original behavior; explicit `ZULIP_RUST_SONARQUBE_DISPLAY=1` remains available.

On Ubuntu 24.04 x86-64 a wheel with `GIT_COMMIT_SUMMARY_API = 1` finishes
prepared Git rows without a flag, trimming Python whitespace or appending
the literal omission suffix. All string code points are preserved. Django
retains the commit limit, rows, links, Markdown and overridden templates.
Older or absent wheels and unsupported input retain existing behavior.
`ZULIP_RUST_GIT_COMMIT_SUMMARY_TEXT=1` remains explicitly available.

### Format prepared Git assignee and committer display text in Rust

On Ubuntu 24.04 x86-64 a wheel with `GIT_DISPLAY_PEOPLE_API = 1` joins prepared
assignee names and formats selected committer names and counts without a flag.
All Python string code points survive. Extraction, ranking, singleton format
overrides, custom prefixes and delivery remain unchanged. Older or absent
wheels and unsupported inputs retain the original behavior;
`ZULIP_RUST_GIT_DISPLAY_PEOPLE=1` remains an explicit opt-in.

### Format ready chart timestamps through Rust

On Ubuntu 24.04 x86-64 a wheel exporting `ANALYTICS_CHART_TIMESTAMP_API = 1`
truncates already calculated Python chart timestamp floats toward zero
without a flag. Django still calculates timestamps, handles timezones
and buckets, and serializes the response. Incompatible wheels and
unsupported or declined inputs keep the original behavior.
`ZULIP_RUST_CHART_TIMESTAMP_DISPLAY=1` remains an explicit option.

### Render prepared saved-snippet display rows through Rust

On Ubuntu 24.04 x86-64 a wheel exporting `SAVED_SNIPPET_DISPLAY_API = 1`
assembles saved-snippet dictionaries for the Django GET without a flag,
after the unchanged user-filtered query. Django still prepares timestamps
and serializes the response. Events, bootstrap and writes are unchanged.

Older or absent wheels and unsupported rows retain the original result.
`ZULIP_RUST_SAVED_SNIPPET_DISPLAY=1` remains an explicit opt-in.

### Render prepared navigation-view display rows through Rust

On Ubuntu 24.04 x86-64 a wheel exporting `NAVIGATION_VIEW_DISPLAY_API = 1`
assembles navigation-view dictionaries for Django GET after the same
user-filtered query. Fragment, pin and name values are untouched.
An absent, older or declining extension falls back to Python.
`ZULIP_RUST_NAVIGATION_VIEW_DISPLAY=1` remains an explicit opt-in.
Bootstrap, events and writes retain their existing Python formatting.

### Format prepared Gong duration and topic display text in Rust

An Ubuntu 24.04 x86-64 wheel exporting `GONG_DISPLAY_API = 1` formats duration
seconds and joins already selected topic labels. All Python string code
points are preserved. Python still validates inputs, chooses and sorts
topics, and owns time, URL, message and webhook handling. Older or absent
wheels and values outside the native contract keep their original behavior.
`ZULIP_RUST_GONG_DISPLAY=1` remains explicit opt-in.

### Order prepared channel folders through Rust

On Ubuntu 24.04 x86-64, a wheel exporting `CHANNEL_FOLDER_DISPLAY_ORDER_API = 1`
plans stable display order after Python selects channels and prepares the folder
rows. Realm and spectator views retain their earlier sort keys and DTO objects.
An older or absent wheel, or unsupported input, keeps the original sort.
`ZULIP_RUST_CHANNEL_FOLDER_DISPLAY=1` remains explicit opt-in.

### Opt-in Jotform display value joining

On Ubuntu 24.04 x86-64 a wheel exporting `JOTFORM_VALUE_DISPLAY_API = 1`
joins prepared non-file answers without a flag. All code points and
singleton identity survive. File handling, answer selection, validation
and message delivery stay in Python. Older or absent wheels and
unsupported inputs use the original behavior; the explicit
`ZULIP_RUST_JOTFORM_VALUE_DISPLAY=1` remains available.

### Opt-in Rocket.Chat display name text

`ZULIP_RUST_ROCKETCHAT_DISPLAY_NAME=1` optionally clips a name
after Python chooses it and formats its existing suffix, or adds the literal
team prefix after Python chooses the existing team branch. Python retains
selection, legacy formatting dispatch, and the original fallback for absent,
older or declining extensions. The switch defaults off and does not change
data import, routing or storage.

### Opt-in OpenProject duration wording

On Ubuntu 24.04 x86-64 a wheel exporting `OPENPROJECT_DURATION_DISPLAY_API = 1`
formats and joins prepared duration words without a flag. All string code
points survive. Python still selects and parses the ISO duration, handles
validation and delivery. Older or absent wheels and unsupported inputs retain
the original behavior; `ZULIP_RUST_OPENPROJECT_DURATION_DISPLAY=1` remains optional.

### Opt-in integration catalog display

`ZULIP_RUST_INTEGRATION_CATALOG_DISPLAY=1` optionally rounds the
already aggregated integration count and assembles selected category tuples
for documentation display. Return-category routing, catalog eligibility,
templates and URL handling retain their existing Python paths. Default is
off; an absent, older, declining or incompatible extension uses Python.

### Opt-in activity date cell display

On Ubuntu 24.04 x86-64, a wheel exporting `ACTIVITY_DATE_DISPLAY_API = 1`
formats prepared activity date and minute labels without a flag. Calendar
fields, wall time, timezone removal, missing values and overridden
`isoformat` behavior are unchanged. Querying, view permissions, totals and
HTML rendering remain unchanged. Old or absent wheels and unsupported input
retain the original formatting; `ZULIP_RUST_ACTIVITY_DATE_DISPLAY=1` remains optional.

### Opt-in Mattermost display name preparation

`ZULIP_RUST_MATTERMOST_DISPLAY_NAME=1` optionally assembles the
already supplied first and last name strings and checks for text using the
same whitespace as Python. The returned name is not trimmed. Python still
chooses the original display name or username fallback. The switch defaults
off, with Python fallback for absent, older or declining native helpers
and unusual inputs.

### Format prepared Redmine display labels through Rust

On Ubuntu 24.04 x86-64 a wheel exporting `REDMINE_DISPLAY_API = 1`
spells the selected issue number, title and author names without a flag.
All Python string code points survive. Python still selects and validates
inputs, links and message delivery. Older or absent wheels and unsupported
values keep the original result. `ZULIP_RUST_REDMINE_DISPLAY=1` remains optional.

### Format prepared documentation display titles in Rust

An Ubuntu 24.04 x86-64 wheel with `DOCUMENTATION_DISPLAY_TITLE_API = 1` assembles
literal display titles after Python chooses the article, integration or
category. The Rust helpers preserve all Python string code points. Index
and catalog-root titles, extraction, routing, metadata selection, escaping
and rendering are unchanged. Absent or older wheels keep the original
behavior; `ZULIP_RUST_DOCUMENTATION_DISPLAY_TITLE=1` remains explicit opt-in.

### Join prepared New Relic display lists in Rust

On Ubuntu 24.04 x86-64 a wheel with `NEWRELIC_DISPLAY_LIST_API = 1` joins
the prepared condition, policy and custom-detail strings. All Python
string code points and single-item identity are preserved. Validation,
selection, formatting the individual values, message and webhook
handling stay in Python. An older or absent extension uses the original
join; `ZULIP_RUST_NEWRELIC_DISPLAY_LIST=1` remains explicit opt-in.

### Assemble prepared draft GET display fields in Rust

On Ubuntu 24.04 x86-64 with a wheel exporting `DRAFT_GET_DISPLAY_API = 1`,
Django's draft GET uses Rust for the final response dictionaries without
a flag. The existing owner-filtered query, synchronization preference,
recipient lookup, timestamp conversion and response envelope are unchanged.
The new default does not affect bootstrap, writes or events. It falls back
with older or absent wheels and does not override the existing explicit
`ZULIP_RUST_DRAFT_SERIALIZATION=1` path.

### Stage registration and self-hosted billing

For development, export the subdomain policy with
`./manage.py export_rust_subdomain_policy PATH`. Start `zulip-http` with
`ZULIP_RUST_REALM_SUBDOMAIN_POLICY=PATH` and
`ZULIP_RUST_REALM_SUBDOMAIN_HOST=localhost:9991`. Run the development proxy
with `--rust-http-port 9997 --rust-realm-subdomain-checks localhost:9991`.
The configured Host header must match exactly, including its port. The proxy
selects GET and HEAD for literal slugs on the API and browser aliases. Remove
the proxy flag to return those checks to Django.

For native Compose, set `ZULIP_NATIVE_REALM_SUBDOMAIN_POLICY` to an existing
export and restart with `scripts/setup/install --native start`. The two
HTTPS aliases use that reservation policy and check the current database
for occupied subdomains. The host comes from the configured browser
origin, including an explicit port.

`/json/antispam_challenge` uses the native ALTCHA v1 generator when
`ZULIP_RUST_ANTISPAM_CHALLENGE=1` and the installed extension exports the
generator. Unset the switch and restart Django to roll back.
Django retains its configured HMAC key, expiry, challenge list, and
one-time consumption of solutions. A wheel without the contract uses the
Python generator. Both generators write the same session format, so existing
challenges remain valid until their original expiry when switching generators.

On an isolated self-hosted staging host with `CORPORATE_ENABLED` and
`ZULIP_SERVICE_PUSH_NOTIFICATIONS` both disabled, set
`ZULIP_RUST_SELF_HOSTED_BILLING_WITHOUT_BOUNCER=1` with signed sessions,
PostgreSQL, Redis and RabbitMQ configured. Use the matching
`self-hosted-billing-map.conf` and `self-hosted-billing-routes.conf`
includes, with the canonical staging realm host in the map. GET and HEAD
on `/json/self-hosted-billing` use the authenticated
web request path and check the current `can_manage_billing_group` in
PostgreSQL before returning the configuration page URL. Requests without a
supported session return to Django. Remove both nginx includes and unset the
switch to roll back. Remove the includes before enabling the bouncer or
corporate settings on that host.

If `TWO_FACTOR_AUTHENTICATION_ENABLED` is also disabled, set
`ZULIP_RUST_SELF_HOSTED_BILLING_REDIRECT_WITHOUT_2FA=1` and add
`self-hosted-billing-redirect-map.conf` and
`self-hosted-billing-redirect-routes.conf` for the same host. GET and HEAD on
`/self-hosted-billing/` check the signed session and billing permission, record
browser activity and apply the user rate limit before returning the
configuration page redirect. Django handles unsupported sessions and renders
the configuration page. Remove the extra nginx includes before enabling 2FA.

Run the billing permission fixture from `rust-backend` with
`ZULIP_BILLING_TEST_DATABASE_URL` set to an empty local PostgreSQL database.
The test creates its schema inside a transaction and rolls it back.

```sh
cargo test --locked --features http billing_permission_resolves_nested_groups_and_denies_guests -- --ignored
```

### Stage SCIM resource responses

Set `ZULIP_RUST_SCIM_RESOURCES=1` with an extension exporting
`SCIM_RESOURCE_API = 1` to build the standard User and Group response objects
in Rust. Django provides the already selected user or group, metadata,
ordered members and custom profile fields. SCIM authentication, filters,
pagination and writes continue through django-scim2 and Django. The split-name
configuration uses the first literal space, preserving the rest of the name.
Unset the switch and restart Django to roll back.

Run `./tools/test-backend zerver.tests.test_scim` with the switch set on a
provisioned test instance to exercise requests through the native adapter.

### Serve SCIM reads in the native Compose profile

Use the native installer to export a SCIM policy for an active organization.
Pass an empty subdomain for the root organization and set the name format
expected by your identity provider. The export accepts the bearer token from
a private file or standard input and writes its digest and organization
identity to standard output.

```bash
umask 077
scripts/setup/install --native export-scim-reads-policy '' okta false /path/to/scim-token \
    > /path/to/native-scim-reads.json
export ZULIP_NATIVE_SCIM_READS_POLICY=/path/to/native-scim-reads.json
scripts/setup/install --native start
```

With the same bearer token at the organization's HTTPS origin, the profile
supports individual and paginated user and group reads and user search under
`/scim/v2/`. It uses the same filters and response shapes as the staged SCIM
reads below.

To replace the token, export to a new policy file and start with its path.
Unset `ZULIP_NATIVE_SCIM_READS_POLICY` and start to disable the routes.

### Provision accounts through SCIM in native Compose

Configure the native SMTP worker, export the SCIM organization policy with
`--user-creation` after the token file, and set
`ZULIP_NATIVE_ENABLE_SCIM_PROVISIONING=1` before starting the profile.
The installer uses the existing native account policy. Creating an
account with `POST /scim/v2/Users` records it in the authorized
organization and sends its registration email through the native mail worker.
If the organization uses generated default avatars, set
`ZULIP_NATIVE_ENABLE_ATTACHMENTS=1` to store them locally. For an
organization that excludes disposable email addresses, configure
`ZULIP_NATIVE_SIGNUP_DOMAIN_CONFIG` or install a web asset package that
includes the disposable domain policy.

### Manage SCIM account activation in native Compose

Export the organization policy with `--user-lifecycle` after the token
file and set `ZULIP_NATIVE_ENABLE_SCIM_LIFECYCLE=1` before starting.
A SCIM update to the `active` field changes supported accounts and
subscriptions through the native user lifecycle handlers. Deactivation
also revokes the account's existing browser sessions.

### Manage SCIM groups in native Compose

Export the organization policy with `--group-writes` after the token file
and set `ZULIP_NATIVE_ENABLE_SCIM_GROUP_WRITES=1` before starting. The
profile creates supported groups, renames them and updates direct
membership through SCIM `POST`, `PATCH` and `PUT`. It records the audit
entries and publishes the group events through the native broker.

### Manage SCIM profile names in native Compose

Export the organization policy with `--user-name-notifications` after the
token file and set `ZULIP_NATIVE_ENABLE_SCIM_PROFILE_NAMES=1` before starting.
The listener writes supported account name changes using the native user
profile cache and records them in the audit log. When the account is active,
the native notification bot sends a private message about the change.

### Manage SCIM roles in native Compose

Export the organization policy with `--user-role-changes` after the token
file and set `ZULIP_NATIVE_ENABLE_SCIM_PROFILE_ROLES=1` before starting.
Supported SCIM role changes update system group memberships and record the
changes in the audit log. Active accounts receive a private message from
the native notification bot.

### Manage SCIM email addresses in native Compose

Export the organization policy with `--user-email-changes` after the token
file and set `ZULIP_NATIVE_ENABLE_SCIM_PROFILE_EMAILS=1` before starting.
The listener changes supported delivery addresses through the SCIM `userName`
field. It preserves profile email visibility, applies the organization domain
policy, and records the change in the audit log. Organizations that reject
disposable email domains can use the native signup domain policy.

### Manage SCIM custom profile fields in native Compose

Pass `--custom-profile-fields='[["Department","department"]]'` when exporting
the policy and set `ZULIP_NATIVE_ENABLE_SCIM_PROFILE_FIELDS=1` before starting.
Each pair contains the existing profile field name followed by its SCIM
attribute name. For supported field types,
SCIM reads return the mapped values and updates to an active account send a
private notice through the native notification bot.

### Stage individual SCIM reads

Run `./manage.py export_rust_scim_reads PATH REALM` for an active
organization with the standard SCIM settings and a canonical HTTPS host.
The command writes a private file with a digest of the configured
`Authorization` header. Set `ZULIP_RUST_SCIM_READS_POLICY=PATH` on `zulip-http`
and grant its local PostgreSQL role read access to realms, profiles, named
groups, group records and direct group memberships.

Include `scim-reads-map.conf` and `scim-reads-routes.conf` in the isolated
staging vhost, matching the realm's host in the map. Rust serves GET on
`/scim/v2/Users/<id>` and `/scim/v2/Groups/<id>`. It binds the configured
organization ID, UUID and subdomain in PostgreSQL. Group responses use
active direct human members of that organization. The Rust listener logs
successful reads with the configured SCIM client name, realm ID and resource.

The same nginx includes route GET `/scim/v2/Users` and
`/scim/v2/Groups` to Rust. Both use `startIndex` and `count`, with up to
100 resources per page. Rust counts and selects resources in the same
PostgreSQL statement and orders each page by resource ID. Group members
are ordered by user ID. Rust delegates pages that exceed 10,000 group and
member rows to Django. Rust accepts filter comparisons for
`userName`, `name.formatted` or `displayName` with a quoted string
(`eq`, `ne`, `co`, `sw`, `ew`, `gt`, `ge`, `lt`, `le`), and for `active`
with a boolean (`eq`, `ne`). A filter can combine up to 16 comparisons
with `and`, `or`, `not (...)` and parentheses. As in Django, unparenthesized
`and` and `or` associate left at equal precedence. The total and page use
the same filter.

For Users and Groups listing and user search, Rust accepts bounded ASCII
pagination values with signs, whitespace, and digit separators. It
matches Django's SCIM 400 errors for invalid values and unfiltered
negative indexing. Filtered results use Django's negative slice behavior,
including empty pages. The 100-resource page limit still applies, and
pagination values outside the supported numeric range use Django.

The includes also stage `POST /scim/v2/Users/.search` with the same
user filters. Rust accepts SearchRequest documents up to 4,096 bytes with
`Content-Type: application/scim+json` or `application/json`. The JSON
`filter` takes precedence over the query parameter, and pagination comes
from the query string as it does in Django. The response includes the
canonical search URL in `Location`. With valid credentials for an active
organization, Rust also returns the matching SCIM 400 response for an
empty request body, an absent or incorrect SearchRequest schema, or a
missing, null or empty string filter. Malformed JSON and other unsupported
request shapes go to Django.

For individual GET requests, Rust returns the standard SCIM 404 when an
authorized lookup confirms that the user or group is absent from the
current organization. Bot accounts and deactivated groups are outside the
lookup scope. With the same nginx includes, Rust returns Django's empty
405 responses to authorized HEAD and OPTIONS requests for Users, Groups,
their individual resources, and Users/.search. It returns the corresponding
`Allow` header without looking up an individual resource. Django handles
other filter expressions, authorization failures, and database failures.
The separate explicit 501 includes also cover group search.
Disable the nginx includes before changing Django's SCIM configuration,
export the updated policy, and re-enable the includes. Rust reads atomic
policy replacements without a restart. Remove both nginx includes to roll back.

Use `ZULIP_SCIM_READS_TEST_DATABASE_URL` with an empty local PostgreSQL
database to run the tenant-isolation fixture.

```sh
cargo test --locked --features http scim_reads_scope_users_groups_and_members_to_the_authorized_realm -- --ignored
```

From a provisioned Zulip development checkout, compare the Rust HTTP listener
with Django on the same PostgreSQL test database:

```sh
ZULIP_RUST_HTTP_BIN="$PWD/rust-backend/target/debug/zulip-http" \
    ./tools/test-backend zerver.tests.test_scim.TestRustSCIMReadPolicy.test_scim_http_listener_matches_django
```

The test compares response statuses, headers and JSON using committed fixtures.
It also verifies that a nonmatching bearer token or organization host is handed
off to Django.

### Stage SCIM custom profile field reads

For an organization with a `custom_profile_field_map`, add
`--custom-profile-field-reads` when exporting its SCIM policy. The local
PostgreSQL role also needs read access to `zerver_customprofilefield` and
`zerver_customprofilefieldvalue`. Use the same SCIM read nginx includes.

Individual users, lists, search results and supported profile updates
include the configured top-level SCIM attributes. Rust looks up the
current field names and stored values in the authorized organization,
using one extra query for a page of users. It omits attributes with no
stored value. The exporter requires distinct SCIM attribute names that
do not overlap standard user attributes. If two stored fields for one
user normalize to the same configured name, Django handles the response.
Django handles filters on the custom attributes. The
[custom field writer](#stage-scim-custom-profile-patch) is enabled separately.

Re-export the policy after changing the configured mapping. To roll back
these reads for an organization with custom attributes, remove the SCIM
read nginx includes or restore its previous Django routing.

### Stage SCIM custom profile PATCH

Export the policy with both `--custom-profile-field-reads` and
`--custom-profile-field-writes`. Set
`ZULIP_RUST_SCIM_CUSTOM_PROFILE_FIELD_WRITES=1` with the same message-send
and RabbitMQ settings used by [active account renames](#stage-scim-notices-for-active-account-renames).
Use the SCIM user PATCH nginx includes before the SCIM read locations.
Grant the listener's PostgreSQL role write access to custom profile
field values and the tables used for the account notice.

The staged writer accepts up to three distinct mapped fields using literal
replace paths or a pathless replace. It supports plain short text and
paragraphs, dates, ordinary HTTP and HTTPS links, pronouns, external account
strings and configured dropdown keys. Dropdown notices use the displayed
choice label. Short text and paragraphs accept ordinary ASCII letters,
digits and spaces with the existing field limits. The update stages each stored value, its rendered
value and any active-account notice together. It publishes each profile
event and its notice in request order after commit. Repeating a request
with the stored values leaves the account and its events unchanged.
Supported display-name and account updates retain their request order.

Django handles repeated custom attributes, unsupported values, and
ambiguous field mappings. Unset the writer switch and restart the
listener to roll back custom profile writes.

#### Stage SCIM custom profile PUT

The same writer and nginx includes accept up to three configured custom
attributes on individual user PUT. The profile fields apply in the
organization's configured mapping order after the supported standard
profile and lifecycle changes. Changed custom fields produce one event
each and a single notice for an active account. Re-export the policy to
include the mapping order for multi-field PUT. Earlier write policies
still support PUT with one custom field.

### Stage SCIM group creation

With the staged SCIM reads enabled, set `ZULIP_RUST_SCIM_GROUP_CREATE=1`
and configure `ZULIP_RUST_AMQP_URL` and the deployment's Tornado routing.
Grant the listener's PostgreSQL role permission to create group,
membership and audit rows. Include `scim-group-create-map.conf` and
`scim-group-create-routes.conf` alongside the read includes, with the
same HTTPS organization host in the map.

For `POST /scim/v2/Groups`, Rust accepts ordinary group names and up to
100 initial members identified by positive string user IDs. It verifies
the members belong to the configured realm and writes the group,
memberships and audit records in one transaction. It checks notification
routing before commit and confirms the event to RabbitMQ afterward.
A name already used by an active or deactivated group in the same
organization returns 409 with SCIM type `uniqueness`. Django handles
unsupported create documents and other SCIM writes.
Remove the two group creation includes and unset the switch to roll back
group creation.

### Stage SCIM group renames

With staged reads and RabbitMQ configured, set
`ZULIP_RUST_SCIM_GROUP_RENAME=1`. Include `scim-group-patch-map.conf`
and place `scim-group-patch-routes.conf` before `scim-reads-routes.conf`.
Grant the listener's PostgreSQL role permission to update group names and
create audit rows.

Rust accepts `PATCH /scim/v2/Groups/<id>` with one `replace` operation for
`displayName` on an active named group in the configured realm. Sending the
current name returns the existing group. A changed name, its audit record
and the event use the staged group write path. Staged PATCH and PUT
requests for system groups return the Django SCIM 400 response. A name
already used in the organization returns 409 with SCIM type
`uniqueness` and rolls back the whole update. Django handles unsupported
operations. Remove the two rename includes and unset the switch to roll
back.

### Stage SCIM group membership changes

With staged reads and RabbitMQ configured, set
`ZULIP_RUST_SCIM_GROUP_MEMBERSHIP=1` and use the same group patch nginx
includes as for renames. Grant the listener's PostgreSQL role permission
to insert and delete membership rows and to create audit records.

Rust stages one `add`, `remove` or `replace` operation for `members`,
including the single-member removal path sent by Okta. It validates up to
100 supplied user IDs in the configured realm, writes the changes and
audit records in one transaction, and confirms removal events before
addition events. A replacement preserves the existing memberships of
inactive users, as in Django. Django handles unsupported patch documents
and updates that affect workplace billing or channel metadata access.
Unset the switch to roll back membership changes. Remove the group patch
includes when both group patch switches are disabled.

### Stage SCIM group replacement

Enable both `ZULIP_RUST_SCIM_GROUP_RENAME=1` and
`ZULIP_RUST_SCIM_GROUP_MEMBERSHIP=1` with the group patch nginx includes.
Rust accepts ordinary `PUT /scim/v2/Groups/{id}` requests with the group
schema, a display name and up to 100 member IDs. It writes the rename,
membership changes and audit in one transaction. It publishes the rename
before member removal and addition. Omitted or empty member lists preserve
membership as in Django. Requests that affect billing or channel metadata
access use Django. Unset either switch to roll back replacement.

The group patch includes also accept a single `replace` without `path`.
Its `value` can contain `displayName`, `members`, or both, and can
include a matching canonical group `id`. Enable the write switch for each changed
attribute. Rust applies the changes and publishes events in JSON key
order. A PATCH with `members: []` removes the active direct members,
matching Django. Unsupported operations and groups use the same
fallback as path-based PATCH requests.

Rust also accepts sequences of up to 16 supported group changes in one
PATCH request. It evaluates each operation against the result of the
preceding operation. It applies the sequence in one PostgreSQL
transaction and publishes notifications in request order. When a step
requires Django, the listener rolls back the transaction before passing
the original request to Django.

### Stage SCIM profile name changes

With staged reads and RabbitMQ configured, set
`ZULIP_RUST_SCIM_USER_NAME_CACHE_MANIFEST` to the exported user-profile
cache manifest. Include `scim-user-name-map.conf` and
`scim-user-name-routes.conf` before the general SCIM read locations.

Rust stages one `replace name.formatted` operation on
`/scim/v2/Users/<id>`. It writes a new name for an inactive human account
in the configured organization and records an audit entry with no acting
user. It invalidates the profile caches and sends the update to the same
viewers as Django. Unique-name policies and other profile mutations
use Django. Active account renames have a separate notification switch.
Remove both nginx includes and unset the switch to roll back.

### Stage SCIM profile names through PUT

Use the same profile-name manifest and nginx includes for ordinary
`PUT /scim/v2/Users/{id}` requests with the current `userName`.
Rust applies the configured formatted or separate-name fields to an
inactive account. A document can omit `active` or retain `active: false`.
With both the name and reactivation switches enabled, a PUT can change the
name and reactivate the account in one transaction. The new name is
recorded and its event is published before reactivation.

With both switches enabled and the `scim-user-patch` nginx includes, PATCH
can perform the same update with two ordered `replace` operations,
`name.formatted` followed by boolean `active: true`. Rust applies the name
change first and uses the existing reactivation writer. To reactivate first
and rename the now-active account, also enable rename notifications.
Remove the includes and unset the write switches to roll back.

The same switches accept a `replace` operation without a `path`. Its
`value` object can contain one supported attribute, or `name.formatted`
followed by `active: true`. Rust preserves the JSON key order because
Django applies each attribute as an individual operation. Duplicate keys
and objects with unsupported attributes use Django.

### Stage SCIM notices for active account renames

With the profile-name cache manifest and routes in place, re-export the
policy with `--user-name-notifications` and set
`ZULIP_RUST_SCIM_USER_NAME_NOTIFICATIONS=1`. Use the same message cache,
HTTPS origin and notification bot settings as for
[active account role changes](#stage-scim-role-changes-for-active-accounts).

Rust accepts a standalone rename through PATCH or PUT for an eligible
active account. It stores the private message in the same transaction
as the name change and publishes it after the profile event.

To change the name and role in the same request, enable both notification
switches and use the shared `scim-user-patch` includes in place of the
profile-name includes. PUT applies the name first. PATCH follows the
request order, including attribute order for a pathless replacement.

Re-export without `--user-name-notifications` to restore Django's rename
notification path on a running listener. Remove the environment switch
before restarting with that policy.

### Stage combined SCIM user updates

Use the shared `scim-user-patch` includes and configure the writer for each
requested change. Rust can update an eligible account's name, delivery email,
role and active status in one transaction. PUT applies them in that order.
PATCH follows the order of its operations and the attributes in a pathless
replacement.

Enable the relevant notification switches to change the name or role while
the account is active. If a request reactivates the account first, later
name and role changes send a private notice. If it deactivates the account
first, later changes record the audit and publish the profile events.
The eligibility checks for each writer also apply to combined requests.

### Stage SCIM delivery email changes

With staged reads and RabbitMQ configured, set
`ZULIP_RUST_SCIM_USER_EMAIL_CACHE_MANIFEST` to the exported
[user-profile cache manifest](#rotate-api-keys-through-rust).
Include `scim-user-patch-map.conf` and
`scim-user-patch-routes.conf` before the general SCIM read locations.
The writer needs permission to update both email columns on
`zerver_userprofile` and insert into `zerver_realmauditlog`.

Rust accepts one `replace userName` operation on
`PATCH /scim/v2/Users/<id>`, including the equivalent pathless form.
It handles standard ASCII addresses. The email change and its audit record
share one transaction.
In staged PATCH and PUT requests in English, a duplicate delivery email
returns 409 with SCIM type `uniqueness` and rolls back the whole request.
For public email, Rust updates both email columns and publishes the
delivery-email update before the public-email update. For private email,
Rust preserves the profile alias and sends the delivery-email update to
active users whose role allows access, including the account holder
when active. Both cases evict profile and recipient caches.

Export the SCIM policy with `export_rust_scim_reads --user-email-avatar-updates`
to stage changes for accounts with a Gravatar avatar source. The policy
includes the effective Gravatar setting for the organization or the
configured default image URL. Rust preserves the avatar version and
publishes the avatar URLs after the delivery-email update and before any
public-email update. Re-export the policy when the Gravatar or default
image settings change. Without this option, those accounts use Django.

When profile access is limited to members, a guest can receive the public
email update only through a shared active channel subscription or group
direct message, or as the account holder. The delivery-email update goes
only to active viewers. Django's public-email update also includes the
account holder when inactive.

For organizations that restrict allowed email domains, Rust reads the
current domain and subdomain rules from `zerver_realmdomain`. Grant the
writer read access to that table. For staged requests, Rust returns
the SCIM 400 errors for a disallowed domain or a local part containing
`+` and rolls back the whole update.

For organizations that reject disposable addresses, export the active
Django list and set `ZULIP_RUST_SCIM_DISPOSABLE_EMAIL_DOMAINS` to its path
for the Rust service.

```bash
./manage.py export_rust_disposable_email_domains "$PWD/var/rust-disposable-email-domains.json"
```

Regenerate the file and restart the listener when upgrading the Django
domain list. Rust returns SCIM 400 for a blocked domain. Without the
file, changes subject to the disposable address check use Django.
Organizations with an allowed-domain list apply that list first.

The same switch supports `PUT /scim/v2/Users/<id>` with a new `userName`.
When the matching name or account lifecycle switches are enabled, a PUT
can apply the supported name and active-state changes in the same
transaction. Rust applies the name, then the email, then the active
state. Unsupported attributes use Django.

A client can PUT the user document returned by SCIM with its current
`role`. Django and Rust ignore the read-only `displayName` and `meta`
fields. In a PATCH, an explicit replacement with the current `role`
can also accompany a supported change. Requests that change the role
use Django's membership and notification workflow.

Staged user and group PATCH and PUT requests return the SCIM 404 response
when the target is absent from the authenticated organization. User
DELETE likewise returns 404 when the account is absent.

An inactive account can change both its email and name in one PATCH when
both write switches are enabled. Rust keeps the order of the two
operations or the two keys in a pathless replacement.

PATCH also accepts an email replacement paired with `active` when the
corresponding account lifecycle switch is enabled. It preserves either
order and selects notification recipients using the account state at
each step.

With all three write switches enabled, PATCH can also change name, email,
and account state in one transaction. The name must precede activation
or follow deactivation. Use separate operations or a pathless replacement
with the attributes in the intended order.

Django handles duplicate addresses, unsupported profile-access settings,
cross-realm bots, empty notification audiences, other address
formats, and other mixed PATCH updates. To roll back, unset both of the email
environment variables. Remove the nginx includes when no other staged
user PUT or PATCH uses them.

### Stage SCIM user creation

Export the organization policy with `export_rust_scim_reads --user-creation`.
Set `ZULIP_RUST_SCIM_USER_CREATE_CONFIG` to the private
account creation policy used by the ordinary user-create pilot. Use the
same message-send cache, welcome bot, realm origin and video preview
settings. Enable `scim-user-create-map.conf` and
`scim-user-create-routes.conf` alongside the ordinary SCIM read includes.

The listener creates an ordinary member via `POST /scim/v2/Users` in a
realm with public profile email addresses, standard defaults, and no
initial channel subscriptions. It uses the scoped bearer policy, inserts
a profile with an unusable password, records membership and audit as the
created account, stores the welcome message, and queues the account email.
The same staged writer also creates `moderator`, `administrator` and
`owner` accounts with their direct system group membership. Administrator
and owner accounts receive the organization setup link in their welcome
message. The account notification and email reflect the new role.
The listener also supports public and web-public default channels. It records
channel subscriptions, subscriber counts and audit entries, respects each
channel's push default, and backfills up to 1,000 recent messages across the
default channels. The newest 20 are unread in realms without tracked
onboarding messages. For tracked onboarding, Rust adds messages from public
channels even outside the default channels, preserves the onboarding stars,
and marks ordinary history as read. The welcome message links to the Inbox.
Duplicate tracking rows and tracking for private channels or another
organization use Django. Peer notifications follow the account and group
events. Rust batches web-public channels together and public channels whose
peers are the active non-guests together. Other public channels receive
individual events.
Creations that require an initial subscription use Django for archived or
private default channels and ID combinations whose subscription order depends
on Django's unordered database read.
Guest accounts join `role:everyone` and receive the welcome message and
account email. With `create_guests_without_streams` enabled in the realm's
SCIM settings, Rust skips initial subscriptions. With the setting disabled,
Rust can enroll guests in supported default channels when the user directory
is open to guests. It backfills ordinary history only in web-public channels
and channels that expose history to subscribers. Tracked onboarding still
follows the realm's onboarding policy. With a restricted directory, Rust
also enrolls guests when the channels have up to six eligible existing
subscribers and the profile event order can be determined. The staged
profiles are active people with the default avatar source, an empty time
zone, and an ASCII delivery address. They receive and share profile events
according to directory and email permissions. Other configurations use
Django. Re-export the policy when changing `create_guests_without_streams`.
For organizations that limit user directory access to members, deploy the
updated listener before re-exporting the user creation policy. The export
includes the placeholder avatar and fake email domain. For English requests,
the listener then sends guests the placeholder profile, sends the full
profile to the other active accounts, and publishes the group events to all
active accounts. If the new account joins default channels, active guests
who share at least one of those subscriptions receive a profile update
before the channel events, subject to the delivery email visibility setting.
A previous export or a request in another language uses Django for creation
in those organizations.
The same export supports all standard default delivery email visibility
settings. When delivery email is restricted, Rust stores the generated
display email separately and uses it in profile events. Only viewers with
permission, including the new user when they can see the full profile,
also receive the delivery email. The SCIM response uses the delivery email.
For supported documents, the listener returns SCIM 400 when the
configured name is missing or empty, or when `active` is absent or
`false`. A missing name takes precedence over the `active` error.
For eligible English requests, an email used by an active or deactivated
account in the same organization returns 409 with SCIM type `uniqueness`.
Grant the listener read access to `zerver_realmdomain` to check a realm's
allowed domains and subdomains. In such realms, a plus sign in the local
part or a disallowed domain returns SCIM 400 before the duplicate check.
Eligible new accounts in those realms use the same staged write after
the address passes those checks.
For realms that block disposable domains without an allowed-domain
list, set `ZULIP_RUST_SCIM_DISPOSABLE_EMAIL_DOMAINS` to the exported
Django list. The listener returns SCIM 400 for a blocked domain and
can create eligible accounts with addresses that pass the check.
Those realms use Django when the file is absent.
In realms without an allowed-domain list, eligible addresses may include
`+` in the local part. Rust preserves the tag and normalizes the domain
to lowercase.
Unknown roles, other profile values, invitation state, onboarding configurations
and translated conflicts use Django. Remove both nginx includes and unset
the switch to roll back.

#### Add custom fields at account creation

When both SCIM account creation and
[custom profile writes](#stage-scim-custom-profile-patch) are enabled,
user POST accepts up to three mapped attributes supported by the writer.
Export the policy with `--user-creation`,
`--custom-profile-field-reads` and `--custom-profile-field-writes`.
The same SCIM creation nginx includes apply.

Rust validates the fields before preparing the account. It stores supported
fields and the welcome and custom profile messages in the account
transaction. After commit, it publishes the account and group events,
queues the account email, and publishes the welcome message before the
custom field events and their single private notice. The creation response
includes the stored custom fields. Django handles requests that reference
a missing field or use an unsupported value before Rust creates an account.

### Stage SCIM user reactivation

Export the staging policy with `export_rust_scim_reads --user-reactivation`
on an installation with billing and the notification bouncer disabled.
Set `ZULIP_RUST_SCIM_USER_REACTIVATION_CACHE_MANIFEST` to the exported
user-profile cache manifest. Configure the SCIM read listener with RabbitMQ
and include `scim-user-patch-map.conf` and `scim-user-patch-routes.conf`
before the general SCIM read locations. Use those includes in place of the
profile-name routing includes if both switches are enabled.

A single `replace active` operation with boolean `true` reactivates an
eligible human account and its subscriptions, updates subscriber counts,
records an audit entry, invalidates the profile caches, and publishes
notifications. An already active account returns its current SCIM
representation. Requests involving private subscriptions, anonymous group
membership, mirrored or deleted accounts, and unsupported patch documents
follow Django. Unset the switch to roll back reactivation.

### Stage SCIM user deactivation

Export the staging policy with `export_rust_scim_reads --user-deactivation`
and set `ZULIP_RUST_SCIM_USER_DEACTIVATION_CACHE_MANIFEST` to the exported
user-profile cache manifest. Configure the Django signing key, backend
list and cookie names as for browser logout. This stage uses standard
database-backed sessions with one signing key, and requires billing and
the notification bouncer to be disabled. Use `scim-user-patch-map.conf`
and `scim-user-patch-routes.conf` before general SCIM read locations.

A single `replace active` operation with boolean `false` deactivates an
eligible account, updates subscriber counts, clears scheduled email for
the account, expires outstanding invitation links, records an audit
entry and clears sessions and cache entries. RabbitMQ receives the
invitation, subscription and profile events for the supported audiences.
Owners, users with active owned bots, accounts with private subscriptions,
and organizations with restricted profile visibility use Django. Remove
the switch to roll back deactivation.

With the profile-name and deactivation switches enabled, PATCH can also
deactivate an account and then change its name. Send `active: false`
before `name.formatted` in ordered `replace` operations or in a pathless
`value` object. Rust uses the updated inactive profile for the rename and
preserves the order of the audit records and events. Enable rename
notifications to send the private message when the rename comes before
deactivation.

### Stage SCIM active updates with PUT

The account reactivation and deactivation switches also support a SCIM
`PUT` containing the User schema, `userName`, `active`, and an optional
matching `id`. Rust compares `userName` with the stored delivery address
inside the transaction and uses the same writers, audit, cache cleanup
and events as the corresponding PATCH. Configure the individual writers
to [stage additional profile changes in the same PUT](#stage-combined-scim-user-updates).

### Stage SCIM role changes for inactive accounts

Re-export the SCIM read policy with `--user-role-changes` and configure
`ZULIP_RUST_SCIM_USER_ROLE_CACHE_MANIFEST` with the user profile cache
manifest. Keep the SCIM PATCH map and routes and the shared SCIM reads
includes. The export requires billing and the notification bouncer to be
disabled. Configure the Tornado RabbitMQ routes as for the other SCIM
writes.

Rust handles standalone role changes among guest, member, moderator,
administrator and owner for inactive human accounts in organizations
where everyone or only members can view all user profiles. It accepts a
role replacement through PATCH or a PUT that keeps the account inactive
and preserves its name and delivery email.
Rust swaps the direct system role membership, records the role and
membership audits, invalidates the profile and role caches, and
publishes the events in Django's order. When profile access is
restricted, the account holder, active non-guests and active shared
channel or group DM participants receive the profile update. All active
users receive the group membership updates. Changes involving the member
role reconcile direct full-member group membership using the
organization's waiting period. When a promotion adds access to one
ordinary public channel, Rust sends its channel details and active
subscribers to the account holder after the role and group events.
A demotion that removes access to one ordinary public channel sends
the channel deletion event to the same account. Django handles
changes involving unsubscribed private channels, multiple public
channel changes, and full-member channel events.
Promotion can use Rust when each anonymous channel permission group
has at most one active direct member and one direct subgroup. Django
handles larger groups to preserve the order of their membership lists.

Re-export without `--user-role-changes` to route role changes to Django
for a running listener. Remove the role cache setting before restarting
with a policy that omits the flag.
If no other SCIM user update uses Rust, remove the SCIM PATCH map and
routes as well.

### Stage SCIM role changes for active accounts

With the inactive account role routing in place, re-export the policy
with `--user-role-changes --user-role-notifications` and set
`ZULIP_RUST_SCIM_USER_ROLE_NOTIFICATIONS=1`. Set
`ZULIP_RUST_MESSAGE_SEND_CACHE` with the message cache address, key
prefix and offline threshold, and configure `ZULIP_RUST_MAX_MESSAGE_LENGTH`.
Use `ZULIP_RUST_SCHEDULED_REALM_URLS` to match the SCIM HTTPS origin and
include the exported notification bot in `ZULIP_RUST_CROSS_REALM_BOT_EMAILS`.

This handles standalone changes among guest, member, moderator,
administrator and owner for active human accounts, subject to the
channel and organization checks above. For localized notices, keep the compiled
Django catalogs in `ZULIP_LOCALE_DIR`, which defaults to `locale`.
Rust uses the request language for the role names and the account's
profile language for the message template. Django handles changes when
the required translations are missing.

Rust stores the private notification from the notification bot in the
transaction that changes the role and group memberships. After commit,
it sends the role update, the message and the group updates in that
order. For supported guest promotions and demotions, it sends the public
channel access updates after the group updates. Django handles other
active account cases, including changes in restricted directories when
the profile event has a cross-realm recipient such as the notification
bot from an existing conversation.

Re-export with `--user-role-changes` alone to return active account
role changes to Django on a running listener. Remove
`ZULIP_RUST_SCIM_USER_ROLE_NOTIFICATIONS` before restarting with that policy.

### Stage the SCIM user DELETE response

With staged reads enabled, the SCIM read includes also route an empty
`DELETE /scim/v2/Users/<id>` request. Once the token, organization and
user match, Rust returns Django's SCIM 400 response directing clients to
set the `active` attribute through PUT or PATCH. Django handles other
request shapes and unknown resources.

### Stage explicit SCIM 501 responses

With staged reads configured, add `scim-unsupported-map.conf` and
`scim-unsupported-routes.conf` for the organization's HTTPS host.
Rust returns Django's empty `application/scim+json` response with status
501 for `/scim/v2/`, global `.search`, `Groups/.search`, `Me`,
`ServiceProviderConfig`, `ResourceTypes`, `Schemas` and `Bulk` after
checking the configured SCIM credentials and current organization. The
`ResourceTypes` and `Schemas` routes also
accept canonical resource IDs. Requests outside those conditions use
Django. Remove the two includes to roll back.

### Stage public documentation permalinks

The Rust listener can return the fixed redirects for anonymous GET and HEAD
requests to `/doc-permalinks/<id>`. Both implementations read the checked-in
permalink map. Use `doc-permalinks-map.conf` and `doc-permalinks-routes.conf`
in an isolated nginx vhost, matching the Django-allowed root host in the map.
Unknown IDs use Django's HTML 404 page. Cookie-bearing requests, other HTTP
methods, and normalized paths follow Django routing. Remove the two nginx
includes to roll back.

The native Compose gateway serves `/doc-permalinks/` through the Rust listener.
It uses the shared permalink catalog for anonymous and signed-in visitors
and returns HTTP 404 for unknown IDs.

### Stage anonymous documentation pages

Export the pages from the Django deployment after building its frontend
assets. The command renders `/api/`, `/policies/`, `/integrations/`, and
the integration categories for each configured language. It captures
variants for anonymous requests with a Mozilla browser and without a
User-Agent. The file is private and is replaced atomically.

```bash
./manage.py export_rust_public_pages /srv/zulip/rust-public-pages.json zulip --language en --language fr
```

Set `ZULIP_RUST_PUBLIC_PAGES_SNAPSHOT` to that file and configure
`ZULIP_RUST_DATABASE_URL` so the listener can check the realm's current
identity and activity. Include `public-pages-map.conf` and
`public-pages-routes.conf` in the isolated nginx HTTPS vhost and set the
map host to the exported origin. The listener serves exact anonymous GET
and HEAD requests for exported variants. Django handles authenticated
requests, cookie-bearing requests, negotiated language lists, unsupported
browser variants and query strings.

Export again and restart the listener when deploying new frontend assets,
documentation, or settings used by the pages. Remove both nginx includes
to roll back.

### Stage individual documentation articles

Add one `--article` argument per public API, policy or integration path
when running `export_rust_public_pages`, for example `--article
/api/changelog` or `--article /integrations/github`. Enable the
`public-articles` nginx includes alongside the public pages includes.
Rust serves the exported anonymous variants. Unexported articles,
customized requests and authenticated visits go to Django. Remove both
`public-articles` includes to roll back.

### Stage localized integration pages

Pass `--localized-integrations` to `export_rust_public_pages` to include URLs
such as `/fr/integrations/` and `/fr/integrations/category/communication` for
each exported language. An integration article selected with `--article` is
also exported with a prefix. The prefix selects the language for these pages.

Enable `localized-integrations-map.conf` and
`localized-integrations-routes.conf` alongside the public pages includes.
Use the snapshot's organization host in the map. Rust serves anonymous GET
and HEAD requests for exported pages. Unexported URLs, queries and requests
with cookies or authorization go to Django. Remove both localized includes
to roll back.

On a provisioned Zulip development checkout, compare the listener responses
with Django on the same PostgreSQL test database.

```sh
ZULIP_RUST_HTTP_BIN="$PWD/rust-backend/target/debug/zulip-http" \
    ./tools/test-backend zerver.tests.test_urls.PublicURLTest.test_rust_localized_integration_pages
```

### Stage legacy documentation redirects

Django and Rust share `zerver/lib/documentation_redirects.json` for the
permanent redirects from old API, policy and integration category URLs. Include
`documentation-redirects-map.conf` and `documentation-redirects-routes.conf`
in the isolated nginx vhost, matching the Django-allowed host. The map
selects the listed anonymous GET and HEAD requests. Load the routes include
before `public-articles-routes.conf` when using both. Rust discards query
strings for API and policy redirects. It preserves supported query strings
for integration category redirects and `/integrations/doc/<name>` with or
without the trailing slash. The proxy selects literal ASCII integration names.
It uses an internal listener path so that public article routing can stay
enabled when rolling back these redirects.

Django serves the documentation articles and handles session-bearing
requests. Add new paths to the staging map when routing them through Rust.
Remove both nginx includes to roll back.

### Stage localized legacy integration redirects

Enable `localized-integration-redirects-map.conf` and
`localized-integration-redirects-routes.conf` alongside the legacy
documentation redirect includes. Set the same Django-allowed host in the
map and the enabled language prefixes in both includes. Load these routes
before `localized-integrations-routes.conf` so old category URLs redirect
before the public article rules run.

Rust serves anonymous `GET` and `HEAD` requests for the listed category
aliases and `/integrations/doc/<name>` aliases with a language prefix. The
prefix sets the response language. Rust uses the same unprefixed destination
as Django and preserves supported query strings.
Remove the two localized redirect includes to roll back this routing.

On a provisioned Zulip development checkout, compare the redirect responses
with the reference Django routes.

```sh
ZULIP_RUST_HTTP_BIN="$PWD/rust-backend/target/debug/zulip-http" \
    ./tools/test-backend zerver.tests.test_urls.RedirectURLTest.test_rust_localized_integration_redirects
```

### Stage deployment-specific landing redirects

Set `ZULIP_RUST_DEPLOYMENT_REDIRECT_ORIGIN` to the canonical HTTPS origin
of the isolated deployment. Set `ZULIP_RUST_DEPLOYMENT_REDIRECT_MODE`
to `corporate` where the corporate landing pages are installed, or to
`self-hosted` where Django redirects `/apps/` to `https://zulip.com/apps/`.
Include `deployment-redirects-map.conf` and `deployment-redirects-routes.conf`
and set the same host in the map. Enable these includes on a host where Django
resolves these paths to the built-in redirects.

The listener serves anonymous GET and HEAD requests on literal paths for
the selected deployment. It uses the same fixed destinations as Django and
discards the incoming query string. Authenticated requests and routes outside
the selected deployment use Django. Remove both nginx includes to roll back
routing.

In corporate mode, opt into localized paths with
`ZULIP_RUST_DEPLOYMENT_REDIRECT_LANGUAGES` set to exact codes from Django's
`LANGUAGES`, such as `fr,pt-br`. Load `localized-deployment-redirects-map.conf`
and `localized-deployment-redirects-routes.conf` alongside the existing
includes and set the same host and language codes there. The prefix selects
the response language. The redirect destination uses Django's fixed URL.
Remove the localized includes to restore Django handling of prefixed routes.

The `deployment-redirects` CI job compares the response status, headers and
body over loopback HTTP and nginx TLS against Django's `RedirectView`.
It also checks which backend answers excluded requests and verifies rollback.
Run the same check locally with nginx and openssl installed, a Python
virtual environment, and these commands from the repository root:

```sh
cargo build --manifest-path rust-backend/Cargo.toml --locked --features http --bin zulip-http
python -m pip install --require-hashes --only-binary=:all: -r rust-backend/tests/requirements-redirects.txt
PYTHONPATH=. python rust-backend/tests/check_deployment_redirects.py \
  --rust-http rust-backend/target/debug/zulip-http --nginx /usr/sbin/nginx
```

### Stage desktop app download links

Set `ZULIP_RUST_DESKTOP_DOWNLOAD_LINK=1` on Django with the `python`
extension exporting `DESKTOP_DOWNLOAD_LINK_API`. For the corporate
`/apps/download/<platform>` route, Rust selects the installer filename,
checks the candidate through Django's existing HTTP client, and chooses
the releases page as the fallback. Django keeps the release API request,
outbound proxy, cache, HTTP redirect and invalid-platform page.
Unset the flag and restart Django to roll back.

### Stage public channel discovery

Export policy with `./manage.py export_rust_public_settings PATH` and set
`ZULIP_RUST_PUBLIC_SETTINGS_POLICY=PATH` on `zulip-http`. Include
`llms-txt-map.conf` and `llms-txt-routes.conf` in an isolated nginx vhost
with the canonical realm host in the map. Rust serves anonymous GET and HEAD
on `/llms.txt`. It reads the named realm and web-public channel list from one
PostgreSQL statement. The two backends share the discovery text template.

Session-bearing requests, custom host mappings, and missing or deactivated
realms go to Django. A realm without eligible channels returns an empty 404.
Remove the two nginx includes to roll back. Refresh the policy export and
restart the listener when the server's web-public settings change.

Run the PostgreSQL fixture from `rust-backend` with
`ZULIP_LLMS_TEST_DATABASE_URL` set to an empty local database.

```sh
cargo test --locked --features http only_channels_in_the_selected_realm_with_web_public_history_are_listed -- --ignored
```

### Stage browser logout

In an isolated HTTPS vhost, include `logout-map.conf` and
`logout-routes.conf`. Set `ZULIP_RUST_LOGOUT_HOST` and the map to the same
canonical host, and set `ZULIP_RUST_LOGOUT_REALM` to that realm's `string_id`.
Set `ZULIP_RUST_LOGOUT_LOGIN_PATH` to Django's local `LOGIN_URL` and use the
values for `ZULIP_RUST_SESSION_COOKIE_NAME`, `ZULIP_RUST_CSRF_COOKIE_NAME`,
`ZULIP_RUST_DJANGO_AUTH_BACKENDS`, and `ZULIP_RUST_DJANGO_SECRET_KEY_FILE`
that match Django. The database role needs read
access to the session, user and realm tables, row-lock permissions on the
session and user tables, and delete permission on the session table.

This route uses Zulip's `safe_session_cached_db` engine, a cookie-based CSRF
secret, and the standard host-only session cookie with `Path=/` and
`SameSite=Lax`. Set `ZULIP_RUST_LOGOUT_CACHE_MANIFEST` to a JSON file with the
session cache's loopback Memcached `address`, the wire `key_prefixes` that
precede `django.contrib.sessions.cached_db`, and an empty
`cross_realm_bot_emails` array. Use the same Memcached instance and include
the wire prefixes of every deployment that serves these sessions. Use the
pilot on hosts with the stock logout signal handlers.

Rust validates the same-origin CSRF token and the active local email session,
then deletes that session in PostgreSQL. It invalidates the session cache
before returning the login redirect and expired cookie. Failed database or
cache operations return 503. Requests with social login state or saved
Google Meet, Webex or Zoom credentials go to Django, as do unsupported
requests and sessions. Remove both nginx includes to roll back.

### Stage localized browser logout

With browser logout configured, set `ZULIP_RUST_LOGOUT_LANGUAGES` to a
comma-separated list of exact Django language codes such as `fr,pt-br`.
Enable `localized-logout-map.conf` and `localized-logout-routes.conf`
alongside the original logout includes and match the configured host and
language codes.

For supported POST requests, Rust uses the URL prefix for the response
language, invalidates the session in PostgreSQL and Memcached, and sends
the same login destination and expired cookie as Django. Remove both
localized includes to roll back the prefixed route independently.

On a provisioned Zulip development checkout, compare the response and
session eviction using a test Memcached instance.

```sh
ZULIP_RUST_HTTP_BIN="$PWD/rust-backend/target/debug/zulip-http" \
ZULIP_RUST_TEST_MEMCACHED_ADDRESS=127.0.0.1:11211 \
    ./tools/test-backend --include-transaction-tests zerver.tests.test_rust_logout
```

### Stage the REMOTE_USER sign-in redirect

Include `remote-sso-start-map.conf` and `remote-sso-start-routes.conf` in
the isolated staging vhost, matching the organization's HTTPS host in the
map. Rust handles anonymous GET and HEAD on `/accounts/login/start/sso/`
and redirects to `/accounts/login/sso/` with the same query encoding and
repeated-parameter order as Django.

For language-prefixed start URLs, set
`ZULIP_RUST_LOCALIZED_REMOTE_SSO_START_ORIGIN` to the canonical organization
HTTPS origin and `ZULIP_RUST_LOCALIZED_REMOTE_SSO_START_LANGUAGES` to exact
Django language codes such as `fr,pt-br`. Load the
`localized-remote-sso-start-map.conf` and `localized-remote-sso-start-routes.conf`
includes alongside the original pair and match the configured host and
language codes. The prefix selects the response language. The location
still uses Django's unprefixed SSO destination.

Django handles the desktop sign-in page and the `REMOTE_USER` authentication
endpoint. Remove the localized includes to roll back the prefixed routes,
then remove the original pair to roll back the unprefixed route.

### Stage OAuth sign-in and signup redirects

Export the settings with `./manage.py export_rust_public_settings PATH
--social-auth-start`. Set `ZULIP_RUST_PUBLIC_SETTINGS_POLICY` to the
exported file and `ZULIP_RUST_SOCIAL_AUTH_START_REALM` to the staging
organization's ordinary subdomain. Match its HTTPS host in
`social-auth-start-map.conf` and include `social-auth-start-routes.conf`.

Rust redirects anonymous browser GET and HEAD requests for configured
GitHub, Google, GitLab, Discord and Apple login and signup, including the
legacy Google URL. It also redirects SAML and OIDC starts for identity
providers named in the policy. The export contains the root or dedicated
authentication origin, enabled provider names and configured public
identity provider slugs. Django handles the provider handshake, callbacks,
desktop and mobile cases. Remove the two nginx includes and unset the
switch to roll back.

### Stage localized OAuth sign-in and signup redirects

With the OAuth start redirects configured, set
`ZULIP_RUST_SOCIAL_AUTH_START_LANGUAGES` to a comma-separated list of exact
Django language codes such as `fr,pt-br`. Enable
`localized-social-auth-start-map.conf` and
`localized-social-auth-start-routes.conf` alongside the original pair.
Match the configured organization host and language codes in the includes.

Rust selects the response language from the URL prefix. It uses the same
provider destination and query parameters as Django for browser GET and
HEAD requests. Django handles the provider handshake and unsupported
providers, identity providers, session or device flows. Remove the two
localized includes to roll back the prefixed routes independently.

### Stage provider OAuth authorization queries

Set `ZULIP_RUST_OAUTH_AUTHORIZATION_QUERY=1` on Django with the `python`
extension exporting `OAUTH_AUTHORIZATION_QUERY_API`. Rust encodes the
authorization query for standard GitHub, Google, GitLab and Discord
redirects. The provider library prepares state, scope, callback URL and
provider-specific options, and validates callbacks. Custom provider
implementations, existing authorization query strings and specialized
option types use the Python serializer. Unset the switch to roll back.

### Stage provider OAuth session state

Set `ZULIP_RUST_OAUTH_SESSION_STATE=1` on Django with the `python`
extension exporting `OAUTH_SESSION_STATE_API`. GitHub, Google, GitLab and
Discord generate ordinary session state in Rust and compare it with the
callback using a constant-time comparison. The existing provider library
selects and persists session state, and continues handling authorization
codes and user details. The switch works independently of authorization
query encoding. Unset the flag and restart Django to roll back.

### Stage public SAML metadata

Run `export_rust_public_settings --saml-metadata` and load the resulting
policy with `ZULIP_RUST_PUBLIC_SETTINGS_POLICY`. It contains the public
service-provider XML for the HTTPS root and dedicated authentication host,
when configured. The export accepts stable unsigned metadata and checks
the GET and HEAD response headers.

Use `saml-metadata-map.conf` and `saml-metadata-routes.conf` in staging
nginx and set the map hosts to the exported origins. Rust serves anonymous
GET and HEAD requests to `/saml/metadata.xml` on those hosts. Django
handles other hosts, requests with cookies, and signed or time-dependent
metadata. Export again and restart the listener when SAML settings or
certificates change. Remove both nginx includes to roll back.

### Stage external login state consumption

Build the Python extension with the `python` feature and set
`ZULIP_RUST_EXTERNAL_LOGIN_STATE=1`. For the login handoff between the
authentication host and an organization, Rust reads the stored Redis
state and uses a Redis script to delete the same value atomically before
returning it. Only one request receives that state. Django checks the
organization and account and creates the session. Read-only inspection
of login state uses the existing Django path.
Unset the switch and restart Django to roll back.

### Stage external login state writes

Build the Python extension with the `python` feature and set
`ZULIP_RUST_EXTERNAL_LOGIN_STATE_WRITE=1`. For the ordinary login handoff,
Rust stores the prepared bytes and their expiry with one Redis `SET` command.
Django generates the token and serializes the payload using the existing
format. Both consumers can read keys written by either path. Explicit tokens,
custom key formats and other Redis writes use the Django pipeline. Unset the
write switch and restart Django to roll back.

### Stage external authentication identity lookups

Set `ZULIP_RUST_EXTERNAL_AUTH_ID_READ=1` on Django with the `python`
extension exporting `EXTERNAL_AUTH_ID_READ_API`. Rust reads the linked
account's delivery email in one query scoped to the organization,
provider and external identifier. Django still decides whether that
account may log in, handles email changes, and checks whether a new
identity can be linked when no record exists.

An extension exporting `EXTERNAL_AUTH_ID_USER_READ_API` also reads the
stored identity by user and provider. Django uses that result to reject
conflicting first links and to prepare the existing LDAP sync search.
The first-link check keeps Django's primary-key order. An ambiguous
LDAP lookup uses Django's existing error handling.

Custom routers, model initialization hooks, ambiguous linked-account
lookups and other databases use Django. Unset the flag and restart Django
to roll back.

### Stage external authentication identity writes

Set `ZULIP_RUST_EXTERNAL_AUTH_ID_WRITE=1` on Django with the `python`
extension exporting `EXTERNAL_AUTH_ID_WRITE_API`. Rust inserts the provider
identifiers prepared by Django when creating an account or first linking
an existing account. Django handles provider validation and account
matching. The insert keeps both uniqueness constraints and uses the
current database transaction. A batch of signup identities uses one
statement.

An extension exporting `LDAP_EXTERNAL_AUTH_ID_SYNC_API` also handles the
stored identity during LDAP synchronization. It uses the write database
for the lookup and retries after a conflicting insert, as Django does.
It updates a changed identifier in place and preserves the creation time
and existing warning. Django continues to supply the identity read from
LDAP.

Custom routers, identity model hooks, other databases and batches outside
a transaction use Django. Unset the flag and restart Django to roll back.

### Stage Argon2 verification for email sign-in

Build the Python extension with the `password-verification` Cargo feature
and set `ZULIP_RUST_PASSWORD_VERIFICATION=1` in an isolated deployment.
The Django Argon2 hasher can then verify its current format through the
same Rust verifier as the API key exchange. Django continues to select
the user, enforce authentication policy and rate limits, upgrade stored
hashes, and create the session. Older hashes and wheels use Django's
existing verifier. Local measurements found higher verification latency
with the Rust extension. Unset the switch and restart Django to roll back.

### Stage HS256 email claim verification

Set `ZULIP_RUST_JWT_VERIFICATION=1` on Django with the `python` extension
exporting `JWT_EMAIL_VERIFICATION_API`. The shared browser login and API
key handler can use the existing Rust HS256 verifier for standard tokens
with an email claim and an organization configured for just HS256. Django
selects the organization and key and applies the same account checks, API
key response and login effects. PyJWT handles rejected tokens, other
algorithm configurations, and unsupported key or claim formats.

Unset the switch and restart Django to roll back.

### Stage Argon2 hashing for password changes

Build the Python extension with the `password-verification` Cargo feature
and set `ZULIP_RUST_PASSWORD_ENCODING=1`. Django's Argon2 hasher can use
Rust to create its current hash format with the salt generated by Django.
The password reset form, signup and account settings all use the configured
hasher. Django checks reset tokens and handles password policy and other
hash formats.
Local measurements found higher hashing latency with the Rust extension.
Unset the switch and restart Django to roll back.

### Stage the anonymous home login redirect

Use the public server settings policy for the isolated staging deployment
and set `ZULIP_RUST_ANONYMOUS_HOME_REALM` to an ordinary organization's
subdomain. Set `ZULIP_RUST_ANONYMOUS_HOME_LOGIN_PATH` to the local path in
Django's `HOME_NOT_LOGGED_IN` setting, such as `/login/`.
Choose a subdomain outside the reserved social authentication and
self-hosting management hosts.

Include `anonymous-home-map.conf` and `anonymous-home-routes.conf` with
the corresponding HTTPS host. Rust looks up the realm and redirects
anonymous GET and HEAD requests on `/`, preserving Django's `next`
encoding. Visits with cookies or credentials, spectator access, and
alternate host or path configurations use Django. Remove both nginx
includes to roll back routing.

### Stage browser email sign-in

Run `./manage.py export_rust_browser_login PATH REALM CACHE_MANIFEST` for
an English-language HTTPS staging organization using the standard email
authentication backend, built-in apps and default database routing. The
exporter accepts Django's database session
engine and Zulip's `zerver.lib.safe_session_cached_db` with unauthenticated
loopback BMemcached, the standard Django cache key function, and a Memcached
server that supports the `mg` command. Set
`ZULIP_RUST_BROWSER_LOGIN_POLICY=PATH`, the Django signing key, backend list
and cookie names used by browser logout. Configure the Redis URL, key prefix
and rate-limit settings used for staged password authentication.

Include `browser-login-map.conf` and `browser-login-routes.conf` with the
exported organization host. If the vhost already uses the browser redirect
locations, add the POST condition and its own error-page code to those
locations and add the two browser sign-in upstream locations at server
scope. Keep the existing GET and HEAD conditions.

The listener accepts ordinary anonymous email and password forms on
`/accounts/login/` and `/login/`. It checks CSRF and the shared
authentication quota, verifies the current password format, rechecks
the account, updates its last sign-in time and creates a Django-readable
session and fresh CSRF cookie. It invalidates the profile cache and
redirects to a supported local destination. For the cached engine it checks
key occupancy, commits the signed database row, and stores the authenticated
session in Django's Memcached namespace with the session expiry. If that
store fails after commit, the signed row is still available in PostgreSQL.
Django handles unsuccessful
or unsupported forms, existing sessions and accounts that require a
sign-in email. Unset the policy and remove the nginx routing to roll back.

### Stage localized browser email sign-in

Add `--language fr --language pt-br` to `export_rust_browser_login` for
the exact enabled URL languages. Load `localized-browser-login-map.conf`
and `localized-browser-login-routes.conf` alongside the unprefixed sign-in
includes. Match the canonical organization host and exported language codes
in the nginx includes. The prefix selects the response language for POST
requests to either login alias.

On a vhost using localized GET and HEAD redirects, add the localized POST
condition to the existing location with its own error-page code, for example
`error_page 419 = @zulip_rust_browser_login;`. Keep the GET and HEAD condition
and load the sign-in upstream locations once. Remove the localized POST
condition and map to roll back the prefixed routes independently.

### Enable JWT browser sign-in in native Compose

Set `ZULIP_NATIVE_BROWSER_JWT_POLICY` to a private JSON policy file before
starting. The HTTPS `/accounts/login/jwt/` route accepts an HS256 token in
the form field `token` for an existing active account in the configured
organization. It records the sign-in and issues the same session and CSRF
cookies as native email sign-in.

Set `origin` to the canonical browser HTTPS origin, `realm_id` to the
organization ID and `realm_subdomain` to its subdomain. Use an empty
subdomain for the root organization. Set `session_age` in seconds,
`session_cookie_name` to `__Host-zulip-session`, `csrf_cookie_name` to
`__Host-zulip-csrf`, and `cache_manifest` to `/run/zulip-realm-settings-cache.json`.
Set `session_cache` to `null` to store sessions in PostgreSQL,
`send_login_emails` to `false` for this sign-in mode, and `jwt_key` to
the organization's shared signing key.

Set `ZULIP_NATIVE_ENABLE_API_JWT=1` to also exchange a token for the existing
account's API key at `POST /api/v1/jwt/fetch_api_key`. The endpoint uses the
same realm signing policy and accepts the `token` form field. Pass
`include_profile=true` to include the authenticated account’s profile.

### Stage browser JWT sign-in

Run `./manage.py export_rust_browser_login PATH REALM CACHE_MANIFEST --jwt`
for a canonical HTTPS realm configured with HS256, the Zulip dummy backend,
RabbitMQ and either supported database-backed session engine. Set
`ZULIP_RUST_BROWSER_JWT_POLICY=PATH`, `ZULIP_RUST_AMQP_URL`, and the same
Django signing key and cookie names used for browser email sign-in. Set
`ZULIP_RUST_USER_ACTIVITY_SHARDS` to Django's activity shard count. Use
`browser-jwt-map.conf` and `browser-jwt-routes.conf` for the exported host.

Rust accepts ordinary `POST /accounts/login/jwt/` requests without cookies
for eligible existing users. It verifies the signed email claim, records
the login and activity, creates a Django-readable session and redirects
the browser to the realm. Django handles unsupported claims, account
registration, existing sessions and requests that require sign-in email.
Remove the JWT routing and unset the policy to roll back.

Native browser logout revokes the active session and clears saved Google Meet,
Webex and Zoom credentials from the account. The listener publishes the
credential changes to that user's event queues.

### Enable OpenID Connect browser sign-in in native Compose

Register `https://your-zulip-host/complete/oidc/` as the callback at your
OpenID Connect provider. Include the deployment's public HTTPS port in
the callback when it differs from 443.

Set `ZULIP_NATIVE_BROWSER_OIDC_POLICY` to an owner-only JSON file and run
`zulip-native start`. The policy binds one provider to the active
organization selected for native browser sign-in.

- Set `idp` to the provider name used in the existing Zulip login URL.
- In `provider`, set `issuer`, `client_id` and `client_secret`. Provide
  `provider_ca_pem` when the provider uses a private HTTPS certificate
  authority.
- In `session`, set `origin`, `realm_id`, `realm_subdomain` and
  `session_age`. Use the session cookie names, cache manifest and
  `session_cache` settings from the browser JWT policy above. Set
  `send_login_emails` to `false`.

The browser login page links to `/accounts/login/social/oidc/<idp>`.
The listener discovers the provider over HTTPS and uses its verified ID
token and account email to sign active users into the configured
organization. Set `enable_external_auth_id_auth` in the policy to link an
existing account to the verified OpenID Connect subject on first sign-in.
Later sign-ins follow that subject within the configured provider and issuer.
The listener synchronizes changed delivery addresses, preserves private
profile aliases and leaves conflicting addresses assigned to their owners.
With native public signup enabled, `/register/` offers OpenID Connect
registration for the active root organization. People with verified
provider identities can create their accounts through the normal
registration form. An eligible email or reusable invitation can be used
to register in an organization that requires invitations. Native
registration checks the invitation again when creating the account.

### Use existing authentication devices in native Compose

Set `ZULIP_NATIVE_ENABLE_BROWSER_TWO_FACTOR=1` and run the native installer
or start command with the browser authentication overlay. Native password
and LDAP browser login then verify an enrolled authenticator device or a
backup code. An accepted code and its browser session are recorded in
one PostgreSQL transaction. The same backup code cannot be used for another
sign-in. Use Account settings to enroll an authenticator, replace recovery codes,
or disable two-factor authentication with a valid code.
Phone-based verification uses the Django runtime.

### Enable SAML browser sign-in in native Compose

Add `compose.browser-saml.yaml` to the native browser profile and set
`ZULIP_NATIVE_BROWSER_SAML_POLICY` to an owner-only JSON file. Configure
`idp` as the provider name, `entity_id` as the service provider identifier,
`idp_metadata` as the trusted provider metadata XML, and `email_attribute`
as the name of the assertion attribute containing the user's email. Use
the same `session` fields as the native OpenID Connect policy. Set the
organization's authentication method to SAML.

Register the service provider metadata at `/saml/metadata.xml`.
The provider must support HTTP Redirect authentication requests and use
HTTP POST to return signed assertions to `/complete/saml/`. To sign
requests, set `request_signing.certificate` and `request_signing.private_key`
to the corresponding PEM strings. SAML sign-in uses the verified email
to locate an existing active account in the configured organization.
Set `permanent_id_attribute` to a stable provider attribute, or to
`NameID` for the assertion subject, to enable persistent account links.
Sign-in follows the linked identity when the email address changes and
preserves a private profile alias. Enable native public signup to offer
SAML on the registration page, or use an eligible reusable invitation link
to register in an organization that requires invitations. For an existing
subdomain organization, set `ZULIP_NATIVE_BROWSER_REALM` and configure the
provider callback and policy for that subdomain's HTTPS origin.
Set `full_name_attribute` to use an asserted full name during registration.
When the signed assertion contains one valid name, the registration
page displays that name and carries it into the new account.

### Enable GitHub browser sign-in in native Compose

Register `https://your-zulip-host/complete/github/` as the callback for
your GitHub OAuth app. Include the deployment's public HTTPS port in the
callback when it differs from 443. Enable GitHub authentication for the
organization selected for native browser sign-in.

Set `ZULIP_NATIVE_BROWSER_GITHUB_POLICY` to an owner-only JSON file and run
`zulip-native start`. Use the OpenID Connect policy's `session` settings.
In `provider`, set `client_id`, `client_secret`, `authorization_url`,
`token_url` and `api_origin`. For GitHub.com use
`https://github.com/login/oauth/authorize`,
`https://github.com/login/oauth/access_token` and `https://api.github.com`.
The optional `organization` or `team_id` requires active membership in
that GitHub organization or team. Configure `provider_ca_pem` when the
provider uses a private HTTPS certificate authority.

The listener verifies the browser's authorization state and checks the
email addresses returned by GitHub. Users with multiple matching active
Zulip accounts select the account to sign in to. When native public
signup is enabled, the registration page offers GitHub and lets users
choose which verified email address to use.

### Enable GitLab browser sign-in in native Compose

Register the organization HTTPS callback `/complete/gitlab/` with GitLab
and grant the `read_user` scope. Enable GitLab authentication for the
organization. Set `ZULIP_NATIVE_BROWSER_GITLAB_POLICY` to an owner-only
JSON file and run `zulip-native start`.

Use the same session settings as the GitHub browser policy. The GitLab
provider takes `authorization_url`, `token_url`, `api_origin`, `client_id`,
`client_secret` and an optional `provider_ca_pem`. The Rust listener uses
GitLab's primary account email to sign in to a matching active human account.

When native public signup is enabled, the registration page offers GitLab
and uses the verified primary email for the new account.

### Enable Google browser sign-in in native Compose

When native signup is enabled for a public organization, the registration
page offers Google if the organization enables Google authentication.
The account uses Google's verified email address and does not need a
Zulip password.

Register the organization HTTPS callback `/complete/google/` in Google
Cloud and enable Google authentication for the organization. Set
`ZULIP_NATIVE_BROWSER_GOOGLE_POLICY` to an owner-only JSON file and run
`zulip-native start`.

Use the same session and provider fields as the OpenID Connect policy.
Omit the top-level `idp` field and set the provider issuer to
`https://accounts.google.com`. Sign-in requires a verified Google email
that matches an active human account in the organization.

### Enable LDAP browser sign-in in native Compose

Enable LDAP authentication in the organization and set
`ZULIP_NATIVE_BROWSER_LDAP_POLICY` to a private JSON file before running
`scripts/setup/install --native start`. Select the browser organization's
subdomain in `realm_subdomain`. Use the empty string for the root organization.

Set the directory's `url`, `user_base`, `user_filter`, and `email_attribute`.
Set `username_attribute` to an LDAP attribute such as `uid` to also accept
directory usernames. Use `ldaps://` for direct TLS or `ldap://` for StartTLS. The filter can include
the directory's group or account restrictions. An optional `bind` object accepts
`dn` and `password` for searching the directory. Provide
`certificate_authority_pem` when the directory uses a private certificate
authority.

For existing linked accounts, use `identity_attribute` to select the same
stable LDAP attribute stored in Zulip, or use `dn` for the distinguished name.
Without that setting, native browser login matches active, unlinked accounts
by their directory email address. Eligible users can sign in to the browser,
exchange their directory credentials for an API key, or reauthenticate to
retrieve the API key from an existing browser session. The native root
organization signup flow can provision an account after email confirmation
and verification of the LDAP password. An LDAP-only organization requires
a directory account to finish signup. With Email also enabled, people
outside the directory can still create an account with a local password.
The resulting LDAP account uses the directory credential for future sign-ins.

Set `full_name_attribute` to a directory attribute such as `cn` to use the
directory name during LDAP signup. Use `name_attributes` with `first` and
`last` when the directory stores the name in separate attributes. Run
`scripts/setup/install --native sync-ldap-names` to refresh names for active
human accounts. The command matches the address and configured directory
identifier, records the name change in the audit log and notifies clients.
Set `custom_profile_fields` to map profile field variable names to LDAP
attributes, such as `{"department":"description"}`. Run
`scripts/setup/install --native sync-ldap-profile-fields` to apply supported
values to existing accounts. The command updates clients and sends the user
a private message from the notification bot when values change.

Set `account_status` to `{"attribute":"disabled","format":"boolean"}` when
an LDAP attribute marks disabled users. Boolean values `FALSE` and `NO`
permit directory sign-in. For Active Directory, configure the
`userAccountControl` attribute with format `active_directory` to check the
account-disabled flag. Native LDAP authentication requires a valid enabled
value from the configured attribute. Profile synchronization skips directory
entries with a disabled or invalid account status.

With both `account_status` and `identity_attribute` configured, run
`scripts/setup/install --native sync-ldap-account-status` to activate or
deactivate supported linked accounts from directory status. The directory
lookup follows the stored identity even when the account's email address
differs from the directory. The command checks the link again before
writing and expires signed browser sessions for accounts it deactivates.

Run `scripts/setup/install --native sync-ldap-emails` to update delivery
addresses for active linked accounts from the configured directory email
attribute. The command keeps private profile aliases, applies the latest
LDAP address to the linked account, and publishes email and avatar updates
to the appropriate viewers. An address reserved for a system bot or used
by another account cannot be assigned by directory synchronization.
A verified LDAP sign-in through the browser or password API follows the
stored account identity when a directory address changes and synchronizes
the delivery address. Run the synchronization command to apply directory
changes before the affected accounts sign in.
The first verified LDAP sign-in can link an existing account with the same
delivery address when both the account and directory identity are unlinked.

Set `avatar_attribute` to the LDAP image attribute, for example
`jpegPhoto`, and run `scripts/setup/install --native sync-ldap-avatars`
with local attachment storage enabled. The command updates active
accounts with a new JPEG or PNG, writes both avatar sizes, and publishes
the profile update. Repeated runs keep the version for an unchanged image.

Run `scripts/setup/install --native sync-ldap-groups` to reconcile direct
memberships for active LDAP accounts. Add a `groups` object to the private
LDAP policy with `base`, `filter`, `name_attribute`, `member_attribute`,
and an explicit `names` list. For example, set the base to
`ou=Groups,dc=example,dc=test`, filter to `(objectClass=groupOfUniqueNames)`,
attributes to `cn` and `uniqueMember`, and names to `["Operations"]`.
Use `member` for directories that store member DNs in that attribute.
Set `groups.nested` to `true` to follow parent groups. Intermediate groups
may be outside `names`, which still controls the Zulip groups that change.
Repeated directory entries do not cause repeated updates.
The command creates missing groups managed by organization owners, records
membership changes, and publishes user group events. It skips memberships
that require billing or channel metadata updates.

Other LDAP attributes and lifecycle changes use the existing Django deployment.

The local password settings and recovery routes use the same directory
search to identify managed addresses. Recovery keeps the usual confirmation
response and discards previously issued reset links for those addresses.

### Enable one-time browser sign-in handoff in native Compose

Provide a private policy JSON file in `ZULIP_NATIVE_BROWSER_HANDOFF_POLICY`.
Use the browser JWT policy fields for the HTTPS origin, organization and
session configuration. Set `handoff` to `true` and omit `jwt_key`.

A trusted sign-in service can place a short-lived login value in the native
installation's private Redis database 0. Use the `login_key_` prefix with a
32-character alphanumeric token and a JSON value containing `email`,
`subdomain` and `is_signup` set to `false`. The optional `redirect_to` field
selects a local path. Direct the browser to `/accounts/login/subdomain/TOKEN`.
Rust consumes the token once and issues a browser session for an existing
active account in the configured organization.

### Stage one-time browser sign-in handoff

Run `./manage.py export_rust_browser_login PATH REALM CACHE_MANIFEST --handoff`
for the destination HTTPS organization. Set `ZULIP_RUST_BROWSER_HANDOFF_POLICY=PATH`,
use the signing key, session cookies and RabbitMQ settings from browser JWT
sign-in, and set `ZULIP_RUST_REDIS_URL` to Django's Redis database 0. Enable
`browser-handoff-map.conf` and `browser-handoff-routes.conf` for that host.

Rust accepts ordinary browser GET requests without cookies for existing
accounts. It claims the current one-time Redis value atomically, issues a
Django-readable session, records user activity and redirects to the realm
or a supported local path. Django handles provider-specific session data,
account registration, desktop and mobile OTP flows, and unsupported tokens.
Remove both nginx includes and unset the policy to roll back.

### Stage signup confirmation writes

Build the Python extension with the `python` feature, and set
`ZULIP_RUST_SIGNUP_CONFIRMATION_WRITE=1` in the isolated deployment.
For ordinary email signup, Rust inserts the preregistration and
confirmation rows together in one PostgreSQL statement on Django's
connection. For multiuse invitations, the same statement carries over the
role, default subscriptions, selected channels and groups, and welcome
message. Django validates the form and invitation, generates the key,
delivers the email and creates the account after confirmation. In that
account transaction, Rust links the used request to the new user and
revokes other signup requests for the same email in the organization.
For new organization requests, Rust inserts the pending organization and
the confirmation together, including the selected language and import
option. Django validates the form, sends the email and uses the confirmed
request to create the organization or start an import.
Unset the switch and restart Django to roll back.

### Unpack a Slack export with Rust

Use the database utility to inspect and extract the JSON files from a Slack
ZIP export into a new directory. The extractor preserves UTF-8 names and
publishes the directory after checking and extracting the entire archive.

```sh
zulip-db unpack-slack-export slack-export.zip slack-export
```

Set `ZULIP_RUST_SLACK_ARCHIVE_BIN` to the path to `zulip-db` on the Slack
import worker or the `convert_slack_data` command. The existing importer
reads the extracted directory, then the worker removes it. The importer
uses its Python extractor if the executable cannot open an archive. The
same setting lets Rust read and order the channel and direct-message
records for each day. The importer processes one day at a time and can
read that day through Python if the executable rejects it. With the Rust
Python extension available, the worker also reuses one native text
converter for the workspace's user and channel references. The extension
also groups reaction users across variants of the same Slack emoji and
resolves the parent IDs used to link imported threads. The native worker
plans channel and direct-message recipients and their subscriptions from
the extracted export. It keeps the existing profile mappings and default
channels and merges repeated memberships for the same Zulip account.
The worker also applies the existing Slack activity thresholds directly to
exported message files before generating message history. The profile plan
preserves the primary owner’s reserved ID, case-insensitive address merges,
roles, timezones and account activation while the worker writes the rows.
It assigns custom profile field IDs in export order, keeps phone and Skype
names, and selects paragraph fields when a value exceeds fifty characters.
When thread conversion is enabled, Rust precomputes reply counts and parent
mappings across daily files before the worker renders message links.
It formats supported Slack message blocks, preserving the raw message text
when a rich-text block requires it. It also renders supported attachment
headings, fields, images and timestamps after the body.
The importer selects hosted custom emoji in export order and drops records
whose attachment downloads failed before writing the archive.
The Python extension also prepares each message’s recipient rows and flags
from the current subscribers and activity state. Set `ZULIP_RUST_SLACK_USER_MESSAGES=1`
to use that extension on other supported platforms. The worker assigns row
IDs from the existing import sequence.

The `zulip-db convert-slack-text` command reads one JSON object per line.
Each request provides `text` and may provide `users` and `channels` to
resolve Slack mentions. User entries supply `slack_id`, `id`, `name`, and
`full_name`. Channel entries supply `slack_id` and `name`. Each response
contains converted text, mentioned user IDs, and whether it contains a link.

### Send Slack import API requests through Rust

Build the dedicated Slack transport and set `ZULIP_RUST_SLACK_API_BIN` to
its executable path on the import worker or the `convert_slack_data`
command.

```sh
cargo build --locked --manifest-path rust-backend/Cargo.toml \
    --no-default-features --features slack-api --bin zulip-slack-api
```

The worker passes the API token on standard input. Rust sends the request
to Slack over HTTPS, checks the token’s import scopes, follows pagination
cursors, and honors retry delays
for paginated requests. The importer handles Slack errors and can use the
Python transport when the executable cannot complete a request. Avatars
from the Slack CDN can use the same executable through the worker’s
configured Smokescreen proxy. Avatar requests use the worker’s certificate
bundle and carry no API token. The importer can also stream Slack-hosted
attachments through Smokescreen and publish the downloaded file after the
request succeeds. Custom emoji and workspace icons from the Slack CDN
use the same optional transport and image validation.

### Stage realm import status

Set `ZULIP_RUST_REALM_IMPORT_STATUS_POLICY` to a JSON file that names the
canonical HTTPS origin and the origins used for imported organizations.
Include `staging/nginx/realm-import-status-routes.conf` in the server.
For local storage, set `local_uploads` to the directory that contains
`files`. The listener uses the registration confirmation and the
organization linked to that registration. Set `password_reset_secret_file`
to the existing Django secret file to issue the initial-password link with
its normal reset format. The native password recovery route can consume the
signed link on deployments sharing the configured secret. The account must
be eligible for local email authentication. Without the secret file, the Django
import handler still issues it. Set `support_email` to the same address used
by Django to return invalid Slack email reports from the Rust listener.
Attachment progress without local storage uses the Django handler.
Set `owner_selection` with Django’s `csrf_cookie_name` and `csrf_cookie_age`
to serve the account selection form and the completed import’s login redirect.
The form uses HTTPS and a host-only CSRF cookie with `SameSite=Lax`. Run
`database-admin.sh configure-realm-import-activation` to let Rust issue the
owner registration link when the importer selects **Create new account**.
Set `activation_validity_days` in `owner_selection` to match Django’s
`CONFIRMATION_LINK_DEFAULT_VALIDITY_DAYS` when the deployment overrides
the one-day default. Selecting an existing account uses the Django workflow.

The listener database role needs read access to the confirmation,
content type, preregistration, organization, message, user profile, and
organization audit tables. Grant updates on
`zerver_preregistrationrealm.data_import_metadata` so the listener
can record failed imports and clear obsolete subdomain conflicts.

### Stage anonymous signup confirmation forms

Add `--signup-confirmation` with `--auth-pages` to `export_rust_public_pages`.
Load `signup-confirmation-map.conf` and `signup-confirmation-routes.conf`
with the public page includes for the exported organization. The database
role needs read access to the confirmation, preregistration and content
type tables.

Rust serves anonymous GET and HEAD on `/accounts/do_confirm/<key>` for
current, unused account signup and invitation links on that organization.
It checks the key in PostgreSQL, renders the exported form with the request's
key and a fresh CSRF token, and leaves the confirmation available for
the registration POST. Django handles expired links, query parameters,
organization creation and registration. Remove the confirmation routing to
roll back independently of the other exported pages.

### Stage organization signup completion writes

With `ZULIP_RUST_SIGNUP_CONFIRMATION_WRITE=1` and an extension exporting
`REALM_SIGNUP_COMPLETION_WRITE_API`, Rust links the new organization to its
preregistration and records that the confirmation was used. During account
creation, it attributes the latest creation audit to the initial owner and
links the owner to the preregistration. The writes run at their existing
points in Django's organization and account creation flow.

Custom routers, relevant model hooks and other databases use Django. If a
row is missing, Django applies its existing error handling. Unset the flag
and restart Django to roll back.

### Finish imported owner registration in the native installation

With native email signup enabled, rerun `database-admin.sh configure-runtime public-signup`
to grant the listener access to the import registration. The confirmation
must match the current activation URL, verified email and imported
organization in the pending Slack registration. The native signup creates
the account with the owner role and completes both registration records
in the same transaction.

### Stage signup confirmation lookups

Set `ZULIP_RUST_SIGNUP_CONFIRMATION_READ=1` on Django with the `python`
extension exporting `SIGNUP_CONFIRMATION_READ_API`. Rust looks up ordinary
account registration, invitations, new organization confirmations, reusable
invite links in browser and OAuth signup, and organization creation links on
PostgreSQL. Django loads the record, checks expiration, status, and realm,
and retains responsibility for form handling and any writes. Deployments
with custom database routers use the Django lookup. The switch is independent
of confirmation writes. Unset the flag and restart Django to roll back.

### Stage account discovery lookups

Set `ZULIP_RUST_FIND_ACCOUNT_MATCHES=1` on Django with the `python`
extension exporting `FIND_ACCOUNT_MATCHES_API`. After validation and rate
limiting, `/accounts/find/` uses one PostgreSQL query to find active human
accounts in active organizations for the submitted email addresses.
Django constructs the organization URLs, groups the matches by email,
and sends the existing discovery messages. Browser responses show the
submitted addresses. Both lookups use account ID order to select the
account that supplies the delivery language when the address matches more
than one organization. Custom database routers use the Django query.
Unset the flag and restart Django to roll back.

### Stage registration account list reads

Set `ZULIP_RUST_SIGNUP_ACCOUNT_LIST_READ=1` on Django with the `python`
extension exporting `SIGNUP_ACCOUNT_LIST_READ_API`. Rust reads active human
accounts with the matching email from active organizations in join-date
order. Django builds each avatar using the existing avatar policy and keeps
validation of the selected import account. Tied join dates, model
initialization hooks, custom routers and other databases use the existing
ORM path. Unset the flag and restart Django to roll back.

### Stage account location lookups for login hints

Set `ZULIP_RUST_LOGIN_ACCOUNT_LOCATIONS=1` on Django with the `python`
extension exporting `LOGIN_ACCOUNT_LOCATIONS_API`. When an authentication
backend finds no account in the requested organization and asks for login
hints, Rust reads the matching account IDs and organization IDs from
PostgreSQL. Both paths use one query and return the results in account ID
order. The password form logs those IDs and returns its generic
credentials error. Custom database routers and other databases use
Django. Unset the flag and restart Django to roll back.

### Stage email-change and organization reactivation confirmation lookups

Set `ZULIP_RUST_ACCOUNT_CONFIRMATION_READ=1` on Django with the `python`
extension exporting `SIGNUP_CONFIRMATION_READ_API`. Rust reads confirmation
metadata from PostgreSQL for `/accounts/confirm_new_email/` and `/reactivate/`
and their link-preview routes. Django loads the matched object, checks expiry
and status, marks a submitted link as used, and applies the email or
organization change. Requests with custom database routers, malformed or
ambiguous keys, or several confirmation types use the Django lookup.
Unset the flag and restart Django to roll back. Signup lookups have their own
switch.

### Stage email unsubscribe confirmation lookups

Set `ZULIP_RUST_UNSUBSCRIBE_CONFIRMATION_READ=1` on Django with the `python`
extension exporting `UNSUBSCRIBE_CONFIRMATION_READ_API`. Rust reads metadata
for the requested one-click unsubscribe link on PostgreSQL, including when
the user has other confirmation links. Django loads the user, checks expiry,
updates the email setting or scheduled mail, and renders the response.
Custom routers, confirmation initialization hooks and unsupported keys use
the ORM. Unset the flag and restart Django to roll back.

### Stage scheduled email recipient cleanup

Set `ZULIP_RUST_SCHEDULED_EMAIL_RECIPIENT_CLEAR=1` on Django with the `python`
extension exporting `SCHEDULED_EMAIL_RECIPIENT_CLEAR_API`. The same cleanup
serves welcome and digest email opt-outs and user deactivation. Rust locks
the matching scheduled emails within Django's transaction, removes the
selected recipients, and deletes only emails that have no recipients left.
Custom routers, delete hooks, custom relations and other databases use
Django. Unset the flag and restart Django to roll back.

### Stage email preference and audit writes

Set `ZULIP_RUST_EMAIL_PREFERENCE_WRITE=1` on Django with the `python`
extension exporting `EMAIL_PREFERENCE_WRITE_API`. For a single user, Rust
writes the digest, login, marketing or missed-message email preference and
the corresponding audit row in the same PostgreSQL transaction. Django
validates the change, prepares the audit data, handles digest queue cleanup,
and runs cache invalidation and user events after commit. Updates for
multiple users, custom database routers, audit initialization hooks and
other databases use Django. Unset the flag and restart Django to roll back.

### Stage initial account membership and audit writes

Set `ZULIP_RUST_ACCOUNT_CREATION_WRITE=1` on Django with the `python`
extension exporting `ACCOUNT_CREATION_WRITE_API`. The shared account
creation action uses Rust to insert initial system-group memberships and
the account and membership audit entries in the existing PostgreSQL
transaction. This applies to signup and SCIM provisioning. Django sets
the profile defaults, computes role counts with the new memberships,
and applies billing, subscriptions, email and notification policy.

Save signal handlers and mismatched database routing use Django. Unset
the switch and restart Django to roll back.

### Stage signup invitation group membership writes

With `ZULIP_RUST_ACCOUNT_CREATION_WRITE=1` and an extension exporting
`SIGNUP_GROUP_MEMBERSHIP_WRITE_API`, Rust also inserts membership rows
for named groups assigned by a signup invitation. It then writes the
matching audit records using the timestamp Django passes to its billing
code. Django resolves the invitation groups, checks channel visibility
before and after the write, and handles billing and events.

System groups in invitation batches, custom database routers, model
initialization hooks and other databases use the existing Django path.
Unset the flag and restart Django to roll back.

### Stage initial account profile inserts

Set `ZULIP_RUST_ACCOUNT_PROFILE_INSERT=1` on Django with the `python`
extension exporting `ACCOUNT_PROFILE_INSERT_API`. Rust inserts the prepared
profile for new human accounts using organization defaults or importing
settings from an existing account. Django prepares field values, validates
the source account, handles email visibility, runs cache and password
callbacks, and copies avatars. Existing profiles, bots, custom pre-save
hooks and other databases use the Django save path. Unset the flag and
restart Django to roll back.

### Stage signup onboarding step copies

Set `ZULIP_RUST_SIGNUP_ONBOARDING_COPY=1` on Django with the `python`
extension exporting `SIGNUP_ONBOARDING_COPY_API`. When copying settings,
Rust inserts the source account's onboarding steps for the target in one
PostgreSQL statement and preserves their timestamps, uniqueness behavior
and the surrounding transaction. Custom routers, model initialization hooks
and other databases use Django. Unset the flag and restart Django to roll back.

### Stage signup message history writes

Set `ZULIP_RUST_SIGNUP_HISTORY_WRITE=1` on Django with the `python`
extension exporting `SIGNUP_HISTORY_WRITE_API`. Django passes the channel
recipients whose history the account can access. One PostgreSQL statement
selects the most recent messages in those channels, adds the organization's
tracked onboarding messages, and inserts the missing history rows with
their historical, read and starred flags in the existing signup transaction.
It preserves the flags on already delivered recent messages and counts
only newly added rows when deciding which recent messages to leave unread.

Duplicate onboarding tracking rows, custom routers, model initialization
hooks and calls outside a PostgreSQL transaction use Django. Unset the flag
and restart Django to roll back.

### Stage signup welcome message writes

Set `ZULIP_RUST_SIGNUP_WELCOME_WRITE=1` on Django with the `python`
extension exporting `SIGNUP_WELCOME_WRITE_API`. Django sends the welcome
messages as usual and passes their IDs to Rust. Rust stars the new user's
message rows and records that the visibility policy banner was seen. A
banner record copied from an existing account keeps its original timestamp.
The banner insert uses the existing savepoint behavior for integrity errors.

Custom routers, onboarding model hooks and calls outside a PostgreSQL
transaction use Django. Unset the flag and restart Django to roll back.

### Stage signup channel subscription writes

Set `ZULIP_RUST_SIGNUP_SUBSCRIPTION_WRITE=1` on Django with the `python`
extension exporting `SIGNUP_SUBSCRIPTION_WRITE_API`. For newly added
channel subscriptions during account creation, Rust inserts the prepared
subscriptions and their audit records in the same PostgreSQL transaction.
It reads the system-wide latest message ID when recording the audit rows.
Django chooses the channels, colors and notification settings and updates
subscriber counts and peer events.

Batches that reactivate existing subscriptions, custom routers, audit model
initialization hooks and other databases use Django. Unset the flag and
restart Django to roll back.

### Stage redirects for signed-in browsers

On an isolated staging organization using `EmailAuthBackend` with
`TWO_FACTOR_AUTHENTICATION_ENABLED=False`, set
`ZULIP_RUST_BROWSER_REDIRECT_ORIGIN_WITHOUT_2FA` to the canonical HTTPS
organization origin and `ZULIP_RUST_BROWSER_REDIRECT_REALM` to its subdomain.
Configure `ZULIP_RUST_DATABASE_URL`, `ZULIP_RUST_DJANGO_SECRET_KEY_FILE`,
`ZULIP_RUST_SESSION_COOKIE_NAME` and `ZULIP_RUST_CSRF_COOKIE_NAME` as for
browser logout.

Include `browser-redirect-map.conf` and `browser-redirect-routes.conf` in
nginx and set the matching organization host in the map. Rust handles
GET and HEAD on `/login/`, `/accounts/login/` and `/desktop_home/` for an active
human user with a matching read-only session lookup. The sign-in page
redirect supports an omitted or empty `next`, simple local paths, query
strings and app fragments. Django handles other values, unauthenticated
requests and localized path prefixes outside the opt-in below.

Remove the two nginx includes to roll back or before enabling 2FA or
changing the organization's authentication configuration.

### Stage localized browser redirects

With browser redirects configured, set `ZULIP_RUST_BROWSER_REDIRECT_LANGUAGES`
to a comma-separated list of exact codes from the deployment's Django
`LANGUAGES`, such as `fr,pt-br`. Include `localized-browser-redirect-map.conf`
and `localized-browser-redirect-routes.conf` alongside the browser redirect
includes. Set the same host and language codes in the nginx files.

Rust selects the response language from the URL prefix. It handles the
signed-in redirects for the same three paths and preserves the prefix in
the anonymous desktop `next` value when that pilot is enabled. Requests
with prefixes outside the configured list or unsupported session or
query data use Django. Remove both localized includes to roll back.

### Stage the active organization deactivation notice redirect

With browser redirects configured on an isolated staging organization, set
`ZULIP_RUST_DEACTIVATION_NOTICE_LOGIN_PATH` to Django's `reverse("login_page")`
for the unprefixed notice. The listener accepts `/login/`, `/accounts/login/`
or `/devlogin/`. Load `deactivation-notice-map.conf` and
`deactivation-notice-routes.conf` alongside the browser redirect includes.
Set the same HTTPS host in the map.

Anonymous GET and HEAD requests on `/accounts/deactivated/` read the current
organization status and redirect to the login path when it is active.
Django handles the deactivated organization page and credentialed requests.
Remove the two notice includes to roll back this route.

#### Stage localized deactivation notice redirects

With the deactivation notice redirect enabled, set
`ZULIP_RUST_BROWSER_REDIRECT_LANGUAGES` to the exact Django language codes
to serve, such as `fr,pt-br`. Load
`localized-deactivation-notice-map.conf` and
`localized-deactivation-notice-routes.conf` with the same HTTPS host and
language codes. Rust uses the URL prefix for the response language and
returns the same unprefixed login destination as Django.

Remove the two localized notice includes to return these routes to Django
while keeping the unprefixed notice and other browser redirects enabled.
To compare the listener with Django, point `ZULIP_RUST_HTTP_BIN` at a
local `zulip-http` build and run
`tools/test-backend --include-transaction-tests zerver.tests.test_rust_deactivation_notice`.

### Stage anonymous desktop sign-in

With browser redirects configured, set
`ZULIP_RUST_ANONYMOUS_DESKTOP_LOGIN_PATH` to Django's local
`HOME_NOT_LOGGED_IN` path. Rust redirects anonymous GET and HEAD requests
on `/desktop_home/` to that path with the original target in `next`.
It checks the organization's current status and uses the same nginx
includes. Cookie-bearing requests still use the signed session lookup
or Django. Unset the switch and restart the listener to roll back the
anonymous route.

### Stage cached session encoding

Set `ZULIP_RUST_SESSION_ENCODING=1` on Django with the `python` extension
exporting `SESSION_ENCODING_API`. When `zerver.lib.safe_session_cached_db`
uses Django's JSON session serializer, Rust compresses and signs the
serialized session payload. Django controls authentication, session key
creation and rotation, settings, and the cache. It reads both formats
using its existing signer and key fallbacks.

Unset the flag and restart Django to roll back. Django can read sessions
written while the flag was enabled.

### Stage cached session persistence

Set `ZULIP_RUST_SESSION_PERSISTENCE=1` on Django with the `python`
extension exporting `SESSION_PERSISTENCE_API`. The cached database session
engine writes new and updated sessions to PostgreSQL using Rust on the
default Django connection. Django chooses and rotates keys and updates
the cache after the write commits. A deleted session cannot be restored by
an update.

Also set `ZULIP_RUST_SESSION_ASYNC_PERSISTENCE=1` to write asynchronous
sessions through the same Rust persistence operation. Django prepares
the session data and expiry, sends the write to its thread-sensitive
executor, and updates the cache with its async API after a successful
write. Asynchronous writes inside an existing transaction use the Django
model save. Custom stores, save signal handlers and other databases use
Django's implementation.

Use the persistence and encoding switches independently. Unset the
persistence switch and restart Django to roll back.

### Stage cached session key reservation

Set `ZULIP_RUST_SESSION_KEY_RESERVATION=1` together with
`ZULIP_RUST_SESSION_PERSISTENCE=1`. For synchronous creation and rotation,
Django generates candidates and checks the session cache. The existing
Rust persistence insert reserves each candidate in PostgreSQL and a key
collision retries with a fresh candidate. This saves the separate database
existence check. Rotation continues to write the replacement before deleting
the old session. With `ZULIP_RUST_SESSION_ASYNC_PERSISTENCE=1`, asynchronous
creation and rotation also use the Rust insert to reserve the key. The
async path checks for occupied keys with Django's async cache API and uses
Django's reservation path inside an existing database transaction.

Custom stores, routers and save hooks use Django's reservation path. Unset
the reservation switch and restart Django to roll back while retaining the
other session switches.

### Stage cached session decoding

Set `ZULIP_RUST_SESSION_DECODING=1` on Django with the `python` extension
exporting `SESSION_DECODING_API`. Rust verifies the current signature
and extracts the ordinary cached database session payload. Django uses
its JSON serializer, checks database expiry, and manages the cache.
Sessions signed with an older key, custom serializers and malformed
envelopes retain Django's fallback-key and logging behavior. The decoding
switch works independently of encoding and persistence. Unset it and
restart Django to roll back.

### Stage cached session database reads

Set `ZULIP_RUST_SESSION_DATABASE_READ=1` on Django with the `python`
extension exporting `SESSION_DATABASE_READ_API`. On a synchronous cache
miss, Rust looks up the session on the default PostgreSQL connection and
returns a row only when its expiry is later than Django's current time.
Django reconstructs the session row, decodes its contents and fills the
cache for the remaining lifetime. Missing and expired rows reset the
session key. To use the same Rust lookup for asynchronous cache misses,
also set `ZULIP_RUST_SESSION_ASYNC_DATABASE_READ=1`. The asynchronous
engine keeps Django's cache APIs and runs the database lookup on Django's
thread-sensitive executor. Custom stores, routers, model initialization
hooks and other databases use Django's lookup. Unset the relevant switch
and restart Django to roll back.

### Stage cached session database deletion

Set `ZULIP_RUST_SESSION_DATABASE_DELETE=1` on Django with the `python`
extension exporting `SESSION_DATABASE_DELETE_API`. On synchronous
logout, session rotation and other single-session invalidations, Rust
deletes the row by key from the default PostgreSQL connection. Django
then invalidates the corresponding cache entry, including when the row
was already absent. A database error leaves the cache entry untouched.
Also set `ZULIP_RUST_SESSION_ASYNC_DATABASE_DELETE=1` to use the same Rust
delete for asynchronous logout and rotation. The delete runs on Django's
thread-sensitive executor and the cache entry is cleared with Django's
async cache API after the database operation succeeds.

Custom stores, routers, model hooks and deletes that need Django's cascade
or signal handling use the existing implementation. Asynchronous deletes
inside a database transaction also use Django. Unset the relevant switch
and restart Django to roll back.

### Stage session revocation scans

Set `ZULIP_RUST_SESSION_REVOCATION_SCAN=1` on Django with the `python`
extension exporting `SESSION_REVOCATION_SCAN_API`. Revoking sessions for
a user, an organization or deactivated accounts reads only session keys
and stored session data in batches from PostgreSQL. Revoking all sessions
reads only keys. Django decodes and matches sessions and uses its existing
per-session database deletion and cache invalidation path. The scan
honors Django's setting for server-side cursors.

With `SESSION_REVOCATION_ACCOUNT_STATUS_API`, the same switch batches
account lookups for deactivated-session cleanup in groups of up to 2,000
sessions. It reuses Django's cached profiles and reads only the combined
account and organization deactivation status for cache misses. Missing
profiles use Django's lookup and retain its error behavior. User or
organization model initialization hooks use Django's account lookup.

With `SESSION_REVOCATION_REALM_MEMBERS_API`, Rust can also read the
organization's membership before revoking its sessions. It collects
all account IDs, including inactive accounts, in one PostgreSQL query
before Django scans and deletes the matching session keys. Older
extensions and custom database routers use the ORM membership lookup.

Custom session stores, routers, session initialization hooks and other
databases use the Django iterator. Unset the switch and restart Django
to roll back. The single-session delete switch remains independent.

### Clear expired sessions on a native deployment

Run `PGDATABASE=zulip zulip-db clear-expired-sessions` with the deployment's
PostgreSQL connection settings. The command deletes sessions whose expiry
is earlier than the current database time.

### Stage expired session cleanup

Set `ZULIP_RUST_SESSION_EXPIRED_CLEANUP=1` on Django with the `python`
extension exporting `SESSION_EXPIRED_CLEANUP_API`. The existing
`clearsessions` command and the async cleanup method delete PostgreSQL
rows with an expiry strictly earlier than the current time. They leave
the session cache alone, as Django does. Custom stores, routers and
models that require cascades or delete signals use Django's cleanup.
Unset the switch and restart Django to roll back.

### Stage delivery email writes

Set `ZULIP_RUST_USER_EMAIL_WRITE=1` on Django with the `python` extension
exporting `USER_EMAIL_WRITE_API`. The shared delivery email action used by
SCIM and email confirmation can update the email columns and record the
change in the audit log with Rust in the current PostgreSQL transaction.
Django validates the change, invalidates the user cache and schedules the
same profile notifications. Custom save hooks and other databases use
the Django write path. Unset the flag and restart Django to roll back.

### Stage role membership and audit writes

Set `ZULIP_RUST_ROLE_MEMBERSHIP_WRITE=1` on Django with the `python`
extension exporting `ROLE_MEMBERSHIP_WRITE_API`. The role change action
used by SCIM writes the new role group membership and the ordered removal
and addition audit entries with Rust on the existing PostgreSQL
transaction. Django controls authorization, removal of the old membership,
full-member status, counts, billing and notifications. Custom membership
save hooks and other database configurations use the Django writes.
Unset the flag and restart Django to roll back.

### Stage terms-of-service consent writes

Set `ZULIP_RUST_USER_TERMS_WRITE=1` on Django with the `python` extension
exporting `USER_TERMS_WRITE_API`. The terms action writes the accepted
version and the audit entry with Rust in the current PostgreSQL transaction.
Django validates the signed-in browser request and runs the existing user
cache invalidation. Custom pre-save hooks and other database configurations
use the Django write path. Unset the flag and restart Django to roll back.

### Stage first-login profile and audit writes

Set `ZULIP_RUST_FIRST_LOGIN_PROFILE_WRITE=1` on Django with the `python`
extension exporting `FIRST_LOGIN_PROFILE_WRITE_API`. When a user accepts
the terms, Rust can clear the imported-account marker and record the
first-login join date, along with each action's audit row. Django still
validates the form, runs the profile save callbacks, and sends the existing
events after each action commits. Custom routers, profile pre-save hooks,
audit model hooks and other databases use Django. Unset the flag and
restart Django to roll back.

### Stage realm defaults for authentication pages

Set `ZULIP_RUST_AUTH_PAGE_USER_DEFAULTS_READ=1` on Django with the `python`
extension exporting `AUTH_PAGE_USER_DEFAULTS_READ_API`. Rust reads the
organization's email visibility default for registration and first-login
forms, and the default emoji set for the sign-in page, using PostgreSQL.
Django renders the pages and handles missing defaults, model initialization
hooks, custom routers and other databases. Unset the flag and restart
Django to roll back.

### Stage registration stream group reads

Set `ZULIP_RUST_SIGNUP_STREAM_GROUP_READ=1` on Django with the `python`
extension exporting `SIGNUP_STREAM_GROUP_READ_API`. Django selects the
organization's default stream groups in the existing order, and Rust reads
their channel names in one PostgreSQL query. The registration form shows the
channels in name order regardless of the switch. Django still validates
submitted groups and assigns subscriptions. Custom routers, model
initialization hooks and other databases use the ORM. Unset the flag and
restart Django to roll back.

### Stage anonymous login and registration pages

Add `--auth-pages` when running `export_rust_public_pages` for the HTTPS
organization and load the result with `ZULIP_RUST_PUBLIC_PAGES_SNAPSHOT`.
The export requires Django's secure, host-only CSRF cookie and a deployment
with two-factor authentication disabled. Use the `public-pages`,
`auth-pages` and `browser-redirect` nginx includes for routing and set
their maps to the organization host. The browser redirect listener can
share these routes for users with signed-in sessions.

Rust serves anonymous `GET` and `HEAD` requests for `/login/`,
`/accounts/login/`, `/register/` and `/accounts/home/`. It checks the current
organization revision and issues a fresh CSRF cookie and matching form
token. The snapshot contains only the form markup and token placeholders.
Django handles form submissions and requests with cookies, query strings
or language and browser variants outside the snapshot. Export again and
restart the listener after organization or deployment settings change.
Remove the `auth-pages` nginx includes, omit `--auth-pages` and re-export
to roll back.

### Stage localized anonymous login and registration pages

Add `--localized-login-and-signup` alongside `--auth-pages` when exporting
the organization snapshot. Rust uses the URL prefix to select an exported
variant of `/login/`, `/accounts/login/`, `/register/` or `/accounts/home/`.
It checks the current organization revision and issues a CSRF cookie and
matching form tokens for anonymous GET and HEAD requests.

Use the localized browser redirect includes for login and the
`localized-signup-pages` includes for registration. Set the maps to the
snapshot's HTTPS organization origin. When the browser redirect listener
shares the login routes, it still handles signed-in redirects. Django
processes submissions and handles requests outside the supported variants.
To roll back the forms, omit `--localized-login-and-signup`, export again
and restart the listener. Remove the localized signup includes.

On a provisioned Zulip development checkout, compare the rendered forms and
verify the Rust-issued tokens with Django's CSRF middleware.

```sh
ZULIP_RUST_HTTP_BIN="$PWD/rust-backend/target/debug/zulip-http" \
    ./tools/test-backend zerver.tests.test_urls.PublicURLTest.test_rust_localized_login_and_signup_pages
```

### Stage anonymous organization creation forms

On an HTTPS deployment with open organization creation and password login,
add `--organization-creation` to `export_rust_public_pages` alongside
`--auth-pages`. The snapshot includes `/new/` and, when the demo deadline
is configured, `/new/demo/`. Both forms are exported with and without
the prefixes for the selected languages.

Load the snapshot with `ZULIP_RUST_PUBLIC_PAGES_SNAPSHOT` and include
`creation-pages-map.conf` and `creation-pages-routes.conf` alongside the
public pages includes. Match the HTTPS organization host and language codes
in nginx. The listener serves anonymous GET and HEAD requests with an
exact `Accept-Language` for an exported variant. On a prefixed URL the
header must match the prefix, because Django uses the header to set the
new organization's initial language.

Rust checks the organization's revision and the root organization's
availability state, and issues a fresh CSRF cookie and matching form token.
Django handles submissions, CAPTCHA validation, email confirmation, and
other request variants. Re-export and restart the listener when the
organization or deployment settings change. Remove both nginx includes
to return these forms to Django.

To compare the rendered forms and exercise Django's CSRF middleware, set
`ZULIP_RUST_HTTP_BIN` to a local listener build and run
`tools/test-backend --include-transaction-tests zerver.tests.test_rust_creation_pages`.

### Stage anonymous account recovery pages

The same export and nginx includes cover the anonymous password reset
form at `/accounts/password/reset/`, account discovery at `/accounts/find/`,
the organization selector at `/accounts/go/`, and both password reset
status pages. Rust issues CSRF cookies for the forms. Django processes
submissions, sends recovery emails and validates password reset links.

### Stage localized anonymous account recovery pages

Add `--localized-recovery` alongside `--auth-pages` when exporting the
snapshot. The exporter includes the three recovery forms and both status
pages with a URL prefix for each selected language.

Enable `localized-recovery-map.conf` and `localized-recovery-routes.conf`
alongside the public pages includes. Use the snapshot's organization host
in the map. Rust serves anonymous GET and HEAD requests, uses the URL
language, and checks the current organization revision. It issues Django-compatible
CSRF cookies and form tokens for the forms. Django handles form submissions,
password reset links, and requests outside the snapshot. Remove the two
localized recovery includes to roll back.

On a provisioned Zulip development checkout, compare the pages and verify
the Rust-issued form tokens with Django's CSRF middleware.

```sh
ZULIP_RUST_HTTP_BIN="$PWD/rust-backend/target/debug/zulip-http" \
    ./tools/test-backend zerver.tests.test_urls.PublicURLTest.test_rust_localized_account_recovery_pages
```

### Stage root-domain password reset redirects

Set `ZULIP_RUST_ROOT_PASSWORD_RESET_ORIGINS` to the canonical HTTPS root
origin or a comma-separated list including its aliases. Use hosts for
which Django has `ROOT_DOMAIN_LANDING_PAGE=True` and resolves the password
reset route to its organization-selector redirect. Load
`root-password-reset-map.conf` and `root-password-reset-routes.conf` in
those staging vhosts and match the hostnames in the map.

Rust redirects anonymous `GET` and `HEAD` on the unprefixed
`/accounts/password/reset/` path to the organization selector, discarding
the incoming query string. Django handles form submissions, confirmation
links and requests outside the configured origins.
Remove the two nginx includes to roll back.

### Stage localized root-domain password reset redirects

With the root-domain redirect configured, set
`ZULIP_RUST_ROOT_PASSWORD_RESET_LANGUAGES` to a comma-separated list of exact
Django language codes such as `fr,pt-br`. Enable
`localized-root-password-reset-map.conf` and
`localized-root-password-reset-routes.conf` in the same root vhosts. Match
the configured hosts and language codes in the includes.

The prefixed URL determines the response language. Rust uses the same fixed
organization selector destination as the unprefixed Django redirect and
discards the incoming query. Remove the two localized includes to roll
back the prefixed paths independently.

### Stage password reset token issuance

Set `ZULIP_RUST_PASSWORD_RESET_TOKEN=1` on Django with the `python`
extension exporting `PASSWORD_RESET_TOKEN_API`. The password reset form
uses Rust to produce the standard Django token from the timestamp, user
state and signing configuration prepared by Django. The existing Django
confirmation view verifies issued links, including existing expiry and
secret rotation handling. Other algorithms and settings use Django's
signer. Unset the flag and restart Django to roll back.

### Stage account lookups for password reset emails

Set `ZULIP_RUST_PASSWORD_RESET_ACCOUNT_LOOKUP=1` on Django with the
`python` extension exporting `PASSWORD_RESET_ACCOUNT_LOOKUP_API`.
When the requested organization has no active account for the address,
Rust reads the organization subdomains for its active accounts across
the server in one PostgreSQL query. Django constructs the URLs using
the deployment's host settings and sends the existing recovery email.
Both paths order the results by user ID. Custom database routers and
other databases use Django. Unset the flag and restart Django to roll back.

### Stage the organization selector lookup

Set `ZULIP_RUST_REALM_REDIRECT_LOOKUP=1` on Django with the `python`
extension exporting `REALM_REDIRECT_LOOKUP_API`.
When submitting `/accounts/go/`, Rust checks the validated subdomain
against PostgreSQL. Django keeps form validation, CSRF, the organization
host configuration, and the redirect with its encoded `next` parameter.
The same lookup resolves the destination when visiting the login page on
the social authentication subdomain and when an authenticated Zoom, Webex
or Google Meet callback needs to return to a different organization host.
Django reads the session, validates callback parameters and preserves the
original callback path and query.
Custom database routers, model initialization hooks and other databases
use Django. Both paths use one lookup for the form and redirect. Unset the
flag and restart Django to roll back.

#### Stage native organization selector submissions

On an isolated HTTPS deployment with Django's standard cookie-based CSRF
middleware, point `ZULIP_RUST_REALM_SELECTOR_CONFIG` at a JSON file:

```json
{
    "origin": "https://zulip.testserver",
    "login_path": "/login/",
    "csrf_cookie_name": "csrftoken",
    "realm_origins": {
        "lear": "https://lear.testserver",
        "zephyr": "https://accounts.example.test"
    },
    "languages": ["fr", "pt-br"]
}
```

Set `login_path` to Django's `HOME_NOT_LOGGED_IN`. List only organization
origins resolved by Django on this deployment, including custom hosts.
Update the configuration and restart the listener when those settings
change. The optional languages must match exact Django language codes.
Load `realm-selector-map.conf` and `realm-selector-routes.conf` with the
same request host and languages.

Rust redirects valid URL-encoded POSTs for organizations listed in the
configuration and present in PostgreSQL. It verifies the CSRF cookie and
form token and preserves Django's encoding and order of precedence for
`next`. Use Django's default form field limit. Requests with other
cookies, invalid submissions and requests for unlisted organizations
use Django. Existing GET and HEAD routes for the form are compatible
with these includes.

Remove both nginx includes to send all submissions back to Django. To
replay approved and declined requests with the listener and real Django
CSRF middleware, set `ZULIP_RUST_HTTP_BIN` to a local build and run
`tools/test-backend --include-transaction-tests zerver.tests.test_rust_realm_selector`.

### Stage signup email domain checks

Set `ZULIP_RUST_SIGNUP_EMAIL_DOMAINS=1` on Django with the `python`
extension exporting `SIGNUP_EMAIL_DOMAINS_API`. For an organization that
restricts signup domains, Rust reads the organization's current rules and
checks allowed domains and subdomains. A prepared validator uses one read
even when checking several addresses. Django parses the email address,
applies the plus-address rule and handles disposable email checks.
Custom routers and other databases use Django. Unset the flag and restart
Django to roll back.

### Stage invitation preregistration writes

Set `ZULIP_RUST_INVITATION_PREREGISTRATION_WRITE=1` on Django with the
`python` extension exporting `INVITATION_PREREGISTRATION_WRITE_API`.
Rust inserts the invitation's preregistration row, channels and groups in
one PostgreSQL statement within Django's invitation transaction. Django
validates recipients and permissions, creates the confirmation and runs
the existing email and notification flow. Custom routers, model save hooks
and relationship hooks use Django. Unset the flag and restart Django to roll back.

### Stage invitation revocation writes in Django

Set `ZULIP_RUST_INVITATION_REVOCATION_WRITE=1` on Django with the `python`
extension exporting `INVITATION_REVOCATION_WRITE_API`. Rust updates revoked
status and inserts the audit records for email and multi-use invitations
in the existing Django transaction. Django still looks up the confirmation,
clears pending reminders and schedules the invitations-changed event.
Custom routers, model hooks and other databases use Django. Unset the flag
and restart Django to roll back.

### Stage invitation reminder cleanup

Set `ZULIP_RUST_INVITATION_REMINDER_CLEAR=1` on Django with the `python`
extension exporting `INVITATION_REMINDER_CLEAR_API`. Rust clears pending
invitation reminders and their recipient rows on the existing Django
connection. It locks matching reminders before deleting them and their
recipient rows. The lookup is by address
across organizations and matches only the invitation reminder type.
Custom routers, delete hooks, custom relations and other databases use
Django. Unset the flag and restart Django to roll back.

### Stage multi-use invitation writes

Set `ZULIP_RUST_MULTIUSE_INVITATION_WRITE=1` on Django with the `python`
extension exporting `MULTIUSE_INVITATION_WRITE_API`. Rust inserts the
multi-use invitation and its channel and group relationships together
within Django's transaction. Django creates the confirmation link and
schedules the invitations-changed event. Model save hooks, relationship
hooks, custom routers and other databases use Django. Unset the flag and
restart Django to roll back.

### Stage invitation confirmation writes

Set `ZULIP_RUST_INVITATION_CONFIRMATION_WRITE=1` on Django with the `python`
extension exporting `INVITATION_CONFIRMATION_WRITE_API`. Rust inserts the
confirmation row for ordinary invitations and multi-use links on Django's
existing PostgreSQL connection. Django prepares the key and timestamps and
returns the saved confirmation object to the existing email and link flows.
Custom routers, confirmation model hooks and other databases use Django.
Unset the flag and restart Django to roll back.

### Stage invitation notification audience reads

Set `ZULIP_RUST_INVITATION_AUDIENCE_READ=1` on Django with the `python`
extension exporting `INVITATION_AUDIENCE_READ_API`. Rust reads the IDs of
the organization's active owners and administrators, including bots.
Django appends the referrer when needed and sends the event after commit.
Custom routers, model initialization hooks and other databases use Django.
Unset the flag and restart Django to roll back.

### Stage invitation expiry on user deactivation

Set `ZULIP_RUST_DEACTIVATED_USER_INVITATION_EXPIRY=1` on Django with the
`python` extension exporting `DEACTIVATED_USER_INVITATION_EXPIRY_API`.
Django selects the valid email and reusable invitation confirmations and
sets their expiry time. Rust writes that timestamp for the selected IDs
inside the deactivation transaction. Django sends the invitation change
event after commit when the selection is nonempty.
Custom routers, other databases and calls outside a transaction use Django.
Unset the flag and restart Django to roll back.

### Stage reusable invitation list reads in Django

Set `ZULIP_RUST_MULTIUSE_INVITATION_LIST_READ=1` on Django with the `python`
extension exporting `MULTIUSE_INVITATION_LIST_READ_API`. Django selects the
reusable invitation confirmations the viewer can manage in their existing
order. Rust loads the inviter ID, invited role and status in one query.
Django builds the links using the existing confirmation URLs. Custom routers,
model initialization hooks and other databases use the existing ORM path.
Unset the flag and restart Django to roll back.

### Stage email invitation list reads in Django

Set `ZULIP_RUST_EMAIL_INVITATION_LIST_READ=1` on Django with the `python`
extension exporting `EMAIL_INVITATION_LIST_READ_API`. Django selects the
email invitations in their existing order. Rust reads the expiry dates for
the selected invitations with an existing inviter and exactly one confirmation.
Rows with missing or duplicate confirmations use Django's per-invitation
lookups. Custom routers, model initialization hooks and other databases also
use the ORM. Unset the flag and restart Django to roll back.

### Stage invitation send counts

Set `ZULIP_RUST_INVITE_COUNT_WRITE=1` on Django with the `python` extension
exporting `INVITE_COUNT_WRITE_API`. Rust increments the analytics count for
an initial send or resend on the existing Django transaction. Django
checks the invitation limit and supplies the same UTC day boundary. The
confirmation expiry and reminder scheduling use the existing behavior.
Unset the flag and restart Django to roll back.

### Stage invitation count reads

Set `ZULIP_RUST_INVITE_COUNT_READ=1` on Django with the `python` extension
exporting `INVITE_COUNT_READ_API`. Rust reads the recent invitation totals
for one organization and the shared totals for newly created organizations
from the analytics table on the existing Django connection. Django keeps
the time windows, daily limits, anti-spam heuristics and error responses.
Custom routers and other databases use Django. Unset the flag and restart
Django to roll back.

### Stage existing email lookups during signup

Set `ZULIP_RUST_EXISTING_EMAIL_READ=1` on Django with the `python`
extension exporting `EXISTING_EMAIL_READ_API`. For a single email, Rust
reads the existing account state within the target organization using
PostgreSQL's case-insensitive lookup. With `EXISTING_EMAIL_BATCH_READ_API`,
the same switch also enables one query with an array parameter for a group
of addresses, including group invitations. Django applies the reserved bot
and mirror account rules and produces the existing validation results.
Empty lists, custom routers, model initialization hooks and other databases
use Django. Unset the flag and restart Django to roll back.

### Stage audit reads for the deactivation notice

Set `ZULIP_RUST_DEACTIVATION_NOTICE_READ=1` on Django with the
`python` extension exporting `DEACTIVATION_NOTICE_READ_API`. On the
deactivation page, Rust checks the current organization's audit log
for a scrub event. Django decides when to show the notice and renders
the message and any configured redirect. Custom database routers and
other databases use Django. Unset the flag and restart Django to roll back.

### Stage the SCIM group DELETE response

Use the [SCIM reads policy](#stage-individual-scim-reads) and its nginx
includes. Rust checks the token and current organization before returning
Django's SCIM responses for empty `DELETE /scim/v2/Groups/{id}` requests.
It returns 501 for ordinary active groups, 400 for system groups and
404 for absent, deactivated or foreign groups. Requests with a body,
cookies or a query string go through Django. No group changes are made.

### Stage browser CSP reports

Set `ZULIP_RUST_CSP_REPORT_ORIGIN` to the canonical HTTPS origin and
enable `csp-report-map.conf` and `csp-report-routes.conf` in staging nginx.
Rust accepts ordinary anonymous JSON `POST` requests at
`/report/csp_violations`, logs the existing fields with the 200-character
limit and replaces non-printable characters before logging. It delegates
unrecognized or oversized reports to Django. Remove both includes and
unset the switch to roll back.

The native Compose HTTPS gateway accepts these reports at the deployment's
configured browser origin. Rust applies the same field limits and logs the
reports to the listener log.

### Stage Sentry envelope rewriting

Set `ZULIP_RUST_SENTRY_ENVELOPE=1` on Django with the `python` extension
exporting `SENTRY_ENVELOPE_API`. The configured `/error_tracing` view
validates the envelope destination and uses Rust to rewrite the client IP
on bounded newline-delimited event and transaction items. Django uses the
existing outgoing session and circuit breaker. Envelopes with explicit
item lengths or unsupported payloads use the Django rewriter. Unset the
flag and restart Django to roll back.

### Stage the deployment readiness route

Set `ZULIP_RUST_HEALTH_ORIGIN` to the canonical HTTPS origin and
`ZULIP_RUST_HEALTH_DATABASE_URL` to the deployment's local PostgreSQL DSN.
Use the Django Redis database 0 URL in `ZULIP_RUST_REDIS_URL` and the
loopback Memcached address in `ZULIP_RUST_HEALTH_MEMCACHED_ADDRESS`.
Set `ZULIP_RUST_HEALTH_AMQP_URL` when Django uses RabbitMQ and
`ZULIP_RUST_HEALTH_CACHE_PREFIX` when the deployment prefixes its cache
keys. Put the matching HTTPS host in `readiness-map.conf` and include it
with `readiness-routes.conf`.

Rust handles anonymous `GET` and `HEAD` at `/health`. It checks for
applied PostgreSQL migrations, opens a RabbitMQ channel when configured,
pings Redis, and writes, reads, and removes a short-lived Memcached key.
The listener can start during a dependency outage and returns the
localized readiness failure until the dependency recovers. Requests
outside the configured host, method, and header scope use Django. Remove
the nginx includes and unset the origin to roll back.

In combined native Compose, the HTTPS gateway serves `/health` using
the same Rust readiness handler. It checks the native PostgreSQL socket,
activity broker, password Redis and message cache. The existing listener
container health check still probes the listener independently.

### Stage registration transfer verification

Set `ZULIP_RUST_REGISTRATION_TRANSFER_ORIGIN` to the canonical HTTPS
installation origin. Use Django's Redis database 0 and key namespace
through `ZULIP_RUST_REDIS_URL` and `ZULIP_RUST_REDIS_KEY_PREFIX`.
Enable `registration-transfer-map.conf` and
`registration-transfer-routes.conf` in staging nginx.

Rust reads the current Redis challenge for `GET` and `HEAD` on
`/api/v1/zulip-services/verify/<token>/`. It uses a constant-time token
comparison. A missing, expired or mismatched challenge produces the
same error response. Django prepares challenges and sets their expiry.
Remove the two nginx includes and unset the switch to roll back.
