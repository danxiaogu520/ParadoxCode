//! Check conflicts, reachability, parameter bounds and scope references.

use super::{
    Actual, At, CallSite, Checker, DiagnosticCode, INSTANTIATION_CAP, RefKind, SchemaDef,
    field_structure_eq, first_param, join_pointer, report,
};
use crate::source::{FieldOverloads, FieldSpec, RootSpec, SchemaSpec, Severity};
use rustc_hash::{FxHashMap, FxHashSet};
use std::collections::{BTreeMap, BTreeSet};

impl<'a> Checker<'a> {
    /// Check 2: include conflicts.
    pub(super) fn check_include_conflicts(&mut self) {
        // Counts, rather than copies of every owner, suffice. Keep the
        // body flag separate so two mixins still conflict under an override.
        let mut owners = FxHashMap::<&str, (usize, bool)>::default();
        for schema in self.schemas.values() {
            if schema.include.is_empty() {
                continue;
            }
            owners.clear();
            for mixin_name in schema.include {
                if let Some(mixin) = self.mixins.get(mixin_name) {
                    for key in mixin.value.fields.keys() {
                        let (count, body) = owners.entry(key).or_default();
                        if mixin_name.is_empty() {
                            *body = true;
                        } else {
                            *count += 1;
                        }
                    }
                }
            }
            for key in schema.fields.keys() {
                if let Some((_, body)) = owners.get_mut(key.as_str()) {
                    *body = true;
                }
            }
            for (&key, &(mixins_only, body)) in &owners {
                if mixins_only > 1 {
                    report(
                        &mut self.diagnostics,
                        &schema.at.child("include"),
                        DiagnosticCode::IncludeConflict,
                        Severity::Error,
                        format!("field `{key}` is declared by {} mixins", mixins_only),
                    );
                    continue;
                }
                if mixins_only == 1 && body && !self.body_overrides(schema, key) {
                    report(
                        &mut self.diagnostics,
                        &schema.at.child("fields").child(key),
                        DiagnosticCode::IncludeConflict,
                        Severity::Error,
                        format!(
                            "field `{key}` is declared by both a mixin and the schema; \
                             mark the schema field `\"override\": true` to take over"
                        ),
                    );
                }
            }
        }
    }

    fn body_overrides(&self, schema: &SchemaDef<'_>, key: &str) -> bool {
        schema
            .fields
            .get(key)
            .is_some_and(|overloads| match overloads {
                FieldOverloads::One(field) => field.override_field == Some(true),
                FieldOverloads::Many(fields) => fields
                    .iter()
                    .any(|field| field.override_field == Some(true)),
            })
    }

    /// Check 3: unreachable overloads and covered patterns.
    pub(super) fn check_unreachable_overloads(&mut self) {
        let schema_names = self.schemas.keys().cloned().collect::<Vec<_>>();
        for name in schema_names {
            let Some(schema) = self.schemas.get(&name) else {
                continue;
            };
            for (key, overloads) in schema.fields {
                let list: &[FieldSpec] = match overloads {
                    FieldOverloads::One(field) => std::slice::from_ref(field.as_ref()),
                    FieldOverloads::Many(fields) => fields.as_slice(),
                };
                for later in 1..list.len() {
                    for earlier in 0..later {
                        if field_structure_eq(self.aliases, &list[earlier], &list[later]) {
                            report(
                                &mut self.diagnostics,
                                &schema.at.child("fields").child(key).index(later),
                                DiagnosticCode::UnreachableOverload,
                                Severity::Error,
                                format!(
                                    "overload {later} of `{key}` is fully shadowed by overload {earlier}"
                                ),
                            );
                            break;
                        }
                    }
                }
            }
            for later in 1..schema.patterns.len() {
                for earlier in 0..later {
                    if field_structure_eq(
                        self.aliases,
                        &schema.patterns[earlier],
                        &schema.patterns[later],
                    ) {
                        report(
                            &mut self.diagnostics,
                            &schema.at.child("patterns").index(later),
                            DiagnosticCode::UnreachableOverload,
                            Severity::Error,
                            format!("pattern {later} is fully covered by pattern {earlier}"),
                        );
                        break;
                    }
                }
            }
        }
    }

    /// Check 4: parameter position, one level, and the instantiation cap.
    pub(super) fn check_parameters(&mut self) {
        for use_site in &self.params {
            let known = use_site
                .formals
                .iter()
                .any(|formal| formal == &use_site.name);
            if !known {
                let reason = format!(
                    "parameter `${}` is not a formal of the enclosing schema ({})",
                    use_site.name, use_site.what
                );
                report(
                    &mut self.diagnostics,
                    &use_site.at,
                    DiagnosticCode::ParameterError,
                    Severity::Error,
                    reason,
                );
            }
        }
        self.check_instantiation_cap();
    }

