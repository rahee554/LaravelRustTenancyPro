"""The same model and bound as `restore_fixed_proof.py`: what the operator is told is true, and no single transaction
destroys data.

A host never reads the other host, nor the sets that only record what happened. So the first two contracts take the
states that differ in nothing else as one.
"""
from proofs.models import restore_fixed as m
from proofs.models.explore import replay, shuffled
from proofs.restore_fixed_proof import RULES, STATES

NOBODY = m.Host(runs=0)


def alone(s, n):
    return s._replace(hosts=(s.hosts[0], NOBODY) if n == 0 else (NOBODY, s.hosts[1]))


ACTIVE = list(dict.fromkeys((alone(s, n), n) for s in STATES for n in (0, 1) if s.hosts[n].phase not in m.ENDED))
STEPS = [(s, n) for s, n in ACTIVE if s.hosts[n].phase in m.STEPS + ('load',)]
VIEWS = list(dict.fromkeys((s._replace(saved=m.NONE, named=m.NONE, written=0), n) for s, n in STEPS
                           if s.hosts[n].phase != 'load'))


def told(change, view):
    s, n = VIEWS[view]
    return [((e, n), change(s, n, e, RULES)) for e in ('go', 'fail', 'lost')]


def transaction(server, at):
    s, n = STEPS[at]
    return server(s, RULES, s.hosts[n].phase, s.hosts[n])[0]


def true(s, event, t):
    return not m.false_success(s, event, t) and not m.false_undo(s, event, t)


ALONE = [('go', 0)] * 9   # lock, look, dump, publish, ask, begin, load, check, finish

CONTRACTS = [
    dict(
        id='restore-alone-succeeds',
        says='A restore that nothing disturbs ends with the restored data in place, a copy of the earlier data and no '
             'kept schema.',
        function='proofs.models.restore_fixed:step',
        inputs={'clash': [True, False]},
        call=lambda step, clash: replay(lambda s, e: step(s, e, RULES), m.State(clash=clash), ALONE),
        ensures=lambda s, clash: s.hosts[0].phase == 'success' and s.public == {'R0'} and 'D' in s.saved
        and s.kept is None and s.lock is None,
    ),
    dict(
        id='restore-reports-are-true',
        says='A restore that reports success left the restored data in place, and one that reports "not restored" left '
             'the earlier data in place.',
        function='proofs.models.restore_fixed:change',
        inputs={'view': shuffled(len(VIEWS))},
        call=told,
        ensures=lambda after, view: all(true(VIEWS[view][0], e, t) for e, t in after),
    ),
    dict(
        id='restore-transactions-lose-nothing',
        says='No transaction of a restore, whenever it runs, destroys data that is in no backup and was not accepted '
             'as lost with --no-backup.',
        function='proofs.models.restore_fixed:server',
        inputs={'at': shuffled(len(STEPS))},
        call=transaction,
        ensures=lambda after, at: not m.lost(after),
    ),
]
