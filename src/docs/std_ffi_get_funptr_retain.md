Returns a pointer to a function of type `void (*)(void*)`. The function retains a boxed value of type `a`.
This function is used to retain a pointer obtained by `boxed_to_retained_ptr`.

The document of `get_funptr_release` explains why this function takes a value of type `Lazy a`.

# Parameters

* `lazy_value` - A value of type `Lazy a`, where `a` is the type of the boxed value to retain.