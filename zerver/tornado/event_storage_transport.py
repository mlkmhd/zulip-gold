import socket
import subprocess
from collections.abc import Callable, Collection, Iterator, Mapping
from contextlib import contextmanager
from pathlib import Path
from typing import Any, cast

import orjson

from zerver.lib.native_event_queue import Acknowledgment

MAX_FRAME = 128 * 1024 * 1024
CONTROL_TIMEOUT = 5


class EventStorageError(RuntimeError):
    pass


class UnsupportedEventStoragePayloadError(ValueError):
    pass


class EventStorageProcess:
    def __init__(self, stream: socket.socket, stop_server: Callable[[], None]) -> None:
        self.stream = stream
        self.stop_server = stop_server
        self.failed = False

    def _read(self, size: int) -> bytearray:
        result = bytearray()
        while len(result) < size:
            data = self.stream.recv(min(size - len(result), 64 * 1024))
            if not data:
                raise EventStorageError("Rust event storage closed its socket")
            result.extend(data)
        return result

    def handshake(self) -> None:
        if self._read(4) != b"ZES1":
            raise EventStorageError("Invalid Rust event storage handshake")

    def request(self, operation: str, **fields: object) -> Any:
        if self.failed:
            raise EventStorageError("Rust event storage is unavailable")
        try:
            body = orjson.dumps({"op": operation, **fields})
        except orjson.JSONEncodeError as error:
            raise UnsupportedEventStoragePayloadError from error
        if len(body) > MAX_FRAME:
            raise UnsupportedEventStoragePayloadError
        try:
            self.stream.sendall(len(body).to_bytes(4, "big") + body)
            size = int.from_bytes(self._read(4), "big")
            if size == 0:
                raise EventStorageError("Empty Rust event storage reply")
            return orjson.loads(self._read(size))
        except (OSError, EventStorageError, orjson.JSONDecodeError) as error:
            self.failed = True
            self.stop_server()
            raise EventStorageError("Lost connection to Rust event storage") from error


class RemoteEventStorage:
    def __init__(self, process: EventStorageProcess, queue: str) -> None:
        self.process = process
        self.queue = queue

    def push(self, event: Mapping[str, Any], prepared_message: object | None, /) -> bool:
        try:
            return self.process.request("push", queue=self.queue, event=dict(event)) is True
        except UnsupportedEventStoragePayloadError:
            return False

    def acknowledge(self, cursor: int, /) -> Acknowledgment | None:
        if not -(2**63) <= cursor < 2**63:
            return None
        return cast(
            Acknowledgment, self.process.request("acknowledge", queue=self.queue, cursor=cursor)
        )

    def empty(self) -> bool:
        return self.process.request("empty", queue=self.queue) is True

    def contents(self, include_internal: bool, /) -> list[dict[str, Any]]:
        return cast(
            list[dict[str, Any]],
            self.process.request("contents", queue=self.queue, include_internal=include_internal),
        )

    def snapshot(self, queue_id: str, /) -> dict[str, Any]:
        assert self.queue == queue_id
        return cast(dict[str, Any], self.process.request("snapshot", queue=self.queue))

    def close(self) -> None:
        self.process.request("drop", queues=[self.queue])


_process: EventStorageProcess | None = None


def remote_storage_enabled() -> bool:
    return _process is not None


def push_remote_event(event: Mapping[str, Any], queues: list[str]) -> list[bool] | None:
    assert _process is not None
    try:
        return cast(list[bool], _process.request("push_many", queues=queues, event=dict(event)))
    except UnsupportedEventStoragePayloadError:
        return None


def restore_remote_storage(snapshot: dict[str, Any]) -> RemoteEventStorage | None:
    if _process is None:
        return None
    queue = snapshot["id"]
    try:
        if _process.request("restore", queue=queue, snapshot=snapshot) is True:
            return RemoteEventStorage(_process, queue)
    except UnsupportedEventStoragePayloadError:
        pass
    return None


def drop_remote_queues(queue_ids: Collection[str]) -> None:
    if _process is not None and queue_ids:
        _process.request("drop", queues=list(queue_ids))


@contextmanager
def start_event_storage(program: Path, stop_server: Callable[[], None]) -> Iterator[None]:
    global _process
    assert _process is None
    parent, child = socket.socketpair()
    with parent, child:
        parent.settimeout(CONTROL_TIMEOUT)
        fd = child.fileno()
        process = subprocess.Popen([program], stdin=fd, stdout=fd, start_new_session=True)
        child.close()
        storage = EventStorageProcess(parent, stop_server)
        try:
            storage.handshake()
            _process = storage
            yield
        finally:
            _process = None
            parent.close()
            try:
                process.wait(timeout=CONTROL_TIMEOUT)
            except subprocess.TimeoutExpired:
                process.kill()
                process.wait()
