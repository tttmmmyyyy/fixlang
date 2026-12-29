/*
The C functions and values the Fix standard library is implemented with.

`fix build` compiles this source into an object file and links it into the program it builds.
*/

// glibc declares `fputs_unlocked` for a source that asks for the GNU extensions.
#define _GNU_SOURCE

#include <errno.h>
#include <inttypes.h>
#include <math.h>
#include <signal.h>
#include <stdarg.h>
#include <stdio.h>
#include <stdint.h>
#include <stdlib.h>
#include <string.h>
#include <time.h>
#include <fcntl.h>
#include <unistd.h>

// Marks a function that stops the program. `cold` places it in `.text.unlikely`, apart from the
// code the program runs, so that the size of such a function does not shift the addresses of that
// code.
//
// The functions marked with it, apart from the `static` one, are the ones that
// `declare_noreturn_runtime_function` in `runtime.rs` declares to the generated code, and the two
// sets must stay the same.
#define FIXRUNTIME_STOPS __attribute__((noreturn, cold))

// Defined after the reporters below, which call it through `fixruntime_stopf`.
static FIXRUNTIME_STOPS void fixruntime_stop_with_line(const char *format, ...)
    __attribute__((format(printf, 1, 2)));

// Stops the program with the report that the string literal `format` and the values after it make,
// as `fixruntime_stop_with_line` does, closing the report with a newline.
#define fixruntime_stopf(format, ...) fixruntime_stop_with_line(format "\n", __VA_ARGS__)

// The processor time the program has used so far, in nanoseconds. On WebAssembly, whose hosts do not
// tell a program its processor time, it is the time that has passed.
//
// `clock` counts in a `clock_t`, which holds no more than 35 minutes where `long` has 32 bits.
int64_t fixruntime_clock()
{
    struct timespec now;
    clock_gettime(CLOCK_PROCESS_CPUTIME_ID, &now);
    return (int64_t)now.tv_sec * 1000000000 + now.tv_nsec;
}

// The seconds `clocks` nanoseconds come to.
double fixruntime_clocks_to_sec(int64_t clocks)
{
    return (double)clocks / 1e9;
}

// File handle resistant to being closed multiple times.
typedef struct
{
    FILE *file;
} IOHandle;

// Answers with a handle holding `file`, allocated on the heap.
IOHandle *fixruntime_iohandle_create(FILE *file)
{
    IOHandle *handle = (IOHandle *)malloc(sizeof(IOHandle));
    handle->file = file;
    return handle;
}
// Frees the handle. The file it holds is left open.
void fixruntime_iohandle_delete(IOHandle *handle)
{
    free(handle);
}
// The file the handle holds, and `NULL` once the handle has been closed.
FILE *fixruntime_iohandle_get_file(IOHandle *handle)
{
    FILE *file;
    __atomic_load(&handle->file, &file, __ATOMIC_SEQ_CST);
    return file;
}
// Takes the file out of the handle and closes it. Two threads reaching this together close the
// file once, since one of them takes it and the other finds the handle empty.
//
// Returns what `fclose` returns: 0 on success, and `EOF` on a failure, such as when the data still
// in the buffer of the file cannot be written. Returns 0 when the handle was already empty.
int fixruntime_iohandle_close(IOHandle *handle)
{
    FILE *file;
    FILE *closed = NULL;
    __atomic_exchange(&handle->file, &closed, &file, __ATOMIC_SEQ_CST);
    return file ? fclose(file) : 0;
}
// Each of the three below answers with one of C's standard streams. They are macros, which an FFI
// call cannot reach.
FILE *fixruntime_c_stdin()
{
    return stdin;
}

FILE *fixruntime_c_stdout()
{
    return stdout;
}

FILE *fixruntime_c_stderr()
{
    return stderr;
}

// Writes the null-terminated `str` followed by a newline to `file`, holding the file's lock across
// both, so no other thread's output to `file` falls between them. Returns a negative number when a
// write fails, and otherwise what `fputs` returns for `str`.
//
// On an unbuffered `file`, such as `stderr`, the text and the newline reach the file as two writes.
// A writer the lock does not hold back -- another process writing to the same pipe, or another
// `FILE` on the same descriptor -- can put its output between the two and split the line. This is
// accepted: a fully buffered stream splits lines at the boundaries of its buffer in any case, and
// writing the line in one call costs a copy of it on every call.
int fixruntime_fputs_line(const char *str, FILE *file)
{
    flockfile(file);
#ifdef __GLIBC__
    // Skips taking the lock that this function already holds.
    int res = fputs_unlocked(str, file);
#else
    int res = fputs(str, file);
#endif
    if (res >= 0 && putc_unlocked('\n', file) == EOF)
    {
        res = EOF;
    }
    funlockfile(file);
    return res;
}

