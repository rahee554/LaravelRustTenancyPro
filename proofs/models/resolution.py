"""Model of what a request and other code can reach, from boot to query (the code of 2026-12-25).

C is src/config.rs, P src/provider.rs, L src/middleware/resolution/lookup.rs, I src/middleware/resolution.rs,
O src/middleware/routing.rs, Y src/middleware/layer.rs, F src/database/fail_closed.rs.

Left out: a tenant whose status changed after it was cached (served until TENANCY_PRO_CACHE_TTL ends), code that names
the central connection itself, and a tenant record whose own settings point at the central server.
"""

STATUSES = ('active', 'inactive', 'suspended', 'blocked')
KEYS = ('error', 'none', 'domain', 'id')
LOOKUPS = ('error', 'unknown', 'another tenant', 'found')
MAINTENANCE = ('off', 'on', 'unreadable')
POOLS = ('leased', 'refused', 'bad settings')


def boots(strict, fallback, other_problem):
    """P:158: the application does not start with a problem. C:123 is the rule about the fallback."""
    return not (strict and fallback) and not other_problem


def default_connection(fallback):
    """P:178, F:35: the connection of code that names none, outside a tenant."""
    return 'central' if fallback else 'unregistered'


def request(enabled, http, key, lookup, status, maintenance, pool):
    """What answers a request of the `web` and `api` groups: 'refused', or the connection the handler runs on."""
    if not enabled or not http:                                  # P:139
        return 'refused'
    if key in ('error', 'none'):                                 # L:36
        return 'refused'
    if lookup in ('error', 'unknown', 'another tenant'):         # L:48-52, L:83, registry.rs NotFound
        return 'refused'
    if status != 'active':                                       # L:53, registry.rs servable
        return 'refused'
    if maintenance != 'off':                                     # I:265
        return 'refused'
    return connection(True, status, pool)


def connection(context, status, pool):
    """O:55 and Y:166, also when the application's own resolver step ran: the connection, or 'refused'."""
    if not context:                                              # O:60
        return 'refused'
    if status != 'active':                                       # O:61
        return 'refused'
    if pool != 'leased':                                         # O:64, Y:164
        return 'refused'
    return 'the tenant'                                          # Y:174 using_connection


def scoped_connection(inside, default, fallback):
    """F:75. `default` is the application-wide default now: something may have moved it after boot."""
    name = 'the tenant' if inside else default
    if name == 'unregistered':                                   # F:77
        return 'refused'
    if not fallback and default != 'unregistered':               # F:83
        return 'refused'
    return name
