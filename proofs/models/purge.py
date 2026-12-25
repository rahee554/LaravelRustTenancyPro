"""Model of `tenant:purge-due --execute` against everything an operator can do meanwhile.

One tenant, two purge processes, and one operator who runs any commands in any order. Every read, every transaction and
every statement that commits by itself is one step, and the others may act between two steps. D is
src/ops/delete.rs, S is src/ops/delete/sql.rs, A is src/ops/admin/status.rs, M is src/mysql/admin/remove.rs,
P is src/ops/tenant_backup/postgres.rs, all as in the working tree of 2026-12-25.

`Rules` holds the corrections. With both off this is that code; `purge_current_proof.py` keeps its bad traces. The
rewrite that is not merged yet has `recheck` (its remove.rs:111, only with the package's own table and
`MysqlTenantAdmin`), and `one_at_a_time` for PostgreSQL (its postgres.rs:119 and :169).

Time is a small number, and a schedule is always at least one step later than now (D:98 refuses 0 days).

Data: D0 is the tenant's data, W is written while it is active, R comes out of a backup file.

Left out: several tenants, the check for the central database, the server's lock time limit (a step that waits for a
row lock can only fail there, which `fail` covers), writes by servers that still have the status cached, and what is
inside a backup file.
"""
from typing import NamedTuple, Optional

NONE = frozenset()
NEVER = 9


class Rules(NamedTuple):
    recheck: bool = False    # the drop reads the schedule again after it has locked the tenant's row
    one_at_a_time: bool = False  # a backup and a restore of the tenant exclude each other on every host


class Purge(NamedTuple):
    phase: str = 'idle'
    now: int = 0             # D:161: read once, for the whole run


class State(NamedTuple):
    backup: bool = True      # False is --no-backup
    row: bool = True
    active: bool = False
    due: Optional[int] = 1   # tenant_deletions.purge_after
    clock: int = 1
    data: frozenset = frozenset({'D0'})     # what a backup sees
    aside: frozenset = NONE                 # moved to the kept schema by a running restore
    saved: frozenset = NONE
    given_up: frozenset = NONE              # replaced by a finished restore without a backup of its own
    lock: Optional[int] = None              # the purge that holds the tenant's row
    not_before: int = 0      # what the operator was last told: no drop by a run that started before this time
    command: str = ''        # the operator's command and how far it is
    purges: tuple = (Purge(), Purge())
    dropped: bool = False


COMMANDS = ('cancel', 'activate', 'suspend', 'schedule', 'restore')
EVENTS = [('purge', n, what) for n in (0, 1) for what in ('go', 'fail')]
EVENTS += [('operator', c, 'go') for c in COMMANDS] + [('operator', '', 'go'), ('operator', '', 'fail')]
EVENTS += [('clock', None, 'go'), ('write', None, 'go')]


def is_due(s, now):
    return s.due is not None and s.due <= now


def drops(s, now, rules):
    """The last decision, made while the row is locked: M:77 the row is there, M:138 the tenant is not active. NEW: the
    schedule is read again."""
    if not s.row or s.active:
        return False
    return is_due(s, now) if rules.recheck else True


