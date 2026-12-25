"""Finds every state a model can get into, whatever the order of events.

`reach` is only a way to make the list. The contracts do not trust it: one contract of each model says that a step
from a listed state always ends in a listed state. With that, the list covers runs of any length.
"""
import random


def reach(starts, step, events):
    """(states in a fixed order, {state: its number}, every (state, event) pair that can happen)."""
    number = {}
    order = []
    for s in starts:
        if s not in number:
            number[s] = len(order)
            order.append(s)
    moves = []
    for s in order:  # grows while it is read
        for e in events:
            t = step(s, e)
            if t is None:  # the event cannot happen here
                continue
            moves.append((s, e))
            if t not in number:
                number[t] = len(order)
                order.append(t)
    return order, number, moves


def shortest(starts, step, events, bad):
    """The shortest list of events that ends in a step for which `bad(before, event, after)` holds, or None."""
    came = {s: None for s in starts}
    order = list(starts)
    for s in order:
        for e in events:
            t = step(s, e)
            if t is None:
                continue
            if bad(s, e, t):
                trace = [e]
                while came[s]:
                    s, e = came[s]
                    trace.append(e)
                return s, trace[::-1]
            if t not in came:
                came[t] = (s, e)
                order.append(t)
    return None


def replay(step, state, trace):
    """The state after the events of `trace`. Fails when one of them cannot happen."""
    for e in trace:
        state = step(state, e)
        if state is None:
            raise ValueError(f'{e} cannot happen here')
    return state


def shuffled(n):
    """0 to n-1 in a fixed mixed order. Every number is still checked; the prover's measure of the contract, which
    stops after a few seconds, then sees states of every kind and not only the first ones."""
    order = list(range(n))
    random.Random(1).shuffle(order)
    return order
