# Removing the Python runtime from Zulip Gold

Baseline: `503bc9cda4`. Keep the existing `zulip-backend` library and
`zulip-http` binary. Preserve Django as the default and reference until
the corresponding behavior and side effects have been verified.

| Order | Work                                                                                                   | Status                                                                   |
| ----- | ------------------------------------------------------------------------------------------------------ | ------------------------------------------------------------------------ |
| 1     | Bare Content-Type parsing for thumbnail readiness                                                      | Verified for simple ASCII metadata. Complex headers still require Python |
| 2     | Attachment authorization, visibility refresh and metadata, then thumbnail status GET/HEAD              | Verified for authenticated requests with supported metadata. Django handles remaining cases |
| 3     | Remaining API operations, including scheduled writes after Markdown, permissions and attachment parity | Verified for staged API routing and scheduled writes. Compatibility limits are recorded in the handoff |
| 4     | Queue consumers, scheduled delivery, event ordering, long polling, notifications and integrations      | Pending                                                                  |
| 5     | Remaining Django functionality, login and sessions, SSO, SCIM, pages and deployment-specific routes    | Pending                                                                  |
| 6     | Schema and data upgrades, installation, management, backup, import/export and test tooling             | Pending                                                                  |

For each supported unit, record the Python reference with error messages,
run diff, benchmark both sides, and run gate. Keep generated scaffolding
outside the deployment. For endpoints, replay API and web requests against
isolated equivalent snapshots. Check the actual handler, status, headers,
body, authentication, permissions, PostgreSQL changes, cache and Redis
state, RabbitMQ deliveries, event recipients, ordering and retries.
Verify rollback before switching traffic.

Track independent routes in [the API inventory](API_INVENTORY.md) and
evidence and limitations in [the migration handoff](MIGRATION_HANDOFF.md).
Phase 3 provides opt-in Rust handlers for 166 live operations documented
in OpenAPI and 183 of 190 explicit web operations. The two other live
operations in OpenAPI are the phase 4 event polling and queue cleanup
routes. The other three entries are documentation examples. The
remaining web operations are event polling and cleanup and message
summarization in phase 4, signup checks and self-hosted billing in phase
5, and realm import status in phase 6.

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
