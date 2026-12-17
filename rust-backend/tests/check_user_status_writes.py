# ruff: noqa: INP001
"""Replay status writes and viewer-scoped events in the private TLS fixture."""

from __future__ import annotations

import json
from statistics import median
from time import perf_counter, time
from urllib.parse import urlencode

from check_draft_workflow import Actor, Events
from read_activity_fixture import ActivityObserver
from read_proxy_fixture import PrivateReadProxy, wait_until
from read_quota_fixture import QuotaCounter

from zerver.lib.test_rust_http import rust_http_service

API = "/api/v1/users"
WEB = "/json/users"
MAP = "user-status-write-map.conf"
ROUTES = "user-status-routes.conf"


def exercise(
    proxy: PrivateReadProxy,
    admin: Actor,
    member: Actor,
    events: Events,
    activity: ActivityObserver,
    counters: dict[int, QuotaCounter],
    environment: dict[str, str],
) -> None:
    from zerver.lib.emoji import emoji_codes_path
    from zerver.lib.users import get_user_ids_who_can_access_user
    from zerver.models import NamedUserGroup, RealmEmoji, Subscription, UserProfile, UserStatus
    from zerver.models.clients import get_client

    client = get_client("website")
    realm = admin.user.realm
    before_policy = realm.can_access_all_users_group_id
    everyone = NamedUserGroup.objects.get(realm=realm, name="role:everyone", is_system_group=True)
    members = NamedUserGroup.objects.get(realm=realm, name="role:members", is_system_group=True)
    guests = set(
        UserProfile.objects.filter(
            realm=realm,
            role=UserProfile.ROLE_GUEST,
            is_active=True,
        ).values_list("id", flat=True)
    )
    assert guests
    active_guest_subs = Subscription.objects.filter(user_profile_id__in=guests, active=True)
    original_guest_subs = Subscription.objects.filter(
        id__in=list(active_guest_subs.values_list("id", flat=True))
    )
    status_rows = UserStatus.objects.filter(user_profile=member.user)
    before_status = status_rows.first()
    foreign_id = (
        UserProfile.objects.exclude(realm=realm).order_by("id").values_list("id", flat=True).first()
    )
    assert foreign_id is not None
    unicode = UserStatus.UNICODE_EMOJI
    car = {"emoji_name": "car", "emoji_code": "1f697", "reaction_type": unicode}
    cleared = {"emoji_name": "", "emoji_code": "", "reaction_type": unicode}
    extra = {"emoji_name": "zulip", "emoji_code": "zulip", "reaction_type": "zulip_extra_emoji"}
    custom_rows: list[int] = []
    custom: dict[str, str] = {}
    retired: dict[str, str] = {}

    def request(
        path: str,
        person: Actor,
        fields: dict[str, str],
        upstream: str,
        status: int = 200,
    ) -> tuple[dict[str, object], float]:
        headers = person.basic if path.startswith("/api/") else person.web
        counter = counters[person.id]
        before = counter.sample()
        since = int(time())
        start = perf_counter()
        response, peer = proxy.observe(
            "POST",
            person.host,
            {**headers, "Content-Type": "application/x-www-form-urlencoded"},
            path + "?client=website&extra=1",
            body=urlencode(fields),
        )
        elapsed = (perf_counter() - start) * 1000
        assert (response[0], peer) == (status, upstream), (response[0], peer, response[1])
        counter.record_allowed(before, response, path, status=status)
        activity.expect(
            user_id=person.id,
            client_id=client.id,
            query="update_user_status_backend"
            if path.endswith("/me/status")
            else "update_user_status_admin",
            since=since,
            label=path,
        )
        return json.loads(response[1]), elapsed

    def update(
        path: str,
        person: Actor,
        fields: dict[str, str],
        upstream: str,
        *,
        text: str,
        emoji: dict[str, str],
        changed: dict[str, str],
    ) -> float:
        reply, elapsed = request(path, person, fields, upstream)
        assert reply == {
            "result": "success",
            "msg": "",
            "ignored_parameters_unsupported": ["extra"],
        }
        assert status_rows.count() == 1
        row = status_rows.get()
        assert row.status_text == text and row.client_id == client.id
        assert {field: getattr(row, field) for field in emoji} == emoji
        target = UserProfile.objects.select_related("realm").get(id=member.id)
        notice = events.next()
        users = notice["users"]
        assert isinstance(users, list) and set(users) == set(
            get_user_ids_who_can_access_user(target)
        )
        if realm.can_access_all_users_group_id == members.id:
            assert guests.isdisjoint(users)
        else:
            assert guests.issubset(users)
        assert notice["event"] == {"type": "user_status", "user_id": member.id, **changed}
        events.count += 1
        events.assert_empty()
        return elapsed

    def set_policy(id: int) -> None:
        realm.can_access_all_users_group_id = id
        realm.save(update_fields=["can_access_all_users_group"])

    def replay(upstream: str) -> tuple[list[dict[str, object]], float]:
        status_rows.delete()
        set_policy(everyone.id)
        update(
            f"{API}/me/status",
            member,
            {"status_text": "  در حال کار 🧪  "},
            upstream,
            text="در حال کار 🧪",
            emoji=cleared,
            changed={"status_text": "در حال کار 🧪"},
        )
        update(
            f"{API}/me/status",
            member,
            {"emoji_name": "car"},
            upstream,
            text="در حال کار 🧪",
            emoji=car,
            changed=car,
        )
        update(
            f"{WEB}/me/status",
            member,
            {"status_text": "Working"},
            upstream,
            text="Working",
            emoji=car,
            changed={"status_text": "Working"},
        )
        update(
            f"{API}/{member.id}/status",
            admin,
            {"emoji_name": "zulip", "emoji_code": "zulip"},
            upstream,
            text="Working",
            emoji=extra,
            changed=extra,
        )
        update(
            f"{WEB}/me/status",
            member,
            {"emoji_name": custom["emoji_name"]},
            upstream,
            text="Working",
            emoji=custom,
            changed=custom,
        )
        update(
            f"{WEB}/me/status",
            member,
            {"emoji_name": "", "emoji_code": "1", "reaction_type": "realm_emoji"},
            upstream,
            text="Working",
            emoji=cleared,
            changed=cleared,
        )
        update(
            f"{WEB}/{member.id}/status",
            admin,
            {"status_text": "Assigned"},
            upstream,
            text="Assigned",
            emoji=cleared,
            changed={"status_text": "Assigned"},
        )
        errors = [
            request(path, person, fields, upstream, 400)[0]
            for path, person, fields in (
                (f"{API}/{admin.id}/status", member, {"status_text": "Denied"}),
                (f"{API}/{foreign_id}/status", admin, {"status_text": "Denied"}),
                (f"{WEB}/me/status", member, {}),
                (f"{API}/me/status", member, {"status_text": "Denied", "emoji_code": "abc"}),
                (f"{API}/me/status", member, {"emoji_name": "missing-synthetic-emoji"}),
                (f"{WEB}/me/status", member, {**car, "emoji_code": "abc"}),
                (f"{API}/{member.id}/status", admin, {**car, "emoji_name": "zulip"}),
                (f"{API}/me/status", member, {**extra, "reaction_type": "invalid"}),
                (f"{API}/me/status", member, {**custom, "emoji_code": "0" + custom["emoji_code"]}),
                (f"{API}/me/status", member, {**custom, "emoji_name": "wrong-name"}),
                (f"{WEB}/{member.id}/status", admin, retired),
            )
        ]
        assert status_rows.get().status_text == "Assigned"
        events.assert_empty()
        set_policy(members.id)
        update(
            f"{API}/{member.id}/status",
            admin,
            {"status_text": "Restricted visibility"},
            upstream,
            text="Restricted visibility",
            emoji=cleared,
            changed={"status_text": "Restricted visibility"},
        )
        durations = []
        for index in range(6):
            fields = {"status_text": f"Synthetic status {index}"}
            durations.append(
                update(
                    f"{API}/me/status",
                    member,
                    fields,
                    upstream,
                    text=fields["status_text"],
                    emoji=cleared,
                    changed=fields,
                )
            )
        return errors, median(durations[2:])

    def ready(upstream: str) -> None:
        stable = 0

        def unauthenticated() -> bool:
            nonlocal stable
            response, peer = proxy.observe(
                "POST",
                member.host,
                {"Content-Type": "application/x-www-form-urlencoded"},
                f"{API}/me/status",
                body=urlencode({"status_text": "Probe"}),
            )
            stable = stable + 1 if (response[0], peer) == (401, upstream) else 0
            return stable >= 3

        wait_until(unauthenticated, timeout=30)

    try:
        for info, deactivated in ((custom, False), (retired, True)):
            emoji = RealmEmoji.objects.create(
                realm=realm,
                author=admin.user,
                name="synthetic-status-retired" if deactivated else "synthetic-status-active",
                file_name="synthetic.png",
                deactivated=deactivated,
            )
            custom_rows.append(emoji.id)
            info.update(
                emoji_name=emoji.name, emoji_code=str(emoji.id), reaction_type="realm_emoji"
            )
        original_guest_subs.update(active=False)
        ready(proxy.django_address)
        expected, django_ms = replay(proxy.django_address)
        with rust_http_service(
            {**environment, "ZULIP_RUST_USER_STATUS_EMOJI_CODES_FILE": str(emoji_codes_path)}
        ) as port:
            upstream = f"127.0.0.1:{port}"
            proxy.enable_routes((ROUTES,), port, upstreams_per_route=2)
            ready(upstream)
            actual, rust_ms = replay(upstream)
            assert actual == expected

        before = counters[member.id].sample()
        assert proxy.request("POST", member.host, member.basic, f"{API}/me/status")[0] == 502
        assert counters[member.id].sample().arrival == before.arrival
        proxy.disable_route(ROUTES)
        stable = 0

        def restored() -> bool:
            nonlocal stable
            if all(
                proxy.request("POST", member.host, {}, f"{path}/me/status")[0] in {401, 403}
                for path in (API, WEB)
            ):
                stable += 1
            else:
                stable = 0
            return stable >= 3

        wait_until(restored, timeout=30)
        update(
            f"{WEB}/me/status",
            member,
            {"status_text": ""},
            proxy.django_address,
            text="",
            emoji=cleared,
            changed={"status_text": ""},
        )
        activity.assert_empty()
        counters[member.id].verify_total(39)
        counters[admin.id].verify_total(12)
        assert events.count == 29
        print(
            f"{proxy.requests} status TLS requests, {activity.count} quota charges and activities, {events.count} viewer-scoped events"
        )
        print(
            f"Median status POST over four warmed samples: Django {django_ms:.2f} ms, Rust {rust_ms:.2f} ms"
        )
    finally:
        RealmEmoji.objects.filter(id__in=custom_rows).delete()
        original_guest_subs.update(active=True)
        status_rows.delete()
        if before_status is not None:
            before_status.save(force_insert=True)
        set_policy(before_policy)