    /// Check 4c: the 64-instance cap, statically approximated. Each call
    /// site contributes the product of its argument domain sizes; concrete
    /// names count 1, and a forwarded formal counts the caller's instances. Sites with
    /// unresolvable domains cannot prove an excess and are not counted.
    fn check_instantiation_cap(&mut self) {
        let mut counts: BTreeMap<String, u64> = self
            .schemas
            .iter()
            .filter(|(_, schema)| !schema.formals.is_empty())
            .map(|(name, _)| (name.clone(), 0u64))
            .collect();
        for _ in 0..32 {
            // Each round recomputes every callee as the sum over its call
            // sites from the previous round (a fixpoint, not an accumulation).
            let mut next: BTreeMap<String, u64> =
                counts.keys().map(|name| (name.clone(), 0u64)).collect();
            let mut concrete_calls = BTreeSet::new();
            for call in &self.calls {
                if !counts.contains_key(&call.callee) {
                    continue;
                }
                // Repeated concrete tuples lower to the same arena instance,
                // regardless of how many fields call them.
                if let Some(arguments) = call
                    .args
                    .iter()
                    .map(|argument| match argument {
                        Actual::Name(name) => Some(name.as_str()),
                        _ => None,
                    })
                    .collect::<Option<Vec<_>>>()
                    && !concrete_calls.insert((call.callee.as_str(), arguments))
                {
                    continue;
                }
                let Some(product) = self.call_domain_product(call, &counts) else {
                    continue;
                };
                let entry = next.entry(call.callee.clone()).or_insert(0);
                *entry = (*entry + product).min(INSTANTIATION_CAP);
            }
            if next == counts {
                break;
            }
            counts = next;
        }
        for (name, count) in counts {
            if count > 64 {
                let Some(schema) = self.schemas.get(&name) else {
                    continue;
                };
                let at = schema.at.clone();
                report(
                    &mut self.diagnostics,
                    &at,
                    DiagnosticCode::ParameterError,
                    Severity::Error,
                    format!("schema `{name}` has {count} instances, over the limit of 64"),
                );
            }
        }
    }

    fn call_domain_product(&self, call: &CallSite, counts: &BTreeMap<String, u64>) -> Option<u64> {
        let mut product = 1u64;
        for argument in &call.args {
            let domain = match argument {
                Actual::Name(_) => 1u64,
                Actual::Param { name, .. } => {
                    // A forwarded formal instantiates once per caller instance.
                    let caller = self.schemas.get(&call.caller)?;
                    if !caller.formals.iter().any(|formal| formal == name) {
                        return None;
                    }
                    *counts.get(&call.caller)?
                }
            };
            product = product.saturating_mul(domain.max(1)).min(INSTANTIATION_CAP);
        }
        Some(product)
    }

    /// Check 5: scope names and link `from` lists.
    pub(super) fn check_scopes(&mut self) {
        let declared = self.scope_types.clone();
        let scope_names = |name: &str| name == "any" || declared.contains(name);
        for (file_name, file) in self.sources {
            for (entry_name, rule) in &file.files {
                if let Some(RootSpec::Instance(field)) = rule.root.as_ref() {
                    let at = At {
                        file: file_name.clone(),
                        pointer: join_pointer("/files", entry_name),
                    };
                    self.check_scope_effect(&at.child("root"), field, &scope_names, None);
                }
            }
            for (key, spec) in &file.schemas {
                let at = At {
                    file: file_name.clone(),
                    pointer: join_pointer("/schemas", key),
                };
                match spec {
                    SchemaSpec::Block(block) => {
                        self.check_scope_fields(&at, &block.fields, &block.patterns, &scope_names);
                    }
                    SchemaSpec::List { .. } => {}
                }
            }
            for (name, mixin) in &file.mixins {
                let at = At {
                    file: file_name.clone(),
                    pointer: join_pointer("/mixins", name),
                };
                self.check_scope_fields(&at, &mixin.fields, &[], &scope_names);
            }
            if let Some(scopes) = &file.scopes {
                let at = At {
                    file: file_name.clone(),
                    pointer: "/scopes".to_owned(),
                };
                for (name, link) in &scopes.links {
                    let link_at = at.child("links").child(name);
                    for scope in &link.from {
                        if !scope_names(scope) {
                            report(
                                &mut self.diagnostics,
                                &link_at,
                                DiagnosticCode::ScopeReferenceError,
                                Severity::Error,
                                format!("link `{name}` has undeclared `from` scope `{scope}`"),
                            );
                        }
                    }
                    if !scope_names(&link.to) {
                        report(
                            &mut self.diagnostics,
                            &link_at,
                            DiagnosticCode::ScopeReferenceError,
                            Severity::Error,
                            format!("link `{name}` has undeclared `to` scope `{}`", link.to),
                        );
                    }
                }
                for (index, compat) in scopes.compat.iter().enumerate() {
                    let compat_at = at.child("compat").index(index);
                    for name in [&compat.actual, &compat.expected] {
                        if !scope_names(name) {
                            report(
                                &mut self.diagnostics,
                                &compat_at,
                                DiagnosticCode::ScopeReferenceError,
                                Severity::Error,
                                format!("compat names undeclared scope `{name}`"),
                            );
                        }
                    }
                }
            }
        }
    }

