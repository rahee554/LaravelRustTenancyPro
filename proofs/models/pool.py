"""Model of the tenant pool budget, src/pool/budget.rs as it is on 2026-12-25 (called B).

Every call runs under one lock (B:190, B:302, lease.rs:48), so a call is one step and the calls of all threads can come
in any order. A request holds a lease for as long as its handler runs, and a transaction lives inside the handler.

`acquire` never waits: a request that gets no pool is refused at once (503). Waiting with a time limit happens later,
for a connection inside the leased pool, in the framework, and is not modelled.

Left out: another database engine or directory (refused, B:188 and B:204), work started with `tokio::spawn` (it holds no lease,
src/pool/mod.rs:46), and connections that an evicted pool still has to close.
A record from before the tenant moved is refused before any of this (B:194): see `pool_place.py`.
"""
from typing import NamedTuple


class Settings(NamedTuple):
    place: int         # server, database name and engine
    login: int         # user and password


class Slot(NamedTuple):
    tenant: int
    settings: Settings # the settings the pool was registered with
    leases: int


def capacity(per_pool, total, pools):
    """limits.rs:91, or None when limits.rs:43 refuses the numbers."""
    if per_pool == 0 or total < per_pool or pools == 0:
        return None
    return min(pools, total // per_pool)


def is_before(done, begun):
    """read_time.rs: a read that was done at `done` is before one that had begun at `begun`. The moments are numbers
    from one counter of the process, taken before and after each read of a tenant's record."""
    return done < begun


def acquire(slots, tenant, settings, older, room):
    """(slots, answer). `slots` is ordered from least to most recently used. `older`: the record behind `settings`
    was read before the one the tenant's open pool was registered with (`is_before`). The record names the newest known
    place: `pool_place.acquire` has refused any other."""
    kept = list(slots)
    for slot in slots:
        if slot.tenant != tenant:
            continue
        if slot.settings == settings:                            # B:207
            kept.remove(slot)
            return tuple(kept) + (slot._replace(leases=slot.leases + 1),), 'leased'
        if older and slot.settings.place == settings.place:      # B:208
            # The open pool has a newer login: it is used as it is.
            kept.remove(slot)
            return tuple(kept) + (slot._replace(leases=slot.leases + 1),), 'leased'
        if slot.leases > 0:
            if slot.settings.place != settings.place:            # B:232
                return slots, 'settings changed'
            # B:218. Only the login changed: registered over the same name, the leases stay.
            kept.remove(slot)
            return tuple(kept) + (Slot(tenant, settings, slot.leases + 1),), 'leased'
        kept.remove(slot)
    while len(kept) >= room:                                     # B:247
        idle = [slot for slot in kept if slot.leases == 0]
        if not idle:
            return tuple(kept), 'exhausted'
        kept.remove(idle[0])                                     # B:260: the least recently used one
    return tuple(kept) + (Slot(tenant, settings, 1),), 'leased'


def release(slots, tenant):
    """lease.rs:47."""
    slot = next(s for s in slots if s.tenant == tenant)
    return tuple(s for s in slots if s != slot) + (slot._replace(leases=slot.leases - 1),)


def evict(slots, tenant):
    """B:301: (slots, whether it was removed)."""
    for slot in slots:
        if slot.tenant == tenant and slot.leases == 0:
            return tuple(s for s in slots if s != slot), True
    return slots, False
