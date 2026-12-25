"""A record from before a move never brings the old database back (`models/pool_place.py`).

Bound: seven moments and three places. The code only compares moments, and one step has at most five of them (what is
remembered and one read), so seven stand for every order there is. Each contract starts from any memory that satisfies
the rule in `KNOWN` and shows that the rule holds again afterwards, so it holds after any number of calls.
"""
from itertools import product

from proofs.models import pool as p
from proofs.models import pool_place as m

TIME, PLACES = range(7), range(3)
READS = [m.Read(a, b, c) for a in TIME for b in range(a, 7) for c in range(b, 7)]
# (what is remembered, what was forgotten, when the newest record that was ever admitted for this tenant was seen, and
# its place). The rule: that moment is never after the one the memory holds. The real state has no `newest`.
KNOWN = [(m.Seen(place, done), forgotten, newest, place)
         for place in PLACES for done in TIME for newest in range(done + 1) for forgotten in (None, 0, 3, 6)]
KNOWN += [(None, forgotten, newest, place) for place in PLACES for forgotten in TIME for newest in range(forgotten + 1)]
KNOWN += [(None, None, None, None)]


def admitted(answer, known, place, read):
    seen, forgotten, newest, at = known
    after, used = answer
    if not used:
        # Refused: nothing changes, and a read that began after everything remembered is never refused.
        return after == seen and read.begun <= (forgotten if seen is None else seen.done) and (
            seen is None or place != seen.place)
    # Used: it saw another place only after the newest record was seen, and the rule holds again.
    return after.place == place and after.done >= read.saw and (
        newest is None or (after.done >= newest if place == at else read.saw > newest))


SETTINGS = [p.Settings(0, 0), p.Settings(0, 1), p.Settings(1, 0)]
SLOTS = [slots for who in ((), (0,), (1,), (0, 1), (1, 0))
         for slots in product(*[[p.Slot(t, s, n) for s in SETTINGS for n in range(3)] for t in who])]
STATES = [(slots, room) for slots in SLOTS for room in (1, 2) if len(slots) <= room]
SHORT = [m.Read(a, a, b) for a in range(3) for b in range(a, 3)]
SEEN = [None] + [m.Seen(place, done) for place in range(2) for done in range(3)]


def on_the_newest_place(answer, state, seen, forgotten, settings, older, read):
    slots, _ = state
    after, pools, says = answer
    # When the newest record this process knows of had been read; None if any place is allowed.
    known = forgotten if seen is None else seen.done if seen.place != settings.place else None
    if known is not None and read.begun <= known:
        return says == 'settings changed' and pools == slots and after == seen
    if says != 'leased':
        # Refused for another reason, but the newer place is remembered all the same.
        return after.place == settings.place
    mine = [s for s in pools if s.tenant == 0]
    return len(mine) == 1 and mine[0].settings.place == settings.place == after.place


CONTRACTS = [
    dict(
        id='a-place-is-only-replaced-by-a-newer-one',
        says='A record of another server, database or engine is used only when the database answered it after every '
             'record that was used before, also when the tenant had been forgotten to make room. Any other one is '
             'refused, and a record read after all that is remembered never is.',
        function='proofs.models.pool_place:admit',
        inputs={'known': KNOWN, 'place': PLACES, 'read': READS},
        call=lambda f, known, place, read: f(known[0], known[1], place, read),
        ensures=admitted,
    ),
    dict(
        id='forgetting-keeps-the-time',
        says='The memory has room for one more tenant afterwards, and no forgotten tenant was read later than the '
             'time that is kept for all of them.',
        function='proofs.models.pool_place:make_room',
        inputs={'ends': [ends for n in range(6) for ends in product(range(6), repeat=n)],
                'forgotten': [None, *range(6)], 'most': range(1, 6)},
        requires=lambda ends, forgotten, most: len(ends) <= most,
        ensures=lambda answer, ends, forgotten, most: len(answer[0]) < most
        and (answer == (ends, forgotten) if len(ends) < most else
             answer[1] >= max(forgotten or 0, *[end for end in ends if end not in answer[0]], 0)
             and answer[0] == tuple(end for end in ends if end > answer[1] or end in answer[0])
             and 2 * len(answer[0]) <= len(ends)),
    ),
    dict(
        id='a-request-runs-on-the-newest-place',
        says='A request is served only on a pool of the newest place that is known. An older record of another place '
             'is refused with the pool open, in use or closed, and closes and opens nothing. A newer place is '
             'remembered even when its own request has to wait.',
        function='proofs.models.pool_place:acquire',
        inputs={'state': STATES, 'seen': SEEN, 'forgotten': [None, 0, 1, 2], 'settings': SETTINGS,
                'older': [False, True], 'read': SHORT},
        call=lambda f, state, seen, forgotten, settings, older, read: f(
            seen, forgotten, state[0], 0, settings, older, read, state[1]),
        ensures=on_the_newest_place,
    ),
]
