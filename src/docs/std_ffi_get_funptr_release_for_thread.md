Returns a pointer to a function of type `void (*)(void*)`. The function releases a pointer that `pack_for_thread` returned for a value of type `a`.

The document of `get_funptr_release` explains why this function takes a value of type `Lazy a`.

# Parameters

* `lazy_value` - A value of type `Lazy a`, where `a` is the type of the value the pointer was made from.