"""The rewritten restore with one more rule: every step checks, in its own transaction, that its run still has the lock.

Bound: two hosts, one run on each (a restore with or without its own backup, or --put-back), two writes by the
application, and every order of the events that `restore_fixed.py` lists, with a crash, an error, a lost answer or a
lost lock at any step. The number of events is not limited.
"""
from proofs.models import restore_fixed as m
from proofs.models.explore import reach, shuffled

RULES = m.Rules(fenced=True)
STARTS = [m.State(clash=clash, hosts=(m.Host(backup=a), m.Host(backup=b)))
          for clash in (True, False) for a, b in ((True, True), (True, False), (False, False))]
STATES, NUMBER, _ = reach(STARTS, lambda s, e: m.step(s, e, RULES), m.EVENTS)
WHO = {who: [e for e in m.EVENTS if e[1] == who] for who in (0, 1, None)}


def nexts(step, state, who):
    """What can follow from a state: (event, next state)."""
    s = STATES[state]
    return [(e, t) for e in WHO[who] if (t := step(s, e, RULES)) is not None]


CONTRACTS = [
    dict(
        id='restore-never-loses-data-silently',
        says='With the lock checked inside each step, no order of events destroys tenant data that is in no backup and '
             'that the operator was not told about.',
        function='proofs.models.restore_fixed:step',
        inputs={'state': shuffled(len(STATES)), 'who': list(WHO)},
        call=nexts,
        ensures=lambda after, state, who: not any(m.lost(t) for _, t in after),
    ),
]
