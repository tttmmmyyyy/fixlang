use crate::constants::{
    BIND_RESULT_VAR_PREFIX, GENERATED_NAME_PREFIX, MODULE_SEPARATOR, NAMESPACE_SEPARATOR,
    PATTERN_WILDCARD_VAR_PREFIX, STD_NAME,
};
use crate::parse::sourcefile::Span;
use serde::{Deserialize, Serialize};
use std::cmp::Ordering;
use std::fmt::{self, Debug, Formatter};
use std::hash::{Hash, Hasher};

/// The name of a module, a namespace, a type, a trait, a value or a field, as it is written in
/// source.
pub type Name = String;

/// Whether `name`, a single name as written in source, marks what it names as private: it starts
/// with `_`.
pub fn is_private_name(name: &str) -> bool {
    name.starts_with('_')
}

/// Whether the module named `mod_name` is private: one of its period-separated parts starts with
/// `_`.
pub fn is_private_module_name(mod_name: &str) -> bool {
    mod_name.split(MODULE_SEPARATOR).any(is_private_name)
}

/// The path of names an entity is written under: the `Std::Iterator` of `Std::Iterator::empty`.
#[derive(Clone, Serialize, Deserialize)]
pub struct NameSpace {
    /// The names of the path, the outermost first.
    pub names: Vec<String>,
    /// Whether the path was written with a leading `::`, as `::Main::x` is and `Main::x` is not.
    /// A leading `::` says that the first name is a module's, so it cannot be a namespace's.
    pub is_absolute: bool,
}

impl Hash for NameSpace {
    /// Hashes the names of the path; `is_absolute` takes no part, as it takes none in equality.
    fn hash<H: Hasher>(&self, state: &mut H) {
        self.eq_key().hash(state);
    }
}

impl PartialEq for NameSpace {
    /// Whether the two paths hold the same names; `is_absolute` takes no part.
    fn eq(&self, other: &Self) -> bool {
        self.eq_key() == other.eq_key()
    }
}

impl Eq for NameSpace {}

impl PartialOrd for NameSpace {
    /// Orders by the rendered path, such as `Std::Iterator`.
    fn partial_cmp(&self, other: &Self) -> Option<Ordering> {
        Some(self.cmp(other))
    }
}

impl Ord for NameSpace {
    /// Orders by the rendered path (`to_string`), such as `Std::Iterator`.
    fn cmp(&self, other: &Self) -> Ordering {
        self.to_string().cmp(&other.to_string())
    }
}

impl NameSpace {
    /// The fields that equality and hashing read. `PartialEq` compares this and `Hash` hashes it,
    /// so they read the same fields. `Ord` orders by `to_string`, so the order agrees with equality
    /// only while `to_string` tells apart every two values this tells apart.
    ///
    /// The pattern names every field, so that a field added to `NameSpace` stops the build here.
    /// Before naming the new field in the pattern, read where values of `NameSpace` are compared
    /// and hashed — the `==` comparisons, and the sets and maps keyed by `NameSpace` — and judge
    /// from those uses whether two values differing only in the new field have to count as
    /// different. A field that records where a value was written, or that keeps a result to save
    /// computing it again, stays out; a field that tells two different values apart is returned
    /// here.
    fn eq_key(&self) -> &Vec<String> {
        let NameSpace {
            names,
            is_absolute: _,
        } = self;
        names
    }

    /// The empty path, which a name written with no qualification carries.
    pub fn local() -> Self {
        Self {
            names: vec![],
            is_absolute: false,
        }
    }

    /// A path of `names`, the outermost first, written with no leading `::`.
    pub fn new(names: Vec<String>) -> Self {
        Self {
            names,
            is_absolute: false,
        }
    }

    /// Marks the path as one written with a leading `::`.
    pub fn set_absolute(&mut self) {
        self.is_absolute = true;
    }

    /// A path of `names`, the outermost first, written with no leading `::`.
    pub fn from_strs(names: &[&str]) -> Self {
        Self::new(names.iter().map(|s| s.to_string()).collect())
    }

    /// Whether the path holds exactly `names`, the outermost first, given as `&str`s or `Name`s.
    /// `is_absolute` is ignored, as in equality. Same as comparing with a path built from `names`,
    /// without building it.
    pub fn is<N>(&self, names: &[N]) -> bool
    where
        String: PartialEq<N>,
    {
        self.eq_key().as_slice() == names
    }

    /// Whether the path holds no name, as the path of a name written with no qualification does.
    pub fn is_local(&self) -> bool {
        self.names.len() == 0
    }

