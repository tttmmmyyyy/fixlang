use crate::ast::expr::{var_local, var_var, FieldSrc, Var};
use crate::ast::name::{FullName, Name, NameSrc};
use crate::ast::program::EndNode;
use crate::ast::type_env::TypeEnv;
use crate::ast::typedecl::Field;
use crate::ast::types::{tycon, TyCon, TyConInfo, TypeNode};
use crate::elaboration::name_resolution::NameResolutionContext;
use crate::elaboration::typecheck::{TypeCheckContext, UnifOrOtherErr};
use crate::error::Errors;
use crate::fixstd::builtin::{get_tuple_n, make_tuple_name_abs};
use crate::misc::{make_set, Map, Set};
use crate::parse::sourcefile::{SourcePos, Span};
use serde::{Deserialize, Serialize};
use std::sync::Arc;

/// One node of a pattern tree: the pattern written at this position, together with what
/// elaboration has learned about it.
#[derive(Clone, Serialize, Deserialize)]
pub struct PatternNode {
    /// The form this pattern takes, holding its sub-patterns.
    pub pattern: Pattern,
    /// The type of the value this pattern matches, and where the pattern is written.
    pub info: PatternInfo,
}

impl PatternNode {
    /// Assign a type to the pattern and to each of its sub-patterns, taking a
    /// fresh type variable wherever the source leaves the type open.
    ///
    /// # Returns
    /// The typed pattern, and the type assigned to each variable name it binds.
    pub fn get_typed(
        self: &Arc<PatternNode>,
        typechecker: &mut TypeCheckContext,
    ) -> Result<(Arc<PatternNode>, Map<FullName, Arc<TypeNode>>), Errors> {
        match &self.pattern {
            Pattern::Var(v, ty) => {
                let var_name = v.name.clone();
                let ty = if ty.is_none() {
                    typechecker.fresh_ty_with_src(&self.info.source)
                } else {
                    // If the annotation is ill-formed (e.g. references
                    // an unknown type), `error_tolerant` mode still
                    // wants this binder to participate in scope so the
                    // body can reference `var_name`; fall back to a
                    // fresh tyvar.
                    let validated = typechecker.validate_type_annotation(ty.as_ref().unwrap());
                    typechecker
                        .tolerate(validated)?
                        .unwrap_or_else(|| typechecker.fresh_ty_with_src(&self.info.source))
                };
                let mut var_to_ty = Map::default();
                var_to_ty.insert(var_name, ty.clone());
                Ok((self.set_type(ty), var_to_ty))
            }
            Pattern::Struct(tc, field_to_pat, _) => {
                // `validate_pattern` requires the head to name a struct, so `None` arrives
                // only in `error_tolerant` mode: the pattern then takes a fresh type
                // variable, and its sub-patterns have no field type to match against.
                // The field names are taken by value because the steps below borrow the
                // type checker mutably.
                let field_names = typechecker
                    .resolve_struct_tycon(tc, &self.info.source, false)?
                    .map(|ti| ti.fields.iter().map(|f| f.name.clone()).collect::<Vec<_>>());
                let (ty, field_name_to_ty) = match field_names {
                    Some(field_names) => {
                        let ty = tc.get_struct_union_value_type(typechecker);
                        let field_tys = ty.field_types(&typechecker.type_env);
                        assert_eq!(field_names.len(), field_tys.len());
                        let field_name_to_ty = field_names
                            .into_iter()
                            .zip(field_tys)
                            .collect::<Map<_, _>>();
                        (ty, field_name_to_ty)
                    }
                    None => {
                        assert!(
                            typechecker.error_tolerant,
                            "struct pattern head `{}` names no struct",
                            tc.to_string()
                        );
                        (
                            typechecker.fresh_ty_with_src(&self.info.source),
                            Map::default(),
                        )
                    }
                };
                let mut var_to_ty = Map::default();
                let mut field_to_pat = field_to_pat.clone();
                for (field_name, _, pat) in &mut field_to_pat {
                    // Type each sub-pattern. In `error_tolerant` mode
                    // a failure here (bad annotation, sub-pattern
                    // type mismatch, …) substitutes a fresh-tyvar
                    // typed sub-pattern with no bindings, so the
                    // sibling fields are still walked.
                    let typed_res = pat.get_typed(typechecker);
                    let (typed_pat, sub_var_to_ty) =
                        typechecker.tolerate_pattern_typed(typed_res, pat)?;
                    *pat = typed_pat;
                    var_to_ty.extend(sub_var_to_ty);
                    // No field type to unify against: the head names no struct, or the
                    // struct has no such field. `validate_pattern` rejects both in strict
                    // mode and tolerates them in `error_tolerant` mode.
                    let Some(field_ty) = field_name_to_ty.get(field_name) else {
                        assert!(
                            typechecker.error_tolerant,
                            "struct `{}` has no field `{}`",
                            tc.to_string(),
                            field_name
                        );
                        continue;
                    };
                    pat.unify_with_expected_type(typechecker, field_ty, || {
                        format!("field `{}` of struct `{}`", field_name, tc.to_string())
                    })?;
                }
                Ok((
                    self.set_type(ty).set_struct_field_to_pat(field_to_pat),
                    var_to_ty,
                ))
            }
            Pattern::Union(variant_name, _, subpat) => {
                // `validate_variant_name` requires the name to be a variant of the union being
                // matched, and gives it that union's namespace, so `None` arrives only in
                // `error_tolerant` mode: the pattern then takes a fresh type variable, and its
                // sub-pattern has no variant type to match against.
                let variant = Pattern::resolve_union_variant(&variant_name, &typechecker.type_env);
                let (ty, union_tc_and_variant_ty) = match variant {
                    Some((variant_idx, tc)) => {
                        let union_ty = tc.get_struct_union_value_type(typechecker);
                        let variant_ty =
                            union_ty.field_types(&typechecker.type_env)[variant_idx].clone();
                        (union_ty, Some((tc, variant_ty)))
                    }
                    None => {
                        assert!(
                            typechecker.error_tolerant,
                            "union pattern `{}` names no variant",
                            variant_name.to_string()
                        );
                        (typechecker.fresh_ty_with_src(&self.info.source), None)
                    }
                };

                // Infer the type of the subpattern. In
                // `error_tolerant` mode, a failure becomes a
                // fresh-tyvar typed sub-pattern with no bindings — the
                // surrounding union pattern still gets its type
                // assigned, so the match arm can proceed.
                let typed_res = subpat.get_typed(typechecker);
                let (subpat, var_to_ty) = typechecker.tolerate_pattern_typed(typed_res, subpat)?;

                // Unify the type of the subpattern with the type of the variant.
                if let Some((tc, variant_ty)) = union_tc_and_variant_ty {
                    subpat.unify_with_expected_type(typechecker, &variant_ty, || {
                        format!(
                            "variant `{}` of union `{}`",
                            variant_name.to_string(),
                            tc.to_string()
                        )
                    })?;
                }

                // Return the typed pattern.
                Ok((self.set_type(ty).set_union_pat(subpat), var_to_ty))
            }
        }
    }

