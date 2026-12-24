from collections.abc import Callable, Iterable
from email.errors import HeaderParseError
from email.headerregistry import Address
from os import environ

import idna
from django.core import validators
from django.core.exceptions import ValidationError
from django.db import connections, router
from django.db.backends.utils import CursorWrapper
from django.db.models.signals import post_init, pre_init
from django.utils.translation import gettext as _

from zerver.lib.name_restrictions import is_disposable_domain
from zerver.lib.native_backend import is_exact_runtime_type, load_native_contract

# TODO: Move DisposableEmailError, etc. into here.
from zerver.models import Realm, RealmDomain, UserProfile
from zerver.models.realms import (
    DisposableEmailError,
    DomainNotAllowedForRealmError,
    EmailContainsPlusError,
)
from zerver.models.users import get_users_by_delivery_email, is_cross_realm_bot_email

_flag = "ZULIP_RUST_EXISTING_EMAIL_READ"
_contract = "EXISTING_EMAIL_READ_API"
_backend = load_native_contract(_flag, _contract) if environ.get(_flag) == "1" else None
_read_existing_email: Callable[[CursorWrapper, int, str], list[tuple[str, bool, bool]]] | None = (
    getattr(_backend, "find_existing_email_account", None)
    if getattr(_backend, _contract, None) == 1
    else None
)
_read_existing_email_batch: (
    Callable[[CursorWrapper, int, list[str]], list[tuple[str, bool, bool]]] | None
) = (
    getattr(_backend, "find_existing_email_accounts", None)
    if getattr(_backend, "EXISTING_EMAIL_BATCH_READ_API", None) == 1
    else None
)
_domains_flag = "ZULIP_RUST_SIGNUP_EMAIL_DOMAINS"
_domains_contract = "SIGNUP_EMAIL_DOMAINS_API"
_domains_backend = (
    load_native_contract(_domains_flag, _domains_contract)
    if environ.get(_domains_flag) == "1"
    else None
)
_read_signup_domains: Callable[[CursorWrapper, int], Callable[[str], bool]] | None = (
    getattr(_domains_backend, "read_signup_email_domains", None)
    if getattr(_domains_backend, _domains_contract, None) == 1
    else None
)


def validate_is_not_disposable(email: str) -> None:
    try:
        domain = Address(addr_spec=email).domain
    except (HeaderParseError, ValueError):
        raise DisposableEmailError

    if is_disposable_domain(domain):
        raise DisposableEmailError


def _realm_email_domain_checker(realm: Realm) -> Callable[[str], bool]:
    # Capture the rules once so callers can check several addresses with one read.
    if (
        _read_signup_domains is not None
        and is_exact_runtime_type(realm, Realm)
        and realm.id is not None
        and not router.routers
    ):
        connection = connections[router.db_for_read(RealmDomain)]
        if connection.vendor == "postgresql":
            with connection.cursor() as cursor:
                return _read_signup_domains(cursor, realm.id)

    rows = list(RealmDomain.objects.filter(realm=realm).values("allow_subdomains", "domain"))

    allowed_domains = {r["domain"] for r in rows}

    allowed_subdomains = {r["domain"] for r in rows if r["allow_subdomains"]}

    def allows(domain: str) -> bool:
        if domain in allowed_domains:
            return True
        while domain:
            _subdomain, _sep, domain = domain.partition(".")
            if domain in allowed_subdomains:
                return True
        return False

    return allows


def get_realm_email_validator(realm: Realm) -> Callable[[str], None]:
    if not realm.emails_restricted_to_domains:
        # Should we also do '+' check for non-restricted realms?
        if realm.disallow_disposable_email_addresses:
            return validate_is_not_disposable

        # allow any email through
        return lambda email: None

    allows_domain = _realm_email_domain_checker(realm)

    def validate(email: str) -> None:
        """
        We don't have to do a "disposable" check for restricted
        domains, since the realm is already giving us
        a small whitelist.
        """

        address = Address(addr_spec=email)
        if "+" in address.username:
            raise EmailContainsPlusError

        if not allows_domain(address.domain.lower()):
            raise DomainNotAllowedForRealmError

    return validate


# Is a user with the given email address allowed to be in the given realm?
# (This function does not check whether the user has been invited to the realm.
# So for invite-only realms, this is the test for whether a user can be invited,
# not whether the user can sign up currently.)
def email_allowed_for_realm(email: str, realm: Realm) -> None:
    """
    Avoid calling this in a loop!
    Instead, call get_realm_email_validator()
    outside of the loop.
    """
    get_realm_email_validator(realm)(email)


