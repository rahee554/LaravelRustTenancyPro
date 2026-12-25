"""Model of the Admin Console's boot gate, src/admin_console/gate.rs as it is on 2026-12-25, not committed yet (called G).

Every setting is reduced to a class. `gate_exhaustive_tests.rs` runs the real Rust function over concrete values of the
same classes, so this file only shows that the order and the combination of the checks are right.

An empty allow list means this machine only (G:113), and a proxy on this machine is then accepted: G:83 compares with
the list as written. The class 'overlaps' stands for a list as written, so with 'empty' it cannot occur.

Left out: the text of the refusals, how addresses and host names are parsed, and everything after boot.
"""

HOSTS = ('name', 'localhost', 'loopback address', 'other address', 'malformed', 'empty')
ENVS = ('production', 'local', 'testing', 'other', 'unset')
ALLOW = ('narrow', 'empty', 'loopback', 'wide', 'all v4', 'all v6', 'all', 'malformed')
PROXIES = ('empty', 'apart', 'overlaps', 'too wide', 'malformed')
AMOUNTS = ('in range', 'zero', 'over')


def decide(enabled, host, env, allow, proxies, key, idle, lifetime, rows, second_factor):
    """'off', 'mount', 'mount and warn', or 'refuse'."""
    if not enabled:                                              # G:48
        return 'off'
    if host in ('empty', 'malformed', 'other address'):          # G:62, G:151
        return 'refuse'
    if 'malformed' in (allow, proxies):                          # G:65, G:66
        return 'refuse'
    if allow == 'empty' and env not in ('local', 'testing'):     # G:67
        return 'refuse'
    if proxies == 'too wide':                                    # G:72
        return 'refuse'
    if proxies == 'overlaps' and allow != 'all':                 # G:83
        return 'refuse'
    if not key:                                                  # G:91
        return 'refuse'
    if not idle == lifetime == rows == 'in range':               # G:107
        return 'refuse'
    if not second_factor:                                        # G:120
        if host == 'name' or allow not in ('empty', 'loopback') or proxies != 'empty':
            return 'refuse'
    return 'mount and warn' if allow in ('wide', 'all v4', 'all v6', 'all') else 'mount'     # G:112