    /// Unify the type inferred for this sub-pattern with `expected_ty`, the type of the value it is
    /// matched against.
    ///
    /// On a mismatch, strict mode reports the sub-pattern as inappropriate for the place it sits in,
    /// which `place_desc` names as ``field `x` of struct `S` `` or ``variant `v` of union `U` ``. In
    /// `error_tolerant` mode the mismatch is swallowed and the sub-pattern keeps its inferred type,
    /// so the body that references its bindings can still be elaborated.
    fn unify_with_expected_type(
        &self,
        typechecker: &mut TypeCheckContext,
        expected_ty: &Arc<TypeNode>,
        place_desc: impl FnOnce() -> String,
    ) -> Result<(), Errors> {
        let unify_res = UnifOrOtherErr::extract_others(
            typechecker.unify(self.info.type_.as_ref().unwrap(), expected_ty),
        )?;
        if unify_res.is_err() && !typechecker.error_tolerant {
            return Err(Errors::from_msg_srcs(
                format!(
                    "Inappropriate pattern `{}` for a value of {}.",
                    self.pattern.to_string(),
                    place_desc()
                ),
                &[&self.info.source],
            ));
        }
        Ok(())
    }

    /// The name every `Pattern::Var` in this pattern tree binds, each paired with the
    /// `PatternInfo` of the `PatternNode` wrapping it, which carries that binder's type and source
    /// span. Sub-patterns of `Struct` / `Union` are walked left to right, so the binders come in
    /// the order they are written.
    pub fn var_infos(&self) -> Vec<(FullName, PatternInfo)> {
        let mut out = vec![];
        self.walk_nodes(&mut |node| {
            if let Pattern::Var(v, _) = &node.pattern {
                out.push((v.name.clone(), node.info.clone()));
            }
        });
        out
    }

    /// Visit every node of this pattern tree, this one included, in the order they are written.
    pub fn walk_nodes<F: FnMut(&PatternNode)>(&self, f: &mut F) {
        f(self);
        match &self.pattern {
            Pattern::Var(_, _) => {}
            Pattern::Struct(_, fields, _) => {
                for (_, _, sub) in fields {
                    sub.walk_nodes(f);
                }
            }
            Pattern::Union(_, _, sub) => sub.walk_nodes(f),
        }
    }

