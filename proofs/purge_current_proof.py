"""KNOWN DEFECTS of `tenant:purge-due --execute` in the working tree of 2026-12-25. Each contract says that a bad order
of events exists.

All three need the same gap: the schedule is read for the last time at delete.rs:240, and the drop locks the tenant's
row at remove.rs:71 without reading the schedule again. The gap after `--cancel` is described at delete.rs:126-129; the
other two are not described anywhere.
"""
from proofs.models import purge as m
from proofs.models.explore import replay

P, O, WRITE = ('purge', 0, 'go'), ('operator', '', 'go'), ('write', None, 'go')
UP_TO_THE_LAST_LOOK = [P, P, P, P, P, P]   # starts, due?, check, backup reads, backup writes, due again?


def command(name, steps):
    return [('operator', name, 'go')] + [O] * steps


CANCELLED = UP_TO_THE_LAST_LOOK + command('cancel', 3) + [P]
POSTPONED = UP_TO_THE_LAST_LOOK + command('schedule', 3) + [P]
USED_AGAIN = UP_TO_THE_LAST_LOOK + command('activate', 2) + [WRITE] + command('suspend', 2) + [P]
# Another kind: on another server a restore has moved the data aside between the two reads of the backup
# (postgres.rs:94 and :119), so the backup is of an empty schema.
EMPTY_BACKUP = [P, P, P, P] + command('restore', 2) + [P, P, P]


def run(step, trace):
    return replay(lambda s, e: step(s, e, m.Rules()), m.State(), trace)


CONTRACTS = [
    dict(
        id='known-defect-dropped-after-a-cancel',
        says='KNOWN DEFECT: a tenant can be dropped after `tenant:schedule-drop --cancel` reported success, and after '
             'a new purge time was accepted.',
        function='proofs.models.purge:step',
        inputs={'trace': [CANCELLED, POSTPONED]},
        call=run,
        ensures=lambda s, trace: m.broken_promise(s) and s.lock == 0,
    ),
    dict(
        id='known-defect-dropped-with-data-in-no-backup',
        says='KNOWN DEFECT: a tenant that was activated, used and suspended again during a purge can be dropped with '
             'data that no backup holds.',
        function='proofs.models.purge:step',
        inputs={'trace': [USED_AGAIN]},
        call=run,
        ensures=lambda s, trace: m.without_backup(s) == {'W'},
    ),
    dict(
        id='known-defect-backup-of-an-emptied-schema',
        says='KNOWN DEFECT: the backup before a drop can be empty when another server is restoring the tenant.',
        function='proofs.models.purge:step',
        inputs={'trace': [EMPTY_BACKUP]},
        call=run,
        ensures=lambda s, trace: m.without_backup(s) == {'D0'},
    ),
]
