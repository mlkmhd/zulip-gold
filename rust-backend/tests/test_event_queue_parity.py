# ruff: noqa: INP001
"""Compare in-process queue semantics with the checked-out Python code."""

import ast
import json
import logging
import os
import random
import unittest
from collections import deque
from collections.abc import Mapping, MutableMapping
from copy import deepcopy
from importlib import util
from pathlib import Path
from types import ModuleType, SimpleNamespace
from typing import Literal, Protocol, TypeAlias, cast
from unittest.mock import Mock, patch

from typing_extensions import override

ROOT = Path(__file__).resolve().parents[2]


Event: TypeAlias = dict[str, object]
Acknowledgment: TypeAlias = Literal["accepted", "stale", "missing"]
QueueSweep: TypeAlias = tuple[set[str], set[int], set[int], set[str], set[int]]


class NativeStorage(Protocol):
    def push(self, event: Event, prepared_message: object, /) -> bool: ...

    def contents(self, include_internal: bool, /) -> list[Event]: ...


class QueueBridge(Protocol):
    _backend: ModuleType | None
    _fold_backend: ModuleType | None
    _merge_backend: ModuleType | None
    _ack_backend: ModuleType | None

    def classify(self, event: object, /) -> str | None: ...

    def fold_flag_event(self, previous: object, current: object, /) -> bool: ...

    def merge(self, queue: object, virtual_events: object, /) -> list[Event] | None: ...

    def public_events(self, events: list[Event], /) -> list[Event] | None: ...

    def acknowledge(
        self, queue: object, newest: int | None, through: int, /
    ) -> tuple[int | None, Acknowledgment] | None: ...

    def restore_storage(self, snapshot: dict[str, object], /) -> NativeStorage | None: ...

    def prepare_storage_message(self, message: Event, /) -> object | None: ...

    def plan_gc(
        self, clients: object, now: float, offline_timeout: int, /
    ) -> QueueSweep | None: ...

    def collect(
        self,
        expired: set[str],
        user_index: tuple[object, set[int]],
        realm_index: tuple[object, set[int]],
        clients: object,
        web_reload_clients: object,
        hooks: object,
        /,
    ) -> bool: ...


class Queue(Protocol):
    def push(self, event: Event, /) -> None: ...

    def to_dict(self) -> dict[str, object]: ...

    def contents(self, include_internal: bool = False, /) -> list[Event]: ...

    def prune(self, through: int, /) -> None: ...

    def acknowledge(self, through: int, /) -> Acknowledgment: ...


class QueueFactory(Protocol):
    def __call__(self, queue_id: str, /) -> Queue: ...

    def from_dict(self, data: dict[str, object], /) -> Queue: ...


class QueueFixture(Protocol):
    EventQueue: QueueFactory

    def restore_event_queue(self, data: dict[str, object], /) -> Queue: ...

    def compute_full_event_type(self, event: Event, /) -> str: ...

    def fetch_events(
        self,
        *,
        queue_id: str,
        dont_block: bool,
        last_event_id: int,
        user_profile_id: int,
        new_queue_data: None,
        client_type_name: str,
        handler_id: int,
    ) -> dict[str, object]: ...


class FixtureJsonableError(Exception):
    pass


class FixtureRemoteEventStorage:
    pass


def load_bridge(
    *,
    enabled: bool,
    prepared: bool = False,
    acknowledge: bool = False,
    gc: bool = False,
    polling: bool = False,
    storage: bool = False,
) -> QueueBridge:
    path = ROOT / "zerver/lib/native_event_queue.py"
    spec = util.spec_from_file_location("native_event_queue", path)
    assert spec is not None and spec.loader is not None
    module = util.module_from_spec(spec)
    with patch.dict(
        os.environ,
        {
            "ZULIP_RUST_EVENT_QUEUE": str(int(enabled)),
            "ZULIP_RUST_PREPARED_EVENT_CLASSIFICATION": "0",
            "ZULIP_RUST_PREPARED_EVENT_FOLD": "1" if prepared else "0",
            "ZULIP_RUST_PREPARED_EVENT_MERGE": "1" if prepared else "0",
            "ZULIP_RUST_EVENT_ACKNOWLEDGMENT": "1" if acknowledge else "0",
            "ZULIP_RUST_EVENT_QUEUE_GC": "1" if gc else "0",
            "ZULIP_RUST_EVENT_POLLING": "1" if polling else "0",
            "ZULIP_RUST_EVENT_STORAGE": "1" if storage else "0",
        },
    ):
        spec.loader.exec_module(module)
    return cast(QueueBridge, module)