    /// The element of this pattern the cursor at `pos` is on — the variable a `Var` binds, a field
    /// name or the head type constructor of a `Struct`, the variant name of a `Union`, or a type
    /// written in an annotation — for an editor to answer hover and goto-definition there. A field
    /// written as its name alone (`S { x }`) answers the variable its name also binds.
    ///
    /// # Arguments
    /// * `pos` — a position as an editor sends it, so the position just past the last character of
    ///   a name counts as being on that name.
    pub fn find_node_at_pos(self: &Arc<PatternNode>, pos: &SourcePos) -> Option<EndNode> {
        if self.info.source.is_none() {
            return None;
        }
        let span = self.info.source.as_ref().unwrap();
        if !span.includes_pos_lsp(pos) {
            return None;
        }
        match &self.pattern {
            Pattern::Var(v, ty) => {
                if let Some(ty) = ty {
                    let node = ty.find_node_at(pos);
                    if node.is_some() {
                        return node;
                    }
                    // Hovering a `_` type wildcard in the annotation shows the
                    // type it was inferred to. The pattern's own type is the
                    // resolved annotation, so walk it alongside the syntactic
                    // `ty`.
                    if let Some(resolved) = self.info.type_.as_ref() {
                        let node = ty.find_wildcard_inferred_type(resolved, pos);
                        if node.is_some() {
                            return node;
                        }
                    }
                }
                // The variable is written at its name alone; the rest of the span is the
                // annotation.
                self.info
                    .var_name_src
                    .as_ref()
                    .filter(|name_src| name_src.includes_pos_lsp(pos))
                    .map(|_| EndNode::Pattern(v.as_ref().clone(), self.info.type_.clone()))
            }
            Pattern::Struct(tc, field_to_pat, _) => field_to_pat
                .iter()
                .find_map(|(name, field_src, pat)| {
                    // The sub-pattern comes first: a field written as its name alone gives its
                    // sub-pattern the span of its name.
                    pat.find_node_at_pos(pos).or_else(|| {
                        field_src
                            .as_ref()
                            .filter(|field_src| field_src.name_src.includes_pos_lsp(pos))
                            .map(|_| EndNode::Field(tc.as_ref().clone(), name.clone()))
                    })
                })
                // The type is written only at the type constructor name; a tuple writes no name.
                .or_else(|| {
                    self.info
                        .name_src
                        .as_ref()
                        .filter(|tc_src| tc_src.whole().includes_pos_lsp(pos))
                        .map(|_| EndNode::Type(tc.as_ref().clone()))
                }),
            Pattern::Union(variant, variant_src, subpat) => {
                if let Some(variant_src) = variant_src {
                    if variant_src.name.includes_pos_lsp(pos) {
                        if let Some(tc) = Pattern::variant_union_tycon(variant) {
                            return Some(EndNode::Variant(tc, variant.name.clone()));
                        }
                    }
                }
                let node = subpat.find_node_at_pos(pos);
                if node.is_some() {
                    return node;
                }
                None
            }
        }
    }

    /// A copy of this pattern whose names are resolved against the namespaces in scope: the type
    /// constructor at the head of a struct pattern, and the types written in a variable's
    /// annotation. A union pattern's variant name is resolved during type checking instead, against
    /// the union being matched (`validate_variant_name`).
    pub fn resolve_namespace(
        self: &PatternNode,
        ctx: &mut NameResolutionContext,
    ) -> Result<Arc<PatternNode>, Errors> {
        match &self.pattern {
            Pattern::Var(_, ty) => {
                let ty = ty
                    .as_ref()
                    .map(|ty| ty.resolve_namespace(ctx))
                    .transpose()?;
                Ok(self.set_var_tyanno(ty))
            }
            Pattern::Struct(tc, field_to_pat, _) => {
                let mut tc = tc.as_ref().clone();
                tc.resolve_namespace(ctx, &self.info.source)?;
                let mut field_to_pat = field_to_pat.clone();
                for (_, _, pat) in &mut field_to_pat {
                    *pat = pat.resolve_namespace(ctx)?;
                }
                Ok(self
                    .set_struct_tycon(Arc::new(tc))
                    .set_struct_field_to_pat(field_to_pat))
            }
            Pattern::Union(_, _, subpat) => {
                // Namespace of the variant name is resolved in the type-checking phase (`validate_variant_name`).
                let subpat = subpat.resolve_namespace(ctx)?;
                Ok(self.set_union_pat(subpat))
            }
        }
    }

