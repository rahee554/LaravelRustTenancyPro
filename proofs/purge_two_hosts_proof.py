"""As `purge_fixed_proof.py`, but with two purge processes at the same time and without `tenant:restore`. Here only the
rule about the schedule is needed.
"""
from proofs.models import purge as m
from proofs.models.explore import reach, shuffled

RULES = m.Rules(recheck=True)
STARTS = [m.State(), m.State(backup=False)]
EVENTS = [e for e in m.EVENTS if e[1] != 'restore']
STATES, NUMBER, _ = reach(STARTS, lambda s, e: m.step(s, e, RULES), EVENTS)


def anybody(step, state):
    return [t for e in EVENTS if (t := step(STATES[state], e, RULES)) is not None]


CONTRACTS = [
    dict(
        id='two-purges-keep-their-word',
        says='With two purges at once: none gets to the drop after a cancel, an activation or a later purge time was '
             'reported, or with data in no backup unless --no-backup. Every state that follows is listed.',
        function='proofs.models.purge:step',
        inputs={'state': shuffled(len(STATES))},
        call=anybody,
        ensures=lambda after, state: all(s in NUMBER for s in STARTS) and all(
            t in NUMBER and not m.broken_promise(t) and not m.without_backup(t) for t in after),
    ),
]
