"""What the generators of programs, `shape_gen.py` and `alias_gen.py`, share."""
import random

# Every checksum a program computes lies in [0, MOD), so that no operation overflows.
MOD = 1000003

# What a threaded program has beside the prelude of its generator.
THREADED_PRELUDE = r'''// Puts the objects `v` reaches into multi-threaded mode, as sending `v` to another thread does, and
// returns `v`.
send : a -> a;
send = |v| pack_for_thread(v).bind(unpack_from_thread).unsafe_perform;
'''


class Generator:
    """The generator of the program of one seed. Half of the programs are threaded: they put values
    into multi-threaded mode, and only a build with `--threaded` accepts them."""

    def __init__(self, seed):
        self.r = random.Random(seed)
        self.threaded = self.chance(0.5)
        self.counter = 0

    def chance(self, p):
        return self.r.random() < p

    def fresh(self, prefix='v'):
        self.counter += 1
        return '%s%d' % (prefix, self.counter)

    def preludes(self, prelude):
        """The parts the program opens with: `prelude`, and what a threaded program has beside it."""
        return [prelude] + ([THREADED_PRELUDE] if self.threaded else [])

    def same_or_fresh(self, v):
        """The variable a new value made from the variable `v` is bound to: `v` itself, or a new one
        that leaves `v` alive beside it."""
        return v if self.chance(0.6) else self.fresh()

    def send(self, v):
        """The variable the value of the variable `v` is bound to (`same_or_fresh`), and the statement
        that puts the objects the value reaches into multi-threaded mode and binds it."""
        w = self.same_or_fresh(v)
        return w, 'let %s = %s(%s);' % (w, self.r.choice(['send', 'mark_threaded']), v)