    /// A copy of this pattern with the type aliases in its type annotations expanded. The head of a
    /// struct pattern names the struct itself, so an alias written there is reported as an error.
    pub fn resolve_type_aliases(
        self: &PatternNode,
        type_env: &TypeEnv,
    ) -> Result<Arc<PatternNode>, Errors> {
        match &self.pattern {
            Pattern::Var(_, ty) => Ok(self.set_var_tyanno(
                ty.as_ref()
                    .map(|ty| ty.resolve_type_aliases(type_env))
                    .transpose()?,
            )),
            Pattern::Struct(tc, field_to_pat, _) => {
                if type_env.aliases.contains_key(tc) {
                    return Err(Errors::from_msg_srcs(
                        "In struct pattern, cannot use type alias instead of struct name."
                            .to_string(),
                        &[&self.info.source],
                    ));
                }
                let mut field_to_pat = field_to_pat.clone();
                for (_, _, pat) in &mut field_to_pat {
                    *pat = pat.resolve_type_aliases(type_env)?;
                }
                Ok(self.set_struct_field_to_pat(field_to_pat))
            }
            Pattern::Union(_, _, subpat) => {
                let subpat = subpat.resolve_type_aliases(type_env)?;
                Ok(self.set_union_pat(subpat))
            }
        }
    }

    /// A copy of this pattern in which every global name it writes — the types of an annotation, a
    /// struct pattern's head, a union pattern's variant — is marked absolute, so it names the same
    /// entity read from any namespace and prints with a leading `::`.
    pub fn global_to_absolute(&self) -> Arc<PatternNode> {
        let mut node = self.clone();
        match &self.pattern {
            Pattern::Var(v, ty) => {
                let new_v = v.global_to_absolute();
                let new_ty = ty.as_ref().map(|t| t.global_to_absolute());
                node.pattern = Pattern::Var(new_v, new_ty);
            }
            Pattern::Struct(tc, field_to_pat, has_rest) => {
                let new_tc = tc.global_to_absolute();
                let mut field_to_pat = field_to_pat.clone();
                for (_, _, pat) in &mut field_to_pat {
                    *pat = pat.global_to_absolute();
                }
                node.pattern = Pattern::Struct(new_tc, field_to_pat, *has_rest);
            }
            Pattern::Union(variant_name, variant_src, subpat) => {
                let mut new_variant_name = variant_name.clone();
                new_variant_name.global_to_absolute();
                let new_subpat = subpat.global_to_absolute();
                node.pattern = Pattern::Union(new_variant_name, variant_src.clone(), new_subpat);
            }
        }
        Arc::new(node)
    }

    /// A copy of this pattern with the type annotations of its variables removed.
    pub fn without_annotations(self: &Arc<PatternNode>) -> Arc<PatternNode> {
        match &self.pattern {
            Pattern::Var(_, None) => self.clone(),
            Pattern::Var(_, Some(_)) => self.set_var_tyanno(None),
            Pattern::Struct(_, fields, _) => self.set_struct_field_to_pat(
                fields
                    .iter()
                    .map(|(name, src, sub)| (name.clone(), src.clone(), sub.without_annotations()))
                    .collect(),
            ),
            Pattern::Union(_, _, sub) => self.set_union_pat(sub.without_annotations()),
        }
    }

    /// A copy of this variable pattern carrying `tyanno` as the type the user
    /// wrote for the bound variable. Panics unless this is a variable pattern.
    pub fn set_var_tyanno(self: &PatternNode, tyanno: Option<Arc<TypeNode>>) -> Arc<PatternNode> {
        let mut node = self.clone();
        match &self.pattern {
            Pattern::Var(v, _) => {
                node.pattern = Pattern::Var(v.clone(), tyanno);
            }
            _ => panic!(
                "`set_var_tyanno` requires a variable pattern, but got `{}`.",
                self.to_string()
            ),
        }
        Arc::new(node)
    }

    /// A copy of this struct pattern headed by `tc`, keeping its field
    /// sub-patterns. Panics unless this is a struct pattern.
    pub fn set_struct_tycon(self: &PatternNode, tc: Arc<TyCon>) -> Arc<PatternNode> {
        let mut node = self.clone();
        match &self.pattern {
            Pattern::Struct(_, field_to_pat, has_rest) => {
                node.pattern = Pattern::Struct(tc, field_to_pat.clone(), *has_rest);
            }
            _ => panic!(
                "`set_struct_tycon` requires a struct pattern, but got `{}`.",
                self.to_string()
            ),
        }
        Arc::new(node)
    }

