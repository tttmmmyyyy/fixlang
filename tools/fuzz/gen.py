"""Generates a deterministic, well-typed Fix program from a seed.

The program declares random struct and union types, boxed and unboxed: some take a type parameter,
some unions are recursive, and some structs have a single field. The types nest in one another and
in arrays, tuples and function types. The functions and `main` of the program build values of those
types, read parts out of them, update them in place or after a copy (also through index syntax),
branch, match, loop, fold, recurse through `Std::fix`, call global and generic functions, apply
global functions partially, and apply closures. `main` prints one checksum of the values alive at
its end.

Before some updates of a container, the program checks whether the container is unique and writes
`probe <id> <0 or 1>` to the standard error. `run.py` compares these lines across optimization
levels. Half of the programs are threaded: they also put values into multi-threaded mode.
"""
import random

# Every `I64` the program computes lies in [0, MOD), so that no operation overflows.
MOD = 1000003

# How deep an expression nests, and how many declarations a program has.
MAX_DEPTH = 3
NUM_TYPES = (2, 5)
NUM_FUNCS = (1, 4)
NUM_GLOBALS = (0, 2)

# How deep a value of a recursive union may nest before only its non-recursive variants are chosen.
MAX_RECURSION = 2


class Ty:
    """A Fix type. `key` names the type in the names of helper functions: it is unique per type and
    made of letters, digits and underscores only."""

    def __init__(self, fix, key):
        self.fix = fix
        self.key = key

    def nested(self):
        """The spelling of the type as an argument of a type constructor."""
        return '(%s)' % self.fix if ' ' in self.fix else self.fix

    def __eq__(self, other):
        return isinstance(other, Ty) and self.key == other.key

    def __hash__(self):
        return hash(self.key)

    def children(self):
        """The types a value of this type holds directly."""
        return []

    def is_probeable(self):
        """Whether a probe can ask if a value of this type is unique."""
        return False

    def subst(self, arg, self_ty):
        """This type with the type parameter replaced by `arg` and the declaration's own type by
        `self_ty`. Only the member types of a declaration contain either."""
        return self


class Prim(Ty):
    pass


INT = Prim('I64', 'I')
BOOL = Prim('Bool', 'B')
UNIT = Prim('()', 'U')


class Param(Ty):
    """The type parameter `a` of a declaration, or (`SELF`) the declared type itself, in the member
    types of a declaration."""

    def subst(self, arg, self_ty):
        return arg if self is PARAM else self_ty


PARAM = Param('a', 'a')
SELF = Param('<self>', 'S')


class Arr(Ty):
    def __init__(self, elem):
        super().__init__('Array %s' % elem.nested(), 'A' + elem.key)
        self.elem = elem

    def children(self):
        return [self.elem]

    def is_probeable(self):
        return True

    def subst(self, arg, self_ty):
        return Arr(self.elem.subst(arg, self_ty))


class Tup(Ty):
    def __init__(self, a, b):
        super().__init__('(%s, %s)' % (a.fix, b.fix), 'P' + a.key + b.key)
        self.items = [a, b]

    def children(self):
        return list(self.items)

    def subst(self, arg, self_ty):
        return Tup(self.items[0].subst(arg, self_ty), self.items[1].subst(arg, self_ty))


class Fn(Ty):
    def __init__(self, arg, ret):
        super().__init__('%s -> %s' % (arg.nested(), ret.nested()), 'F' + arg.key + ret.key)
        self.arg = arg
        self.ret = ret

    def subst(self, arg, self_ty):
        return Fn(self.arg.subst(arg, self_ty), self.ret.subst(arg, self_ty))


def mentions(ty, p):
    """Whether the member type `ty` contains the parameter `p`."""
    if ty is p:
        return True
    if isinstance(ty, Arr):
        return mentions(ty.elem, p)
    if isinstance(ty, Tup):
        return any(mentions(t, p) for t in ty.items)
    if isinstance(ty, Fn):
        return mentions(ty.arg, p) or mentions(ty.ret, p)
    return False


class Decl:
    """A declared struct (`members` are its fields) or union (`members` are its variants). A generic
    declaration takes the type parameter `a`; a recursive one, always a boxed union, has variants
    holding the declared type itself."""

    def __init__(self, index, is_union, boxed, generic):
        self.name = 'T%d' % index
        self.index = index
        self.is_union = is_union
        self.boxed = boxed
        self.generic = generic
        self.members = []  # (name, member type), PARAM and SELF standing for `a` and the type

    def declaration(self):
        kind = 'union' if self.is_union else 'struct'
        head = self.name + (' a' if self.generic else '')
        self_fix = self.name + (' a' if self.generic else '')
        members = ', '.join('%s : %s' % (m, t.subst(PARAM, Prim(self_fix, 'X')).fix) for m, t in self.members)
        return 'type %s = %s%s { %s };' % (head, 'box ' if self.boxed else '', kind, members)


class Named(Ty):
    """A declared type, instantiated at `arg` when the declaration is generic."""

    def __init__(self, decl, arg=None):
        if decl.generic:
            super().__init__('%s %s' % (decl.name, arg.nested()), 'G%d_%s' % (decl.index, arg.key))
        else:
            super().__init__(decl.name, decl.name)
        self.decl = decl
        self.arg = arg
        self.is_union = decl.is_union
        self.boxed = decl.boxed

    @property
    def members(self):
        return [(m, t.subst(self.arg, self)) for m, t in self.decl.members]

    def recursive_member(self, m):
        return any(mentions(t, SELF) for m2, t in self.decl.members if m2 == m)

    def children(self):
        return [t for _, t in self.members if t != UNIT]

    def is_probeable(self):
        return self.boxed


