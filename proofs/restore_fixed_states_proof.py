"""The list of states of `restore_fixed_proof.py` is complete, so its contracts hold for runs of any length."""
from proofs.models import restore_fixed as m
from proofs.models.explore import shuffled
from proofs.restore_fixed_proof import NUMBER, STARTS, STATES, WHO, nexts


def true(s, event, t):
    return not m.false_success(s, event, t) and not m.false_undo(s, event, t)


CONTRACTS = [
    dict(
        id='restore-states-are-all-listed',
        says='Every step from a listed state ends in a listed state, and no step makes a false report.',
        function='proofs.models.restore_fixed:step',
        inputs={'state': shuffled(len(STATES)), 'who': list(WHO)},
        call=nexts,
        ensures=lambda after, state, who: all(s in NUMBER for s in STARTS) and all(
            t in NUMBER and true(STATES[state], e, t) for e, t in after),
    ),
]