    /// A copy of this struct pattern matching the fields in `field_to_pat`,
    /// keeping its head. Each entry is a field name, the span of that name in
    /// the source, and the sub-pattern the field's value is matched against.
    /// Panics unless this is a struct pattern.
    pub fn set_struct_field_to_pat(
        self: &PatternNode,
        field_to_pat: Vec<(Name, Option<FieldSrc>, Arc<PatternNode>)>,
    ) -> Arc<PatternNode> {
        let mut node = self.clone();
        match &self.pattern {
            Pattern::Struct(tc, _, has_rest) => {
                node.pattern = Pattern::Struct(tc.clone(), field_to_pat, *has_rest);
            }
            _ => panic!(
                "`set_struct_field_to_pat` requires a struct pattern, but got `{}`.",
                self.to_string()
            ),
        }
        Arc::new(node)
    }

    /// A copy of this union pattern matching the variant's payload against
    /// `pat`, keeping its variant name. Panics unless this is a union pattern.
    pub fn set_union_pat(self: &PatternNode, pat: Arc<PatternNode>) -> Arc<PatternNode> {
        let mut node = self.clone();
        match &self.pattern {
            Pattern::Union(variant, variant_src, _) => {
                node.pattern = Pattern::Union(variant.clone(), variant_src.clone(), pat);
            }
            _ => panic!(
                "`set_union_pat` requires a union pattern, but got `{}`.",
                self.to_string()
            ),
        }
        Arc::new(node)
    }

    /// Whether this pattern matches one variant of a union.
    pub fn is_union(&self) -> bool {
        matches!(&self.pattern, Pattern::Union(_, _, _))
    }

    /// Whether this pattern binds the matched value whole to a variable, matching every value.
    pub fn is_var(&self) -> bool {
        matches!(&self.pattern, Pattern::Var(_, _))
    }

    /// The variable this pattern binds. Panics unless this is a variable
    /// pattern.
    pub fn get_var(&self) -> Arc<Var> {
        match &self.pattern {
            Pattern::Var(v, _) => v.clone(),
            _ => panic!(
                "`get_var` requires a variable pattern, but got `{}`.",
                self.to_string()
            ),
        }
    }

    /// A copy of this pattern written at `src`, the span covering the whole pattern.
    pub fn set_source(self: &PatternNode, src: Span) -> Arc<PatternNode> {
        let mut node = self.clone();
        node.info.source = Some(src);
        Arc::new(node)
    }

    /// A copy of this variable pattern whose variable's name is written at `src`.
    pub fn set_var_name_src(self: &PatternNode, src: Span) -> Arc<PatternNode> {
        let mut node = self.clone();
        node.info.var_name_src = Some(src);
        Arc::new(node)
    }

    /// A copy of this struct pattern whose type name is written at `name_src`.
    pub fn set_name_src(self: &PatternNode, name_src: NameSrc) -> Arc<PatternNode> {
        let mut node = self.clone();
        node.info.name_src = Some(Arc::new(name_src));
        Arc::new(node)
    }

    /// A copy of this pattern typed `ty`, the type of the value it matches.
    pub fn set_type(self: &PatternNode, ty: Arc<TypeNode>) -> Arc<PatternNode> {
        let mut node = self.clone();
        node.info.type_ = Some(ty);
        Arc::new(node)
    }

    /// A pattern binding the matched value to the local `name`, at the type `ty`, with no type
    /// written for it and no source span.
    pub fn make_local_var(name: &FullName, ty: Arc<TypeNode>) -> Arc<PatternNode> {
        assert!(
            name.is_local(),
            "a pattern binds the global name `{}`",
            name.to_string()
        );
        PatternNode::make_var(var_var(name.clone()), None).set_type(ty)
    }

    /// A pattern binding the matched value to `var`, with `anno_ty` as the type written for it and
    /// no source span.
    pub fn make_var(var: Arc<Var>, anno_ty: Option<Arc<TypeNode>>) -> Arc<PatternNode> {
        Arc::new(PatternNode {
            pattern: Pattern::Var(var, anno_ty),
            info: PatternInfo::default(),
        })
    }

    /// A struct destructuring pattern matching each `(field name, sub-pattern)` pair of `fields`,
    /// with no source span recorded for any of the field names.
    pub fn make_struct(
        tycon: Arc<TyCon>,
        fields: Vec<(Name, Arc<PatternNode>)>,
    ) -> Arc<PatternNode> {
        let fields = fields.into_iter().map(|(n, p)| (n, None, p)).collect();
        PatternNode::make_struct_with_srcs(tycon, fields, false)
    }

    /// The pattern `(first, second)`, binding the two fields of a pair to the local variables
    /// `first` and `second`.
    pub fn make_local_pair(first: &str, second: &str) -> Arc<PatternNode> {
        PatternNode::make_struct(
            tycon(make_tuple_name_abs(2)),
            vec![
                (
                    "0".to_string(),
                    PatternNode::make_var(var_local(first), None),
                ),
                (
                    "1".to_string(),
                    PatternNode::make_var(var_local(second), None),
                ),
            ],
        )
    }

