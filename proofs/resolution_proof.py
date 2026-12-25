"""Who can reach the central database, over every combination of settings, resolver answer, lookup, tenant status,
maintenance and pool answer (`models/resolution.py`).
"""
from proofs.models import resolution as r

YES_NO = [True, False]

CONTRACTS = [
    dict(
        id='no-valid-tenant-no-connection',
        says='A request gets a connection only for a tenant that was found under the name it asked for and is active, '
             'and then only that tenant\'s own.',
        function='proofs.models.resolution:request',
        inputs={'enabled': YES_NO, 'http': YES_NO, 'key': r.KEYS, 'lookup': r.LOOKUPS, 'status': r.STATUSES,
                'maintenance': r.MAINTENANCE, 'pool': r.POOLS},
        ensures=lambda answer, enabled, http, key, lookup, status, maintenance, pool: answer == (
            'the tenant' if (enabled, http, lookup, status, maintenance, pool)
            == (True, True, 'found', 'active', 'off', 'leased') and key in ('domain', 'id') else 'refused'),
    ),
    dict(
        id='connection-step-alone-is-enough',
        says='Also behind a resolver step of the application, the connection step serves only an active tenant with a '
             'leased pool, and never the central database.',
        function='proofs.models.resolution:connection',
        inputs={'context': YES_NO, 'status': r.STATUSES, 'pool': r.POOLS},
        ensures=lambda answer, context, status, pool: answer == (
            'the tenant' if context and status == 'active' and pool == 'leased' else 'refused'),
    ),
    dict(
        id='central-only-with-the-fallback',
        says='In an application that has started, code outside a tenant has the central database as its default only '
             'when the fallback is on and strict mode is off.',
        function='proofs.models.resolution:default_connection',
        inputs={'strict': YES_NO, 'fallback': YES_NO, 'other_problem': YES_NO},
        requires=lambda strict, fallback, other_problem: r.boots(strict, fallback, other_problem),
        call=lambda default_connection, strict, fallback, other_problem: default_connection(fallback),
        ensures=lambda answer, strict, fallback, other_problem:
        answer in ('central', 'unregistered') and (answer == 'central') == (fallback and not strict),
    ),
    dict(
        id='strict-mode-refuses-the-fallback',
        says='The application does not start with strict mode and the fallback both on, nor with any other problem.',
        function='proofs.models.resolution:boots',
        inputs={'strict': YES_NO, 'fallback': YES_NO, 'other_problem': YES_NO},
        ensures=lambda starts, strict, fallback, other_problem:
        starts is (not (strict and fallback) and not other_problem),
    ),
    dict(
        id='scoped-connection-notices-a-moved-default',
        says='Without the fallback, `scoped_connection` never returns the central database, also when something moved '
             'the default after the start; it refuses instead.',
        function='proofs.models.resolution:scoped_connection',
        inputs={'inside': YES_NO, 'default': ['unregistered', 'central', 'another'], 'fallback': YES_NO},
        ensures=lambda answer, inside, default, fallback: answer == (
            ('the tenant' if inside else 'refused' if default == 'unregistered' else default)
            if fallback or default == 'unregistered' else 'refused'),
    ),
]