    /// Reads the last name of the path as an entity's name and the names before it as the namespace
    /// it lies under. The path must hold at least one name.
    ///
    /// # Examples
    /// `NameSpace::from_strs(&["Std", "Iterator"]).to_fullname()` is the name `Iterator` under the
    /// namespace `Std`.
    pub fn to_fullname(mut self) -> FullName {
        assert!(!self.names.is_empty());
        let name = self.names.pop().unwrap();
        FullName {
            namespace: self,
            name,
        }
    }

    /// The names joined by `::`. An absolute path renders as a relative one does.
    ///
    /// # Examples
    /// `NameSpace::from_strs(&["Std", "Iterator"]).to_string()` is `"Std::Iterator"`.
    pub fn to_string(&self) -> String {
        self.names.join(NAMESPACE_SEPARATOR)
    }

    /// Whether `self` names the tail of `rhs`, down to the parts a module name is built from: a
    /// module name is split at `.` as the path is at `::`. An absolute `self` matches `rhs` whole.
    ///
    /// # Examples
    /// `NameSpace::from_strs(&["Name"])` is a suffix of `NameSpace::from_strs(&["Mod.Name"])`, and
    /// is no suffix of `NameSpace::from_strs(&["ModName"])`.
    pub fn is_suffix_of(&self, rhs: &NameSpace) -> bool {
        /// Splits the path at `::` and each name at `.`, so `Mod.Name::entity` becomes
        /// `[Mod, Name, entity]`.
        fn to_components(namespace: &NameSpace) -> Vec<String> {
            if namespace.names.is_empty() {
                return vec![];
            }
            let text = namespace.to_string();
            let text = text.replace(NAMESPACE_SEPARATOR, MODULE_SEPARATOR);
            text.split(MODULE_SEPARATOR)
                .map(|s| s.to_string())
                .collect::<Vec<_>>()
        }
        let lhs = to_components(self);
        let rhs = to_components(rhs);
        if self.is_absolute {
            // If `lhs` is absolute, then `lhs` is a suffix of `rhs` iff components of `lhs` and `rhs` are completely same.
            return lhs == rhs;
        }
        let n = lhs.len();
        let m = rhs.len();
        if n > m {
            return false;
        }
        for i in 0..n {
            if lhs[n - 1 - i] != rhs[m - i - 1] {
                return false;
            }
        }
        return true;
    }

    /// Whether the names of `self` head the names of `rhs`.
    ///
    /// # Examples
    /// `NameSpace::from_strs(&["Std"])` is a prefix of
    /// `NameSpace::from_strs(&["Std", "Iterator"])`.
    pub fn is_prefix_of(&self, rhs: &NameSpace) -> bool {
        let n = self.names.len();
        let m = rhs.names.len();
        if n > m {
            return false;
        }
        for i in 0..n {
            if self.names[i] != rhs.names[i] {
                return false;
            }
        }
        return true;
    }

    /// The number of names in the path.
    #[allow(dead_code)]
    pub fn len(&self) -> usize {
        self.names.len()
    }

    /// The module the path lies in, which is the first of its names. The path must hold at least
    /// one name.
    pub fn module(&self) -> Name {
        self.names[0].clone()
    }

    /// The names of `self` followed by the names of `rhs`, as a path written with no leading `::`.
    pub fn append(&self, mut rhs: NameSpace) -> NameSpace {
        let mut names = self.names.clone();
        names.append(&mut rhs.names);
        NameSpace::new(names)
    }

    /// Removes the first name of the path, and reports whether there was one to remove.
    pub fn pop_front(&mut self) -> bool {
        if self.names.is_empty() {
            return false;
        }
        self.names.remove(0);
        true
    }

    /// Puts `name` before the names of the path.
    pub fn push_front(&mut self, name: Name) {
        self.names.insert(0, name);
    }

    /// Puts `name` after the names of the path.
    pub fn push_back(&mut self, name: Name) {
        self.names.push(name);
    }

    /// Reads a path from its written form: the names between `::`, with a leading `::` marking the
    /// path absolute.
    ///
    /// # Examples
    /// `NameSpace::parse("Std::Iterator")` holds the names `["Std", "Iterator"]`, and
    /// `NameSpace::parse("::Std::Iterator")` holds the same names marked absolute.
    pub fn parse(s: &str) -> Option<Self> {
        if s.is_empty() {
            return None;
        }
        let mut is_absolute = false;
        let mut names = s
            .split(NAMESPACE_SEPARATOR)
            .map(|name| name.to_owned())
            .collect::<Vec<_>>();
        if names.is_empty() {
            return None;
        }
        if names[0].is_empty() {
            is_absolute = true;
            names.remove(0);
        }
        if names.iter().any(|s| s.is_empty()) {
            return None;
        }
        Some(NameSpace {
            names: names,
            is_absolute: is_absolute,
        })
    }
}

