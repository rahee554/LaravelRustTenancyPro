"""KNOWN DEFECT of the rewritten restore as read on 2026-12-25: it asks whether it still has the lock before a step, not
inside it, and before giving up it does not ask at all. The contracts say that a bad order of events exists.
"""
from proofs.models import restore_fixed as m
from proofs.models.explore import replay

A, WRITE = ('go', 0), ('write', None)
LOOK, DUMP, PUBLISH, ASK, BEGIN, LOAD, CHECK, GIVE_UP, UNDO = (A,) * 9

# The process of host 0 is frozen after its pg_restore (a laptop that sleeps, a paused machine). The server drops the
# connection with the lock, and the tenant is used again. The process wakes up, sees that the lock is gone
# (restore.rs:125) and undoes its restore (swapping.rs:141), which drops `public` with the new writes.
WAKES_UP = [A, LOOK, DUMP, PUBLISH, ASK, BEGIN, LOAD, ('unlock', 0), WRITE, CHECK, GIVE_UP, UNDO]

# A cut-off restore, then --put-back. The lock breaks between the question (put_back.rs:63) and the step (:64).
PUT_BACK = [A, LOOK, DUMP, PUBLISH, ASK, BEGIN, LOAD, ('crash', 0),
            ('put back', 1), ('go', 1), ('go', 1), ('go', 1), ('go', 1), ('unlock', 1), WRITE, ('go', 1)]


def run(step, trace):
    return replay(lambda s, e: step(s, e, m.Rules(fenced=False)), m.State(), trace)


CONTRACTS = [
    dict(
        id='known-defect-undo-without-the-lock',
        says='KNOWN DEFECT: a restore that lost its lock undoes itself and drops what the tenant wrote since. The '
             'operator reads that the earlier data is in place.',
        function='proofs.models.restore_fixed:step',
        inputs={'trace': [WAKES_UP]},
        call=run,
        ensures=lambda s, trace: m.lost(s) == {'W1'} and s.hosts[0].phase == 'not restored',
    ),
    dict(
        id='known-defect-put-back-without-the-lock',
        says='KNOWN DEFECT: --put-back that loses its lock after its backup drops what the tenant wrote since.',
        function='proofs.models.restore_fixed:step',
        inputs={'trace': [PUT_BACK]},
        call=run,
        ensures=lambda s, trace: m.lost(s) == {'W1'} and s.hosts[1].phase == 'moved back',
    ),
]