PRELUDE = r'''module Main;

// Writes whether `v` is unique to the standard error, and returns `v`.
probe : [a : Boxed] I64 -> a -> a;
probe = |id, v| (
    let (u, v) = v.unsafe_is_unique;
    eval debug_eprintln("probe " + id.to_string + " " + (if u { "1" } else { "0" }));
    v
);

// Writes whether the storage of `v` is unique to the standard error, and returns `v`.
probe_arr : I64 -> Array a -> Array a;
probe_arr = |id, v| (
    let (u, v) = v._unsafe_is_storage_unique;
    eval debug_eprintln("probe " + id.to_string + " " + (if u { "1" } else { "0" }));
    v
);

trait a : Weigh {
    weigh : a -> I64;
}

impl I64 : Weigh {
    weigh = |n| n % 97;
}

// Returns the heavier of two values, the first on a tie.
heavier : [a : Weigh] a -> a -> a;
heavier = |q, p| if p.weigh >= q.weigh { p } else { q };

// Returns the heaviest element of a non-empty array, the first on a tie.
heaviest : [a : Weigh] Array a -> a;
heaviest = |xs| xs.to_iter.fold(xs.@(0), |x, best| heavier(x, best));
'''


# What a threaded program has beside `PRELUDE`.
THREADED_PRELUDE = r'''// Puts the objects `v` reaches into multi-threaded mode, as sending `v` to another thread does, and
// returns `v`.
send : a -> a;
send = |v| pack_for_thread(v).bind(unpack_from_thread).unsafe_perform;
'''


class Env:
    """The variables in scope: name -> type, in binding order. A variable the generator has
    consumed is gone from `alive`; it stays bound in Fix, but the generator no longer uses it, so
    that an update of the value it held can run in place."""

    def __init__(self, alive=None):
        self.alive = dict(alive or {})

    def copy(self):
        return Env(self.alive)

    def of(self, ty):
        return [v for v, t in self.alive.items() if t == ty]

    def bind(self, name, ty):
        self.alive.pop(name, None)
        self.alive[name] = ty

    def drop(self, name):
        self.alive.pop(name, None)