/// An entity's name together with the path it is written under: `Std::Iterator::empty` is the name
/// `empty` under the namespace `Std::Iterator`.
#[derive(Eq, PartialEq, Hash, Clone, Serialize, Deserialize)]
pub struct FullName {
    /// The path the entity is written under.
    pub namespace: NameSpace,
    /// The name of the entity itself.
    pub name: String,
}

impl Debug for FullName {
    /// Writes the full name as it is written in source, with the leading `::` of an absolute name.
    fn fmt(&self, f: &mut Formatter<'_>) -> fmt::Result {
        write!(
            f,
            "{}{}",
            if self.is_absolute() { "::" } else { "" },
            self.to_string()
        )
    }
}

impl PartialOrd for FullName {
    /// Orders by the rendered full name, such as `Std::Iterator::empty`; `is_absolute` takes no
    /// part.
    fn partial_cmp(&self, other: &Self) -> Option<Ordering> {
        Some(self.cmp(other))
    }
}

impl Ord for FullName {
    /// Orders by the rendered full name (`to_string`), such as `Std::Iterator::empty`;
    /// `is_absolute` takes no part.
    ///
    /// The derived `PartialEq` and `Hash` read every field, and the order has to agree with them:
    /// a `BTreeMap` keeps two names the order calls equal as one. The pattern names every field, so
    /// that a field added to `FullName` stops the build here. Before naming the new field in the
    /// pattern, make `to_string` tell apart every two values that differ in it.
    fn cmp(&self, other: &Self) -> Ordering {
        let FullName {
            namespace: _,
            name: _,
        } = self;
        self.to_string().cmp(&other.to_string())
    }
}

impl FullName {
    /// The name `name` under the namespace `ns`.
    pub fn new(ns: &NameSpace, name: &str) -> Self {
        Self {
            namespace: ns.clone(),
            name: name.to_string(),
        }
    }

    /// The name `name` under the namespace `ns` spells out, the outermost name first.
    pub fn from_strs(ns: &[&str], name: &str) -> Self {
        Self::new(&NameSpace::from_strs(ns), name)
    }

    /// Whether this is the name `name` in the namespace that `ns` spells out. `is_absolute` is
    /// ignored, as in equality. Same as comparing with `FullName::from_strs(ns, name)`, without
    /// building it. The pattern names every field, so that a field added to `FullName` stops the
    /// build here. Before naming the new field in the pattern, read it here as equality does.
    pub fn is(&self, ns: &[&str], name: &str) -> bool {
        let FullName {
            namespace,
            name: own_name,
        } = self;
        namespace.is(ns) && own_name == name
    }

    /// The name `name` in the namespace `namespace` of `Std`, written with a leading `::`, such as
    /// `::Std::IO::println`.
    pub fn absolute_std(namespace: &str, name: &str) -> Self {
        let mut full_name = Self::from_strs(&[STD_NAME, namespace], name);
        full_name.set_absolute();
        full_name
    }

    /// The name `name` written with no namespace.
    pub fn local(name: &str) -> Self {
        Self::new(&NameSpace::local(), name)
    }

    /// Whether the name is written with no namespace, as a local variable's is.
    pub fn is_local(&self) -> bool {
        return self.namespace.is_local();
    }

    /// Whether the name is written under a namespace, as a global value's is.
    pub fn is_global(&self) -> bool {
        return !self.is_local();
    }

    /// Whether the compiler generated this name, which starts with `GENERATED_NAME_PREFIX`.
    pub fn is_generated(&self) -> bool {
        self.name.starts_with(GENERATED_NAME_PREFIX)
    }

    /// Whether this is the binder the compiler makes for a `_` the user wrote in a pattern. Such a
    /// binder is displayed as `_`, and source refers to it nowhere.
    pub fn is_pattern_wildcard(&self) -> bool {
        self.name.starts_with(PATTERN_WILDCARD_VAR_PREFIX)
    }

    /// Whether this is the variable the compiler makes for the result of a `*x`, which stands where
    /// `*x` is written.
    pub fn is_bind_result(&self) -> bool {
        self.name.starts_with(BIND_RESULT_VAR_PREFIX)
    }

    /// The name as it is shown to the user, which for a pattern-wildcard binder is the `_` the user
    /// wrote.
    pub fn display_name(&self) -> String {
        if self.is_pattern_wildcard() {
            "_".to_string()
        } else {
            self.to_string()
        }
    }