// The value `errno` holds. `errno` is a macro, which an FFI call cannot reach.
int fixruntime_get_errno()
{
    return errno;
}

// Sets `errno` to zero.
void fixruntime_clear_errno()
{
    errno = 0;
}

// The two functions below read and remove the environment variable `name`. The program `fix test`
// builds from several tests reads through them which test to run, and removes the variable before
// it runs the test. Names of the runtime's own leave `getenv` and `unsetenv` to the program, to
// declare at whatever signatures it likes.

// The value of the environment variable `name`, or NULL where it is not set.
const char *fixruntime_getenv(const char *name)
{
    return getenv(name);
}

// Removes the environment variable `name`, returning 0 on success and -1 on failure.
int fixruntime_unsetenv(const char *name)
{
    return unsetenv(name);
}

// Each of the six reporters below prints what went wrong to standard error and stops the program:
// an index fell outside its array, an array size was below zero, an array size was wider than the
// address space, a signed operation's result did not fit its type, a shift amount was outside the
// width of its type, or a float did not fit the integer type it was converted to.
FIXRUNTIME_STOPS void fixruntime_index_out_of_range(int64_t idx, int64_t size)
{
    fixruntime_stopf("Index out of range: index=%" PRId64 ", size=%" PRId64, idx, size);
}

FIXRUNTIME_STOPS void fixruntime_negative_array_size(int64_t size)
{
    fixruntime_stopf("Negative array size or capacity: %" PRId64, size);
}

FIXRUNTIME_STOPS void fixruntime_array_size_overflow(int64_t size)
{
    fixruntime_stopf("Array size or capacity exceeds the address space: %" PRId64, size);
}

// The bytes an operand of an integer operation takes in a report: the longest such number is
// `-170141183460469231731687303715884105728`, and the terminator follows it.
#define FIXRUNTIME_INTEGER_OPERAND_TEXT_SIZE 41

// Write the operand whose 128 bits are `high` above `low` into `buf` as the number it holds under
// `is_signed`.
//
// An operand of a narrower type arrives extended to 128 bits under its own sign, so it reads as the
// same number. A value of an unsigned type fills all its bits, so reading it as signed would report
// a number its own type cannot hold: an amount of `U64::maximum` would read as -1.
static void fixruntime_write_integer_operand(char *buf, int32_t is_signed, uint64_t low, uint64_t high)
{
    unsigned __int128 magnitude = ((unsigned __int128)high << 64) | low;
    int negative = is_signed && (high >> 63) != 0;
    if (negative)
    {
        magnitude = -magnitude;
    }
    // The digits are produced least significant first, so they are written from the end.
    char digits[FIXRUNTIME_INTEGER_OPERAND_TEXT_SIZE];
    char *first = digits + sizeof(digits);
    do
    {
        *--first = (char)('0' + (int)(magnitude % 10));
        magnitude /= 10;
    } while (magnitude != 0);
    if (negative)
    {
        *--first = '-';
    }
    size_t length = (size_t)(digits + sizeof(digits) - first);
    memcpy(buf, first, length);
    buf[length] = '\0';
}

FIXRUNTIME_STOPS void fixruntime_signed_overflow(const char *operation, int32_t operands_are_signed, uint64_t lhs_low, uint64_t lhs_high, uint64_t rhs_low, uint64_t rhs_high)
{
    char lhs_text[FIXRUNTIME_INTEGER_OPERAND_TEXT_SIZE];
    char rhs_text[FIXRUNTIME_INTEGER_OPERAND_TEXT_SIZE];
    fixruntime_write_integer_operand(lhs_text, operands_are_signed, lhs_low, lhs_high);
    fixruntime_write_integer_operand(rhs_text, operands_are_signed, rhs_low, rhs_high);
    fixruntime_stopf("Signed integer overflow: %s, with %s and %s", operation, lhs_text, rhs_text);
}

