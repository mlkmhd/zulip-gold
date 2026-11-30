from django.core.exceptions import ValidationError
from django.db import transaction
from django.utils.timezone import now as timezone_now

from zerver.lib.event_types import RealmPlayground as RealmPlaygroundData
from zerver.lib.event_types import RealmPlaygroundsEvent
from zerver.lib.exceptions import ValidationFailureError
from zerver.lib.native_backend import load_native_contract
from zerver.lib.types import RealmPlaygroundDict
from zerver.models import Realm, RealmAuditLog, RealmPlayground, UserProfile
from zerver.models.realm_audit_logs import AuditLogEventType
from zerver.models.realm_playgrounds import get_realm_playgrounds
from zerver.models.users import active_user_ids
from zerver.tornado.django_api import send_event_on_commit

_playground_presentation = load_native_contract(
    "ZULIP_RUST_PREPARED_REALM_PLAYGROUND_DISPLAY", "PREPARED_REALM_PLAYGROUND_DISPLAY_API"
)
_build_prepared_realm_playgrounds_event = getattr(
    _playground_presentation, "build_prepared_realm_playgrounds_event", None
)
_render_prepared_realm_playground_row = getattr(
    _playground_presentation, "render_prepared_realm_playground_row", None
)


_render_prepared_removed_playground = getattr(
    _playground_presentation, "render_prepared_removed_playground", None
)


def _make_realm_playgrounds_event(
    realm_playgrounds: list[RealmPlaygroundDict],
) -> RealmPlaygroundsEvent:
    if callable(_build_prepared_realm_playgrounds_event):
        event = _build_prepared_realm_playgrounds_event(
            realm_playgrounds, RealmPlaygroundData, RealmPlaygroundsEvent
        )
        if event is not None:
            return event
    return RealmPlaygroundsEvent(
        realm_playgrounds=[RealmPlaygroundData(**p) for p in realm_playgrounds],
    )


def _added_playground_data(playground: RealmPlayground) -> RealmPlaygroundDict:
    if callable(_render_prepared_realm_playground_row):
        return _render_prepared_realm_playground_row(playground)
    return RealmPlaygroundDict(
        id=playground.id,
        name=playground.name,
        pygments_language=playground.pygments_language,
        url_template=playground.url_template,
    )


def _removed_playground_data(playground: RealmPlayground) -> dict[str, str]:
    if callable(_render_prepared_removed_playground):
        return _render_prepared_removed_playground(playground)
    return {
        "name": playground.name,
        "pygments_language": playground.pygments_language,
        "url_template": playground.url_template,
    }


def notify_realm_playgrounds(realm: Realm, realm_playgrounds: list[RealmPlaygroundDict]) -> None:
    event = _make_realm_playgrounds_event(realm_playgrounds)
    send_event_on_commit(realm, event, active_user_ids(realm.id))


@transaction.atomic(durable=True)
def check_add_realm_playground(
    realm: Realm,
    *,
    acting_user: UserProfile | None,
    name: str,
    pygments_language: str,
    url_template: str,
) -> int:
    realm_playground = RealmPlayground(
        realm=realm,
        name=name,
        pygments_language=pygments_language,
        url_template=url_template,
    )
    # The additional validations using url_template_validation
    # check_pygments_language, etc are included in full_clean.
    # Because we want to avoid raising ValidationError from this check_*
    # function, we do error handling here to turn it into a JsonableError.
    try:
        realm_playground.full_clean()
    except ValidationError as e:
        raise ValidationFailureError(e)
    realm_playground.save()
    realm_playgrounds = get_realm_playgrounds(realm)
    RealmAuditLog.objects.create(
        realm=realm,
        acting_user=acting_user,
        event_type=AuditLogEventType.REALM_PLAYGROUND_ADDED,
        event_time=timezone_now(),
        extra_data={
            "realm_playgrounds": realm_playgrounds,
            "added_playground": _added_playground_data(realm_playground),
        },
    )
    notify_realm_playgrounds(realm, realm_playgrounds)
    return realm_playground.id


@transaction.atomic(durable=True)
def do_remove_realm_playground(
    realm: Realm, realm_playground: RealmPlayground, *, acting_user: UserProfile | None
) -> None:
    removed_playground = _removed_playground_data(realm_playground)

    realm_playground.delete()
    realm_playgrounds = get_realm_playgrounds(realm)

    RealmAuditLog.objects.create(
        realm=realm,
        acting_user=acting_user,
        event_type=AuditLogEventType.REALM_PLAYGROUND_REMOVED,
        event_time=timezone_now(),
        extra_data={
            "realm_playgrounds": realm_playgrounds,
            "removed_playground": removed_playground,
        },
    )

    notify_realm_playgrounds(realm, realm_playgrounds)
