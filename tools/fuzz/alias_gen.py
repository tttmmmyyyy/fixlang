"""Generates a deterministic, well-typed Fix program whose arrays have many names.

The programs keep to one shape: an array held in tuples, structs, unions and other arrays, under
several names at once, some of which hold it on one path of an `if` only. A function that borrows
its parameter reads one of the names for the last time, and a container still holding the array is
then updated in place. The passes that remove reference counting and uniqueness checks have to tell
which of the names are one object.

Every function returns a checksum of what it computed beside its result, and `main` prints the
checksums. Half of the programs are threaded: they also put values into multi-threaded mode.
"""
from generator import MOD, Generator

# The types of the variables: a one- or two-letter key -> the Fix type.
TYPES = {
    'A': 'Array I64',
    'T': '(Array I64, I64)',
    'P': '(Array I64, Array I64)',
    'B': 'B',
    'S': 'S',
    'U': 'U',
    'O': 'Option (Array I64)',
    'BU': 'BU',
    'V': 'Array (Array I64, Array I64)',
}

# For each type holding an array, the expressions reading one out of a variable `{v}` of the type.
ARRAY_READS = {
    'T': ['{v}.@0'],
    'P': ['{v}.@0', '{v}.@1'],
    'B': ['{v}.@x', '{v}.@y'],
    'S': ['{v}.@p.@0', '{v}.@p.@1', '{v}.@b.@x'],
    'U': ['(match {v} {{ a(z) => z, p((z, _)) => z, b(z) => z.@y, e(_) => Array::fill(2, c) }})',
          '(match {v} {{ a(z) => z, p((_, w)) => w, b(z) => z.@x, e(_) => Array::fill(2, c) }})'],
    'O': ['(match {v} {{ some(z) => z, none(_) => Array::fill(1, c) }})'],
    'BU': ['(match {v} {{ a(z) => z, p((z, _)) => z }})', '(match {v} {{ a(z) => z, p((_, w)) => w }})'],
    'V': ['{v}.@(c % {v}.@size).@0', '{v}.@(c % {v}.@size).@1'],
}

# For each type, the updates of a variable of the type that apply `{f}` to an array it holds.
ARRAY_UPDATES = {
    'A': ['({f})({v})'],
    'T': ['{v}.mod_0({f})'],
    'P': ['{v}.mod_0({f})', '{v}.mod_1({f})'],
    'B': ['{v}.mod_x({f})', '{v}.mod_y({f})'],
    'S': ['{v}.mod_p(mod_0({f}))', '{v}.mod_p(mod_1({f}))', '{v}.mod_b(mod_x({f}))'],
    'U': ['{v}.mod_a({f})', '{v}.mod_p(mod_0({f}))'],
    'O': ['{v}.mod_some({f})'],
    'BU': ['{v}.mod_p(mod_1({f}))'],
    'V': ['{v}.mod(0, mod_0({f}))', '{v}.mod(0, mod_1({f}))'],
}

# The unboxed types of `TYPES` that hold an array: updating the array there tests the uniqueness of
# the array alone.
UNBOXED_HOLDERS = ['T', 'P', 'S', 'U', 'O']

# For each struct type with two fields holding arrays, the pattern binding the two fields, and the
# types of the two.
DESTRUCTURINGS = {
    'P': ('(%s, %s)', 'AA'),
    'S': ('S { p : %s, b : %s, n : _ }', 'PB'),
    'B': ('B { x : %s, y : %s }', 'AA'),
}