FIXRUNTIME_STOPS void fixruntime_shift_amount_out_of_range(const char *operation, int32_t operands_are_signed, uint64_t amount_low, uint64_t amount_high)
{
    char amount_text[FIXRUNTIME_INTEGER_OPERAND_TEXT_SIZE];
    fixruntime_write_integer_operand(amount_text, operands_are_signed, amount_low, amount_high);
    fixruntime_stopf("Shift amount outside the width of the type: %s, with %s", operation, amount_text);
}

FIXRUNTIME_STOPS void fixruntime_float_to_integer_out_of_range(const char *operation, double value)
{
    // A NaN is reported without its sign bit, which the language leaves open: the quotient that
    // produces one carries a different sign when the optimizer folds it than when the machine
    // computes it, and a report naming that bit would name the optimization level instead.
    if (isnan(value))
    {
        fixruntime_stopf("Floating-point value outside the range of the integer type: %s, with nan", operation);
    }
    fixruntime_stopf("Floating-point value outside the range of the integer type: %s, with %.17g", operation, value);
}

#if defined(BACKTRACE)
#if defined(__linux__)
#include <backtrace.h>

static struct backtrace_state *fixruntime_backtrace_state = NULL;

// Callback for error handling in libbacktrace
static void fixruntime_backtrace_error_callback(void *data, const char *msg, int errnum)
{
    (void)data;
    fprintf(stderr, "libbacktrace error: %s (err=%d)\n", msg, errnum);
}

// Callback for each frame in backtrace
static int fixruntime_backtrace_full_callback(void *data, uintptr_t pc,
                                              const char *filename, int lineno,
                                              const char *function)
{
    int *frame_index = (int *)data;
    fprintf(stderr, "  #%02d  %s at %s:%d (pc=0x%lx)\n",
            (*frame_index)++, function ? function : "??",
            filename ? filename : "??", lineno,
            (unsigned long)pc);
    return 0; // 0 = continue, non-zero = stop
}

#elif defined(__APPLE__)

#include <execinfo.h>
#define MAX_BACKTRACE_FRAMES 128

#endif

#endif // BACKTRACE

// Stops the program. It writes to standard error the report that `format` and the values after it
// make, whose last character `format` gives as a newline. Where the runtime was built with
// `BACKTRACE` defined, it then writes the call stack it stopped at.
//
// `fixruntime_stopf` puts the newline into `format`, so that the report is written by one call: a
// separate write of the newline would make every program import one more C library function, and
// each import adds to the dynamic linking done when the program starts.
//
// Every output stream is flushed first, because `abort` discards what the C library still holds in
// a buffer: standard output written to a file or a pipe is buffered in blocks, so the lines a
// program printed before a check stopped it would be lost. The flush comes before the report, so
// that where standard output and standard error go to one place, the report follows those lines.
//
// SIGPIPE is ignored before the flush, so that a flush to a pipe whose reader has gone fails instead
// of ending the program. The report, the call stack and `abort` then still follow.
//
// `fflush(NULL)` takes the lock of each stream, as `exit` does with glibc 2.38 and later. So where
// another thread holds a stream's lock, such as a thread waiting to read standard input, the
// program waits here for that thread, as it would in `exit`.
static FIXRUNTIME_STOPS void fixruntime_stop_with_line(const char *format, ...)
{
    signal(SIGPIPE, SIG_IGN);
    fflush(NULL);

    va_list values;
    va_start(values, format);
    vfprintf(stderr, format, values);
    va_end(values);

#if defined(BACKTRACE)
#if defined(__linux__)

    fprintf(stderr, "Backtrace:\n");

    if (!fixruntime_backtrace_state)
    {
        fixruntime_backtrace_state = backtrace_create_state(NULL, /*thread-safe=*/1,
                                                            fixruntime_backtrace_error_callback, NULL);
    }

    int frame_index = 0;
    backtrace_full(fixruntime_backtrace_state,
                   /*skip=*/1,
                   fixruntime_backtrace_full_callback,
                   fixruntime_backtrace_error_callback,
                   &frame_index);

#elif defined(__APPLE__)

    void *callstack[MAX_BACKTRACE_FRAMES];
    int frames = backtrace(callstack, MAX_BACKTRACE_FRAMES);
    fprintf(stderr, "Backtrace (%d frames):\n", frames);
    char **symbols = backtrace_symbols(callstack, frames);
    if (symbols)
    {
        for (int i = 1; i < frames; ++i)
        { // Skip frame 0 (current function)
            fprintf(stderr, "  #%02d  %s\n", i - 1, symbols[i]);
        }
        free(symbols);
    }
    else
    {
        fprintf(stderr, "Failed to get backtrace symbols\n");
    }

#endif // __linux__
#endif // BACKTRACE
    abort();
}

