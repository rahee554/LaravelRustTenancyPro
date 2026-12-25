"""The tenant pool budget (`models/pool.py`).

Bound: four tenants, a budget of up to three pools, up to two leases on a pool and three versions of a tenant's
settings: the first, one with another login and one on another server.
Every such state is checked, reached or not, so the contracts hold after any number of calls. The rule about the
numbers and the order of two reads are checked separately.
"""
from itertools import permutations, product

from proofs.models import pool as p

TENANTS, LEASES = range(4), range(3)
SETTINGS = [p.Settings(0, 0), p.Settings(0, 1), p.Settings(1, 0)]
BUDGETS = [slots for n in range(4) for who in permutations(TENANTS, n)
           for slots in product(*[[p.Slot(t, s, l) for s in SETTINGS for l in LEASES] for t in who])]


# (began, saw the row, done): the database answers at some moment in between.
READS = [(a, b, c) for a in range(12) for b in range(a, 12) for c in range(b, 12)]
# Every state with every budget it fits in.
STATES = [(slots, room) for slots in BUDGETS for room in (1, 2, 3) if len(slots) <= room]


def leased(slots):
    return {(s.tenant, s.settings, s.leases) for s in slots if s.leases}


def acquired(answer, state, tenant, settings, older):
    slots, room = state
    after, says = answer
    before = next((s for s in slots if s.tenant == tenant), None)
    others = {s for s in leased(slots) if s[0] != tenant}
    if len(after) > room or not others <= leased(after):
        return False
    if before and before.leases and before.settings.place != settings.place:
        return says == 'settings changed' and after == slots
    full = not before and len(slots) == room and all(s.leases for s in slots)
    if full:
        return says == 'exhausted' and after == slots
    # Only an older login is set aside, for the newer one of the same database.
    if older and before and before.settings.place == settings.place:
        settings = before.settings
    # Served: one lease more on the right settings, as the most recently used, and at most the oldest idle pool gone.
    gone = [s for s in slots if s.tenant not in {a.tenant for a in after}]
    idle = [s for s in slots if not s.leases]
    leases = before.leases + 1 if before else 1
    return says == 'leased' and after[-1] == p.Slot(tenant, settings, leases) and (
        gone == (idle[:1] if not before and len(slots) == room else []))


CONTRACTS = [
    dict(
        id='pool-numbers-fit-the-budget',
        says='The number of pools times the connections of one pool never exceeds the total, there is always room for '
             'one pool, and numbers that allow none are refused.',
        function='proofs.models.pool:capacity',
        inputs={'per_pool': range(40, -1, -1), 'total': range(200, -1, -1), 'pools': range(0, 41)},
        ensures=lambda n, per_pool, total, pools: n is None if 0 in (per_pool, pools) or total < per_pool else (
            1 <= n <= pools and n * per_pool <= total and (n == pools or (n + 1) * per_pool > total)),
    ),
    dict(
        id='acquire-keeps-the-budget-and-the-leased-pools',
        says='A request gets a pool on its own settings, or is refused at once because every pool is in use or its '
             'own is in use on another server. A changed login alone is served and keeps the leases; an older login is '
             'served on the newer one and never replaces it. There are never more pools than allowed, a pool in use is never closed, and the pool that '
             'makes room is the idle one that was used least recently.',
        function='proofs.models.pool:acquire',
        inputs={'state': STATES, 'tenant': TENANTS, 'settings': SETTINGS, 'older': [False, True]},
        call=lambda f, state, tenant, settings, older: f(state[0], tenant, settings, older, state[1]),
        ensures=acquired,
    ),
    dict(
        id='an-older-read-is-really-older',
        says='A record is only called older when the other one was seen in the database later. A read that began after '
             'the other had ended is always recognised as the later one.',
        function='proofs.models.pool:is_before',
        # When a read began, saw the row and was done, for the record at hand and for the registered one.
        inputs={'mine': READS, 'other': READS},
        call=lambda f, mine, other: f(mine[2], other[0]),
        ensures=lambda older, mine, other: mine[1] < other[1] if older else mine[2] >= other[0],
    ),
    dict(
        id='evict-spares-a-pool-in-use',
        says='Evicting removes the pool of that tenant only when nobody uses it, and never another one.',
        function='proofs.models.pool:evict',
        inputs={'slots': BUDGETS, 'tenant': TENANTS},
        ensures=lambda answer, slots, tenant: answer[1] is any(s.tenant == tenant and not s.leases for s in slots)
        and answer[0] == tuple(s for s in slots if s.tenant != tenant or s.leases),
    ),
    dict(
        id='release-gives-back-one-lease',
        says='The end of a request takes one lease from its own pool and closes nothing.',
        function='proofs.models.pool:release',
        inputs={'slots': BUDGETS, 'tenant': TENANTS},
        requires=lambda slots, tenant: any(s.tenant == tenant and s.leases for s in slots),
        ensures=lambda after, slots, tenant: sorted(after) == sorted(
            s._replace(leases=s.leases - 1) if s.tenant == tenant else s for s in slots)
        and after[-1].tenant == tenant,
    ),
]