def load_queue(source: Path, bridge: QueueBridge, access_client: object = None) -> QueueFixture:
    module = ModuleType("queue_formatters")
    vars(module).update(
        deque=deque,
        Mapping=Mapping,
        MutableMapping=MutableMapping,
        Any=object,
        copy=SimpleNamespace(deepcopy=deepcopy),
        native_event_queue=bridge,
        # This fixture compares in-process storage implementations.
        RemoteEventStorage=FixtureRemoteEventStorage,
        restore_remote_storage=lambda _snapshot: None,
        JsonableError=FixtureJsonableError,
        access_client_descriptor=access_client,
        logging=logging,
        _=str,
    )
    tree = ast.parse(source.read_text(), filename=str(source))
    queue_parts = {
        "EventQueue",
        "RustStoredEventQueue",
        "compute_full_event_type",
        "fetch_events",
        "prune_internal_data",
        "restore_event_queue",
    }
    nodes: list[ast.stmt] = [
        node
        for node in tree.body
        if isinstance(node, (ast.ClassDef, ast.FunctionDef)) and node.name in queue_parts
    ]
    exec(compile(ast.Module(nodes, []), str(source), "exec"), vars(module))  # noqa: S102
    return cast(QueueFixture, module)


class EventQueueParityTest(unittest.TestCase):
    bridge: QueueBridge
    native: QueueFixture
    reference: QueueFixture

    @classmethod
    @override
    def setUpClass(cls) -> None:
        current = ROOT / "zerver/tornado/event_queue.py"
        baseline = Path(os.environ.get("ZULIP_QUEUE_REFERENCE", current))
        cls.bridge = load_bridge(enabled=True)
        assert cls.bridge._backend is not None
        cls.native = load_queue(current, cls.bridge)
        cls.reference = load_queue(baseline, load_bridge(enabled=False))

    def test_seeded_queue_operations(self) -> None:
        self._assert_seeded_queue_operations(self.native)

    def _assert_seeded_queue_operations(self, native: QueueFixture) -> None:
        rng = random.Random(51820)
        for _ in range(2000):
            rust = native.EventQueue("test")
            python = self.reference.EventQueue("test")
            for n in range(rng.randrange(1, 31)):
                kind = rng.choice(
                    ("update_message_flags", "update_message_flags", "message", "heartbeat")
                )
                event: dict[str, object] = {"type": kind}
                if kind == "update_message_flags":
                    event.update(
                        flag=rng.choice(("read", "starred", "collapsed")),
                        operation=rng.choice(("add", "remove")),
                        all=rng.randrange(8) == 0,
                        messages=rng.sample(range(100), rng.randrange(10)),
                    )
                    if rng.getrandbits(1):
                        event["timestamp"] = n
                if kind == "message":
                    event.update(message={"content": "Local sample"}, internal_data={"flag": True})
                self.assertEqual(
                    self.bridge.classify(event), self.reference.compute_full_event_type(event)
                )
                rust.push(deepcopy(event))
                python.push(deepcopy(event))
                if n % 7 == 4:
                    self.assertEqual(json.dumps(rust.to_dict()), json.dumps(python.to_dict()))
                    self.assertEqual(json.dumps(rust.contents()), json.dumps(python.contents()))
                    rust.prune(n - 3)
                    python.prune(n - 3)
            self.assertEqual(json.dumps(rust.contents(True)), json.dumps(python.contents(True)))
            self.assertEqual(json.dumps(rust.to_dict()), json.dumps(python.to_dict()))

    def test_prepared_folding_and_merging_match_seeded_reference(self) -> None:
        bridge = load_bridge(enabled=False, prepared=True)
        self.assertIsNone(bridge._backend)
        self.assertIsNotNone(bridge._fold_backend)
        self.assertIsNotNone(bridge._merge_backend)
        path = ROOT / "zerver/tornado/event_queue.py"
        native = load_queue(path, bridge)
        self._assert_seeded_queue_operations(native)

    def test_native_storage_matches_reference_through_snapshot_and_cursor_operations(self) -> None:
        path = ROOT / "zerver/tornado/event_queue.py"
        fixture = load_queue(path, load_bridge(enabled=False, storage=True))
        rng = random.Random(51182)
        for _ in range(200):
            reference = self.reference.EventQueue("restored")
            stored = fixture.restore_event_queue(reference.to_dict())
            self.assertEqual(type(stored).__name__, "RustStoredEventQueue")
            for index in range(20):
                event: Event
                if rng.randrange(3):
                    event = {
                        "type": "update_message_flags",
                        "all": rng.randrange(8) == 0,
                        "operation": rng.choice(("add", "remove")),
                        "flag": rng.choice(("read", "starred")),
                        "messages": rng.sample(range(100), 3),
                    }
                    if rng.getrandbits(1):
                        event["timestamp"] = index
                else:
                    event = {
                        "type": "message",
                        "message": {"content": "آزمایش", "id": index},
                        "internal_data": {"email_notified": True},
                    }
                reference.push(deepcopy(event))
                stored.push(deepcopy(event))
                self.assertEqual(json.dumps(stored.to_dict()), json.dumps(reference.to_dict()))
                if index % 4 == 2:
                    stored = fixture.restore_event_queue(json.loads(json.dumps(stored.to_dict())))
                    self.assertEqual(type(stored).__name__, "RustStoredEventQueue")
                    self.assertEqual(stored.contents(), reference.contents())
                    cursor = rng.randrange(-1, index + 3)
                    self.assertEqual(stored.acknowledge(cursor), reference.acknowledge(cursor))
            self.assertEqual(stored.contents(True), reference.contents(True))
            self.assertEqual(type(vars(stored)["_storage"]).__name__, "RustEventStorage")

    def test_native_storage_restores_virtual_ties_and_falls_back_for_unusual_values(self) -> None:
        path = ROOT / "zerver/tornado/event_queue.py"
        fixture = load_queue(path, load_bridge(enabled=False, storage=True))
        initial = {
            "id": "restored",
            "next_event_id": 8,
            "queue": [{"type": "heartbeat", "id": 3}, {"type": "heartbeat", "id": 5}],
            "virtual_events": {
                "replaced": {"type": "fixture", "id": 5, "value": "discarded"},
                "earlier": {"type": "fixture", "id": 1},
                "last": {"type": "fixture", "id": 5, "value": "last virtual"},
            },
        }
        reference = self.reference.EventQueue.from_dict(deepcopy(initial))
        stored = fixture.restore_event_queue(deepcopy(initial))
        self.assertEqual(stored.acknowledge(0), reference.acknowledge(0))
        self.assertEqual(stored.contents(True), reference.contents(True))
        self.assertNotIn("newest_pruned_id", stored.to_dict())
        self.assertEqual(type(vars(stored)["_storage"]).__name__, "RustEventStorage")

        marker = object()
        payload = {"type": "fixture", "value": marker}
        stored.push(payload)
        reference.push(payload)
        self.assertEqual(stored.to_dict(), reference.to_dict())
        self.assertEqual(stored.contents(True), reference.contents(True))
        self.assertEqual(type(vars(stored)["_storage"]).__name__, "EventQueue")

        stored = fixture.restore_event_queue(deepcopy(initial))
        reference = self.reference.EventQueue.from_dict(deepcopy(initial))
        self.assertEqual(stored.acknowledge(2**80), reference.acknowledge(2**80))
        self.assertEqual(stored.to_dict(), reference.to_dict())

    def test_native_storage_uses_only_the_matching_prepared_message(self) -> None:
        bridge = load_bridge(enabled=False, storage=True)
        snapshot = self.reference.EventQueue("test").to_dict()
        original: Event = {"content": "original payload"}
        prepared = bridge.prepare_storage_message(original)
        assert prepared is not None
        storage = bridge.restore_storage(snapshot)
        assert storage is not None
        self.assertTrue(storage.push({"type": "message", "message": original}, prepared))
        redacted = {"content": "alternate payload"}
        self.assertTrue(storage.push({"type": "message", "message": redacted}, prepared))
        self.assertEqual(
            storage.contents(False),
            [
                {"type": "message", "message": original, "id": 0},
                {"type": "message", "message": redacted, "id": 1},
            ],
        )

    def test_restore_preserves_collisions_and_exact_event_instances(self) -> None:
        earlier = {"id": 2, "type": "heartbeat"}
        real = {"id": 4, "type": "message", "internal_data": {"flag": True}}
        virtual = {
            "old": {"id": 4, "type": "old"},
            "latest": {"id": 4, "type": "latest"},
            "early": {"id": 3, "type": "early"},
        }
        state = {
            "queue": [earlier, real],
            "virtual_events": virtual,
            "id": "restored",
            "next_event_id": 6,
            "newest_pruned_id": -1,
        }
        expected = self.reference.EventQueue.from_dict(state).contents(True)
        merged = self.bridge.merge(deque([earlier, real]), virtual)
        assert merged is not None
        self.assertEqual(merged, expected)
        self.assertIs(merged[0], earlier)
        self.assertIs(merged[1], virtual["early"])
        self.assertIs(merged[2], real)
        self.assertIs(merged[3], virtual["latest"])
        public = self.native.EventQueue.from_dict(state).contents(False)
        self.assertNotIn("internal_data", public[2])
        self.assertIn("internal_data", real)

    def test_poll_acknowledgment_matches_python_and_keeps_virtual_events(self) -> None:
        path = ROOT / "zerver/tornado/event_queue.py"
        bridge = load_bridge(enabled=False, acknowledge=True)
        self.assertIsNotNone(bridge._ack_backend)
        self.assertEqual(bridge.acknowledge(deque([{"id": 0}]), -1, 0), (0, "accepted"))
        fixture = load_queue(path, bridge)
        reference = load_queue(path, load_bridge(enabled=False))
        for newest in (None, -1):
            with self.subTest(newest=newest):
                initial = {
                    "queue": [{"id": n, "type": "heartbeat"} for n in (1, 3, 3, 5)],
                    "virtual_events": {"flags/add/read": {"id": 6}},
                    "id": "restored",
                    "next_event_id": 7,
                    "newest_pruned_id": newest,
                }
                rust = fixture.EventQueue.from_dict(deepcopy(initial))
                python = reference.EventQueue.from_dict(deepcopy(initial))
                for cursor in (-2, -1, 0, 1, 1, 0, 4, 3, 8, 5, 6):
                    self.assertEqual(rust.acknowledge(cursor), python.acknowledge(cursor))
                    self.assertEqual(rust.to_dict(), python.to_dict())
                self.assertEqual(rust.to_dict()["virtual_events"], initial["virtual_events"])

    def test_unsupported_cursor_defers_before_mutating(self) -> None:
        bridge = load_bridge(enabled=False, acknowledge=True)
        queue = deque([{"id": 0}, {"id": 2**80}])
        self.assertIsNone(bridge.acknowledge(queue, -1, 0))
        self.assertEqual(list(queue), [{"id": 0}, {"id": 2**80}])

    def test_native_gc_prunes_indexes_before_notifying_owners(self) -> None:
        def descriptor(
            id: str, user: int, timeout: int, *, connected: bool = False, offline: bool = False
        ) -> SimpleNamespace:
            return SimpleNamespace(
                event_queue=SimpleNamespace(id=id),
                user_profile_id=user,
                realm_id=11,
                queue_timeout=timeout,
                last_connection_time=100.25,
                current_handler_id=0 if connected else None,
                offline=offline,
            )

        clients = {
            "expired": descriptor("expired", 41, 10),
            "last": descriptor("last", 42, 10, offline=True),
            "mobile": descriptor("mobile", 41, 30),
            "connected": descriptor("connected", 41, 10, connected=True),
            "already_offline": descriptor("already_offline", 43, 30, offline=True),
        }
        bridge = load_bridge(enabled=False, gc=True)
        sweep = bridge.plan_gc(clients, 110.25, 10)
        self.assertEqual(sweep, ({"expired", "last"}, {41, 42}, {11}, {"mobile"}, {41}))
        assert sweep is not None
        expired, affected_users, affected_realms, _, _ = sweep
        user_index = {
            41: [clients[id] for id in ("expired", "mobile", "connected")],
            42: [clients["last"]],
            43: [clients["already_offline"]],
        }
        realm_index = {11: list(clients.values())}
        web_reload = dict.fromkeys(clients, True)
        seen = []

        def hook(owner: int, client: SimpleNamespace, is_last: bool) -> None:
            id = client.event_queue.id
            self.assertIs(clients[id], client)
            self.assertNotIn(id, web_reload)
            self.assertNotIn(42, user_index)
            self.assertEqual(user_index[41], [clients["mobile"], clients["connected"]])
            self.assertEqual(
                realm_index[11], [clients[id] for id in ("mobile", "connected", "already_offline")]
            )
            seen.append((owner, id, is_last))

        self.assertTrue(
            bridge.collect(
                expired,
                (user_index, affected_users),
                (realm_index, affected_realms),
                clients,
                web_reload,
                [hook],
            )
        )
        self.assertEqual(
            seen, [(41 if id == "expired" else 42, id, id == "last") for id in expired]
        )
        self.assertEqual(set(clients), {"mobile", "connected", "already_offline"})
        self.assertEqual(set(web_reload), set(clients))

    def test_fetch_events_validates_cursor_before_connecting_an_async_handler(self) -> None:
        for polling in (False, True):
            for acknowledge in (False, True):
                with self.subTest(polling=polling, acknowledge=acknowledge):
                    self._assert_fetch_events_validates_cursor(
                        polling=polling, acknowledge=acknowledge
                    )

    def _assert_fetch_events_validates_cursor(self, *, polling: bool, acknowledge: bool) -> None:
        path = ROOT / "zerver/tornado/event_queue.py"
        bridge = load_bridge(enabled=True, acknowledge=acknowledge, polling=polling)
        client = Mock()
        access_client = Mock(return_value=client)
        fixture = load_queue(path, bridge, access_client)
        queue = fixture.EventQueue("test")
        queue.push({"type": "message", "message": {"content": "Fixture"}, "internal_data": {}})
        client.event_queue = queue
        client.events_for_client.side_effect = queue.contents
        client.finish_current_handler.return_value = False

        def poll(cursor: int, *, dont_block: bool = False) -> dict[str, object]:
            return fixture.fetch_events(
                queue_id="test",
                dont_block=dont_block,
                last_event_id=cursor,
                user_profile_id=41,
                new_queue_data=None,
                client_type_name="test client",
                handler_id=3,
            )

        response = poll(-1)
        self.assertEqual(response["type"], "response")
        self.assertEqual(
            response["response"],
            {"events": [{"type": "message", "message": {"content": "Fixture"}, "id": 0}]},
        )
        access_client.assert_called_with(41, "test")
        self.assertEqual(poll(0), {"type": "async"})
        client.connect_handler.assert_called_once_with(3, "test client")

        client.finish_current_handler.reset_mock()
        for cursor, error in [
            (-1, "An event newer than -1 has already been pruned!"),
            (1, "Event 1 was not in this queue"),
        ]:
            response = poll(cursor)
            self.assertEqual(response["type"], "error")
            self.assertEqual(str(response["exception"]), error)
        client.finish_current_handler.assert_not_called()
        client.connect_handler.assert_called_once()
        self.assertEqual(poll(0, dont_block=True)["response"], {"events": []})

    def test_public_events_only_copy_messages_with_private_metadata(self) -> None:
        heartbeat: Event = {"type": "heartbeat", "id": 0}
        clean: Event = {"type": "message", "id": 1}
        content = {"sender_id": 41, "content": "Local sample"}
        private: Event = {
            "type": "message",
            "id": 2,
            "message": content,
            "internal_data": {"push_notified": True},
        }
        heartbeats = [heartbeat]
        self.assertIs(self.bridge.public_events(heartbeats), heartbeats)
        events = [heartbeat, clean, private]
        result = self.bridge.public_events(events)
        assert result is not None
        self.assertIsNot(result, events)
        self.assertIs(result[0], heartbeat)
        self.assertIs(result[1], clean)
        self.assertIs(result[2]["message"], content)
        self.assertNotIn("internal_data", result[2])
        self.assertIn("internal_data", private)
        self.assertIsNone(self.bridge.public_events([heartbeat, {"id": 5}]))

    def test_flag_folding_keeps_list_aliases_and_last_available_timestamp(self) -> None:
        ids = [41]
        previous = {"messages": ids, "timestamp": 2, "id": 0}
        self.assertTrue(self.bridge.fold_flag_event(previous, {"id": 3, "messages": [21, 25]}))
        self.assertEqual(previous, {"messages": [41, 21, 25], "timestamp": 2, "id": 3})
        self.assertIs(previous["messages"], ids)
        self.assertTrue(
            self.bridge.fold_flag_event(previous, {"id": 4, "messages": ids, "timestamp": 5})
        )
        self.assertEqual(previous, {"messages": [41, 21, 25, 41, 21, 25], "timestamp": 5, "id": 4})

    def test_old_extension_and_unusual_state_defer(self) -> None:
        event = {"type": "update_message_flags", "all": 1, "operation": "add", "flag": "read"}
        self.assertIsNone(self.bridge.classify(event))
        self.assertEqual(self.native.compute_full_event_type(event), "all_flags/read/add")
        wide = deque([{"id": 2**80, "type": "heartbeat"}])
        self.assertIsNone(self.bridge.merge(wide, {}))
        previous = {"messages": [3], "id": 0}
        self.assertFalse(self.bridge.fold_flag_event(previous, {"id": 1, "messages": (2,)}))
        self.assertEqual(previous, {"messages": [3], "id": 0})
        with patch.object(self.bridge, "_backend", SimpleNamespace()):
            self.assertIsNone(self.bridge.classify({"type": "heartbeat"}))
            self.assertFalse(self.bridge.fold_flag_event({}, {}))
            self.assertIsNone(self.bridge.merge(deque(), {}))