    /// Reads `self` as a path relative to `container`, and returns it with `container` before its
    /// namespace. A `self` written with a leading `::` is returned as it stands, keeping the
    /// `is_absolute` flag that says so.
    ///
    /// # Examples
    /// `FullName::local("x").join_under(&NameSpace::from_strs(&["Main"]))` is `Main::x`, and a
    /// `self` written `::Lib::x` stays `::Lib::x` under any `container`.
    pub fn join_under(mut self, container: &NameSpace) -> FullName {
        if self.namespace.is_absolute {
            return self;
        }
        let mut joined = container.names.clone();
        joined.append(&mut self.namespace.names);
        self.namespace.names = joined;
        self.namespace.is_absolute = false;
        self
    }

    /// The namespace and the name joined by `::`.
    ///
    /// # Examples
    /// `FullName::from_strs(&["Std", "Iterator"], "empty").to_string()` is
    /// `"Std::Iterator::empty"`.
    pub fn to_string(&self) -> String {
        let ns = self.namespace.to_string();
        if ns.is_empty() {
            self.name.clone()
        } else {
            ns + NAMESPACE_SEPARATOR + &self.name
        }
    }

    /// Whether `self` names the tail of `other`: the same entity name, under a namespace `self`'s
    /// namespace is a suffix of.
    pub fn is_suffix_of(&self, other: &FullName) -> bool {
        self.name == other.name && self.namespace.is_suffix_of(&other.namespace)
    }

    /// The whole name read as a path, with the entity's name as its last name.
    pub fn to_namespace(&self) -> NameSpace {
        let mut names = self.namespace.names.clone();
        names.push(self.name.clone());
        NameSpace {
            names,
            is_absolute: self.namespace.is_absolute,
        }
    }

    /// The module the name lies in, which is the first name of its namespace.
    pub fn module(&self) -> Name {
        self.namespace.module()
    }

    /// A mutable handle on the entity's name, leaving the namespace as it is.
    pub fn name_as_mut(&mut self) -> &mut Name {
        &mut self.name
    }

    /// Removes the first name of the namespace, and reports whether there was one to remove.
    pub fn pop_front_namespace(&mut self) -> bool {
        self.namespace.pop_front()
    }

    /// Puts `name` before the names of the namespace.
    pub fn push_front(&mut self, name: Name) {
        self.namespace.push_front(name);
    }

    /// Whether `namespace` heads this name's namespace, so the name lies within it.
    ///
    /// # Examples
    /// `FullName::from_strs(&["Std", "Iterator"], "empty")` is in the namespace
    /// `NameSpace::from_strs(&["Std"])`.
    pub fn is_in_namespace(&self, namespace: &NameSpace) -> bool {
        namespace.is_prefix_of(&self.namespace)
    }

    /// Reads a full name from its written form: the last name between `::` as the entity's, the
    /// names before it as its namespace, and a leading `::` marking the path absolute.
    ///
    /// # Examples
    /// `FullName::parse("Std::Iterator::empty")` is the name `empty` under `Std::Iterator`.
    pub fn parse(s: &str) -> Option<FullName> {
        if s.is_empty() {
            return None;
        }
        let mut namespace = NameSpace::parse(s)?;
        if namespace.names.is_empty() {
            return None;
        }
        let name = namespace.names.pop();
        Some(FullName {
            namespace,
            name: name.unwrap(),
        })
    }

    /// Whether the entity is private: its module is private, or a namespace under the module or the
    /// entity's own name starts with `_`.
    ///
    /// # Examples
    /// `Lib::_Ns::f`, `Lib::_Foo::@v` and `Lib._Impl::f` are private, and `Lib::Foo::f` is not.
    pub fn is_private(&self) -> bool {
        let mut names = self.namespace.names.iter();
        if names
            .next()
            .is_some_and(|mod_name| is_private_module_name(mod_name))
        {
            return true;
        }
        names.any(|ns| is_private_name(ns)) || is_private_name(&self.name)
    }

    /// Whether the name was written with a leading `::`.
    pub fn is_absolute(&self) -> bool {
        self.namespace.is_absolute
    }

    /// Marks the name as one written with a leading `::`.
    pub fn set_absolute(&mut self) {
        self.namespace.is_absolute = true;
    }

