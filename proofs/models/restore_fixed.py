"""Model of the rewritten PostgreSQL restore, read on 2026-12-25 before it was compiled or merged.

What it has: a lock for the whole run on a connection of its own, a run mark on the kept schema, one step at a time
(a second lock inside each step), no automatic undo over data, and the command `tenant:restore --put-back`.

`Rules` holds the one rule it does not have. Without it this is the author's code and data can be lost:
`restore_unfenced_proof.py` keeps the bad traces. `restore_fixed_proof.py` proves it with the rule.

Files, all in src/: R ops/tenant_backup/postgres/restore.rs, W .../swapping.rs, B .../put_back.rs, G .../postgres.rs,
S postgres/backup/swap.rs, F postgres/backup/framework.rs.

Data is a set of names: D the tenant's first data, W1 and W2 written by the application, R0 and R1 out of the backup
files of host 0 and host 1 (never lost: the files stay).

Events: `go` the next step works; `fail` it is not done and the host sees an error; `lost` it is done, but the host sees
an error and cannot ask either (F:75); `crash` the process dies; `crash late` it dies while the server still works on
its commit, or its pg_restore lives on; `late` that work ends; `unlock` the connection that holds the lock breaks and
the process does not know; `write` the application writes, which it does only while nobody holds the lock.

A step is one instant here: a write between a step's lock check and its first table lock is not covered. In Rust the step
must lock the tables first and check after that.

Left out: the login checks, damaged archives, stored code, range types, SQL text, the operator dropping the kept schema
by hand, and writes to a tenant restored with --live (see the hand-back: they can be lost and are not named).
"""
from typing import NamedTuple, Optional


class Rules(NamedTuple):
    fenced: bool = False   # each step checks in its own transaction that this run's lock is still held


class Host(NamedTuple):
    phase: str = 'idle'
    backup: bool = True              # False is --no-backup (restore only)
    back: bool = False               # this run is `--put-back`
    mark: Optional[tuple] = None     # (host, run), W:67
    draft: frozenset = frozenset()   # dumped, not published yet
    mine: frozenset = frozenset()    # what this run moved aside
    runs: int = 1                    # runs it may still start


class State(NamedTuple):
    clash: bool = True                # the two archives hold tables of the same names, so loading both fails
    public: frozenset = frozenset({'D'})
    kept: Optional[tuple] = None      # (mark, data)
    lock: Optional[int] = None        # the host whose connection holds the lock
    saved: frozenset = frozenset()
    named: frozenset = frozenset()    # the operator was told that it is gone, or accepted it with --no-backup
    written: int = 0
    late: Optional[tuple] = None      # (what, mark)
    hosts: tuple = (Host(), Host())


EVENTS = [(what, h) for h in (0, 1) for what in ('go', 'fail', 'lost', 'crash', 'crash late', 'unlock', 'put back')]
EVENTS += [('write', None), ('late', None)]
NONE = frozenset()
ENDED = ('idle', 'success', 'moved back', 'not restored', 'kept aside', 'data gone', 'refused')
STEPS = ('put_back', 'replace', 'begin', 'finish', 'undo')
WRITES = 2


def lost(s):
    """Data the tenant had that is nowhere any more, in no backup, and that nobody was told about."""
    had = {'D', 'W1', 'W2'} if s.written == 2 else {'D', 'W1'} if s.written else {'D'}
    return had - s.public - (s.kept[1] if s.kept else NONE) - s.saved - s.named


def server(s, rules, what, h):
    """(state, done): one transaction of `h`, or the end of its pg_restore."""
    own = s.kept is not None and s.kept[0] == h.mark
    if what == 'load':                         # R:149
        full = s.clash and any(x[0] in 'RD' for x in s.public)
        return (s, False) if full else (s._replace(public=s.public | {f'R{h.mark[0]}'}), True)
    if s.late and s.late[0] != 'load':         # F:66 STEP_LOCK: waits for a commit that is still going on
        s = server(s._replace(late=None), rules, *s.late)[0]
        own = s.kept is not None and s.kept[0] == h.mark
    if rules.fenced and s.lock != h.mark[0]:
        return s, False
    if what == 'begin':                        # S:181
        return (s, False) if s.kept else (s._replace(public=NONE, kept=(h.mark, s.public)), True)
    if what == 'finish':                       # S:194, only_ours
        accepted = NONE if h.backup or not own else s.kept[1]
        return (s._replace(kept=None, named=s.named | accepted), True) if own else (s, False)
    if what == 'undo':                         # S:250, only_ours; drops what is in `public`
        return (s._replace(public=s.kept[1], kept=None), True) if own else (s, False)
    # put_back S:256 fails when `public` holds anything; replace S:266 drops it. W:94 ends the tools of dead runs.
    s = s._replace(late=None)
    if s.kept is None or (what == 'put_back' and s.public):
        return s, False
    return s._replace(public=s.kept[1], kept=None), True