// Stops the program, writing `message` to standard error as the report.
FIXRUNTIME_STOPS void fixruntime_stop(const char *message)
{
    fixruntime_stopf("%s", message);
}

// The counts a program built with `--trace-uniqueness` keeps: for each fingerprint of a value whose
// unique ownership an operation checked, how often the value was unique, how often it was shared,
// and how often it was a global value, which is never unique.
typedef struct
{
    uint64_t fingerprint;
    uint64_t unique;
    uint64_t shared;
    uint64_t global;
} UniquenessCount;

// An open-addressing table of the counts, keyed by `fingerprint`. A slot whose counts are all zero
// is free.
static UniquenessCount *uniqueness_counts = NULL;
static size_t uniqueness_counts_capacity = 0;
static size_t uniqueness_counts_size = 0;
// Held while the table is read or written, since threads of the program count at once.
static char uniqueness_counts_lock = 0;

// Where `FIX_UNIQUENESS_TRACE_STOP` is set to `<fingerprint>:<count>`, the program stops at the
// shared answer for `uniqueness_stop_fingerprint` that makes its shared count exceed
// `uniqueness_stop_count`.
static int uniqueness_stop_set = 0;
static uint64_t uniqueness_stop_fingerprint = 0;
static uint64_t uniqueness_stop_count = 0;

static int uniqueness_count_is_free(const UniquenessCount *count)
{
    return count->unique == 0 && count->shared == 0 && count->global == 0;
}

// The slot of `fingerprint` in `table` of `capacity` slots, a power of two: the one holding it, or
// the free slot it goes into.
static UniquenessCount *uniqueness_count_slot(UniquenessCount *table, size_t capacity, uint64_t fingerprint)
{
    size_t i = (size_t)((fingerprint * 0x9e3779b97f4a7c15ULL) >> 32) & (capacity - 1);
    while (!uniqueness_count_is_free(&table[i]) && table[i].fingerprint != fingerprint)
    {
        i = (i + 1) & (capacity - 1);
    }
    return &table[i];
}

// Appends the counts to the file `FIX_UNIQUENESS_TRACE` names, one line per fingerprint: the number
// of unique answers, of shared answers and of global answers, and the fingerprint in 16 hexadecimal
// digits, separated by tabs. The lines go out in one `write` on a file opened for appending, so
// programs writing to one file at once leave the lines of each whole. Nothing is written where the
// variable is unset.
static void fixruntime_write_uniqueness_trace(void)
{
    const char *path = getenv("FIX_UNIQUENESS_TRACE");
    if (path == NULL)
    {
        return;
    }
    // Threads of the program may still be counting while it exits.
    while (__atomic_test_and_set(&uniqueness_counts_lock, __ATOMIC_ACQUIRE))
    {
    }
    // Three counts of up to 20 digits, a fingerprint of 16, three tabs and a newline.
    size_t line_capacity = 3 * 20 + 16 + 4;
    char *text = malloc(uniqueness_counts_size * line_capacity + 1);
    if (text == NULL)
    {
        fprintf(stderr, "Failed to allocate memory to write the uniqueness trace to %s.\n", path);
        __atomic_clear(&uniqueness_counts_lock, __ATOMIC_RELEASE);
        return;
    }
    size_t written = 0;
    for (size_t i = 0; i < uniqueness_counts_capacity; i++)
    {
        const UniquenessCount *count = &uniqueness_counts[i];
        if (!uniqueness_count_is_free(count))
        {
            written += sprintf(text + written, "%" PRIu64 "\t%" PRIu64 "\t%" PRIu64 "\t%016" PRIx64 "\n",
                               count->unique, count->shared, count->global, count->fingerprint);
        }
    }
    int fd = open(path, O_WRONLY | O_CREAT | O_APPEND, 0644);
    if (fd >= 0)
    {
        if (write(fd, text, written) < 0)
        {
            fprintf(stderr, "Failed to write the uniqueness trace to %s.\n", path);
        }
        close(fd);
    }
    else
    {
        fprintf(stderr, "Failed to open %s for the uniqueness trace.\n", path);
    }
    free(text);
    __atomic_clear(&uniqueness_counts_lock, __ATOMIC_RELEASE);
}