    /// Marks a name written under a namespace as absolute, and leaves a name written with none as
    /// it stands.
    pub fn global_to_absolute(&mut self) {
        if !self.is_local() {
            self.namespace.is_absolute = true;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::{FullName, Name, NameSpace};
    use std::cmp::Ordering;
    use std::collections::hash_map::DefaultHasher;
    use std::hash::{Hash, Hasher};

    /// The hash `value` gets from `DefaultHasher`.
    fn hash_of<T: Hash>(value: &T) -> u64 {
        let mut hasher = DefaultHasher::new();
        value.hash(&mut hasher);
        hasher.finish()
    }

    /// A path or a name written with a leading `::` equals the one written without it: equality,
    /// hashing and the order all leave `is_absolute` out, so a set, a map or a sorted list keyed by
    /// names holds the two as one.
    #[test]
    fn test_a_leading_double_colon_leaves_a_name_as_it_is() {
        let relative = NameSpace::from_strs(&["Std", "Iterator"]);
        let mut absolute = relative.clone();
        absolute.set_absolute();
        assert!(absolute == relative);
        assert_eq!(hash_of(&absolute), hash_of(&relative));
        assert_eq!(absolute.cmp(&relative), Ordering::Equal);

        let relative = FullName::from_strs(&["Std", "Iterator"], "empty");
        let mut absolute = relative.clone();
        absolute.set_absolute();
        assert!(absolute.is_absolute());
        assert_eq!(absolute, relative);
        assert_eq!(hash_of(&absolute), hash_of(&relative));
        assert_eq!(absolute.cmp(&relative), Ordering::Equal);

        let other = FullName::from_strs(&["Std", "Iterator"], "range");
        assert_ne!(absolute, other);
        assert_ne!(absolute.cmp(&other), Ordering::Equal);
    }

    /// `is` answers as equality with a path built from the names it is given does, so a path or a
    /// name written with a leading `::` is the one its names spell out.
    #[test]
    fn test_is_leaves_a_leading_double_colon_out() {
        let mut path = NameSpace::from_strs(&["Std", "Iterator"]);
        path.set_absolute();
        assert!(
            path.is(&["Std", "Iterator"]),
            "`::Std::Iterator` is `Std::Iterator`"
        );
        let names: Vec<Name> = vec!["Std".to_string(), "Iterator".to_string()];
        assert!(
            path.is(&names),
            "`::Std::Iterator` is `Std::Iterator` given as `Name`s"
        );
        assert!(!path.is(&["Std"]), "`::Std::Iterator` is not `Std`");

        let mut name = FullName::from_strs(&["Std", "Iterator"], "empty");
        name.set_absolute();
        assert!(
            name.is(&["Std", "Iterator"], "empty"),
            "`::Std::Iterator::empty` is `Std::Iterator::empty`"
        );
        assert!(
            !name.is(&["Std", "Iterator"], "range"),
            "`::Std::Iterator::empty` is not `Std::Iterator::range`"
        );
    }
}

/// Where a name, which may be qualified by a namespace, is written in a source file: `::Lib::Point`,
/// `Point::@x` or `helper`.
#[derive(Clone, Serialize, Deserialize, PartialEq, Eq, Hash)]
pub struct NameSrc {
    /// The span of each name written in the namespace before the name, in the order written. A name
    /// written without a namespace has none, and the leading `::` of an absolute name has no span of
    /// its own.
    pub namespace_srcs: Vec<Span>,
    /// The span of the name itself, without its namespace.
    pub name: Span,
}

impl NameSrc {
    /// A name written at `name` without a namespace.
    pub fn bare(name: Span) -> NameSrc {
        NameSrc {
            namespace_srcs: vec![],
            name,
        }
    }

    /// The span from the first written namespace name to the end of the name: `Lib::Point` of
    /// `::Lib::Point`.
    pub fn whole(&self) -> Span {
        match self.namespace_srcs.first() {
            Some(first) => first.unite(&self.name),
            None => self.name.clone(),
        }
    }

    /// The namespace each written namespace name stands for, paired with the span of that name,
    /// in the order written.
    ///
    /// Name resolution takes a written namespace as a suffix of the full namespace of what the name
    /// resolves to, so the `i`-th written name stands for the full namespace cut after the name it
    /// matches there.
    ///
    /// # Arguments
    /// * `full` — the namespace of the full name the written name resolved to.
    ///
    /// # Examples
    /// For `Point::@x` resolved to `Lib::Point::@x`, the answer pairs `Lib::Point` with the span of
    /// `Point`.
    pub fn namespaces_written(&self, full: &NameSpace) -> Vec<(NameSpace, Span)> {
        let written = self.namespace_srcs.len();
        let total = full.names.len();
        assert!(
            written <= total,
            "a written namespace is a suffix of the namespace it resolves to"
        );
        self.namespace_srcs
            .iter()
            .enumerate()
            .map(|(i, span)| {
                let names = full.names[..total - written + i + 1].to_vec();
                (NameSpace::new(names), span.clone())
            })
            .collect()
    }
}