# The types the programs use, and for each type of `TYPES` the function `ck_<key>` computing the
# checksum of a value. Each function calls itself when `k` is positive, so that it is not inlined,
# and only reads its second parameter, so that it borrows it.
PRELUDE = '''module Main;

type B = box struct { x : Array I64, y : Array I64 };
type S = struct { p : (Array I64, Array I64), b : B, n : I64 };
type U = unbox union { a : Array I64, p : (Array I64, Array I64), b : B, e : () };
type BU = box union { a : Array I64, p : (Array I64, Array I64) };

ck_A : I64 -> Array I64 -> I64;
ck_A = |k, v| if k > 0 { ck_A(k - 1, v) } else { (v.@(0) * 7 + v.@(v.@size - 1) + v.@size) % MOD };

ck_T : I64 -> (Array I64, I64) -> I64;
ck_T = |k, v| if k > 0 { ck_T(k - 1, v) } else { ck_A(0, v.@0) + v.@1 };

ck_P : I64 -> (Array I64, Array I64) -> I64;
ck_P = |k, v| if k > 0 { ck_P(k - 1, v) } else { ck_A(0, v.@0) + 3 * ck_A(0, v.@1) };

ck_B : I64 -> B -> I64;
ck_B = |k, v| if k > 0 { ck_B(k - 1, v) } else { ck_A(0, v.@x) + 5 * ck_A(1, v.@y) };

ck_S : I64 -> S -> I64;
ck_S = |k, v| if k > 0 { ck_S(k - 1, v) } else { ck_P(0, v.@p) + 5 * ck_B(1, v.@b) };

ck_U : I64 -> U -> I64;
ck_U = |k, v| if k > 0 { ck_U(k - 1, v) } else {
    match v { a(z) => ck_A(0, z), p(z) => ck_P(1, z), b(z) => ck_B(0, z), e(_) => 1 }
};

ck_BU : I64 -> BU -> I64;
ck_BU = |k, v| if k > 0 { ck_BU(k - 1, v) } else { match v { a(z) => ck_A(0, z), p(z) => ck_P(1, z) } };

ck_O : I64 -> Option (Array I64) -> I64;
ck_O = |k, v| if k > 0 { ck_O(k - 1, v) } else { match v { some(z) => ck_A(0, z), none(_) => 2 } };

ck_V : I64 -> Array (Array I64, Array I64) -> I64;
ck_V = |k, v| if k > 0 { ck_V(k - 1, v) } else { ck_P(0, v.@(0)) + ck_P(0, v.@(v.@size - 1)) };
'''.replace('MOD', str(MOD))


