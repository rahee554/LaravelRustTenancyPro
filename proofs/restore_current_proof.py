"""KNOWN DEFECTS of the PostgreSQL restore in the working tree of 2026-12-25. Each contract says that a bad order of
events exists.

They are proved, and that is the bad news: they show the two defects the reviewers named.
"""
from proofs.models import restore_current as m
from proofs.models.explore import replay

A, B, WRITE = ('go', 0), ('go', 1), ('write', None)

# Host 0 stops after its pg_restore: the tenant looks restored and is used again. The next restore, on host 1, first
# drops everything in `public` (restore.rs:96, swap.rs:157) and takes its safety copy only after that (restore.rs:233).
CUT_OFF = [A, A, A, A, A, ('crash', 0), WRITE, B, B, B]

# Host 1 starts while host 0 is at work, takes it for a restore that was cut off and undoes it. Then the DROP SCHEMA of
# host 0 fails, no kept schema is left, and restore.rs:249 takes that for "the server did it".
UNDONE = [A, A, A, A, A, A, B, B, B, A, A]


def run(step, trace):
    return replay(step, m.State(), trace)


CONTRACTS = [
    dict(
        id='known-defect-cut-off-restore-loses-writes',
        says='KNOWN DEFECT: after a restore that was cut off, the next restore destroys what the tenant wrote since. '
             'No copy exists and nobody is told.',
        function='proofs.models.restore_current:step',
        inputs={'trace': [CUT_OFF]},
        call=run,
        ensures=lambda s, trace: m.lost(s) == {'W1'} and s.hosts[1].phase == 'save' and s.public == {'D'},
    ),
    dict(
        id='known-defect-success-without-the-restored-data',
        says='KNOWN DEFECT: with two hosts, a restore can report success while the restored data is gone.',
        function='proofs.models.restore_current:step',
        inputs={'trace': [UNDONE]},
        call=run,
        ensures=lambda s, trace: s.hosts[0].phase == 'success' and 'R0' not in s.public and s.kept is None,
    ),
]
