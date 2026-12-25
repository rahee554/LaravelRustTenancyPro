"""The purge with two more rules: the drop reads the schedule again under the row lock, and a backup and a restore of
one tenant exclude each other on every server (the rewritten PostgreSQL backup does that with its lock).

Bound: one tenant, one purge process that can fail at any step and start again, and one operator who runs any of
cancel, activate, suspend, schedule and restore, in any order and any number of times, with any step in between.
"""
from proofs.models import purge as m
from proofs.models.explore import reach, shuffled

RULES = m.Rules(recheck=True, one_at_a_time=True)
STARTS = [m.State(), m.State(backup=False)]
EVENTS = [e for e in m.EVENTS if e[:2] != ('purge', 1)]
STATES, NUMBER, _ = reach(STARTS, lambda s, e: m.step(s, e, RULES), EVENTS)


AT_THE_LOCK = [s for s in STATES if s.purges[0].phase == 'lock' and s.lock is None]


def last_decision(drops, at):
    """The state in which the purge sends DROP DATABASE, or None when it does not."""
    s = AT_THE_LOCK[at]
    if not drops(s, s.purges[0].now, RULES):
        return None
    return s._replace(lock=0, purges=(s.purges[0]._replace(phase='drop'), s.purges[1]))


def anybody(step, state):
    return [t for e in EVENTS if (t := step(STATES[state], e, RULES)) is not None]


CONTRACTS = [
    dict(
        id='purge-keeps-its-word',
        says='A purge never gets to the drop after a cancel or an activation reported success, or before the purge '
             'time that was last accepted.',
        function='proofs.models.purge:drops',
        inputs={'at': shuffled(len(AT_THE_LOCK))},
        call=last_decision,
        ensures=lambda after, at: after is None or not m.broken_promise(after),
    ),
    dict(
        id='purge-never-drops-without-a-backup',
        says='Without --no-backup, a purge never gets to the drop while the tenant has data that is in no finished '
             'backup.',
        function='proofs.models.purge:drops',
        inputs={'at': shuffled(len(AT_THE_LOCK))},
        call=last_decision,
        ensures=lambda after, at: after is None or not m.without_backup(after),
    ),
    dict(
        id='purge-drops-exactly-what-is-due',
        says='The last decision lets a drop go on for a tenant that is there, is not active and is due, and for no '
             'other.',
        function='proofs.models.purge:drops',
        inputs={'at': shuffled(len(AT_THE_LOCK))},
        call=lambda drops, at: drops(AT_THE_LOCK[at], AT_THE_LOCK[at].purges[0].now, RULES),
        ensures=lambda goes_on, at: goes_on is (
            AT_THE_LOCK[at].row and not AT_THE_LOCK[at].active
            and AT_THE_LOCK[at].due in range(AT_THE_LOCK[at].purges[0].now + 1)),
    ),
    dict(
        id='purge-states-are-all-listed',
        says='Whatever anybody does next in a listed state, the result is a listed state that keeps both rules, so '
             'they hold for runs of any length and stay true until the drop.',
        function='proofs.models.purge:step',
        inputs={'state': shuffled(len(STATES))},
        call=anybody,
        ensures=lambda after, state: all(s in NUMBER for s in STARTS) and all(
            t in NUMBER and not m.broken_promise(t) and not m.without_backup(t) for t in after),
    ),
]