class Gen:
    def __init__(self, seed):
        self.r = random.Random(seed)
        # Half of the programs are dense: their statements mostly read a part out of a container,
        # update the container and use the part read, and their expressions mostly use variables
        # again. The other half spread over the shapes the language has.
        self.dense = self.chance(0.5)
        # Half of the programs are threaded: they put values into multi-threaded mode, and only a
        # build with `--threaded` accepts them.
        self.threaded = self.chance(0.5)
        self.counter = 0
        self.probe_counter = 0
        self.decls = []  # the declared types
        self.used = {}  # key -> type, every type whose checksum the program computes
        self.funcs = []  # (name, has_depth, param types, result type)
        self.globals = []  # (name, type)
        self.weighed = [INT]  # the types implementing `Weigh`

    # ---- randomness and names -----------------------------------------------------------------

    def chance(self, p):
        return self.r.random() < p

    def choice(self, xs):
        return self.r.choice(xs)

    def fresh(self, prefix='v'):
        self.counter += 1
        return '%s%d' % (prefix, self.counter)

    def small(self):
        return str(self.r.randint(0, 9))

    # ---- types ----------------------------------------------------------------------------------

    def random_type(self, depth=0):
        """A type built from the primitives, the declared types, and the type constructors."""
        # A generic declaration is instantiated at a type built in turn, so it is left out from a
        # depth on, where the nesting has to end.
        decls = self.decls if depth < 3 else [d for d in self.decls if not d.generic]
        options = [INT] * 3 + [BOOL] + decls * 2
        if depth < 2:
            options += ['arr'] * 3 + ['tup', 'fn']
        o = self.choice(options)
        if o == 'arr':
            return Arr(self.random_type(depth + 1))
        if o == 'tup':
            return Tup(self.random_type(depth + 1), self.random_type(depth + 1))
        if o == 'fn':
            return Fn(self.choice([INT] + [self.instance(d, depth + 1) for d in self.decls]),
                      self.random_type(depth + 1))
        if isinstance(o, Decl):
            return self.instance(o, depth)
        return o

    def instance(self, decl, depth):
        return Named(decl, self.random_type(depth + 1) if decl.generic else None)

    def declare_types(self):
        letters = 'abcdefgh'
        for i in range(self.r.randint(*NUM_TYPES)):
            is_union = self.chance(0.45)
            boxed = self.chance(0.6)
            d = Decl(i, is_union, boxed, self.chance(0.3))
            recursive = is_union and boxed and self.chance(0.4)
            for k in range(self.r.randint(1, 4)):
                member = ('v%d%s' if is_union else 'f%d%s') % (i, letters[k])
                if is_union and k > 0 and self.chance(0.2):
                    mty = UNIT
                elif recursive and k > 0 and self.chance(0.6):
                    mty = self.choice([SELF, Tup(INT, SELF), Tup(SELF, PARAM if d.generic else BOOL),
                                       Fn(INT, SELF)])
                elif d.generic and (k == 0 or self.chance(0.3)):
                    mty = self.choice([PARAM, Arr(PARAM), Tup(PARAM, INT)])
                else:
                    mty = self.random_type(1)
                d.members.append((member, mty))
            self.decls.append(d)
        for d in self.decls:
            if not d.generic and self.chance(0.5):
                self.weighed.append(Named(d))

    # ---- checksums ------------------------------------------------------------------------------

    def ck(self, ty, e):
        """An expression of type `I64` in [0, MOD) that summarizes the value of `e`."""
        if ty == INT:
            return e
        self.need(ty)
        return 'ck_%s(%s)' % (ty.key, e)

    def need(self, ty):
        if ty.key in self.used or ty in (INT, UNIT):
            return
        self.used[ty.key] = ty
        for c in ty.children():
            self.need(c)
        if isinstance(ty, Fn):
            self.need(ty.ret)

    def ck_definition(self, ty):
        name = 'ck_%s' % ty.key
        sig = '%s : %s -> I64;' % (name, ty.nested())
        if ty == BOOL:
            body = '|b| if b { 7 } else { 3 }'
        elif isinstance(ty, Arr):
            body = '|xs| xs.to_iter.fold(xs.@size, |x, acc| (acc * 31 + %s) %% %d)' % (
                self.ck(ty.elem, 'x'), MOD)
        elif isinstance(ty, Tup):
            body = '|(a, b)| (%s * 37 + %s) %% %d' % (self.ck(ty.items[0], 'a'), self.ck(ty.items[1], 'b'), MOD)
        elif isinstance(ty, Fn):
            body = '|f| %s' % self.ck(ty.ret, 'f(%s)' % self.literal(ty.arg))
        elif ty.is_union:
            arms = []
            for k, (m, mty) in enumerate(ty.members):
                if mty == UNIT:
                    arms.append('%s() => %d' % (m, 101 + k))
                else:
                    arms.append('%s(x) => (%s + %d) %% %d' % (m, self.ck(mty, 'x'), 101 + k, MOD))
            body = '|u| match u { %s }' % ', '.join(arms)
        else:
            acc = '1'
            for m, mty in ty.members:
                acc = '(%s * 41 + %s) %% %d' % (acc, self.ck(mty, 's.@%s' % m), MOD)
            body = '|s| %s' % acc
        return '%s\n%s = %s;' % (sig, name, body)

    # ---- values built from nothing --------------------------------------------------------------

    def literal(self, ty, depth=0):
        """An expression of type `ty` that reads no variable."""
        if ty == INT:
            return self.small()
        if ty == BOOL:
            return self.choice(['true', 'false'])
        if ty == UNIT:
            return '()'
        if isinstance(ty, Arr):
            n = self.r.randint(1, 2)
            return '[%s]' % ', '.join(self.literal(ty.elem, depth + 1) for _ in range(n))
        if isinstance(ty, Tup):
            return '(%s, %s)' % (self.literal(ty.items[0], depth + 1), self.literal(ty.items[1], depth + 1))
        if isinstance(ty, Fn):
            p = self.fresh('p')
            return '|%s : %s| %s' % (p, ty.arg.nested(), self.literal(ty.ret, depth + 1))
        return self.construct(ty, lambda mty: self.literal(mty, depth + 1), depth)

    def construct(self, ty, sub, depth):
        """A value of the declared type `ty`, whose parts `sub(member type)` builds. Past
        `MAX_RECURSION`, a recursive union takes only a variant that does not hold the union."""
        if ty.is_union:
            ms = ty.members
            if depth > MAX_RECURSION:
                ms = [(m, mty) for m, mty in ms if not ty.recursive_member(m)]
            m, mty = self.choice(ms)
            e = '%s::%s(%s)' % (ty.decl.name, m, '' if mty == UNIT else sub(mty))
        else:
            e = '%s { %s }' % (ty.decl.name, ', '.join('%s : %s' % (m, sub(mty)) for m, mty in ty.members))
        # The type parameter of a generic type may appear in no part this value is built from.
        return '((%s) : %s)' % (e, ty.fix) if ty.decl.generic else e

    # ---- expressions ----------------------------------------------------------------------------

    def index(self, env, xs):
        if self.chance(0.4):
            return '0'
        return '%s %% %s.@size' % (self.int_atom(env), xs)

    def int_atom(self, env):
        vs = env.of(INT)
        if vs and self.chance(0.7):
            return self.choice(vs)
        return self.small()

    def consume(self, env, v, p=0.6):
        if self.chance(p):
            env.drop(v)

    def expr(self, ty, env, depth):
        """An expression of type `ty` over the variables in `env`."""
        if depth >= MAX_DEPTH:
            vs = env.of(ty)
            if vs and self.chance(0.7):
                return self.choice(vs)
            return self.literal(ty)
        # A variable is used again often: a value with several uses is where reference counting
        # retains it, and where an optimization may lengthen its life.
        vs = env.of(ty)
        if vs and self.chance(0.6 if self.dense else 0.35):
            return self.choice(vs)
        makers = [self.e_var, self.e_build, self.e_project, self.e_project, self.e_update,
                  self.e_update, self.e_call, self.e_apply, self.e_if, self.e_match, self.e_let]
        if ty == INT:
            makers += [self.e_arith] * 3 + [self.e_checksum] * 2 + [self.e_size, self.e_weigh]
        if ty == BOOL:
            makers += [self.e_compare] * 3 + [self.e_is_variant]
        if ty in self.weighed:
            makers += [self.e_heavier]
        for _ in range(8):
            e = self.choice(makers)(ty, env, depth)
            if e is not None:
                if self.chance(0.05):
                    return '((%s) : %s)' % (e, ty.fix)
                return e
        return self.literal(ty)

    def e_var(self, ty, env, depth):
        vs = env.of(ty)
        return self.choice(vs) if vs else None

    def e_build(self, ty, env, depth):
        sub = lambda t: self.expr(t, env, depth + 1)
        if ty in (INT, BOOL, UNIT):
            return self.literal(ty)
        if isinstance(ty, Arr):
            if self.chance(0.3):
                return self.array_from_map(ty, env, depth)
            return '[%s]' % ', '.join(sub(ty.elem) for _ in range(self.r.randint(1, 3)))
        if isinstance(ty, Tup):
            return '(%s, %s)' % (sub(ty.items[0]), sub(ty.items[1]))
        if isinstance(ty, Fn):
            return self.lambda_(ty, env, depth)
        return self.construct(ty, sub, depth)

    def array_from_map(self, ty, env, depth):
        j = self.fresh('j')
        benv = env.copy()
        benv.bind(j, INT)
        return 'Array::from_map(%s %% 3 + 1, |%s| %s)' % (
            self.int_atom(env), j, self.expr(ty.elem, benv, depth + 1))

    def lambda_(self, ty, env, depth):
        p = self.fresh('p')
        benv = env.copy()
        benv.bind(p, ty.arg)
        return '|%s : %s| %s' % (p, ty.arg.nested(), self.expr(ty.ret, benv, depth + 1))

    def e_project(self, ty, env, depth):
        """Reads a part of type `ty` out of a variable holding one."""
        cands = []
        for v, t in env.alive.items():
            if isinstance(t, Arr) and t.elem == ty:
                cands.append(self.choice(['%s.@(%s)' % (v, self.index(env, v)), '%s[0].iget' % v]))
            elif isinstance(t, Tup):
                for k, it in enumerate(t.items):
                    if it == ty:
                        cands.append('%s.@%d' % (v, k))
            elif isinstance(t, Named) and not t.is_union:
                for m, mty in t.members:
                    if mty == ty:
                        cands.append(self.choice(['%s.@%s', '%s[^%s].iget']) % (v, m))
            elif isinstance(t, Named) and t.is_union and any(mty == ty for _, mty in t.members):
                cands.append(('union', v, t))
        if not cands:
            return None
        c = self.choice(cands)
        if isinstance(c, str):
            return c
        _, v, t = c
        arms = []
        for m, mty in t.members:
            if mty == ty and self.chance(0.8):
                x = self.fresh('x')
                arms.append('%s(%s) => %s' % (m, x, x))
            else:
                arms.append(self.match_arm(m, mty, ty, env, depth))
        return 'match %s { %s }' % (v, ', '.join(arms))

    def match_arm(self, m, mty, ty, env, depth):
        if mty == UNIT:
            return '%s() => %s' % (m, self.expr(ty, env.copy(), depth + 1))
        x = self.fresh('x')
        benv = env.copy()
        benv.bind(x, mty)
        return '%s(%s) => %s' % (m, x, self.expr(ty, benv, depth + 1))

    def e_update(self, ty, env, depth):
        """An updated copy of a variable of type `ty`; consumes the variable at times, so that the
        update can run in place."""
        vs = env.of(ty)
        if not vs:
            return None
        v = self.choice(vs)
        e = self.update_of(v, ty, env, depth)
        if e is not None:
            self.consume(env, v)
        return e

    def update_of(self, v, ty, env, depth):
        sub = lambda t: self.expr(t, env.copy(), depth + 1)
        if isinstance(ty, Arr):
            et = ty.elem
            return self.choice([
                '%s.set(%s, %s)' % (v, self.index(env, v), sub(et)),
                '%s.push_back(%s)' % (v, sub(et)),
                '%s.mod(%s, %s)' % (v, self.index(env, v), self.lambda_(Fn(et, et), env, depth)),
                '%s[0].imod(%s)' % (v, self.lambda_(Fn(et, et), env, depth)),
            ])
        if isinstance(ty, Tup):
            k = self.r.randint(0, 1)
            return self.update_member(v, k, ty.items[k], env, depth)
        if isinstance(ty, Named):
            m, mty = self.choice(ty.members)
            if ty.is_union:
                if mty == UNIT:
                    return None
                return '%s.mod_%s(%s)' % (v, m, self.lambda_(Fn(mty, mty), env, depth))
            return self.update_member(v, m, mty, env, depth)
        return None

    def update_member(self, v, m, mty, env, depth):
        """An update of the member `m`, of type `mty`, of the struct or the tuple `v`."""
        sub = lambda t: self.expr(t, env.copy(), depth + 1)
        if isinstance(mty, Arr) and self.chance(0.3):
            return '%s[^%s][0].iset(%s)' % (v, m, sub(mty.elem))
        return self.choice([
            '%s.set_%s(%s)' % (v, m, sub(mty)),
            '%s.mod_%s(%s)' % (v, m, self.lambda_(Fn(mty, mty), env, depth)),
            '%s[^%s].imod(%s)' % (v, m, self.lambda_(Fn(mty, mty), env, depth)),
        ])

    def e_call(self, ty, env, depth):
        fs = [f for f in self.funcs if f[3] == ty]
        if not fs:
            return None
        name, has_d, ptys, _ = self.choice(fs)
        args = (['%s %% 2' % self.int_atom(env)] if has_d else []) + [self.expr(t, env, depth + 1) for t in ptys]
        return '%s(%s)' % (name, ', '.join(args))

    def e_apply(self, ty, env, depth):
        fs = [v for v, t in env.alive.items() if isinstance(t, Fn) and t.ret == ty]
        if not fs:
            return None
        f = self.choice(fs)
        return '%s(%s)' % (f, self.expr(env.alive[f].arg, env, depth + 1))

    def e_if(self, ty, env, depth):
        return 'if %s { %s } else { %s }' % (
            self.expr(BOOL, env, depth + 1), self.expr(ty, env.copy(), depth + 1), self.expr(ty, env.copy(), depth + 1))

    def e_match(self, ty, env, depth):
        us = [(v, t) for v, t in env.alive.items() if isinstance(t, Named) and t.is_union]
        if us and self.chance(0.7):
            scrutinee, t = self.choice(us)
        else:
            unions = [d for d in self.decls if d.is_union]
            if not unions:
                return None
            t = self.instance(self.choice(unions), 1)
            scrutinee = self.e_build(t, env, depth + 1)
        arms = [self.match_arm(m, mty, ty, env, depth) for m, mty in self.arms_written(t)]
        if len(arms) < len(t.members):
            arms.append(self.default_arm(t, ty, env, depth))
        return 'match %s { %s }' % (scrutinee, ', '.join(arms))

    def arms_written(self, t):
        """The variants a match on the union `t` writes an arm for, in order: all of them, or at
        times a prefix, the rest falling to a catch-all arm."""
        if len(t.members) > 1 and self.chance(0.3):
            return t.members[:self.r.randint(1, len(t.members) - 1)]
        return t.members

    def default_arm(self, t, ty, env, depth):
        """A catch-all arm of a match on the union `t`: a wildcard, or a variable binding the whole
        value."""
        if self.chance(0.5):
            return '_ => %s' % self.expr(ty, env.copy(), depth + 1)
        w = self.fresh('w')
        benv = env.copy()
        benv.bind(w, t)
        return '%s => %s' % (w, self.expr(ty, benv, depth + 1))

    def e_let(self, ty, env, depth):
        xt = self.random_type(1)
        x = self.fresh()
        benv = env.copy()
        rhs = self.expr(xt, benv, depth + 1)
        benv.bind(x, xt)
        return '(let %s = %s; %s)' % (x, rhs, self.expr(ty, benv, depth + 1))

    def e_arith(self, ty, env, depth):
        return '(%s + %s * %d) %% %d' % (self.expr(INT, env, depth + 1), self.expr(INT, env, depth + 1),
                                         self.r.randint(1, 4), MOD)

    def e_checksum(self, ty, env, depth):
        vs = [(v, t) for v, t in env.alive.items() if t != INT]
        if not vs:
            return None
        v, t = self.choice(vs)
        return self.ck(t, v)

    def e_size(self, ty, env, depth):
        xs = [v for v, t in env.alive.items() if isinstance(t, Arr)]
        return '%s.@size' % self.choice(xs) if xs else None

    def e_weigh(self, ty, env, depth):
        vs = [v for v, t in env.alive.items() if t in self.weighed]
        if vs:
            return '%s.weigh' % self.choice(vs)
        xs = [v for v, t in env.alive.items() if isinstance(t, Arr) and t.elem in self.weighed]
        return '%s.heaviest.weigh' % self.choice(xs) if xs else None

    def e_heavier(self, ty, env, depth):
        xs = [v for v, t in env.alive.items() if t == Arr(ty)]
        if xs and self.chance(0.4):
            return '%s.heaviest' % self.choice(xs)
        return 'heavier(%s, %s)' % (self.expr(ty, env, depth + 1), self.expr(ty, env, depth + 1))

    def e_compare(self, ty, env, depth):
        return '%s %% %d == %d' % (self.expr(INT, env, depth + 1), 3, self.r.randint(0, 2))

    def e_is_variant(self, ty, env, depth):
        us = [(v, t) for v, t in env.alive.items() if isinstance(t, Named) and t.is_union]
        if not us:
            return None
        v, t = self.choice(us)
        return '%s.is_%s' % (v, self.choice(t.members)[0])

    # ---- statements -----------------------------------------------------------------------------

    def statement(self, env, lines, ind, depth):
        kinds = (['value'] * 4 + ['read_update_use'] * 4 + ['update'] * 2
                 + ['exchange', 'destructure', 'keep_update_use'] * 2
                 + ['call', 'partial'])
        if self.dense:
            kinds += ['read_update_use'] * 8 + ['update'] * 4
        if self.threaded:
            kinds += ['send'] * 3
        if depth < 2:
            kinds += ['loop', 'fold', 'fix', 'match']
        getattr(self, 's_' + self.choice(kinds))(env, lines, ind, depth)

    def bind(self, env, ty, rhs, lines, ind):
        """Binds `rhs` to a fresh variable, or shadows a variable of the same type."""
        same = env.of(ty)
        name = self.choice(same) if same and self.chance(0.35) else self.fresh()
        lines.append('%slet %s = %s;' % (ind, name, rhs))
        env.bind(name, ty)
        return name

    def s_value(self, env, lines, ind, depth):
        ty = self.choice(list(env.alive.values()) + [self.random_type()]) if env.alive else self.random_type()
        self.bind(env, ty, self.expr(ty, env, depth), lines, ind)

    def probe(self, c, ct, lines, ind):
        """Probes the container `c` of type `ct` before it is updated, at times."""
        if ct.is_probeable() and self.chance(0.7):
            self.probe_counter += 1
            fn = 'probe_arr' if isinstance(ct, Arr) else 'probe'
            lines.append('%slet %s = %s(%d, %s);' % (ind, c, fn, self.probe_counter, c))

    def s_update(self, env, lines, ind, depth):
        """Updates a container, shadowing it so that the update can run in place."""
        cands = [(v, t) for v, t in env.alive.items() if t.is_probeable() or isinstance(t, Tup)]
        if not cands:
            return self.s_value(env, lines, ind, depth)
        c, ct = self.choice(cands)
        upd = self.update_of(c, ct, env, depth)
        if upd is None:
            return self.s_value(env, lines, ind, depth)
        self.probe(c, ct, lines, ind)
        lines.append('%slet %s = %s;' % (ind, c, upd))

    def s_send(self, env, lines, ind, depth):
        """Puts the objects a variable reaches into multi-threaded mode, shadowing the variable or
        leaving it alive beside the value returned."""
        cands = [(v, t) for v, t in env.alive.items() if t not in (INT, BOOL)]
        if not cands:
            return self.s_value(env, lines, ind, depth)
        v, t = self.choice(cands)
        w = v if self.chance(0.6) else self.fresh()
        lines.append('%slet %s = %s(%s);' % (ind, w, self.choice(['send', 'mark_threaded']), v))
        env.bind(w, t)

    def s_exchange(self, env, lines, ind, depth):
        """Takes a field or an element out of a container by `ixchg`, leaving another value in its
        place, and then uses what was taken out."""
        cands = [(v, t) for v, t in env.alive.items()
                 if isinstance(t, Arr) or (isinstance(t, Named) and not t.is_union)]
        if not cands:
            return self.s_value(env, lines, ind, depth)
        c, ct = self.choice(cands)
        if isinstance(ct, Arr):
            store, pty = '%s[0]' % c, ct.elem
        else:
            m, pty = self.choice(ct.members)
            store = '%s[^%s]' % (c, m)
        x = self.fresh('x')
        self.probe(c, ct, lines, ind)
        lines.append('%slet (%s, %s) = %s.ixchg(%s);' % (ind, c, x, store, self.literal(pty)))
        env.bind(c, ct)
        env.bind(x, pty)

    def s_read_update_use(self, env, lines, ind, depth):
        """Reads a part out of a container, updates the container, then uses the part read. The
        container is shadowed by the update, so that the update can run in place, and it is probed
        before the update."""
        cands = [(v, t) for v, t in env.alive.items()
                 if isinstance(t, (Arr, Tup)) or (isinstance(t, Named) and t.children())]
        if not cands:
            return self.s_value(env, lines, ind, depth)
        c, ct = self.choice(cands)
        part = self.e_project_of(c, ct, env)
        if part is None:
            return self.s_value(env, lines, ind, depth)
        x = self.fresh('x')
        lines.append('%slet %s = %s;' % (ind, x, part[0]))
        env.bind(x, part[1])
        upd = self.update_of(c, ct, env, depth)
        if upd is None:
            return
        self.probe(c, ct, lines, ind)
        lines.append('%slet %s = %s;' % (ind, c, upd))
        if self.chance(0.4):
            self.statement(env, lines, ind, depth + 1)
        if x in env.alive:
            y = self.fresh()
            lines.append('%slet %s = %s;' % (ind, y, self.ck(part[1], x)))
            env.bind(y, INT)

    def s_keep_update_use(self, env, lines, ind, depth):
        """Reads a boxed field or an array out of an unboxed container and keeps it: on one path
        only, or in a union beside another value, which is then taken out of the union. Then reads
        the field for the last time, updates it in the container, and uses the value kept."""
        cands = []
        for v, t in env.alive.items():
            if isinstance(t, Tup):
                cands += [(v, k, fty) for k, fty in enumerate(t.items) if fty.is_probeable()]
            elif isinstance(t, Named) and not t.is_union and not t.boxed:
                cands += [(v, m, fty) for m, fty in t.members if fty.is_probeable()]
        if cands and self.chance(0.3):
            c, m, fty = self.choice(cands)
        else:
            c, m, fty = self.new_holder(env, lines, ind, depth)
        x, kept = self.fresh('x'), self.fresh('k')
        lines.append('%slet %s = %s.@%s;' % (ind, x, c, m))
        benv = env.copy()
        benv.bind(x, fty)
        if self.chance(0.3):
            # Reach the field through what an `if` yields, built around it on both paths.
            u = self.fresh('u')
            lines.append('%slet %s = if %s { (%s, %s) } else { (%s, %s) };' % (
                ind, u, self.expr(BOOL, env, depth + 1), x, self.int_atom(env), x, self.int_atom(env)))
            x = '%s.@0' % u
        if self.chance(0.6):
            lines.append('%slet %s = if %s { %s } else { %s };' % (
                ind, kept, self.expr(BOOL, env, depth + 1), x, self.expr(fty, env.copy(), depth + 1)))
            uses = [(fty, kept)]
        else:
            p, q, bag = self.fresh('p'), self.fresh('q'), self.fresh('b')
            lines.append('%slet %s = Option::some((%s, %s));' % (
                ind, kept, x, self.expr(fty, benv, depth + 1)))
            lines.append('%slet (%s, %s) = %s.as_some;' % (ind, p, q, kept))
            lines.append('%slet %s = [%s];' % (ind, bag, q))
            uses = [(fty, '%s.as_some.@0' % kept), (fty, '%s.@(0)' % bag)]
            x = p
        read = self.fresh()
        lines.append('%slet %s = %s;' % (ind, read, self.ck(fty, x)))
        env.bind(read, INT)
        if self.chance(0.3):
            upd = self.update_member(c, m, fty, env, depth)
        else:
            # Read the field once more inside the update, and update it in place.
            f = self.fresh('p')
            fenv = env.copy()
            fenv.drop(c)
            body = []
            self.probe(f, fty, body, '')
            new = self.update_of(f, fty, fenv, depth) or self.expr(fty, fenv, depth + 1)
            upd = '%s.mod_%s(|%s| (%s))' % (c, m, f, ' '.join(body + [new]))
        lines.append('%slet %s = %s;' % (ind, c, upd))
        for t, e in uses:
            y = self.fresh()
            lines.append('%slet %s = %s;' % (ind, y, self.ck(t, e)))
            env.bind(y, INT)

    def new_holder(self, env, lines, ind, depth):
        """Binds a tuple whose field 0 is an object made there, which nothing else refers to. Returns the
        tuple, the field and the type of the field."""
        types = [self.random_type(1) for _ in range(20)]
        fty = next((t for t in types if t.is_probeable()), Arr(INT))
        if isinstance(fty, Arr):
            value = self.array_from_map(fty, env, depth + 1)
        else:
            value = self.e_build(fty, env, depth + 1)
        c = self.fresh('h')
        lines.append('%slet %s : %s = (%s, %s);' % (ind, c, Tup(fty, INT).fix, value, self.int_atom(env)))
        env.bind(c, Tup(fty, INT))
        return c, 0, fty

    def e_project_of(self, c, ct, env):
        """A read of a part of `c`: the expression and its type."""
        if isinstance(ct, Arr):
            return self.choice(['%s.@(%s)' % (c, self.index(env, c)), '%s[0].iget' % c]), ct.elem
        if isinstance(ct, Tup):
            k = self.r.randint(0, 1)
            return '%s.@%d' % (c, k), ct.items[k]
        if not ct.is_union:
            m, mty = self.choice(ct.members)
            return self.choice(['%s.@%s', '%s[^%s].iget']) % (c, m), mty
        ms = [(m, mty) for m, mty in ct.members if mty != UNIT]
        if not ms:
            return None
        m, mty = self.choice(ms)
        x = self.fresh('x')
        others = ', '.join(
            '%s(%s) => %s' % (m2, '' if t2 == UNIT else '_', self.literal(mty))
            for m2, t2 in ct.members if m2 != m)
        return 'match %s { %s(%s) => %s%s }' % (c, m, x, x, ', ' + others if others else ''), mty

    def s_destructure(self, env, lines, ind, depth):
        cands = [(v, t) for v, t in env.alive.items()
                 if isinstance(t, Tup) or (isinstance(t, Named) and not t.is_union)]
        if not cands:
            return self.s_value(env, lines, ind, depth)
        v, t = self.choice(cands)
        if isinstance(t, Tup):
            names = [self.fresh() for _ in t.items]
            lines.append('%slet (%s) = %s;' % (ind, ', '.join(names), v))
            for n, it in zip(names, t.items):
                env.bind(n, it)
        else:
            binds = [(m, self.fresh(), mty) for m, mty in t.members if self.chance(0.7)]
            if not binds:
                m, mty = t.members[0]
                binds = [(m, self.fresh(), mty)]
            rest = ', _' if len(binds) < len(t.members) else ''
            lines.append('%slet %s { %s%s } = %s;' % (
                ind, t.decl.name, ', '.join('%s : %s' % (m, n) for m, n, _ in binds), rest, v))
            for _, n, mty in binds:
                env.bind(n, mty)
        self.consume(env, v, 0.5)

    def call_args(self, env, ptys, depth):
        args = []
        for t in ptys:
            vs = env.of(t)
            if vs and self.chance(0.7):
                v = self.choice(vs)
                args.append(v)
                self.consume(env, v, 0.5)
            else:
                args.append(self.expr(t, env, depth + 1))
        return args

    def s_call(self, env, lines, ind, depth):
        if not self.funcs:
            return self.s_value(env, lines, ind, depth)
        name, has_d, ptys, rty = self.choice(self.funcs)
        args = (['%s %% 2' % self.int_atom(env)] if has_d else []) + self.call_args(env, ptys, depth)
        self.bind(env, rty, '%s(%s)' % (name, ', '.join(args)), lines, ind)

    def s_partial(self, env, lines, ind, depth):
        """Applies a global function to all its arguments but the last, binding the function that
        remains; later expressions apply it."""
        fs = [f for f in self.funcs if len(f[2]) + f[1] >= 2]
        if not fs:
            return self.s_call(env, lines, ind, depth)
        name, has_d, ptys, rty = self.choice(fs)
        args = (['%s %% 2' % self.int_atom(env)] if has_d else []) + self.call_args(env, ptys[:-1], depth)
        f = self.fresh('h')
        lines.append('%slet %s = %s(%s);' % (ind, f, name, ', '.join(args)))
        env.bind(f, Fn(ptys[-1], rty))
        if self.chance(0.6):
            self.bind(env, rty, '%s(%s)' % (f, self.expr(ptys[-1], env, depth + 1)), lines, ind)

    def block(self, env, ind, depth, ty, n):
        """The lines of a block ending in an expression of type `ty`, in a copy of `env`."""
        env = env.copy()
        lines = []
        for _ in range(n):
            self.statement(env, lines, ind, depth)
        lines.append('%s%s' % (ind, self.tail(ty, env, depth)))
        return lines

    def tail(self, ty, env, depth):
        vs = env.of(ty)
        if vs and self.chance(0.65):
            return vs[-1] if self.chance(0.6) else self.choice(vs)
        return self.expr(ty, env, depth + 1)

    def state_var(self, env):
        cands = [(v, t) for v, t in env.alive.items() if t != INT]
        return self.choice(cands) if cands else None

    def iteration(self, env, ind, depth):
        """The state, the counter and the state variable of an iteration, and its body: a block
        that computes the next state."""
        st = self.state_var(env)
        if st is None:
            return None
        s0, ty = st
        i, x = self.fresh('i'), self.fresh('x')
        benv = env.copy()
        benv.drop(s0)
        benv.bind(i, INT)
        benv.bind(x, ty)
        body = self.block(benv, ind, depth + 1, ty, self.r.randint(1, 3))
        self.consume(env, s0)
        return s0, ty, i, x, body

    def s_loop(self, env, lines, ind, depth):
        it = self.iteration(env, ind + '    ' * 2, depth)
        if it is None:
            return self.s_value(env, lines, ind, depth)
        s0, ty, i, x, body = it
        i2 = ind + '    '
        r = self.fresh()
        lines.append('%slet (_, %s) = loop((0, %s), |(%s, %s)|' % (ind, r, s0, i, x))
        lines.append('%sif %s >= %s %% 3 + 1 { break $ (%s, %s) };' % (i2, i, self.int_atom(env), i, x))
        lines.append('%slet %s = (' % (i2, x))
        lines.extend(body)
        lines.append('%s);' % i2)
        lines.append('%scontinue $ (%s + 1, %s)' % (i2, i, x))
        lines.append('%s);' % ind)
        env.bind(r, ty)

    def s_fix(self, env, lines, ind, depth):
        """Iterates by a recursive function that `Std::fix` makes."""
        it = self.iteration(env, ind + '    ' * 2, depth)
        if it is None:
            return self.s_value(env, lines, ind, depth)
        s0, ty, i, x, body = it
        i2 = ind + '    '
        r, go = self.fresh(), self.fresh('go')
        # The state's type is annotated: `fix` meets the initial state only after its body.
        lines.append('%slet %s = fix(|%s, (%s : I64, %s : %s)| (' % (ind, r, go, i, x, ty.nested()))
        lines.append('%sif %s >= %s %% 3 + 1 { %s };' % (i2, i, self.int_atom(env), x))
        lines.append('%slet %s = (' % (i2, x))
        lines.extend(body)
        lines.append('%s);' % i2)
        lines.append('%s%s((%s + 1, %s))' % (i2, go, i, x))
        lines.append('%s))((0, %s));' % (ind, s0))
        env.bind(r, ty)

    def s_fold(self, env, lines, ind, depth):
        it = self.iteration(env, ind + '    ', depth)
        if it is None:
            return self.s_value(env, lines, ind, depth)
        s0, ty, j, x, body = it
        r = self.fresh()
        lines.append('%slet %s = Iterator::range(0, %s %% 3 + 1).fold(%s, |%s, %s| (' % (
            ind, r, self.int_atom(env), s0, j, x))
        lines.extend(body)
        lines.append('%s));' % ind)
        env.bind(r, ty)

    def s_match(self, env, lines, ind, depth):
        us = [(v, t) for v, t in env.alive.items() if isinstance(t, Named) and t.is_union]
        if not us:
            return self.s_value(env, lines, ind, depth)
        v, t = self.choice(us)
        rty = self.choice(list(env.alive.values()))
        i2, i3 = ind + '    ', ind + '    ' * 2
        name = self.fresh()
        out = ['%slet %s = match %s {' % (ind, name, v)]
        written = self.arms_written(t)
        for m, mty in written:
            benv = env.copy()
            if mty == UNIT:
                head = '%s%s() => (' % (i2, m)
            else:
                x = self.fresh('x')
                benv.bind(x, mty)
                head = '%s%s(%s) => (' % (i2, m, x)
            out.append(head)
            out.extend(self.block(benv, i3, depth + 1, rty, self.r.randint(0, 2)))
            out.append('%s),' % i2)
        if len(written) < len(t.members):
            benv = env.copy()
            if self.chance(0.5):
                head = '%s_ => (' % i2
            else:
                w = self.fresh('w')
                benv.bind(w, t)
                head = '%s%s => (' % (i2, w)
            out.append(head)
            out.extend(self.block(benv, i3, depth + 1, rty, self.r.randint(0, 2)))
            out.append('%s),' % i2)
        out[-1] = out[-1][:-1]
        out.append('%s};' % ind)
        self.consume(env, v, 0.5)
        lines.extend(out)
        env.bind(name, rty)

    # ---- declarations ---------------------------------------------------------------------------

    def spell(self, ty):
        """The spelling of `ty` as a parameter or result in a function type."""
        return ty.nested() if isinstance(ty, Fn) else ty.fix

    def function(self, idx):
        name = 'g%d' % idx
        ptys = [self.random_type() for _ in range(self.r.randint(1, 3))]
        rty = self.choice(ptys) if self.chance(0.6) else self.random_type()
        has_d = self.chance(0.5)
        params = [self.fresh('a') for _ in ptys]
        env = Env()
        for g, gty in self.globals:
            env.bind(g, gty)
        for p, t in zip(params, ptys):
            env.bind(p, t)
        lines = []
        for _ in range(self.r.randint(2, 6)):
            self.statement(env, lines, '    ', 0)
        lines.append('    %s' % self.tail(rty, env, 0))
        sig = ' -> '.join((['I64'] if has_d else []) + [self.spell(t) for t in ptys] + [self.spell(rty)])
        lam = ', '.join((['d'] if has_d else []) + params)
        out = ['%s : %s;' % (name, sig), '%s = |%s| (' % (name, lam)]
        if has_d:
            out.append('    if d > 0 { %s(d - 1, %s) };' % (name, ', '.join(params)))
        out += lines
        out.append(');')
        self.funcs.append((name, has_d, ptys, rty))
        return '\n'.join(out)

    def global_value(self, idx):
        ty = self.random_type()
        name = 'gv%d' % idx
        self.globals.append((name, ty))
        return '%s : %s = %s;' % (name, ty.fix, self.expr(ty, Env(), 1))

    def main(self):
        env = Env()
        for g, gty in self.globals:
            env.bind(g, gty)
        env.bind('n', INT)
        lines = ['    let n = (*get_args).@size;']
        for d in self.r.sample(self.decls, min(len(self.decls), self.r.randint(1, 3))):
            ty = self.instance(d, 0)
            self.bind(env, ty, self.expr(ty, env, 1), lines, '    ')
        for _ in range(self.r.randint(4, 10)):
            self.statement(env, lines, '    ', 0)
        live = list(env.alive.items())
        self.r.shuffle(live)
        keep = [x for x in live if self.chance(0.6)] or live[:1]
        lines.append('    let c = 1;')
        for v, t in keep:
            lines.append('    let c = (c * 131 + %s) %% %d;' % (self.ck(t, v), MOD))
        lines.append('    println(c.to_string)')
        return 'main : IO ();\nmain = (\n' + '\n'.join(lines) + '\n);'

    def program(self):
        self.declare_types()
        parts = [PRELUDE] + ([THREADED_PRELUDE] if self.threaded else [])
        parts.append('\n'.join(d.declaration() for d in self.decls))
        for t in self.weighed[1:]:
            parts.append('impl %s : Weigh {\n    weigh = |v| %s %% 97;\n}' % (t.fix, self.ck(t, 'v')))
        for i in range(self.r.randint(*NUM_GLOBALS)):
            parts.append(self.global_value(i))
        for i in range(self.r.randint(*NUM_FUNCS)):
            parts.append(self.function(i))
        parts.append(self.main())
        # The checksum functions, including the ones they need in turn.
        done = set()
        while len(done) < len(self.used):
            for key in list(self.used):
                if key not in done:
                    done.add(key)
                    parts.append(self.ck_definition(self.used[key]))
        return '\n\n'.join(parts) + '\n'