// Prepares the counting at the first count: registers the writing of the trace at exit, and reads
// `FIX_UNIQUENESS_TRACE_STOP`.
static void fixruntime_start_uniqueness_trace(void)
{
    atexit(fixruntime_write_uniqueness_trace);
    const char *stop = getenv("FIX_UNIQUENESS_TRACE_STOP");
    if (stop == NULL)
    {
        return;
    }
    unsigned long long fingerprint, count;
    if (sscanf(stop, "%llx:%llu", &fingerprint, &count) != 2)
    {
        fixruntime_stopf("FIX_UNIQUENESS_TRACE_STOP is `%s`, and it is to be `<fingerprint>:<count>`.", stop);
    }
    uniqueness_stop_set = 1;
    uniqueness_stop_fingerprint = fingerprint;
    uniqueness_stop_count = count;
}

// Counts one answer of a check of whether a value is uniquely owned, for the value's fingerprint:
// `answer` is 1 where the value was unique, 0 where it was shared, and 2 where it was a global value.
void fixruntime_trace_uniqueness(uint64_t fingerprint, int8_t answer)
{
    while (__atomic_test_and_set(&uniqueness_counts_lock, __ATOMIC_ACQUIRE))
    {
    }
    if (uniqueness_counts_capacity == 0)
    {
        fixruntime_start_uniqueness_trace();
    }
    if (2 * (uniqueness_counts_size + 1) > uniqueness_counts_capacity)
    {
        size_t capacity = uniqueness_counts_capacity == 0 ? 64 : 2 * uniqueness_counts_capacity;
        UniquenessCount *table = calloc(capacity, sizeof(UniquenessCount));
        if (table == NULL)
        {
            fixruntime_stop("Failed to allocate memory for the uniqueness trace.");
        }
        for (size_t i = 0; i < uniqueness_counts_capacity; i++)
        {
            if (!uniqueness_count_is_free(&uniqueness_counts[i]))
            {
                *uniqueness_count_slot(table, capacity, uniqueness_counts[i].fingerprint) = uniqueness_counts[i];
            }
        }
        free(uniqueness_counts);
        uniqueness_counts = table;
        uniqueness_counts_capacity = capacity;
    }
    UniquenessCount *count = uniqueness_count_slot(uniqueness_counts, uniqueness_counts_capacity, fingerprint);
    if (uniqueness_count_is_free(count))
    {
        count->fingerprint = fingerprint;
        uniqueness_counts_size++;
    }
    uint64_t shared = 0;
    // The cases must stay in sync with `TracedAnswer` in `uniqueness_trace.rs`.
    switch (answer)
    {
    case 0:
        shared = ++count->shared;
        break;
    case 1:
        count->unique++;
        break;
    case 2:
        count->global++;
        break;
    default:
        fixruntime_stopf("The uniqueness trace was given the answer %d, which is none of 0, 1 and 2.", (int)answer);
    }
    __atomic_clear(&uniqueness_counts_lock, __ATOMIC_RELEASE);
    if (uniqueness_stop_set && answer == 0 && fingerprint == uniqueness_stop_fingerprint && shared > uniqueness_stop_count)
    {
        fixruntime_stopf("The value of fingerprint %016" PRIx64 " was shared %" PRIu64 " times, more than the %" PRIu64 " times FIX_UNIQUENESS_TRACE_STOP allows.",
                         fingerprint, shared, uniqueness_stop_count);
    }
}

// The fingerprint of the elements of an array of `size` elements of `stride` bytes each, starting
// at `buffer`: of the bytes of the first and the last `FINGERPRINT_ELEMENTS` elements, leaving out
// the element at `written` (-1 for none). Only the ends are read, so that a fingerprint costs the
// same on an array of any size.
#define FINGERPRINT_ELEMENTS 8
uint64_t fixruntime_trace_fingerprint_elements(const uint8_t *buffer, int64_t stride, int64_t size, int64_t written)
{
    uint64_t hash = 14695981039346656037ULL;
    for (int64_t i = 0; i < size; i++)
    {
        if (i == FINGERPRINT_ELEMENTS && size - FINGERPRINT_ELEMENTS > i)
        {
            i = size - FINGERPRINT_ELEMENTS;
        }
        if (i == written)
        {
            continue;
        }
        for (int64_t j = 0; j < stride; j++)
        {
            hash = (hash ^ buffer[i * stride + j]) * 1099511628211ULL;
        }
    }
    return hash;
}
