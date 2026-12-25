"""Model of the PostgreSQL restore in the working tree of 2026-12-25 (never committed). It is wrong: `restore_current_proof.py` keeps the bad traces.

Two hosts restore the same tenant. Each server transaction is one step. Between two steps the other host may do
anything, the process may die, and an answer may get lost. R below is src/ops/tenant_backup/postgres/restore.rs, S is
src/postgres/backup/swap.rs.

Data is a set of names: D is the tenant's first data, W1 is written by the application, R0 and R1 come out of the
backup files of host 0 and host 1 (never lost: the file stays).

Left out: the checks of the logins, damaged archives, range types, SQL text, the time limits, pg_restore outliving its
parent, and the lock file of `OperationLock`, which is per backup folder and so not shared by two hosts.
"""
from typing import NamedTuple, Optional


class Host(NamedTuple):
    phase: str = 'idle'
    backup: bool = True              # False is --no-backup
    seen: bool = False               # the kept schema existed when last read
    mine: frozenset = frozenset()    # what this run moved aside
    runs: int = 1                    # runs it may still start


class State(NamedTuple):
    public: frozenset = frozenset({'D'})
    kept: Optional[frozenset] = None  # the schema tenancy_pro_before_restore
    saved: frozenset = frozenset()    # in a finished backup file
    named: frozenset = frozenset()    # the operator was told, or asked for --no-backup
    written: frozenset = frozenset()
    hosts: tuple = (Host(), Host())


EVENTS = [(what, h) for h in (0, 1) for what in ('go', 'fail', 'lost', 'crash')] + [('write', None)]
NONE = frozenset()


def lost(s):
    """Data the tenant had that is nowhere any more and was not named."""
    return (s.written | {'D'}) - s.public - (s.kept or NONE) - s.saved - s.named


def running(s):
    return any(h.phase not in ('idle', 'success', 'failed') for h in s.hosts)


def step(s, event):
    """The next state, or None when the event cannot happen. `fail`: the step is not done and the host sees an error.
    `lost`: it is done, but the host sees an error all the same."""
    what, n = event
    if what == 'write':
        # The application writes only between runs: no process is restoring.
        return None if running(s) or s.written else s._replace(public=s.public | {'W1'}, written=frozenset({'W1'}))
    h = s.hosts[n]

    def to(phase, h=h, **changes):
        new = h._replace(phase=phase)
        return s._replace(hosts=(new, s.hosts[1]) if n == 0 else (s.hosts[0], new), **changes)

    if h.phase in ('idle', 'success', 'failed'):
        return to('look', h._replace(runs=h.runs - 1, mine=NONE)) if what == 'go' and h.runs else None
    if what == 'crash':
        return to('idle')
    done = what != 'fail'
    error = what != 'go'
    if h.phase == 'look':                      # R:92 state()
        return to('failed') if error else to('undo first' if s.kept is not None else 'save')
    if h.phase == 'undo first':                # R:96, S:153: drops public, moves the kept data back
        if s.kept is None:
            return to('failed')
        after = {'public': s.kept, 'kept': None} if done else {}
        return to('failed' if error else 'save', **after)
    if h.phase == 'save':                      # R:233 save_first, postgres.rs:94-122
        if not h.backup:
            return to('begin') if what == 'go' else None
        if s.kept is not None or error:
            return to('failed')
        return to('begin', saved=s.saved | s.public)
    if h.phase == 'begin':                     # R:241, S:112: CREATE SCHEMA fails when it exists
        if s.kept is not None or not done:
            return to('give up, not moved')
        return to('give up, not moved' if error else 'load', h._replace(mine=s.public), public=NONE, kept=s.public)
    if h.phase == 'load':                      # R:277: pg_restore, one transaction
        return to('give up' if error else 'check', public=s.public | {f'R{n}'} if done else s.public)
    if h.phase == 'check':                     # R:282, R:109: the kept schema must be there
        return to('give up' if error or s.kept is None else 'finish')
    if h.phase == 'finish':                    # R:247, S:134: DROP SCHEMA
        after = {}
        if done and s.kept is not None:
            told = NONE if h.backup else s.kept & h.mine
            after = {'kept': None, 'named': s.named | told}
            error = what == 'lost'
        else:
            error = True
        return to('finish failed' if error else 'success', **after)
    if h.phase == 'finish failed':             # R:249: no kept schema is taken for "the server did it"
        return to('success' if s.kept is None and what == 'go' else 'give up')
    # R:166 give_up
    if s.kept is None and what == 'go':        # R:175-181: named only when this run had moved it
        return to('failed', named=s.named | (h.mine if h.phase == 'give up' else NONE))
    if done and s.kept is not None:            # R:182 undo
        return to('failed', public=s.kept, kept=None)
    return to('failed')