    /// A struct destructuring pattern matching each `(field name, where the field is written,
    /// sub-pattern)` triple of `fields`.
    ///
    /// # Arguments
    /// * `has_rest` — whether the pattern writes `_` after its fields, which leaves out the fields
    ///   `fields` does not name.
    pub fn make_struct_with_srcs(
        tycon: Arc<TyCon>,
        fields: Vec<(Name, Option<FieldSrc>, Arc<PatternNode>)>,
        has_rest: bool,
    ) -> Arc<PatternNode> {
        Arc::new(PatternNode {
            pattern: Pattern::Struct(tycon, fields, has_rest),
            info: PatternInfo::default(),
        })
    }

    /// A pattern matching the `variant` of a union and its payload against `subpat`.
    ///
    /// # Arguments
    /// * `variant_src` — where the variant name is written.
    pub fn make_union_with_src(
        variant: FullName,
        variant_src: Option<NameSrc>,
        subpat: Arc<PatternNode>,
    ) -> Arc<PatternNode> {
        Arc::new(PatternNode {
            pattern: Pattern::Union(variant, variant_src, subpat),
            info: PatternInfo::default(),
        })
    }

    /// Check that this union pattern names a variant of the union being matched, and give the name
    /// that union's namespace. Panics unless this is a union pattern.
    ///
    /// The name is accepted when the namespace written before it is a suffix of the union's
    /// namespace and the bare name is one of the union's variants. The variant is then written out
    /// under the union's full namespace, whether the source wrote it unqualified (`some(v)`) or
    /// partially qualified (`Maybe::some(v)`), so that the rest of the compiler reads one
    /// fully-qualified `FullName` and resolves it no further.
    ///
    /// # Arguments
    /// * `cond_tycon`, `cond_ti` — the union the matched value has, and its declaration.
    pub fn validate_variant_name(
        self: &PatternNode,
        cond_tycon: &TyCon,
        cond_ti: &TyConInfo,
    ) -> Result<Arc<PatternNode>, Errors> {
        let union_namespace = cond_tycon.name.to_namespace();
        match &self.pattern {
            Pattern::Union(variant, variant_src, subpat) => {
                // Check the variant name.
                let is_ns_ok = variant.namespace.is_suffix_of(&union_namespace);
                let is_name_ok = cond_ti.declares_variant(&variant.name);
                if !is_ns_ok || !is_name_ok {
                    return Err(Errors::from_msg_srcs(
                        format!(
                            "`{}` is not a variant of union `{}`.",
                            variant.to_string(),
                            cond_tycon.name.to_string()
                        ),
                        &[&self.info.source],
                    ));
                }

                // Then, complete the namespace of the variant name.
                let mut variant = variant.clone();
                variant.namespace = union_namespace;
                Ok(Arc::new(PatternNode {
                    pattern: Pattern::Union(variant, variant_src.clone(), subpat.clone()),
                    info: self.info.clone(),
                }))
            }
            _ => panic!(
                "`validate_variant_name` requires a union pattern, but got `{}`.",
                self.to_string()
            ),
        }
    }

    /// A copy of this pattern in which each variable whose name `rename` maps binds the mapped name
    /// instead. A binder absent from the map keeps its name.
    pub fn rename_by_map(&self, rename: &Map<FullName, FullName>) -> Arc<PatternNode> {
        let mut node = self.clone();
        match &mut node.pattern {
            Pattern::Var(v, _) => {
                if let Some(new_name) = rename.get(&v.name) {
                    let new_v = v.set_name(new_name.clone());
                    *v = new_v;
                }
            }
            Pattern::Struct(_, fields, _) => {
                for (_, _, pat) in fields {
                    *pat = pat.rename_by_map(rename);
                }
            }
            Pattern::Union(_, _, pat) => {
                *pat = pat.rename_by_map(rename);
            }
        }
        Arc::new(node)
    }

    /// This pattern as it is written in the source.
    pub fn to_string(&self) -> String {
        self.pattern.to_string()
    }
}

/// What elaboration attaches to a pattern node beyond the pattern itself.
#[derive(Clone, Serialize, Deserialize, Default)]
pub struct PatternInfo {
    /// The type of the value the pattern matches, once type assignment has reached it.
    pub type_: Option<Arc<TypeNode>>,
    /// The span the pattern occupies in the source.
    pub source: Option<Span>,
    /// For a variable pattern: the span of the variable's name alone, leaving out a type annotation
    /// written after it: `y` in `y : I64`.
    pub var_name_src: Option<Span>,
    /// For a struct pattern written with a type name: where the type name is written. A tuple
    /// pattern writes no name.
    pub name_src: Option<Arc<NameSrc>>,
}