def step(s, event, rules):
    """The next state, or None when the event cannot happen."""
    what, n = event
    if what == 'write':
        # A step whose commit is still going on holds the locks of the tables.
        busy = s.lock is not None or (s.late is not None and s.late[0] != 'load')
        return None if busy or s.written == WRITES else s._replace(
            public=s.public | {f'W{s.written + 1}'}, written=s.written + 1)
    if what == 'late':
        # A fenced step had checked the lock before its process died.
        return server(s._replace(late=None), rules._replace(fenced=False), *s.late)[0] if s.late else None
    return host_step(s, n, what, rules)


def go_to(s, n, h, phase, **changes):
    """Host `n` is `h` and enters `phase`. At the end of a run it lets go of the lock (R:79)."""
    if phase in ENDED:
        h = Host(phase, h.backup, runs=h.runs)
        changes['lock'] = None if s.lock == n else s.lock
    else:
        h = h._replace(phase=phase)
    return s._replace(hosts=(h, s.hosts[1]) if n == 0 else (s.hosts[0], h), **changes)


def host_step(s, n, what, rules):
    """One step of the process on host `n`. It never looks at the other host, only at the server."""
    h = s.hosts[n]

    def to(phase, h=h, **changes):
        return go_to(s, n, h, phase, **changes)

    if h.phase in ENDED:                       # G:73
        if what not in ('go', 'put back') or not h.runs:
            return None
        new = h._replace(runs=h.runs - 1, mark=(n, h.runs), back=what == 'put back')
        return to('refused', new) if s.lock is not None else to('look', new, lock=n)
    if what == 'put back':
        return None
    if what == 'unlock':
        return s._replace(lock=None) if s.lock == n else None
    if what == 'crash':
        return to('idle')
    if what == 'crash late':
        if s.late or h.phase not in STEPS + ('load',) or (rules.fenced and h.phase != 'load' and s.lock != n):
            return None
        return to('idle', late=(h.phase, h))
    if h.phase in STEPS:
        return change(s, n, what, rules)
    held = s.lock == n and what == 'go'        # F:103
    if h.phase == 'look':                      # W:107, B:42
        if what != 'go':
            return to('refused')
        if s.kept is None:
            return to('refused') if h.back else to('dump' if h.backup else 'ask')
        if not s.public:
            return to('put_back')
        return to('dump' if h.back else 'refused')
    if h.phase == 'dump':                      # G:137, G:166
        stop = what != 'go' or (s.kept is not None and not h.back)
        return to('refused') if stop else to('publish', h._replace(draft=s.public))
    if h.phase == 'publish':                   # G:169
        return to('ask', h._replace(draft=NONE), saved=s.saved | h.draft) if held else to('refused')
    if h.phase == 'ask':                       # R:120, B:63
        return to('replace' if h.back else 'begin') if held else to('refused')
    if h.phase == 'load':                      # R:149
        after, done = server(s, rules, 'load', h) if what != 'fail' else (s, False)
        return go_to(after, n, h, 'check' if done and what == 'go' else 'give up')
    if h.phase == 'check':                     # R:125
        return to('finish' if held else 'give up')
    # give up, W:132; W:134 ends the own pg_restore
    if what != 'go':
        return to('kept aside')
    if s.kept and s.kept[0] == h.mark:
        return to('undo')
    return to('data gone', named=s.named | h.mine)


def change(s, n, what, rules):
    """A step of host `n` that changes the schemas, and what the host makes of its result."""
    h = s.hosts[n]
    after, done = server(s, rules, h.phase, h) if what != 'fail' else (s, False)
    good = done and what == 'go'
    if h.phase == 'begin':                     # R:121
        moved = h._replace(mine=after.kept[1]) if done else h
        return go_to(after, n, moved, 'load' if good else 'give up')
    if h.phase == 'finish':                    # R:131
        return go_to(after, n, h, 'success' if good else 'give up')
    if h.phase == 'undo':                      # W:141
        return go_to(after, n, h, 'not restored' if good else 'kept aside')
    if not good:                               # put_back and replace, W:92
        return go_to(after, n, h, 'kept aside')
    return go_to(after, n, h, 'moved back' if h.back else 'dump' if h.backup else 'ask')


def reported(s, event, t):
    """What the host of this event has just told its operator, or ''."""
    n = event[1]
    if n is None or t.hosts[n].phase not in ENDED[1:] or s.hosts[n].phase in ENDED:
        return ''
    return t.hosts[n].phase


def false_success(s, event, t):
    """Success, but the restored data is not in place."""
    return reported(s, event, t) == 'success' and f'R{event[1]}' not in t.public


def false_undo(s, event, t):
    """`NotRestored` says that the earlier data is in place, but it is not."""
    return reported(s, event, t) == 'not restored' and not s.hosts[event[1]].mine <= t.public


def mixed(s, event, t):
    """Success, but `public` also holds data that is not from the backup."""
    return reported(s, event, t) == 'success' and t.public != {f'R{event[1]}'}