def validate_email_is_valid(
    email: str,
    validate_email_allowed_in_realm: Callable[[str], None],
) -> str | None:
    try:
        validators.validate_email(email)
    except ValidationError:
        return _("Invalid address.")

    # Django's EmailValidator is looser than IDNA 2008 about what it
    # accepts in a domain, and also accepts RFC 5321 address-literal
    # domains (user@[192.168.0.1]) which we don't want to deliver to.
    # Require the domain to IDNA-encode cleanly, which is what SMTP
    # delivery will need to do.
    try:
        domain = Address(addr_spec=email).domain
        idna.encode(domain, uts46=True)
    except (HeaderParseError, ValueError, idna.IDNAError):
        return _("Invalid address.")

    try:
        validate_email_allowed_in_realm(email)
    except DomainNotAllowedForRealmError:
        return _("Outside your domain.")
    except DisposableEmailError:
        return _("Please use your real email address.")
    except EmailContainsPlusError:
        return _("Email addresses containing + are not allowed.")

    return None


def email_reserved_for_system_bots_error(email: str) -> str:
    return f"{email} is reserved for system bots"


def _existing_email_rows(target_realm: Realm, emails: set[str]) -> Iterable[tuple[str, bool, bool]]:
    if (
        (
            _read_existing_email_batch is not None
            or (len(emails) == 1 and _read_existing_email is not None)
        )
        and emails
        and is_exact_runtime_type(target_realm, Realm)
        and target_realm.id is not None
        and not router.routers
        and not pre_init.has_listeners(UserProfile)
        and not post_init.has_listeners(UserProfile)
    ):
        connection = connections[router.db_for_read(UserProfile)]
        if connection.vendor == "postgresql":
            if len(emails) == 1 and _read_existing_email is not None:
                (email,) = emails
                if is_exact_runtime_type(email, str):
                    with connection.cursor() as cursor:
                        return _read_existing_email(cursor, target_realm.id, email.strip())
            elif _read_existing_email_batch is not None and all(
                is_exact_runtime_type(email, str) for email in emails
            ):
                with connection.cursor() as cursor:
                    return _read_existing_email_batch(
                        cursor, target_realm.id, [email.strip() for email in emails]
                    )

    users = get_users_by_delivery_email(emails, target_realm).only(
        "delivery_email", "is_active", "is_mirror_dummy"
    )
    return ((user.delivery_email, user.is_active, user.is_mirror_dummy) for user in users)


def get_existing_user_errors(
    target_realm: Realm,
    emails: set[str],
    *,
    allow_inactive_mirror_dummies: bool,
    verbose: bool = False,
) -> dict[str, tuple[str, bool]]:
    """
    We use this function even for a list of one emails.

    It checks "new" emails to make sure that they don't
    already exist.  There's a bit of fiddly logic related
    to cross-realm bots and mirror dummies too.
    """

    errors: dict[str, tuple[str, bool]] = {}

    """
    A note on casing: We will preserve the casing used by
    the user for email in most of this code.  The only
    exception is when we do existence checks against
    the `user_dict` dictionary.  (We don't allow two
    users in the same realm to have the same effective
    delivery email.)
    """
    user_dict = {
        delivery_email.lower(): (active, mirror_dummy)
        for delivery_email, active, mirror_dummy in _existing_email_rows(target_realm, emails)
    }

    def process_email(email: str) -> None:
        if is_cross_realm_bot_email(email):
            if verbose:
                msg = email_reserved_for_system_bots_error(email)
            else:
                msg = _("Reserved for system bots.")
            deactivated = False
            errors[email] = (msg, deactivated)
            return

        existing_user = user_dict.get(email.lower())

        if existing_user is None:
            # HAPPY PATH!  Most people invite users that don't exist yet.
            return

        active, mirror_dummy = existing_user
        if mirror_dummy and allow_inactive_mirror_dummies:
            if active:
                raise AssertionError("Mirror dummy user is already active!")
            return

        """
        Email has already been taken by a "normal" user.
        """
        deactivated = not active

        if active:
            if verbose:
                msg = _("{email} already has an account").format(email=email)
            else:
                msg = _("Already has an account.")
        else:
            msg = _("Account has been deactivated.")

        errors[email] = (msg, deactivated)

    for email in emails:
        process_email(email)

    return errors


def validate_email_not_already_in_realm(
    target_realm: Realm, email: str, *, allow_inactive_mirror_dummies: bool, verbose: bool = True
) -> None:
    """
    NOTE:
        Only use this to validate that a single email
        is not already used in the realm.

        We should start using bulk_check_new_emails()
        for any endpoint that takes multiple emails,
        such as the "invite" interface.
    """
    error_dict = get_existing_user_errors(
        target_realm,
        {email},
        allow_inactive_mirror_dummies=allow_inactive_mirror_dummies,
        verbose=verbose,
    )

    # Loop through errors, the only key should be our email.
    for key, error_info in error_dict.items():
        assert key == email
        msg, _deactivated = error_info
        raise ValidationError(msg)
