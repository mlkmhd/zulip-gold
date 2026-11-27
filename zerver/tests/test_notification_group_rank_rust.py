import itertools
from collections.abc import Iterator
from importlib import import_module
from unittest import SkipTest

from zerver.lib.notification_data import MentionedUserGroup
from zerver.lib.test_classes import ZulipTestCase


class NotificationGroupRankRustTest(ZulipTestCase):
    def test_prepared_candidates_keep_first_minimum_and_iteration_order(self) -> None:
        try:
            backend = import_module("_zulip_backend")
        except ImportError as error:
            raise SkipTest("Rust notification group ranking unavailable") from error
        select = getattr(backend, "select_prepared_notification_group", None)
        if not callable(select):
            raise SkipTest("Rust notification group ranking unavailable")

        for sizes in itertools.chain.from_iterable(
            itertools.product((0, 2, 4), repeat=length) for length in range(5)
        ):
            rows = [MentionedUserGroup(index, str(index), size) for index, size in enumerate(sizes)]
            visited: list[MentionedUserGroup] = []

            def candidates(
                source: list[MentionedUserGroup], observed: list[MentionedUserGroup]
            ) -> Iterator[MentionedUserGroup]:
                for row in source:
                    observed.append(row)
                    yield row

            self.assertIs(
                select(candidates(rows, visited)),
                min(rows, key=lambda row: row.members_count, default=None),
            )
            self.assertEqual(visited, rows)

        def missing_group() -> Iterator[MentionedUserGroup]:
            yield MentionedUserGroup(1, "first", 0)
            raise KeyError(2)

        with self.assertRaisesRegex(KeyError, "2"):
            select(missing_group())
