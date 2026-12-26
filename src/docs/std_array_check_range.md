Checks whether `0 <= idx < size` holds when `idx` and `size` are given.

If the condition holds, returns the value of `idx` as is.

If the condition does not hold, aborts the program.

The reading and writing functions of `Array` that check the index call this function. A program built with `--no-runtime-check` does not check, and gets `idx` as is.

# Parameters
* `idx` - The index to check.
* `size` - The size to check the index against.