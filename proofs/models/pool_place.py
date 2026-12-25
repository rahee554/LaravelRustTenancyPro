"""Model of the memory of places, src/pool/places.rs as it is on 2026-12-25 (called P), and of how
src/pool/budget.rs (called B) uses it.

A place is a server, a database name and an engine. The memory holds, for each tenant, the newest place this process
has read and `done`, the end of the read that saw it and ended last. It is under the same lock as the pools, so a
call is one step. The moments are numbers from one counter of the process (read_time.rs).

Left out: a process that has not read the new place yet cannot know that its record is old.
"""
from typing import NamedTuple

from proofs.models import pool


class Read(NamedTuple):
    begun: int
    saw: int           # when the database answered; the code does not know it, only that it is between the two others
    done: int


class Seen(NamedTuple):
    place: int
    done: int


def outdated(seen, forgotten, place, read):
    """P `is_outdated`. `seen` is None for a tenant that is not remembered, `forgotten` is None until one was
    forgotten."""
    if seen is None:
        return forgotten is not None and not pool.is_before(forgotten, read.begun)
    return seen.place != place and not pool.is_before(seen.done, read.begun)


def admit(seen, forgotten, place, read):
    """P `admit`: (what is remembered now, whether the record may be used)."""
    if outdated(seen, forgotten, place, read):
        return seen, False
    if seen is not None and seen.place == place:
        return Seen(place, max(seen.done, read.done)), True
    return Seen(place, read.done), True


def make_room(ends, forgotten, most):
    """P `make_room`: `ends` has the `done` of every remembered tenant. (the ones that stay, forgotten)."""
    if len(ends) < most:
        return ends, forgotten
    last = sorted(ends)[len(ends) // 2]
    return tuple(end for end in ends if end > last), last if forgotten is None else max(forgotten, last)


def acquire(seen, forgotten, slots, tenant, settings, older, read, room):
    """B `acquire_read`: (remembered, slots, answer). The memory is asked before any pool is touched."""
    seen, admitted = admit(seen, forgotten, settings.place, read)
    if not admitted:
        return seen, slots, 'settings changed'
    slots, answer = pool.acquire(slots, tenant, settings, older, room)
    return seen, slots, answer