/// The forms a pattern can take, each holding its sub-patterns.
#[derive(Clone, Serialize, Deserialize)]
pub enum Pattern {
    /// Binds the matched value to a variable, under the type annotation written for it.
    Var(Arc<Var>, Option<Arc<TypeNode>>),
    /// Destructures a struct or tuple. Each entry is a field name, where the field is written, and
    /// the sub-pattern its value is matched against. The last element says whether the pattern
    /// writes `_` after its fields (`S { x, _ }`), which leaves out the fields the entries do not
    /// name; a pattern without it names every field of the struct, or is warned about.
    Struct(
        Arc<TyCon>,
        Vec<(Name, Option<FieldSrc>, Arc<PatternNode>)>,
        bool,
    ),
    /// Matches one variant of a union and its payload against the sub-pattern, with where the
    /// variant name is written: `Maybe::some` of `Maybe::some(v)`.
    Union(FullName, Option<NameSrc>, Arc<PatternNode>),
}

impl Pattern {
    /// Whether one name is bound twice in this pattern, which makes the pattern invalid.
    ///
    /// # Examples
    /// `(x, y)` binds each of its names once, and `(x, x)` binds `x` twice.
    pub fn has_duplicate_vars(&self) -> bool {
        (self.vars().len() as u32) < self.count_vars()
    }

    /// How many variables this pattern binds, counting a name written twice once per occurrence.
    fn count_vars(&self) -> u32 {
        match self {
            Pattern::Var(_, _) => 1,
            Pattern::Struct(_, field_to_pat, _) => {
                let mut ret = 0;
                for (_, _, pat) in field_to_pat {
                    ret += pat.pattern.count_vars();
                }
                ret
            }
            Pattern::Union(_, _, pat) => pat.pattern.count_vars(),
        }
    }

    /// The names this pattern binds, a name written twice appearing once.
    pub fn vars(&self) -> Set<FullName> {
        match self {
            Pattern::Var(var, _) => make_set([var.name.clone()]),
            Pattern::Struct(_, pats, _) => {
                let mut ret = Set::default();
                for (_, _, pat) in pats {
                    ret.extend(pat.pattern.vars());
                }
                ret
            }
            Pattern::Union(_, _, pat) => pat.pattern.vars(),
        }
    }

    /// This pattern as it is written in the source, its variant and field names carrying the
    /// namespaces they have been resolved to. A tuple pattern naming every field in order prints as
    /// `(a, b)`, and any other struct pattern as `S {f: p}`, or `S {f: p, _}` where the pattern
    /// leaves out the other fields.
    ///
    /// # Examples
    /// The pattern a tuple's getter `@1` destructures with prints as `Std::Tuple3 {1: field, _}`.
    pub fn to_string(&self) -> String {
        let mut ret = "".to_string();
        match self {
            Pattern::Var(v, t) => {
                ret += &v.name.display_name();
                match t {
                    Some(t) => {
                        ret += ": ";
                        ret += &t.to_string();
                    }
                    None => {}
                }
                ret
            }
            Pattern::Struct(tc, fields, has_rest) => {
                let names_every_field_in_order = |n: u32| {
                    !*has_rest
                        && fields.len() == n as usize
                        && fields
                            .iter()
                            .enumerate()
                            .all(|(i, (name, _, _))| *name == i.to_string())
                };
                if let Some(n) = get_tuple_n(&tc.name).filter(|n| names_every_field_in_order(*n)) {
                    let pats = fields
                        .iter()
                        .map(|(_, _, pat)| pat.to_string())
                        .collect::<Vec<_>>();
                    if n == 1 {
                        format!("({},)", pats[0])
                    } else {
                        format!("({})", pats.join(", "))
                    }
                } else {
                    let mut pats = fields
                        .iter()
                        .map(|(name, _, pat)| format!("{}: {}", name, pat.to_string()))
                        .collect::<Vec<_>>();
                    if *has_rest {
                        pats.push("_".to_string());
                    }
                    format!("{} {{{}}}", tc.to_string(), pats.join(", "))
                }
            }
            Pattern::Union(variant, _, pat) => {
                format!("{}({})", variant.to_string(), pat.to_string())
            }
        }
    }

    /// The union a variant name belongs to, which is the type constructor its namespace names.
    ///
    /// `validate_variant_name` gives the variant name of a union pattern that namespace, and every
    /// reader of the name gets the union back through here. Until validation has accepted the
    /// name, it carries whatever namespace the source wrote before it, which is `None` here when
    /// the source wrote none at all.
    ///
    /// # Examples
    /// The variant name `Std::Option::some` belongs to `Std::Option`, and the bare `some` to no
    /// union.
    pub fn variant_union_tycon(variant_name: &FullName) -> Option<TyCon> {
        if variant_name.namespace.is_local() {
            return None;
        }
        Some(TyCon::new(variant_name.namespace.clone().to_fullname()))
    }

