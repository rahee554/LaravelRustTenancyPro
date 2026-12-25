"""The Admin Console's boot gate over every combination of its setting classes (`models/gate.py`).

`broken_rules` is the list of ADR-0013 section 3 written out again, one line for each rule and in no order, so that
the gate is compared with the rules and not with itself.
"""
from proofs.models import gate as g

INPUTS = {
    'idle': g.AMOUNTS, 'lifetime': g.AMOUNTS, 'rows': g.AMOUNTS, 'env': g.ENVS, 'key': [True, False],
    'second_factor': [True, False], 'host': g.HOSTS, 'allow': g.ALLOW, 'proxies': g.PROXIES,
}


def broken_rules(host, env, allow, proxies, key, idle, lifetime, rows, second_factor):
    developing = env in ('local', 'testing')
    this_machine = host in ('localhost', 'loopback address') and allow in ('empty', 'loopback') and proxies == 'empty'
    rules = {
        'one plain host': host in ('name', 'localhost', 'loopback address'),
        'readable lists': allow != 'malformed' and proxies != 'malformed',
        'an allow list outside development': developing or allow != 'empty',
        'no wide proxy': proxies != 'too wide',
        'no proxy among the clients, unless everybody is allowed': proxies != 'overlaps' or allow == 'all',
        'a working key': key,
        'limits in range': all(value == 'in range' for value in (idle, lifetime, rows)),
        'a second factor, or this machine only': second_factor or this_machine,
    }
    return [name for name, holds in rules.items() if not holds]


def ask(on):
    return lambda decide, *values: decide(on, **dict(zip(INPUTS, values)))


def right(answer, *values):
    settings = dict(zip(INPUTS, values))
    if broken_rules(**settings):
        return answer == 'refuse'
    return answer == ('mount and warn' if settings['allow'] in ('wide', 'all v4', 'all v6', 'all') else 'mount')


CONTRACTS = [
    dict(
        id='gate-mounts-only-when-every-rule-holds',
        says='The console mounts exactly when it is on and no rule is broken; otherwise the application does not start.',
        function='proofs.models.gate:decide',
        inputs=INPUTS,
        call=ask(True),
        ensures=right,
    ),
    dict(
        id='gate-off-is-off',
        says='When the console is not switched on, nothing mounts and nothing is refused, whatever the other settings '
             'say.',
        function='proofs.models.gate:decide',
        inputs=INPUTS,
        call=ask(False),
        ensures=lambda answer, *values: answer == 'off',
    ),
]
