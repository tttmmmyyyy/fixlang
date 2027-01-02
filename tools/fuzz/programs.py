#!/usr/bin/env python3
"""Chooses the generator of each seed, and prints the program of a seed.

Usage: programs.py SEED > main.fix
"""
import sys

from alias_gen import AliasGen
from shape_gen import ShapeGen


def generate(seed):
    """The program of `seed`, and whether it is threaded, so that only a build with `--threaded`
    accepts it. An even seed is given to `ShapeGen` and an odd one to `AliasGen`."""
    gen = (ShapeGen if seed % 2 == 0 else AliasGen)(seed)
    return gen.program(), gen.threaded


if __name__ == '__main__':
    print(generate(int(sys.argv[1]))[0], end='')
