# Removing the Python runtime from Zulip Gold

Baseline: `503bc9cda4`. Keep the existing `zulip-backend` library and
`zulip-http` binary. Preserve Django as the default and reference until
the corresponding behavior and side effects have been verified.

| Order | Work                                                                                                   | Status                                                                                                 |
| ----- | ------------------------------------------------------------------------------------------------------ | ------------------------------------------------------------------------------------------------------ |
| 1     | Bare Content-Type parsing for thumbnail readiness                                                      | Verified for ordinary media types and quoted parameters. Complex encodings use the Python reference    |
| 2     | Attachment authorization, visibility refresh and metadata, then thumbnail status GET/HEAD              | Verified for authenticated requests with supported metadata. Django handles remaining cases            |
| 3     | Remaining API operations, including scheduled writes after Markdown, permissions and attachment parity | Verified for staged API routing and scheduled writes. Compatibility limits are recorded in the handoff |
| 4     | Queue consumers, scheduled delivery, event ordering, long polling, notifications and integrations      | Verified for staged routing and supported jobs. Compatibility limits are recorded in the handoff       |
| 5     | Remaining Django functionality, login and sessions, SSO, SCIM, pages and deployment-specific routes    | Verified for staged behavior. See [phase 5 coverage](#phase-5-coverage-and-verification).              |
| 6     | Schema and data upgrades, installation, management, backup, import/export and test tooling             | Verified for the combined native Compose profile. Other deployments require further work.              |

For each supported unit, record the Python reference with error messages,
run diff, benchmark both sides, and run gate. Keep generated scaffolding
outside the deployment. For endpoints, replay API and web requests against
isolated equivalent snapshots. Check the actual handler, status, headers,
body, authentication, permissions, PostgreSQL changes, cache and Redis
state, RabbitMQ deliveries, event recipients, ordering and retries.
Verify rollback before switching traffic.

Track independent routes in [the API inventory](API_INVENTORY.md) and
evidence and limitations in [the migration handoff](MIGRATION_HANDOFF.md).
Phases 3 and 4 provide opt-in Rust routing for all 168 live operations
documented in OpenAPI and 186 of 190 explicit web operations. The other
three OpenAPI entries are documentation examples. The remaining web
operations include signup checks and self-hosted billing in phase 5 and
[realm import status](README.md#stage-realm-import-status) in phase 6.
The phase 4 totals are the baseline for full parity checks.

Phase 4 has opt-in workers for
[`user_activity` and `user_activity_interval`](README.md#consume-user-activity-through-rust),
[soft reactivation](README.md#consume-soft-reactivation-through-rust), and
[missed-message email scheduling](README.md#schedule-missed-message-email-notifications-through-rust).
The missed-email renderer uses the Django delivery path, and the sender
can [deliver eligible notifications through Rust SMTP](README.md#deliver-notification-email-through-rust-smtp).
The [email consumers](README.md#consume-email-jobs-through-rust) accept
immediate and deferred jobs and confirm retries while Django renders
and sends the email.
The mobile notification worker can
[send HTTPS notifications to the push bouncer through Rust](README.md#send-mobile-notifications-to-the-push-bouncer-through-rust).
The [mobile notification consumer](README.md#consume-mobile-notification-jobs-through-rust)
also handles RabbitMQ deliveries and retries for ordinary and sharded
queues while Django applies notification policy.
Both message summarization routes can use the
[Rust HTTP listener](README.md#serve-message-summaries-through-rust-http).
It checks access and limits, reads the messages, calls the provider and
records token usage. A Django child renders the returned Markdown in staging.
The [native Compose profile](README.md#enable-message-summaries-in-native-compose)
renders the provider response with the built-in Rust Markdown renderer.
Requests routed to Django can also use its
[Rust provider transport](README.md#send-message-summary-requests-through-rust).
The outgoing webhook worker can use
[Rust POSTs through Smokescreen](README.md#send-outgoing-webhooks-through-rust)
for the generic and Slack formats.
The [Rust webhook consumer](README.md#consume-outgoing-webhook-jobs-through-rust)
can acknowledge deliveries and confirm retries while Django processes
the bot jobs.
The [native Compose worker](README.md#enable-outgoing-webhook-direct-messages-in-native-compose)
dispatches personal and group direct messages to configured Generic webhook
bots and explicit channel mentions to subscribed Generic and Slack bots.
Replies use the native message pipeline.
The [remaining single-job queue consumers](README.md#consume-the-other-single-job-queues-through-rust)
cover deferred work, digests, inbound email, link previews, embedded bots,
and thumbnails. They retain the existing Django job handlers and time limits.
The [native channel email command](README.md#receive-channel-email-in-native-compose)
accepts plain text and HTML messages from a trusted mail relay and applies the stored
channel address and current sending permissions.
The [Rust event listener](README.md#serve-long-poll-connections-through-rust)
can hold both event routes and follow configured shard redirects while
Tornado handles authentication and fanout. Its event queues can use
[Rust storage with the existing snapshots](README.md#store-queued-events-through-rust)
and [Rust polling, cursor handling and queue cleanup](README.md#classify-fold-and-merge-tornado-event-queues-through-rust).
Each shard can move queue payloads and cursors to a
[separate Rust process](README.md#run-a-separate-rust-storage-process)
and batch generic broadcasts. The process uses the existing snapshots for
restart and rollback.
The [Rust event notice worker](README.md#consume-tornado-event-notifications-through-rust)
can consume each shard's RabbitMQ queue in order and confirm retries
while Tornado applies notices to client queues.
[Rust recipient selection](README.md#select-event-recipients-through-rust)
can use the existing indexes and capabilities for prepared events and
message candidates. Rust evaluates supported message narrows. Tornado
applies per-client payload handling.
The
[scheduled-delivery pilot](README.md#deliver-ordinary-scheduled-messages-through-rust)
locks and sends supported direct messages, channel messages, and reminders
in the continuous Rust scheduler or from the existing scheduler. Direct and
channel delivery reuse the ordinary
Rust message renderer for supported Markdown, silent mentions, links
that need no preview and one sender-owned plain document.
Reminders use the renderer
for supported notes and quotations in the English reminder template.
Channel delivery also
reactivates dormant channels and publishes their activity update.
Tornado handles per-client event compatibility and Django handles
unsupported scheduled content, delegated summaries, and the handlers
listed above. The defaults can be used to roll back each opt-in.

The [direct-message pin pilot](README.md#pin-direct-message-conversations-over-rust-http)
passed isolated service checks and a full Zulip replay over both HTTP aliases.
The [topic visibility pilot](README.md#update-topic-visibility-through-rust)
uses the channel content policy to set preferences and admits clears from
archived channels. Both the current API and the deprecated mute PATCH
send the two owner events after the database commit.
The [scheduled-message rescheduling pilot](README.md#reschedule-scheduled-messages-through-rust-http)
handles timestamp-only edits. The [scheduled DM pilot](README.md#schedule-direct-messages-through-rust-http)
and [channel extension](README.md#schedule-channel-messages-through-rust-http)
also create messages and change text, topics, document links and recipients.
The [reminder creation pilot](README.md#create-message-reminders-through-rust)
reuses the scheduled writer for supported channel and direct messages.
The [onboarding step pilot](README.md#record-onboarding-steps-and-schedule-the-video-reminder-through-rust)
schedules the welcome bot's navigation-tour reminder with the internal client.
The writer preserves the linked video and its optional Camo preview URL.
The [presence update pilot](README.md#update-and-poll-presence-through-rust)
commits the user's presence and realm cursor together and serves legacy
and incremental polling on both aliases.
The [immediate-send pilot](README.md#send-messages-through-rust) uses the
regular send endpoint, checks direct-message or channel permissions, and
commits the message and receipts before publishing to Tornado queues.
The [organization deactivation pilot](README.md#deactivate-ordinary-organizations-through-rust)
verifies the retention date, owner authorization, audit, signed session
removal, realm notification and queued owner email on both aliases.
Successful writes report ignored query and form parameters on both aliases.
The pilots check required fields, JSON syntax and types, recipient type
names and conflicting topic aliases before validating delivery time.
The pilots cover headings, horizontal rules, tables, blockquotes, ordered and
unordered lists, indented and fenced plain code, nested fenced quotes and spoilers,
a plain fenced code block ending a quoted message, syntax highlighting for
valid JSON and diff fences,
multilingual text, combining marks, literal punctuation, Unicode and custom emoji,
inline code spanning lines within paragraphs and literal attachment syntax,
named and numeric HTML references in prose,
automatic links for web addresses and email, explicit links with titles,
channel and DM reply links with separate sender and excerpt fields,
ordered realm linkifiers for simple numeric IDs, repository patterns and
single-word ticket references such as `Ticket 123`,
inline timestamps with UTC conversion,
user mentions with Unicode decimal IDs and guest visibility filtering,
ordinary emphasis for unresolved references and silent quoted mentions,
custom and system group mentions with batched recursive permission checks,
channel and topic links with batched history checks and explicit message links,
ordinary emphasis for missing or inaccessible channel references,
the sender's emoticon preference, realm-local
document URLs including download queries, and DM group creation or rollback on policy rejection.
The DM pilot checks guest visibility before reporting inactive recipients.
Large explicit recipient lists use CPython's integer set order to select
the first missing or inactive user, with a bound on collision handling.
It can also resolve cross-realm recipients using Django's configured bot list.
The channel pilot suppresses repeat bot alerts for one minute. With
the [bot alert configuration](README.md#schedule-channel-messages-through-rust-http),
it sends the owner a private message about missing and empty channels
and rolls back that notification for a failed edit. Unsupported alert
content and configurations still go to Django.
It checks active channel and topic wildcards against each audience
and the realm's group permission above the 15-person threshold.
The writer can requeue pending thumbnails and display placeholders or
ready thumbnails for local links in paragraphs and explicit Markdown
images. It handles repeated links, quoted paragraphs and mixed text.
Root-relative uploads support explicit audio embeds by stored MIME
type and automatic video previews by full URL, including queries,
fragments and compression suffixes. The upload scanner can also
identify local files without an extension. Explicit media without
matching preview metadata stays literal and can still claim the file.
Named Markdown links to supported external HTTPS images use the Camo
configuration for automatic previews.
The writer batches upload visibility refreshes and attachment claims
while checking private file access separately for each attachment.
Automatic previews in lists, tables and headings use Django's traversal
order, placement rules and 24 distinct unquoted URL limit.
This limit does not truncate attachment claims or pending thumbnail jobs.
The remaining Markdown, permission and upload cases still depend on Django.
The [scheduled-write bridges](README.md#run-scheduled-job-database-operations-through-rust)
cover restricted-channel access and use the current Django transaction
for the locked reschedule and scheduled attachment claim.
Before removing Python, reconcile the tool's obligations with these records
and verify fresh installs, upgrades and all operational entry points
without a Python interpreter, Python libraries or fallbacks.

## Phase 5 coverage and verification

- Browser authentication stages [email login](README.md#stage-browser-email-sign-in),
  [localized login](README.md#stage-localized-browser-email-sign-in),
  [logout](README.md#stage-browser-logout), database and cached sessions,
  [JWT login](README.md#stage-browser-jwt-sign-in), and
  [one-time external sign-in handoffs](README.md#stage-one-time-browser-sign-in-handoff).
  The native Compose profile supports
  [browser JWT sign-in and API-key exchange for active accounts](README.md#enable-jwt-browser-sign-in-in-native-compose).
  [Native LDAP browser sign-in](README.md#enable-ldap-browser-sign-in-in-native-compose)
  verifies the directory credential and opens a session for an eligible existing account.
  The [native one-time handoff](README.md#enable-one-time-browser-sign-in-handoff-in-native-compose)
  creates a browser session for existing accounts after claiming the login token.
  The [native OpenID Connect profile](README.md#enable-openid-connect-browser-sign-in-in-native-compose)
  signs existing accounts in through a configured HTTPS identity provider.
  Other provider handshakes and specialized authentication use the
  documented Django and extension paths.
- The native Compose profile supports
  [Nextcloud Talk and Constructor Groups](README.md#enable-nextcloud-talk-and-constructor-groups-in-native-compose)
  room creation over HTTPS, including organization provider settings.
- Signup stages [confirmation forms](README.md#stage-anonymous-signup-confirmation-forms),
  [confirmation and invitation writes](README.md#stage-signup-confirmation-writes),
  and the [subdomain and anti-spam checks](README.md#stage-registration-and-self-hosted-billing).
  The anti-spam endpoint uses the Rust generator within Django.
- [SCIM routing](README.md#stage-individual-scim-reads) covers the supported
  user and group reads, search, lifecycle changes, member and profile changes,
  and account creation. The handoff records the supported filters, field
  types and configuration limits. The native Compose profile can
  [export a read policy and serve user and group reads](README.md#serve-scim-reads-in-the-native-compose-profile)
  over HTTPS. Its write overlays cover
  [account provisioning](README.md#provision-accounts-through-scim-in-native-compose),
  [account activation](README.md#manage-scim-account-activation-in-native-compose),
  [group management](README.md#manage-scim-groups-in-native-compose),
  [profile names](README.md#manage-scim-profile-names-in-native-compose),
  [account roles](README.md#manage-scim-roles-in-native-compose),
  [email addresses](README.md#manage-scim-email-addresses-in-native-compose), and
  [custom profile fields](README.md#manage-scim-custom-profile-fields-in-native-compose).
- [Anonymous public pages](README.md#stage-anonymous-documentation-pages),
  [deployment redirects](README.md#stage-deployment-specific-landing-redirects),
  [self-hosted billing](README.md#stage-registration-and-self-hosted-billing),
  and [readiness checks](README.md#stage-the-deployment-readiness-route) have
  verified staging profiles. Deployment settings determine which profiles
  apply.

The [migration handoff](MIGRATION_HANDOFF.md) records the response and side
effect comparisons, local benchmarks, activation conditions and rollback
checks. Enable the applicable listener routes or extension flags for each
staging profile. The [API inventory](API_INVENTORY.md) records the phase 5
route families.

## Phase 6 operational tools

- [The Rust bundle tool](README.md#build-an-offline-bundle-for-the-staged-read-pilots)
  verifies the staged listener archive. It can also build a separate Debian 13
  [runtime bundle](README.md#install-the-combined-native-compose-profile) with
  all seven native Compose executables, verify the archive digest and checkout
  commit, and install the executables as one directory.
  The [Rust web asset and locale tools](README.md#install-the-production-web-assets)
  compile catalogs and language metadata, package the production Webpack assets,
  and render the native app templates.
  The [realm registration catalog tool](README.md#regenerate-the-native-realm-registration-catalog)
  includes server limits, group permissions and release metadata.
- [The Rust database utility](README.md#back-up-and-restore-the-postgresql-database)
  runs a logical database dump and transactional restore with PostgreSQL's
  client tools. [Local site archives](README.md#back-up-and-recover-a-local-site)
  include the database, settings, and uploads. The native tool also unpacks
  existing Zulip site archives containing regular files and directories.
- [The native schema and data upgrade](README.md#upgrade-a-database-from-zerver-migration-0464)
  applies pending zerver migrations from 0465 through 0822, confirmation
  migrations 0016 and 0017, and Zilencer migrations from 0065 through 0071.
  It records them in the existing migration ledger. Attachment image metadata
  can be backfilled from a local upload directory or an S3 upload bucket.
  Older schemas still need their existing migration paths. The emoji image
  migration can read and write a local avatar directory or its S3 counterpart.
- [The embedded database baseline](README.md#regenerate-the-embedded-postgresql-baseline)
  creates the staged PostgreSQL schema, migration ledger, permissions and
  content types in an empty database through `zulip-db initialize`.
  `zulip-db initialize-server` also creates the internal realm, system groups,
  authentication methods and bots with credentials generated at install time.
  `zulip-db create-first-realm` creates the root organization, its owner,
  permissions and default channel subscriptions.
  [The local password tool](README.md#set-a-local-account-password)
  sets an active account's password and records the change in the audit log.
- [The native Compose profile](README.md#run-the-native-listener-with-postgresql-and-nginx)
  initializes or restores PostgreSQL and runs the staged HTTP service behind
  nginx. It exposes the compatibility, readiness, and authenticated alert-word
  reads. The [password-auth overlay](README.md#enable-native-password-authentication)
  also exposes password-to-API-key exchange and runs the native request
  activity worker with Redis and RabbitMQ.
  The [browser-auth overlay](README.md#enable-native-browser-authentication)
  adds HTTPS sign-in, a PostgreSQL-backed session, the session-authenticated
  alert-word read and sign-out for the root organization.
  The [messaging-read overlay](README.md#enable-native-messaging-reads)
  enables authenticated channel, topic and message reads over HTTPS.
  The [messaging-write overlay](README.md#enable-native-messaging-writes)
  enables supported channel and direct-message sends over HTTPS and
  publishes their events to RabbitMQ.
  The [messaging-events overlay](README.md#enable-native-api-message-events)
  consumes message notices and delivers them to authenticated API and browser
  queues. Registration can include the user's message cursor and alert words.
  The overlay also delivers direct and channel composition typing notices to
  subscribed queues using the recipients selected by the Rust typing endpoint.
  The combined profile includes a root-organization messaging page for
  subscribed channels and direct conversations, with paginated history,
  member search to start conversations, replies, text edits on supported
  direct messages, and deletion of supported messages. Native browser
  queues can receive messages, edits, and deletions live. The profile also
  [loads the production browser app from exported assets](README.md#install-the-production-web-assets)
  with native session bootstrap, messaging and local uploads. Full browser
  and event compatibility remains part of the production cutover.
  [The combined installer](README.md#install-the-combined-native-compose-profile)
  configures these overlays and the search worker from prepared runtime
  files. Run it through `scripts/setup/install --native`. Its `prepare`
  command assembles the binaries, dictionaries and TLS files and generates
  service credentials. Operators can select the HTTPS listening address and
  renew the certificate with `install-tls`. The installer supports fresh
  installations, starts, schema upgrades and recovery from compatible local
  site archives. Production `manage.py backup` archives with local uploads
  can restore their original attachments and salted avatar paths.
  When prepared with the native scheduled-message worker, it also delivers
  supported scheduled messages and reminders and publishes their events to RabbitMQ.
  The GitHub workflow also runs the combined installer from Debian without
  Python and checks the services, authentication, messaging, scheduled delivery,
  search, backup, restore, password reset and restart against a disposable database.
- [PostgreSQL search maintenance](README.md#process-pending-postgresql-search-updates)
  processes pending message index updates in bounded transactions. The native
  search worker drains the backlog at startup and wakes on PostgreSQL notices
  while the installation is running.
- [Organization archive preparation](README.md#package-and-check-an-organization-export)
  packages and unpacks existing Zulip exports and checks files,
  message batches and migration compatibility. Public channel message
  batches and their eligible user flags can be extracted from PostgreSQL.
  Operators can also extract published message batches with member consent
  or full organization scope. These scopes can include their local attachments.
  The local storage exporter includes attachments and uploaded files,
  reactions, submessages and client records associated with those messages.
  The organization, channel and user count tables can be separately
  exported as `analytics.json`.
  [The settings export](README.md#export-organization-settings-and-channel-structure)
  supplies organization settings, channel structure and group membership.
  Consent-based and full scopes also export eligible direct conversation
  structure and subscriptions.
  [The public account export](README.md#export-public-organization-accounts)
  supplies scrubbed account profiles and channel subscriptions. Operators can
  also extract these tables with member consent or full organization scope.
  [The local media export](README.md#export-local-organization-media)
  supplies uploaded avatars, custom emoji and organization icons.
  [The public organization archive](README.md#export-a-public-organization-archive)
  combines these components and public organization history into one archive
  using a shared PostgreSQL snapshot. The S3 variant reads the public
  attachments, uploaded avatars, custom emoji, icons and logos from two
  configured buckets.
  [The public organization importer](README.md#import-a-public-organization-archive)
  restores public data, local message attachments, avatars, custom emoji and
  organization icons into an initialized server. Public archives can be
  restored to local storage or written to configured S3 buckets with remapped
  organization and profile IDs. The consent-based and full archive tools
  also transfer private settings, direct conversations, scheduled messages and
  their uploads using local storage or S3.

The Python-free install and upgrade checks cover the combined native
Compose profile and the supported database versions above. Extending them
to other deployments requires earlier schema upgrades, additional service
configuration, and native implementations of the remaining application and
worker behavior.

The [verification run](https://github.com/mlkmhd/zulip-gold/actions/runs/51964604467/job/160665367838)
checks for Python interpreters, libraries, Django and Tornado in the native
services. It exercises a fresh install and repeat, an upgrade from zerver
migration 0818 to 0822, and recovery into a new deployment with newly
generated service credentials. The database and organization archive tests
run in the same workflow.