class AliasGen(Generator):
    """The generator of one program. An environment is a list of the variables in scope, each a pair
    of its name and the key of its type, in binding order."""

    def __init__(self, seed):
        super().__init__(seed)
        self.funcs = []  # (name, the keys of the parameter types, the key of the result type)

    def condition(self):
        """A condition on the number `c`, which both holds and fails as `c` varies."""
        return 'c %% %d == %d' % (self.r.choice([2, 3, 5]), self.r.randrange(2))

    # ---- expressions ----------------------------------------------------------------------------

    def expr(self, env, t, depth):
        """An expression of the type `t`, mostly naming a variable or a part of one."""
        variables = [v for v, u in env if u == t]
        if variables and self.chance(0.55 if depth > 0 else 0.85):
            return self.r.choice(variables[-4:])
        if depth > 0 and self.chance(0.18):
            return '(if %s { %s } else { %s })' % (
                self.condition(), self.expr(env, t, depth - 1), self.expr(env, t, depth - 1))
        callees = [f for f in self.funcs if f[2] == t]
        if depth > 0 and callees and self.chance(0.15):
            return '%s.@0' % self.call(self.r.choice(callees), env, depth - 1)
        if t == 'A':
            return self.array(env, depth)
        return self.construct(env, t, max(depth - 1, 0))

    def array(self, env, depth):
        """An array read out of a variable, made from another array, or made anew."""
        reads = [read.format(v=v) for v, u in env for read in ARRAY_READS.get(u, [])]
        if reads and self.chance(0.75):
            return self.r.choice(reads[-8:])
        if depth > 0 and self.chance(0.6):
            array = self.expr(env, 'A', depth - 1)
            if self.chance(0.8):
                return '(%s).set(0, c + %d)' % (array, self.r.randrange(99))
            return '(%s).push_back(c)' % array
        return 'Array::fill(%d, c + %d)' % (self.r.randrange(1, 4), self.r.randrange(9))

    def construct(self, env, t, depth):
        """A new value of the type `t`, which is any type but `A`."""
        sub = lambda u: self.expr(env, u, depth)
        if t == 'T':
            return '(%s, c)' % sub('A')
        if t == 'P':
            return '(%s, %s)' % (sub('A'), sub('A'))
        if t == 'B':
            return 'B { x : %s, y : %s }' % (sub('A'), sub('A'))
        if t == 'S':
            return 'S { p : %s, b : %s, n : c }' % (sub('P'), sub('B'))
        if t == 'U':
            variant = self.r.choice('apbe')
            return 'U::e()' if variant == 'e' else 'U::%s(%s)' % (variant, sub(variant.upper()))
        if t == 'O':
            return 'Option::some(%s)' % sub('A')
        if t == 'BU':
            variant = self.r.choice('ap')
            return 'BU::%s(%s)' % (variant, sub(variant.upper()))
        assert t == 'V'
        return '[%s, %s]' % (sub('P'), sub('P'))

    def call(self, func, env, depth):
        """A call of `func`, whose value is the pair of its result and its checksum."""
        name, param_types, _ = func
        args = ', '.join(self.expr(env, t, depth) for t in param_types)
        return '%s(0, c + %d, %s)' % (name, self.r.randrange(3), args)

    def update(self, env, v, t):
        """The variable `v` of the type `t` with an array it holds updated."""
        if self.chance(0.15):
            f = '|_| %s' % self.expr(env, 'A', 1)
        elif self.chance(0.1):
            f = '|z| (%s).append(z)' % self.expr(env, 'A', 0)
        else:
            f = self.r.choice(['set(0, c + %d)', 'mod(0, add(%d))', 'push_back(%d)']) % self.r.randrange(99)
        return self.r.choice(ARRAY_UPDATES[t]).format(v=v, f=f)

    # ---- statements -----------------------------------------------------------------------------

    def block(self, params, count):
        """The environment after `count` statements that start from the variables `params`, and the
        lines of the statements. Each statement binds variables or adds to the checksum `s`."""
        env, lines = list(params), ['let s = 0;']
        kinds = (['keep_update_use'] * 6 + ['update'] * 2 + ['bind'] * 5 + ['read', 'destructure', 'call']
                 + (['send'] if self.threaded else []))
        for _ in range(count):
            getattr(self, 's_' + self.r.choice(kinds))(env, lines)
        return env, lines

    def add_to_checksum(self, lines, *values):
        """Adds the sum of `values`, expressions of type `I64`, to the checksum `s`."""
        lines.append('let s = (s * 7 + %s) %% %d;' % (' + '.join(values), MOD))

    def s_keep_update_use(self, env, lines):
        """Names an array an unboxed container holds, keeps it under a second name on one path only,
        at times reads it under the first name, and then updates an array in the container."""
        holders = [x for x in env if x[1] in UNBOXED_HOLDERS]
        if not holders:
            return self.s_bind(env, lines)
        v, t = self.r.choice(holders)
        array, kept = self.fresh(), self.fresh()
        lines.append('let %s = %s;' % (array, self.r.choice(ARRAY_READS[t]).format(v=v)))
        other = self.expr(env, 'A', 0)
        kept_type, then_value, else_value = self.r.choice([
            ('A', array, other),
            ('A', '(if %s { %s } else { %s })' % (self.condition(), array, other), array),
            ('T', '(%s, c)' % array, '(%s, 1)' % other),
            ('U', 'U::a(%s)' % array, 'U::e()'),
            ('O', 'Option::some(%s)' % array, 'Option::none()'),
        ])
        lines.append('let %s : %s = if %s { %s } else { %s };' % (
            kept, TYPES[kept_type], self.condition(), then_value, else_value))
        if self.chance(0.67):
            self.add_to_checksum(lines, self.r.choice(['ck_A(1, %s)', '%s.@(0)']) % array)
        f = 'set(0, c + %d)' % self.r.randrange(1000) if self.chance(0.7) else 'push_back(c)'
        lines.append('let %s = %s;' % (v, self.r.choice(ARRAY_UPDATES[t]).format(v=v, f=f)))
        self.add_to_checksum(lines, 'ck_%s(0, %s)' % (kept_type, kept), 'ck_%s(0, %s)' % (t, v))
        env.append((kept, kept_type))

    def s_update(self, env, lines):
        """Updates a variable under its own name or another, at times on one path only."""
        v, t = self.r.choice(env[-7:])
        updated = self.update(env, v, t)
        if self.chance(0.3):
            updated = 'if %s { %s } else { %s }' % (
                self.condition(), updated, v if self.chance(0.6) else self.expr(env, t, 1))
        w = self.same_or_fresh(v)
        lines.append('let %s = %s;' % (w, updated))
        if w != v:
            env.append((w, t))

    def s_bind(self, env, lines):
        """Binds an expression of a random type to a new variable."""
        t = self.r.choice(list(TYPES)) if self.chance(0.6) else 'A'
        v = self.fresh()
        lines.append('let %s : %s = %s;' % (v, TYPES[t], self.expr(env, t, 2)))
        env.append((v, t))

    def s_read(self, env, lines):
        """Adds the checksum of a variable to `s`."""
        v, t = self.r.choice(env[-7:])
        self.add_to_checksum(lines, 'ck_%s(1, %s)' % (t, v))

    def s_destructure(self, env, lines):
        """Binds the two fields of a struct by a pattern."""
        structs = [x for x in env if x[1] in DESTRUCTURINGS]
        if not structs:
            return self.s_bind(env, lines)
        v, t = self.r.choice(structs)
        a, b = self.fresh(), self.fresh()
        pattern, types = DESTRUCTURINGS[t]
        lines.append('let %s = %s;' % (pattern % (a, b), v))
        env += zip((a, b), types)

    def s_call(self, env, lines):
        """Calls a function declared earlier, and adds the checksum it returns to `s`."""
        if not self.funcs:
            return self.s_bind(env, lines)
        func = self.r.choice(self.funcs)
        v, checksum = self.fresh(), self.fresh()
        lines.append('let (%s, %s) = %s;' % (v, checksum, self.call(func, env, 1)))
        self.add_to_checksum(lines, checksum)
        env.append((v, func[2]))

    def s_send(self, env, lines):
        """Puts a variable into multi-threaded mode, under its own name or beside it."""
        v, t = self.r.choice(env)
        w, statement = self.send(v)
        lines.append(statement)
        if w != v:
            env.append((w, t))

    # ---- declarations ---------------------------------------------------------------------------

    def function(self, index):
        """The declaration of a function `f<index>` of a counter `k`, a number `c` the conditions
        read, and one to three values. The function calls itself, so that it is not inlined, and
        returns a value and a checksum."""
        name = 'f%d' % index
        param_types = [self.r.choice(list(TYPES)) for _ in range(self.r.randrange(1, 4))]
        result_type = self.r.choice(list(TYPES))
        params = [('p%d' % i, t) for i, t in enumerate(param_types)]
        names = ', '.join(v for v, _ in params)
        head = ['if k < 0 { %s(k + 1, c, %s) };' % (name, names)]
        if self.chance(0.35):
            next_args = ', '.join(self.update(params, v, t) if self.chance(0.5) else self.expr(params, t, 1)
                                  for v, t in params)
            head.append('if k > 0 { %s(k - 1, c + 1, %s) };' % (name, next_args))
        env, lines = self.block(params, self.r.randrange(4, 13))
        used = self.r.sample(env, min(len(env), 3))
        self.add_to_checksum(lines, *['ck_%s(0, %s)' % (t, v) for v, t in used])
        result = '(%s, s)' % self.expr(env, result_type, 1)
        self.funcs.append((name, param_types, result_type))
        signature = ' -> '.join(['I64', 'I64'] + [TYPES[t] for t in param_types]
                                + ['(%s, I64)' % TYPES[result_type]])
        body = ''.join('    %s\n' % line for line in head + lines + [result])
        return '%s : %s;\n%s = |k, c, %s| (\n%s);' % (name, signature, name, names, body)

    def main(self):
        """The declaration of `main`, which calls each function with three values of `c`, so that
        its conditions take both paths, and prints the checksums."""
        lines = ['let n = (*IO::get_args).@size;']
        for name, param_types, result_type in self.funcs:
            for i in range(3):
                args = ', '.join(self.expr([], t, 1) for t in param_types)
                lines.append('let c = n + %d;' % i)
                lines.append('let (r, s) = %s(%d, c, %s);' % (name, i, args))
                lines.append('println("%s %d " + s.to_string + " " + ck_%s(0, r).to_string);;' % (
                    name, i, result_type))
        lines.append('pure()')
        return 'main : IO ();\nmain = (\n%s);' % ''.join('    %s\n' % line for line in lines)

    def program(self):
        """The text of the program."""
        parts = self.preludes(PRELUDE)
        parts += [self.function(i) for i in range(self.r.randrange(5, 10))]
        parts.append(self.main())
        return '\n\n'.join(part.strip('\n') for part in parts) + '\n'
