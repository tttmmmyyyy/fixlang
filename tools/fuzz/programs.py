#!/usr/bin/env python3
"""Chooses the generator of each seed, and prints the program of a seed.

Usage: programs.py SEED > main.fix
"""
import sys

from alias_gen import AliasGen
from shape_gen import ShapeGen


def generate(seed):
    """The program of `seed`, and whether it is threaded: only a build with `--threaded` accepts a
    threaded program. `ShapeGen` writes the programs of the even seeds, `AliasGen` those of the odd
    ones."""
    gen = (ShapeGen if seed % 2 == 0 else AliasGen)(seed)
    return gen.program(), gen.threaded


if __name__ == '__main__':
    print(generate(int(sys.argv[1]))[0], end='')
