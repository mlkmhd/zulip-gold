# ruff: noqa: INP001
"""Exercise Rust's recent direct message snapshots without services."""

import ast
import json
import os
import random
import sys
import unittest
from collections import defaultdict
from importlib import util
from pathlib import Path
from types import ModuleType, SimpleNamespace
from typing import Protocol, TypeAlias, cast
from unittest.mock import patch

from typing_extensions import override

ROOT = Path(__file__).resolve().parents[2]


ConversationMap: TypeAlias = dict[frozenset[int], dict[str, object]]
Subscription: TypeAlias = tuple[int, int, bool]


class ConversationBridge(Protocol):
    def assembly_available(self) -> bool: ...

    def assemble(
        self, me: int, recent: dict[int, int], rows: object, /
    ) -> ConversationMap | None: ...

    def finalize(self, data: ConversationMap, /) -> list[dict[str, object]] | None: ...


class ConversationReference(Protocol):
    def assemble(
        self, user: SimpleNamespace, recent: dict[int, int], rows: list[Subscription], /
    ) -> ConversationMap: ...

    def post_process_state(
        self, user: None, state: dict[str, object], allow_null: bool, allow_empty: bool, /
    ) -> None: ...


def load_bridge(*, enabled: bool) -> ConversationBridge:
    path = ROOT / "zerver/lib/native_recent_conversations.py"
    spec = util.spec_from_file_location("native_recent_conversations", path)
    assert spec is not None and spec.loader is not None
    module = util.module_from_spec(spec)
    with patch.dict(os.environ, {"ZULIP_RUST_RECENT_CONVERSATIONS": str(int(enabled))}):
        spec.loader.exec_module(module)
    if not enabled:
        vars(module).update(_assembly_backend=None, _finalize_backend=None)
    return cast(ConversationBridge, module)


def load_reference() -> ConversationReference:
    workspace = Path(os.environ.get("ZULIP_RECENT_REFERENCE_DIR", ROOT / "zerver/lib"))
    message = workspace / "message.py"
    events = workspace / "events.py"
    message_ast = ast.parse(message.read_text(), filename=str(message))
    events_ast = ast.parse(events.read_text(), filename=str(events))
    recent_fn = next(
        node
        for node in message_ast.body
        if isinstance(node, ast.FunctionDef) and node.name == "get_recent_private_conversations"
    )
    # Compile only the Python-only row assembly, not Django's queries.
    positions = [
        (index, node.target.id)
        for index, node in enumerate(recent_fn.body)
        if isinstance(node, ast.AnnAssign) and isinstance(node.target, ast.Name)
    ]
    data_start = next(index for index, name in positions if name == "recipient_map")
    data_end = next(
        index
        for index in range(data_start, len(recent_fn.body))
        if isinstance(recent_fn.body[index], ast.For)
    )
    loop = recent_fn.body[data_end]
    assert isinstance(loop, ast.For)
    loop.iter = ast.copy_location(ast.Name(id="subscriptions", ctx=ast.Load()), loop.iter)
    recent_fn.name = "assemble"
    recent_fn.args.args = [
        ast.arg(arg=name)
        for name in ("user_profile", "recipient_to_max_message_id", "subscriptions")
    ]
    recent_fn.returns = None
    recent_fn.body = [*recent_fn.body[data_start : data_start + 2], loop, recent_fn.body[-1]]

    post_process_fn = next(
        node
        for node in events_ast.body
        if isinstance(node, ast.FunctionDef) and node.name == "post_process_state"
    )
    context = ModuleType("recent_conversations_reference")
    vars(context).update(
        Any=object,
        UserProfile=object,
        defaultdict=defaultdict,
        native_recent_conversations=load_bridge(enabled=False),
    )
    syntax = ast.fix_missing_locations(ast.Module([recent_fn, post_process_fn], []))
    exec(compile(syntax, str(message), "exec"), vars(context))  # noqa: S102
    return cast(ConversationReference, context)


class RecentConversationParityTest(unittest.TestCase):
    bridge: ConversationBridge
    reference: ConversationReference

    @classmethod
    @override
    def setUpClass(cls) -> None:
        cls.bridge = load_bridge(enabled=True)
        assert cls.bridge.assembly_available()
        cls.reference = load_reference()

    def compare(self, me: int, recent: dict[int, int], rows: list[tuple[int, int, bool]]) -> None:
        native = self.bridge.assemble(me, recent, rows)
        assert native is not None
        expected = self.reference.assemble(SimpleNamespace(id=me), recent, rows)
        self.assertEqual(list(native.items()), list(expected.items()))
        snapshot: dict[str, object] = {"raw_recent_private_conversations": expected}
        self.reference.post_process_state(None, snapshot, False, True)
        final = self.bridge.finalize(native)
        self.assertIsNotNone(final)
        self.assertEqual(json.dumps(final), json.dumps(snapshot["recent_private_conversations"]))

    def test_pin_self_and_equal_recency_order(self) -> None:
        recent = {55: 200, 61: 200, 31: 100, 63: 200, 86: -(2**63)}
        rows = [
            (55, 2, True),
            (61, 4, True),
            (61, 1, False),
            (61, 2, False),
            (31, 8, False),
            (31, 2, False),
            (63, 4, False),
            (63, 1, True),
            (63, 2, True),
            (86, 19, False),
        ]
        self.compare(2, recent, rows)
        state = self.bridge.assemble(2, recent, rows)
        assert state is not None
        rendered = self.bridge.finalize(state)
        self.assertEqual(
            rendered,
            [
                {"user_ids": [], "max_message_id": 200, "pinned": True},
                {"user_ids": [1, 4], "max_message_id": 200, "pinned": True},
                {"user_ids": [8], "max_message_id": 100, "pinned": False},
                {"user_ids": [19], "max_message_id": -(2**63), "pinned": False},
            ],
        )

    def test_seeded_conversation_rows(self) -> None:
        rng = random.Random(20261122)
        for _ in range(5000):
            me = rng.randrange(12)
            recent = {
                recipient: rng.randrange(10)
                for recipient in rng.sample(range(32), rng.randrange(18))
            }
            params = [(recipient, me, bool(rng.getrandbits(1))) for recipient in recent]
            rows = params + [
                (rng.choice([*recent, -1]), rng.randrange(12), bool(rng.getrandbits(1)))
                for _ in range(rng.randrange(45))
            ]
            rng.shuffle(rows)
            self.compare(me, recent, rows)

    def test_unusual_inputs_and_older_extension_defer(self) -> None:
        self.assertIsNone(self.bridge.assemble(1, {50: 2**80}, [(50, 1, True)]))
        self.assertIsNone(self.bridge.assemble(1, {50: 100}, [(50, 1, None)]))
        self.assertIsNone(
            self.bridge.finalize({frozenset({2**80}): {"max_message_id": 4, "pinned": False}})
        )
        disabled = load_bridge(enabled=False)
        self.assertFalse(disabled.assembly_available())
        self.assertIsNone(disabled.assemble(1, {}, []))
        self.assertIsNone(disabled.finalize({}))
        with patch.dict(sys.modules, {"_zulip_backend": ModuleType("previous_wheel")}):
            previous_wheel = load_bridge(enabled=True)
        self.assertFalse(previous_wheel.assembly_available())
        self.assertIsNone(previous_wheel.assemble(1, {}, []))
        self.assertIsNone(previous_wheel.finalize({}))
