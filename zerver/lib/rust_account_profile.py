from collections.abc import Callable
from os import environ
from typing import cast

from django.contrib.auth import password_validation
from django.db import DatabaseError, connections, router
from django.db.backends.utils import CursorWrapper
from django.db.models.signals import post_save, pre_save

from zerver.lib.native_backend import is_exact_runtime_type, load_native_contract
from zerver.models import UserProfile

_flag = "ZULIP_RUST_ACCOUNT_PROFILE_INSERT"
_contract = "ACCOUNT_PROFILE_INSERT_API"
_module = load_native_contract(_flag, _contract) if environ.get(_flag) == "1" else None
_insert: (
    Callable[[CursorWrapper, list[str], tuple[object, ...], list[str]], tuple[object, ...] | None]
    | None
) = (
    getattr(_module, "insert_account_profile", None)
    if getattr(_module, _contract, None) == 1
    else None
)


def try_insert_account_profile(profile: UserProfile) -> bool:
    if (
        _insert is None
        or not is_exact_runtime_type(profile, UserProfile)
        or not profile._state.adding
        or getattr(profile, "pk", None) is not None
        or pre_save.has_listeners(UserProfile)
    ):
        return False
    database = router.db_for_write(UserProfile, instance=profile)
    if profile._state.db not in (None, database) or profile.realm._state.db != database:
        return False
    connection = connections[database]
    if (
        connection.vendor != "postgresql"
        or not connection.in_atomic_block
        or not connection.features.can_return_columns_from_insert
    ):
        return False

    # Match the related-object checks performed before Django inserts the row.
    profile._prepare_related_fields_for_save(operation_name="save")  # type: ignore[attr-defined] # Django save hook
    fields = [
        field
        for field in UserProfile._meta.local_concrete_fields
        if not field.primary_key and not field.generated
    ]
    columns = [cast(str, field.column) for field in fields]
    returned_fields = UserProfile._meta.db_returning_fields
    returning = [cast(str, field.column) for field in returned_fields]
    values = []
    for field in fields:
        value = field.pre_save(profile, add=True)
        if hasattr(value, "resolve_expression"):
            return False
        values.append(field.get_db_prep_save(value, connection))

    with connection.cursor() as cursor:
        inserted = _insert(cursor, columns, tuple(values), returning)
    if inserted is None:
        raise DatabaseError("Account profile insert returned no row.")
    for field, value in zip(returned_fields, inserted, strict=True):
        expression = field.get_col(UserProfile._meta.db_table)
        converters = connection.ops.get_db_converters(expression) + expression.get_db_converters(
            connection
        )
        for convert in converters:
            value = convert(value, expression, connection)
        setattr(profile, field.attname, value)

    profile._state.db = database
    profile._state.adding = False
    post_save.send(
        sender=UserProfile,
        instance=profile,
        created=True,
        raw=False,
        using=database,
        update_fields=None,
    )
    raw_password: str | None = profile._password  # type: ignore[attr-defined] # Django password hook
    if raw_password is not None:
        password_validation.password_changed(raw_password, profile)
        profile._password = None  # type: ignore[attr-defined] # Django password hook
    return True