def purge_step(s, n, what, rules):
    p = s.purges[n]

    def to(phase, p=p, **changes):
        new = p._replace(phase=phase) if phase != 'idle' else Purge()
        return s._replace(purges=(new, s.purges[1]) if n == 0 else (s.purges[0], new), **changes)

    if p.phase == 'idle':                                            # D:164
        return to('due?', Purge(now=s.clock)) if what == 'go' and is_due(s, s.clock) else None
    if what == 'fail':                                               # an error, or the process dies
        return to('idle', lock=None if s.lock == n else s.lock)
    if p.phase == 'due?':                                            # D:221
        return to('check' if is_due(s, p.now) else 'idle')
    if p.phase == 'check':                                           # D:224, D:226
        return to('backup reads' if s.row and not s.active else 'unschedule')
    if p.phase == 'unschedule':                                      # D:227, S:123: waits for the row lock
        return None if s.lock is not None else to('idle', due=None)
    if p.phase == 'backup reads':                                    # D:236, P:94: refuses while data is moved aside
        if not s.backup:
            return to('due again?')
        if rules.one_at_a_time and s.command.startswith('restore:'):
            return to('idle')
        return to('idle' if s.aside or s.dropped else 'backup writes')
    if p.phase == 'backup writes':                                   # P:119
        return to('idle') if s.dropped else to('due again?', saved=s.saved | s.data)
    if p.phase == 'due again?':                                      # D:240
        return to('lock' if is_due(s, p.now) else 'idle')
    if p.phase == 'lock':                                            # M:71-79, M:138: the row, then the status
        if s.lock is not None:
            return None
        return to('drop', lock=n) if drops(s, p.now, rules) else to('idle')
    if p.phase == 'drop':                                            # M:162: commits by itself
        return to('delete the row', dropped=True)
    return to('idle', lock=None, row=False, due=None)                # M:87, the schedule goes with the row


def operator_step(s, command, what, rules):
    if command:                                                      # starts a command
        return s._replace(command=command + ':1') if not s.command and what == 'go' else None
    if not s.command:
        return None
    if what == 'fail':                                               # restore.rs:166: a restore that fails puts back
        return s._replace(command='', data=s.aside or s.data, aside=NONE)
    name, at = s.command.split(':')
    held = s.lock is not None

    def end(**changes):
        return s._replace(command='', **changes)

    def then(**changes):
        return s._replace(command=f'{name}:{int(at) + 1}', **changes)

    if name == 'cancel':                                             # D:136, S:123, D:138
        if at == '2':
            return None if held else then(due=None)
        if at == '3' and s.row:
            return end(not_before=NEVER)                             # reports success
        return then() if s.row else end()
    if name in ('activate', 'suspend'):                              # A:138, A:145
        if at == '1':
            return then() if s.row else end()
        if held:
            return None
        if not s.row:
            return end()
        if name == 'suspend':
            return end(active=False)
        return end(active=True, due=None, not_before=NEVER)
    if name == 'schedule':                                           # D:101, S:97, D:115
        if at == '1':
            return then() if s.row and not s.active else end()
        if at == '2':
            if held:
                return None
            return then(due=s.clock + 1, not_before=s.clock + 1) if s.row else end()
        return end() if not s.active else end(due=None)
    # restore, without its own backup: restore.rs:235, 241, 244, 247
    if at == '1':
        busy = rules.one_at_a_time and any(p.phase == 'backup writes' for p in s.purges)
        if s.active or s.dropped or not s.row or busy or 'R' in s.data:
            return end()
        return then()
    if s.dropped:
        return end(aside=NONE)
    if at == '2':
        return then(data=NONE, aside=s.data)
    if at == '3':
        return then(data=frozenset({'R'}))
    return end(aside=NONE, given_up=s.given_up | s.aside)


def step(s, event, rules):
    """The next state, or None when the event cannot happen."""
    who, which, what = event
    if who == 'purge':
        return purge_step(s, which, what, rules)
    if who == 'operator':
        return operator_step(s, which, what, rules)
    if who == 'clock':
        return s._replace(clock=2) if s.clock == 1 else None
    return s._replace(data=s.data | {'W'}) if s.active and s.row and not s.dropped and 'W' not in s.data else None


def broken_promise(s):
    """A purge is about to drop the database although the operator was told that this run would not."""
    return any(p.phase == 'drop' and p.now < s.not_before for p in s.purges)


def without_backup(s):
    """What a purge that is about to drop the database would destroy: in no backup, and not given up with
    --no-backup."""
    if not s.backup or not any(p.phase == 'drop' for p in s.purges):
        return NONE
    return (s.data | s.aside) - s.saved - s.given_up - {'R'}