    fn check_scope_fields(
        &mut self,
        at: &At,
        fields: &BTreeMap<String, FieldOverloads>,
        patterns: &[FieldSpec],
        scope_names: &impl Fn(&str) -> bool,
    ) {
        for (key, overloads) in fields {
            let list: &[FieldSpec] = match overloads {
                FieldOverloads::One(field) => std::slice::from_ref(field.as_ref()),
                FieldOverloads::Many(fields) => fields.as_slice(),
            };
            for field in list {
                self.check_scope_effect(
                    &at.child("fields").child(key),
                    field,
                    scope_names,
                    Some(fields),
                );
            }
        }
        for (index, pattern) in patterns.iter().enumerate() {
            self.check_scope_effect(
                &at.child("patterns").index(index),
                pattern,
                scope_names,
                Some(fields),
            );
        }
    }

    fn check_scope_effect(
        &mut self,
        at: &At,
        field: &FieldSpec,
        scope_names: &impl Fn(&str) -> bool,
        siblings: Option<&BTreeMap<String, FieldOverloads>>,
    ) {
        let Some(scope) = &field.scope else {
            return;
        };
        let scope_at = at.child("scope");
        for (key, scopes) in [("in", &scope.scope_in), ("entry", &scope.entry)] {
            for (index, name) in scopes.iter().flatten().enumerate() {
                if first_param(name).is_some() {
                    continue;
                }
                if !scope_names(name) {
                    report(
                        &mut self.diagnostics,
                        &scope_at.child(key).index(index),
                        DiagnosticCode::ScopeReferenceError,
                        Severity::Error,
                        format!("`scope.{key}` names undeclared scope `{name}`"),
                    );
                }
            }
        }
        if let Some(push) = &scope.push
            && first_param(push).is_none()
            && !scope_names(push)
        {
            report(
                &mut self.diagnostics,
                &scope_at.child("push"),
                DiagnosticCode::ScopeReferenceError,
                Severity::Error,
                format!("`scope.push` names undeclared scope `{push}`"),
            );
        }
        if let Some(choice) = &scope.set_by_bool {
            let choice_at = scope_at.child("set_by_bool");
            let selector = match siblings.and_then(|fields| fields.get(&choice.field)) {
                Some(FieldOverloads::One(field)) => Some(field.as_ref()),
                Some(FieldOverloads::Many(fields)) if fields.len() == 1 => fields.first(),
                _ => None,
            };
            if field.body.is_none() || selector.and_then(|f| f.value.as_deref()) != Some("bool") {
                report(
                    &mut self.diagnostics,
                    &choice_at.child("field"),
                    DiagnosticCode::ScopeReferenceError,
                    Severity::Error,
                    "`scope.set_by_bool` requires a block and one direct, non-overloaded boolean sibling".to_owned(),
                );
            }
            if !self.registers.contains(&choice.register)
                || scope
                    .set
                    .iter()
                    .flatten()
                    .any(|(name, _)| name.eq_ignore_ascii_case(&choice.register))
            {
                report(
                    &mut self.diagnostics,
                    &choice_at.child("register"),
                    DiagnosticCode::ScopeReferenceError,
                    Severity::Error,
                    format!(
                        "`scope.set_by_bool` requires a declared register not already assigned by `scope.set`, got `{}`",
                        choice.register
                    ),
                );
            }
            for (key, target) in [("yes", &choice.yes), ("no", &choice.no)] {
                if target == "any" || !scope_names(target) {
                    report(
                        &mut self.diagnostics,
                        &choice_at.child(key),
                        DiagnosticCode::ScopeReferenceError,
                        Severity::Error,
                        format!(
                            "`scope.set_by_bool.{key}` requires a concrete declared scope, got `{target}`"
                        ),
                    );
                }
            }
        }
        for (register, target) in scope.set.iter().flatten() {
            if first_param(register).is_some() || first_param(target).is_some() {
                continue;
            }
            if !self.registers.contains(register) {
                report(
                    &mut self.diagnostics,
                    &scope_at.child("set").child(register),
                    DiagnosticCode::ScopeReferenceError,
                    Severity::Error,
                    format!("`scope.set` names undeclared register `{register}`"),
                );
            }
            if !scope_names(target) {
                report(
                    &mut self.diagnostics,
                    &scope_at.child("set").child(register),
                    DiagnosticCode::ScopeReferenceError,
                    Severity::Error,
                    format!("`scope.set` assigns undeclared scope `{target}`"),
                );
            }
        }
    }