    /// From a variant name, gets the variant index and the type constructor of the union.
    ///
    /// The name's namespace is the union's, as `validate_variant_name` leaves it, and this reads
    /// that namespace back; a name that validation has yet to accept resolves to `None`.
    pub fn resolve_union_variant(
        variant_name: &FullName,
        type_env: &TypeEnv,
    ) -> Option<(usize, TyCon)> {
        let tc = Pattern::variant_union_tycon(variant_name)?;
        let ti = type_env.tycons().get(&tc)?;
        let variant_idx = ti
            .fields
            .iter()
            .position(|v: &Field| &v.name == &variant_name.name)?;
        Some((variant_idx, tc))
    }

    /// Check that the arms of a `match` cover every variant of the union being matched, each of
    /// them once. A pattern that names no variant catches whatever the union patterns leave, so one
    /// arm of that shape covers the rest.
    ///
    /// # Arguments
    /// * `cond_tc`, `cond_ti` — the union the matched value has, and its declaration.
    /// * `match_src` — the span of the whole `match`, where a report of uncovered variants points.
    /// * `pats` — the arm patterns, in the order they are written.
    pub fn validate_match_cases_exhaustiveness(
        cond_tc: &TyCon,
        cond_ti: &TyConInfo,
        match_src: &Option<Span>,
        pats: impl Iterator<Item = Arc<PatternNode>>,
    ) -> Result<(), Errors> {
        let mut uncovered_variants = cond_ti.fields.iter().map(|f| &f.name).collect::<Set<_>>();
        let mut found_otherwise = false;
        for pat in pats {
            match &pat.pattern {
                Pattern::Union(variant, _, _) => {
                    if !uncovered_variants.contains(&variant.name) {
                        return Err(Errors::from_msg_srcs(
                            format!(
                                "`{}` is not a variant of union `{}`.",
                                variant.to_string(),
                                cond_tc.to_string()
                            ),
                            &[&pat.info.source],
                        ));
                    }
                    uncovered_variants.remove(&variant.name);
                }
                // A variable binds the matched value whatever it is, and a struct pattern
                // destructures every value of its type, so either covers the variants the arms
                // above leave. Naming both forms is what makes the compiler ask this question
                // again of a pattern that can fail to match.
                Pattern::Var(_, _) | Pattern::Struct(_, _, _) => {
                    found_otherwise = true;
                }
            }
        }
        if !found_otherwise && !uncovered_variants.is_empty() {
            let msg = if uncovered_variants.len() == 1 {
                format!(
                    "Variant `{}` of union `{}` is not covered.",
                    uncovered_variants.iter().next().unwrap(),
                    cond_tc.to_string()
                )
            } else {
                format!(
                    "Variants {} of union `{}` are not covered.",
                    uncovered_variants
                        .iter()
                        .map(|var| format!("`{}`", var))
                        .collect::<Vec<_>>()
                        .join(", "),
                    cond_tc.to_string()
                )
            };
            return Err(Errors::from_msg_srcs(msg, &[&match_src]));
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::PatternNode;
    use crate::ast::expr::var_local;
    use crate::ast::types::tycon;
    use crate::fixstd::builtin::make_tuple_name_abs;
    use std::sync::Arc;

    /// A tuple pattern of the field `index` alone, with `_` for the rest: the pattern a tuple's
    /// getter destructures with.
    fn tuple_field_pattern(size: u32, index: usize) -> Arc<PatternNode> {
        PatternNode::make_struct_with_srcs(
            tycon(make_tuple_name_abs(size)),
            vec![(
                index.to_string(),
                None,
                PatternNode::make_var(var_local("field"), None),
            )],
            true,
        )
    }

    /// Verifies that a tuple pattern naming one field prints the field it names and the `_` for the
    /// rest, so the patterns of different getters read apart, while a tuple pattern naming every
    /// field in order keeps the tuple form.
    #[test]
    fn test_tuple_pattern_naming_one_field_prints_the_field() {
        assert_eq!(
            tuple_field_pattern(3, 1).to_string(),
            "Std::Tuple3 {1: field, _}"
        );
        assert_ne!(
            tuple_field_pattern(3, 0).to_string(),
            tuple_field_pattern(3, 2).to_string()
        );
        let whole = PatternNode::make_struct(
            tycon(make_tuple_name_abs(2)),
            vec![
                ("0".to_string(), PatternNode::make_var(var_local("a"), None)),
                ("1".to_string(), PatternNode::make_var(var_local("b"), None)),
            ],
        );
        assert_eq!(whole.to_string(), "(a, b)");
    }
}
