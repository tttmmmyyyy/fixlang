// Opens the dynamic library the project is built into, and has it read its global value from
// threads of this program.

#include <dlfcn.h>
#include <stdio.h>

typedef void (*read_from_threads_fn)(int);
typedef int (*initialization_runs_fn)(void);

int main(int argc, char **argv) {
    if (argc < 2) {
        fprintf(stderr, "usage: library_host <library>\n");
        return 2;
    }
    void *library = dlopen(argv[1], RTLD_NOW);
    if (library == NULL) {
        fprintf(stderr, "dlopen failed: %s\n", dlerror());
        return 1;
    }
    read_from_threads_fn read_from_threads =
        (read_from_threads_fn)dlsym(library, "read_from_threads");
    initialization_runs_fn initialization_runs =
        (initialization_runs_fn)dlsym(library, "initialization_runs");
    if (read_from_threads == NULL || initialization_runs == NULL) {
        fprintf(stderr, "dlsym failed: %s\n", dlerror());
        return 1;
    }
    read_from_threads(8);
    int runs = initialization_runs();
    if (runs != 1) {
        fprintf(stderr, "the initializer ran %d times\n", runs);
        return 1;
    }
    return 0;
}