    /// Check 1 (errors): every collected reference must resolve.
    pub(super) fn check_undefined_references(&mut self) {
        for reference in &self.references {
            let missing = match reference.kind {
                RefKind::Schema => !self.schemas.contains_key(&reference.name),
                RefKind::Mixin => !self.mixins.contains_key(&reference.name),
                RefKind::Type => !self.types.contains_key(&reference.name),
                RefKind::Enum => !self.enums.contains_key(&reference.name),
                RefKind::Trait => !self.traits.contains_key(&reference.name),
            };
            if missing {
                report(
                    &mut self.diagnostics,
                    &reference.at,
                    DiagnosticCode::UndefinedReference,
                    Severity::Error,
                    format!(
                        "{} `{}` is not defined",
                        reference.kind.label(),
                        reference.name
                    ),
                );
                continue;
            }
            if let Some(subtype) = &reference.subtype
                && let Some(type_def) = self.types.get(&reference.name)
                && !type_def.value.subtypes.contains_key(subtype)
            {
                report(
                    &mut self.diagnostics,
                    &reference.at,
                    DiagnosticCode::UndefinedReference,
                    Severity::Error,
                    format!(
                        "subtype `{subtype}` is not defined on type `{}`",
                        reference.name
                    ),
                );
            }
        }
    }

    /// Check 1 (warnings): definitions never referenced.
    pub(super) fn check_unused_definitions(&mut self) {
        let mut queue: Vec<_> = self.root_schemas.iter().map(String::as_str).collect();
        let mut children = FxHashMap::<&str, Vec<&str>>::default();
        let mut used_types = FxHashSet::default();
        let mut used_enums = FxHashSet::default();
        let mut used_traits = FxHashSet::default();
        for reference in &self.references {
            let name = reference.name.as_str();
            match reference.kind {
                RefKind::Schema => match reference.owner.as_deref() {
                    Some(owner) => children.entry(owner).or_default().push(name),
                    None => queue.push(name),
                },
                RefKind::Type => {
                    used_types.insert(name);
                }
                RefKind::Enum => {
                    used_enums.insert(name);
                }
                RefKind::Trait => {
                    used_traits.insert(name);
                }
                RefKind::Mixin => {}
            }
        }
        let mut used_schemas = FxHashSet::default();
        while let Some(name) = queue.pop() {
            if !used_schemas.insert(name) {
                continue;
            }
            // A shared mixin's outgoing references are reachable as soon
            // as one of its owners is reached. Expand each list only once.
            if let Some(edges) = children.remove(name) {
                queue.extend(edges);
            }
            if let Some(schema) = self.schemas.get(name) {
                for mixin in schema.include {
                    if let Some(edges) = children.remove(mixin.as_str()) {
                        queue.extend(edges);
                    }
                }
            }
        }
        // Even an otherwise unused schema counts as including its mixins.
        let used_mixins = self
            .schemas
            .values()
            .flat_map(|schema| schema.include.iter().map(String::as_str))
            .collect::<FxHashSet<_>>();

        for (name, schema) in &self.schemas {
            if !used_schemas.contains(name.as_str()) {
                report(
                    &mut self.diagnostics,
                    &schema.at,
                    DiagnosticCode::UnusedDefinition,
                    Severity::Warning,
                    format!("schema `{name}` is never referenced"),
                );
            }
        }
        for (name, mixin) in &self.mixins {
            if !used_mixins.contains(name.as_str()) {
                report(
                    &mut self.diagnostics,
                    &mixin.at,
                    DiagnosticCode::UnusedDefinition,
                    Severity::Warning,
                    format!("mixin `{name}` is never included"),
                );
            }
        }
        for (name, type_def) in &self.types {
            if !used_types.contains(name.as_str()) {
                report(
                    &mut self.diagnostics,
                    &type_def.at,
                    DiagnosticCode::UnusedDefinition,
                    Severity::Warning,
                    format!("type `{name}` is never referenced"),
                );
            }
        }
        for (name, enum_def) in &self.enums {
            if !used_enums.contains(name.as_str()) {
                report(
                    &mut self.diagnostics,
                    &enum_def.at,
                    DiagnosticCode::UnusedDefinition,
                    Severity::Warning,
                    format!("enum `{name}` is never referenced"),
                );
            }
        }
        for (name, trait_def) in &self.traits {
            if !used_traits.contains(name.as_str()) {
                report(
                    &mut self.diagnostics,
                    &trait_def.at,
                    DiagnosticCode::UnusedDefinition,
                    Severity::Warning,
                    format!("trait `{name}` is never implemented"),
                );
            }
        }
    }
}
