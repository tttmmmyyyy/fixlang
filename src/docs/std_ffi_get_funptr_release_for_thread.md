Returns a pointer to the function of type `void (*)(void*)` that releases a pointer that `pack_for_thread` returned for a value of type `a`.

For why this function takes a value of type `Lazy a`, see the document of `get_funptr_release`.

# Parameters

* `lazy_value` - A lazy value whose type `a` is the type of the value the pointer was made from.