from typing import cast

from django.db import transaction
from django.utils.timezone import now as timezone_now

from zerver.actions.realm_settings import do_set_realm_property
from zerver.lib.event_types import (
    BaseEvent,
    RealmDomainsAddEvent,
    RealmDomainsChangeEvent,
    RealmDomainsRemoveEvent,
)
from zerver.lib.event_types import RealmDomain as RealmDomainData
from zerver.lib.native_backend import load_native_contract
from zerver.models import Realm, RealmAuditLog, RealmDomain, UserProfile
from zerver.models.realm_audit_logs import AuditLogEventType
from zerver.models.realms import RealmDomainDict, get_realm_domains
from zerver.models.users import active_user_ids
from zerver.tornado.django_api import send_event_on_commit

_realm_domain_event_backend = load_native_contract(
    "ZULIP_RUST_PREPARED_REALM_DOMAIN_EVENT", "PREPARED_REALM_DOMAIN_EVENT_API"
)
_build_prepared_realm_domain_event = getattr(
    _realm_domain_event_backend, "build_prepared_realm_domain_event", None
)


_realm_domain_rows_backend = load_native_contract(
    "ZULIP_RUST_PREPARED_REALM_DOMAIN_ROWS", "PREPARED_REALM_DOMAIN_ROWS_API"
)
_render_prepared_realm_domain_row = getattr(
    _realm_domain_rows_backend, "render_prepared_realm_domain_row", None
)


def _realm_domain_audit_row(domain: str, allow_subdomains: bool) -> RealmDomainDict:
    if callable(_render_prepared_realm_domain_row):
        return _render_prepared_realm_domain_row(domain, allow_subdomains)
    return RealmDomainDict(domain=domain, allow_subdomains=allow_subdomains)


def _build_realm_domain_upsert_event(
    realm_domain: RealmDomain,
    event_type: type[RealmDomainsAddEvent] | type[RealmDomainsChangeEvent],
) -> BaseEvent:
    native = _build_prepared_realm_domain_event
    if native is not None:
        return cast(
            BaseEvent,
            native(realm_domain.domain, realm_domain.allow_subdomains, RealmDomainData, event_type),
        )
    return event_type(
        realm_domain=RealmDomainData(
            domain=realm_domain.domain, allow_subdomains=realm_domain.allow_subdomains
        )
    )


def _build_realm_domain_remove_event(domain: str) -> BaseEvent:
    native = _build_prepared_realm_domain_event
    if native is not None:
        return cast(BaseEvent, native(domain, None, RealmDomainData, RealmDomainsRemoveEvent))
    return RealmDomainsRemoveEvent(domain=domain)


@transaction.atomic(durable=True)
def do_add_realm_domain(
    realm: Realm, domain: str, allow_subdomains: bool, *, acting_user: UserProfile | None
) -> RealmDomain:
    realm_domain = RealmDomain.objects.create(
        realm=realm, domain=domain, allow_subdomains=allow_subdomains
    )
    added_domain = _realm_domain_audit_row(domain, allow_subdomains)

    RealmAuditLog.objects.create(
        realm=realm,
        acting_user=acting_user,
        event_type=AuditLogEventType.REALM_DOMAIN_ADDED,
        event_time=timezone_now(),
        extra_data={
            "realm_domains": get_realm_domains(realm),
            "added_domain": added_domain,
        },
    )

    event = _build_realm_domain_upsert_event(realm_domain, RealmDomainsAddEvent)
    send_event_on_commit(realm, event, active_user_ids(realm.id))

    return realm_domain


@transaction.atomic(durable=True)
def do_change_realm_domain(
    realm_domain: RealmDomain, allow_subdomains: bool, *, acting_user: UserProfile | None
) -> None:
    realm_domain.allow_subdomains = allow_subdomains
    realm_domain.save(update_fields=["allow_subdomains"])
    changed_domain = _realm_domain_audit_row(
        domain=realm_domain.domain,
        allow_subdomains=realm_domain.allow_subdomains,
    )

    RealmAuditLog.objects.create(
        realm=realm_domain.realm,
        acting_user=acting_user,
        event_type=AuditLogEventType.REALM_DOMAIN_CHANGED,
        event_time=timezone_now(),
        extra_data={
            "realm_domains": get_realm_domains(realm_domain.realm),
            "changed_domain": changed_domain,
        },
    )

    event = _build_realm_domain_upsert_event(realm_domain, RealmDomainsChangeEvent)
    send_event_on_commit(realm_domain.realm, event, active_user_ids(realm_domain.realm_id))


@transaction.atomic(durable=True)
def do_remove_realm_domain(realm_domain: RealmDomain, *, acting_user: UserProfile | None) -> None:
    realm = realm_domain.realm
    domain = realm_domain.domain
    realm_domain.delete()
    removed_domain = _realm_domain_audit_row(
        domain=realm_domain.domain,
        allow_subdomains=realm_domain.allow_subdomains,
    )

    RealmAuditLog.objects.create(
        realm=realm,
        acting_user=acting_user,
        event_type=AuditLogEventType.REALM_DOMAIN_REMOVED,
        event_time=timezone_now(),
        extra_data={
            "realm_domains": get_realm_domains(realm),
            "removed_domain": removed_domain,
        },
    )

    if not RealmDomain.objects.filter(realm=realm).exists() and realm.emails_restricted_to_domains:
        # If this was the last realm domain, we mark the realm as no
        # longer restricted to domain, because the feature doesn't do
        # anything if there are no domains, and this is probably less
        # confusing than the alternative.
        do_set_realm_property(realm, "emails_restricted_to_domains", False, acting_user=acting_user)
    event = _build_realm_domain_remove_event(domain)
    send_event_on_commit(realm, event, active_user_ids(realm.id))
