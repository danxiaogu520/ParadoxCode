//! Collect scopes, declarations and enum members from rule sources.

use super::{
    At, Checker, DiagnosticCode, EMPTY_FIELDS, Named, ParamCtx, QueryOwner, RefKind, Reference,
    SchemaDef, join_pointer, parse_schema_key, parse_schema_ref, report, report_parse,
};
use crate::expr::{self, Primary};
use crate::source::{EnumSpec, ExtSpec, RootSpec, RuleFile, SchemaSpec, Severity, SourceParser};
use std::collections::{BTreeMap, BTreeSet};

impl<'a> Checker<'a> {
    pub(super) fn collect_scopes(&mut self) {
        let mut link_names = BTreeSet::new();
        let mut register_names = BTreeSet::new();
        for (file_name, file) in self.sources {
            let Some(scopes) = file.scopes.as_ref() else {
                continue;
            };
            let base = At {
                file: file_name.clone(),
                pointer: "/scopes".to_owned(),
            };
            for (index, name) in scopes.types.iter().enumerate() {
                let at = base.child("types").index(index);
                self.forbid_params(&at, name, "a scope type name");
                if name == "any" {
                    report(
                        &mut self.diagnostics,
                        &at,
                        DiagnosticCode::ScopeReferenceError,
                        Severity::Error,
                        "`any` is reserved and must not be declared as a scope type".to_owned(),
                    );
                }
                if !self.scope_types.insert(name.clone()) {
                    report(
                        &mut self.diagnostics,
                        &at,
                        DiagnosticCode::DuplicateName,
                        Severity::Error,
                        format!("scope type `{name}` is declared more than once"),
                    );
                }
            }
            for (name, register) in &scopes.registers {
                let at = base.child("registers").child(name);
                self.forbid_params(&at, name, "a register name");
                if !register_names.insert(name.clone()) {
                    report(
                        &mut self.diagnostics,
                        &at,
                        DiagnosticCode::DuplicateName,
                        Severity::Error,
                        format!("register `{name}` is declared more than once"),
                    );
                }
                self.registers.insert(name.clone());
                if register.chain_separator.is_some() && register.chain != Some(true) {
                    report(
                        &mut self.diagnostics,
                        &at.child("chain_separator"),
                        DiagnosticCode::ScopeReferenceError,
                        Severity::Error,
                        "a chain separator requires chain: true".to_owned(),
                    );
                }
                if register.chain == Some(true)
                    && matches!(
                        register.role,
                        crate::source::RegisterRole::Root | crate::source::RegisterRole::Current
                    )
                {
                    report(
                        &mut self.diagnostics,
                        &at.child("chain"),
                        DiagnosticCode::ScopeReferenceError,
                        Severity::Error,
                        "only previous/from register roles can chain".to_owned(),
                    );
                }
            }
            for (name, link) in &scopes.links {
                let at = base.child("links").child(name);
                self.forbid_params(&at, name, "a link name");
                if !link_names.insert(name.clone()) {
                    report(
                        &mut self.diagnostics,
                        &at,
                        DiagnosticCode::DuplicateName,
                        Severity::Error,
                        format!("link `{name}` is declared more than once"),
                    );
                }
                match expr::parse_template(name) {
                    Ok(parts) => {
                        for part in parts {
                            if let expr::LiteralPart::Hole(hole) = part {
                                match self.aliases.expand(hole) {
                                    Ok(parsed) => {
                                        self.collect_queries(&at, &parsed, &ParamCtx::closed())
                                    }
                                    Err(error) => self.report_expression_error(&at, error),
                                }
                            }
                        }
                    }
                    Err(failure) => report_parse(
                        &mut self.diagnostics,
                        &at,
                        Some(failure.column),
                        failure.message,
                    ),
                }
                if link.from.is_empty() {
                    report(
                        &mut self.diagnostics,
                        &at,
                        DiagnosticCode::ScopeReferenceError,
                        Severity::Error,
                        format!("link `{name}` has an empty `from` list"),
                    );
                }
                for scope in &link.from {
                    self.forbid_params(&at, scope, "a link `from` entry");
                }
                self.forbid_params(&at, &link.to, "a link `to` entry");
            }
            for (index, compat) in scopes.compat.iter().enumerate() {
                let at = base.child("compat").index(index);
                self.forbid_params(&at, &compat.actual, "a compat entry");
                self.forbid_params(&at, &compat.expected, "a compat entry");
            }
        }
    }

    pub(super) fn collect_file(&mut self, file_name: &str, file: &'a RuleFile) {
        for (entry_name, rule) in &file.files {
            let at = At {
                file: file_name.to_owned(),
                pointer: join_pointer("/files", entry_name),
            };
            self.forbid_params(&at, &rule.path, "a files path");
            if let Some(ext) = &rule.ext {
                let ext_at = at.child("ext");
                for (index, value) in ext.iter().enumerate() {
                    let spec_at = match ext {
                        ExtSpec::One(_) => ext_at.clone(),
                        ExtSpec::Many(_) => ext_at.index(index),
                    };
                    self.forbid_params(&spec_at, value, "a files extension");
                }
            }
            if let Some(name) = &rule.file {
                self.forbid_params(&at.child("file"), name, "a files file name");
            }
            for (index, prefix) in rule.exclude.iter().enumerate() {
                self.forbid_params(
                    &at.child("exclude").index(index),
                    prefix,
                    "a files exclusion",
                );
            }
            // D14: a `script` entry without a root would silently validate
            // nothing, which the no-guessing rule forbids; `localisation` and
            // `asset` files have no script structure to declare.
            if rule.parser.unwrap_or(SourceParser::Script) == SourceParser::Script
                && rule.root.is_none()
            {
                report(
                    &mut self.diagnostics,
                    &at,
                    DiagnosticCode::Parse,
                    Severity::Error,
                    "a `script` file entry must declare `root`".to_owned(),
                );
            }
            for (index, warning) in rule.load_warnings.iter().enumerate() {
                let at = at.child("load_warnings").index(index);
                self.forbid_params(&at.child("key"), &warning.key, "a load warning key");
                for (field, raw) in [
                    ("target", Some(&warning.target)),
                    ("unless", warning.unless.as_ref()),
                ] {
                    if let Some(raw) = raw
                        && let Some(parsed) = self.expr(&at.child(field), raw, &ParamCtx::closed())
                    {
                        if field == "target"
                            && matches!(
                                warning.condition,
                                crate::source::LoadCondition::AlreadyLoaded
                                    | crate::source::LoadCondition::MergedList
                            )
                            && !matches!(
                                parsed.alternatives.as_slice(),
                                [Primary::Ref(expr::Argument::Path(_))]
                            )
                        {
                            report(
                                &mut self.diagnostics,
                                &at.child(field),
                                DiagnosticCode::Parse,
                                Severity::Error,
                                match warning.condition {
                                    crate::source::LoadCondition::MergedList => {
                                        "merged_list requires a single ref<T> target"
                                    }
                                    _ => "already_loaded requires a single ref<T> target",
                                }
                                .to_owned(),
                            );
                        }
                        self.collect_refs_from_expr(&at.child(field), &parsed, None);
                    }
                }
            }
            if rule.parser == Some(SourceParser::LuaTable)
                && !matches!(rule.root, Some(RootSpec::Schema(_)))
            {
                report(
                    &mut self.diagnostics,
                    &at,
                    DiagnosticCode::Parse,
                    Severity::Error,
                    "a lua-table file requires a named root schema".to_owned(),
                );
            }
            match rule.root.as_ref() {
                Some(RootSpec::Schema(name)) => {
                    self.references.push(Reference {
                        kind: RefKind::Schema,
                        name: name.clone(),
                        subtype: None,
                        owner: None,
                        at: at.child("root"),
                    });
                    self.root_schemas.push(name.clone());
                }
                Some(RootSpec::Instance(field)) => {
                    self.collect_field_payload(
                        &at.child("root"),
                        "",
                        &ParamCtx::closed(),
                        field,
                        false,
                    );
                }
                None => {}
            }
        }

        for (key, spec) in &file.schemas {
            let at = At {
                file: file_name.to_owned(),
                pointer: join_pointer("/schemas", key),
            };
            let (name, formals) = match parse_schema_key(key) {
                Ok(parsed) => parsed,
                Err(failure) => {
                    report_parse(&mut self.diagnostics, &at, None, failure);
                    continue;
                }
            };
            for formal in &formals {
                self.forbid_params(&at, formal, "a formal parameter list");
            }
            let formals_for_fields = formals.clone();
            let def = SchemaDef {
                formals,
                at: at.clone(),
                include: &[],
                fields: &EMPTY_FIELDS,
                patterns: &[],
            };
            if self.schemas.contains_key(&name) {
                report(
                    &mut self.diagnostics,
                    &at,
                    DiagnosticCode::DuplicateName,
                    Severity::Error,
                    format!("schema `{name}` is defined more than once"),
                );
            }
            match spec {
                SchemaSpec::Block(block) => {
                    let def = SchemaDef {
                        include: &block.include,
                        fields: &block.fields,
                        patterns: &block.patterns,
                        ..def
                    };
                    self.schemas.insert(name.clone(), def);
                    for mixin in &block.include {
                        self.references.push(Reference {
                            kind: RefKind::Mixin,
                            name: mixin.clone(),
                            subtype: None,
                            owner: Some(name.clone()),
                            at: at.child("include"),
                        });
                    }
                    self.collect_schema_fields(&at, &name, &formals_for_fields, block);
                }
                SchemaSpec::List { list } => {
                    self.schemas.insert(name.clone(), def);
                    if let Some(parsed) = self.expr(
                        &at.child("list"),
                        list,
                        &ParamCtx::schema(&[], &name, false),
                    ) {
                        self.collect_refs_from_expr(&at.child("list"), &parsed, Some(&name));
                    }
                }
            }
        }

        for (name, mixin) in &file.mixins {
            let at = At {
                file: file_name.to_owned(),
                pointer: join_pointer("/mixins", name),
            };
            self.forbid_params(&at, name, "a mixin name");
            if self.mixins.contains_key(name) {
                report(
                    &mut self.diagnostics,
                    &at,
                    DiagnosticCode::DuplicateName,
                    Severity::Error,
                    format!("mixin `{name}` is defined more than once"),
                );
            }
            self.mixins.insert(
                name.clone(),
                Named {
                    value: mixin,
                    at: at.clone(),
                },
            );
            self.collect_field_map(
                &at,
                name,
                &ParamCtx {
                    formals: &[],
                    query_owner: Some(QueryOwner::Mixin(name.clone())),
                    siblings_allowed: true,
                },
                &mixin.fields,
            );
        }

        for (name, spec) in &file.types {
            let at = At {
                file: file_name.to_owned(),
                pointer: join_pointer("/types", name),
            };
            self.forbid_params(&at, name, "a type name");
            if self.types.contains_key(name) {
                report(
                    &mut self.diagnostics,
                    &at,
                    DiagnosticCode::DuplicateName,
                    Severity::Error,
                    format!("type `{name}` is defined more than once"),
                );
            }
            self.types.insert(
                name.clone(),
                Named {
                    value: spec,
                    at: at.clone(),
                },
            );
            for builtin in spec.builtin.iter().flatten() {
                self.forbid_params(&at.child("builtin"), builtin, "a builtin member");
            }
            self.check_member_docs(
                &at.child("docs"),
                &spec.docs,
                spec.case_sensitive,
                spec.numeric_id_max,
            );
            self.check_member_docs(
                &at.child("doc_prefixes"),
                &spec.doc_prefixes,
                spec.case_sensitive,
                None,
            );
            let params = at.child("parameter_docs");
            self.check_doc_keys(
                &params,
                spec.parameter_docs.iter().map(|(name, docs)| {
                    let empty = match docs {
                        crate::source::ParameterDocsSpec::Inline(notes) => notes.is_empty(),
                        crate::source::ParameterDocsSpec::Schema(schema) => {
                            schema.trim().is_empty()
                        }
                    };
                    (name, empty)
                }),
                spec.case_sensitive,
                spec.numeric_id_max,
            );
            for (name, docs) in &spec.parameter_docs {
                let at = params.child(name);
                match docs {
                    crate::source::ParameterDocsSpec::Inline(notes) => {
                        self.check_member_docs(&at, notes, true, None);
                    }
                    crate::source::ParameterDocsSpec::Schema(schema) => {
                        if parse_schema_ref(schema)
                            .is_ok_and(|referenced| referenced.name == "self")
                        {
                            report(
                                &mut self.diagnostics,
                                &at,
                                DiagnosticCode::Parse,
                                Severity::Error,
                                "parameter documentation must name a schema".to_owned(),
                            );
                        } else {
                            self.collect_body_ref(&at, schema, &ParamCtx::closed(), None);
                        }
                    }
                }
            }
            self.collect_trait_impls(&at, &spec.trait_impls);
            for subtype_name in spec.subtypes.keys() {
                self.forbid_params(
                    &at.child("subtypes").child(subtype_name),
                    subtype_name,
                    "a subtype name",
                );
            }
        }

        for (name, spec) in &file.traits {
            let at = At {
                file: file_name.to_owned(),
                pointer: join_pointer("/traits", name),
            };
            self.forbid_params(&at, name, "a trait name");
            if self.traits.contains_key(name) {
                report(
                    &mut self.diagnostics,
                    &at,
                    DiagnosticCode::DuplicateName,
                    Severity::Error,
                    format!("trait `{name}` is defined more than once"),
                );
            }
            self.traits.insert(
                name.clone(),
                Named {
                    value: spec,
                    at: at.clone(),
                },
            );
        }
    }

    pub(super) fn check_member_docs(
        &mut self,
        at: &At,
        docs: &BTreeMap<String, String>,
        exact: bool,
        numeric_id_max: Option<u32>,
    ) {
        self.check_doc_keys(
            at,
            docs.iter()
                .map(|(name, text)| (name, text.trim().is_empty())),
            exact,
            numeric_id_max,
        );
    }

    fn check_doc_keys<'d>(
        &mut self,
        at: &At,
        docs: impl Iterator<Item = (&'d String, bool)>,
        exact: bool,
        numeric_id_max: Option<u32>,
    ) {
        let mut names = BTreeSet::new();
        for (name, empty) in docs {
            let at = at.child(name);
            if name.trim().is_empty() || empty {
                report(
                    &mut self.diagnostics,
                    &at,
                    DiagnosticCode::Parse,
                    Severity::Error,
                    "documentation requires a non-empty name and text".to_owned(),
                );
            }
            let member = crate::ir::TypeInfo::canonical_identifier(numeric_id_max, name);
            let key = if exact {
                member.into_owned()
            } else {
                member.to_ascii_lowercase()
            };
            if !names.insert(key) {
                report(
                    &mut self.diagnostics,
                    &at,
                    DiagnosticCode::DuplicateName,
                    Severity::Error,
                    format!("duplicate documentation for `{name}`"),
                );
            }
        }
    }

    pub(super) fn collect_enums(&mut self, file_name: &str, file: &'a RuleFile) {
        for (name, spec) in &file.enums {
            let at = At {
                file: file_name.to_owned(),
                pointer: join_pointer("/enums", name),
            };
            self.forbid_params(&at, name, "an enum name");
            if self.enums.contains_key(name) {
                report(
                    &mut self.diagnostics,
                    &at,
                    DiagnosticCode::DuplicateName,
                    Severity::Error,
                    format!("enum `{name}` is defined more than once"),
                );
            }
            self.enums.insert(
                name.clone(),
                Named {
                    value: spec,
                    at: at.clone(),
                },
            );
            for (index, member) in spec.members().iter().enumerate() {
                self.forbid_params(&at.index(index), member, "an enum member");
            }
            if let EnumSpec::Localised(spec) = spec
                && !spec.docs.is_empty()
            {
                self.check_member_docs(&at.child("docs"), &spec.docs, spec.case_sensitive, None);
                let members = spec.members.iter().collect::<BTreeSet<_>>();
                for member in spec.docs.keys() {
                    if !members.contains(member) {
                        report(
                            &mut self.diagnostics,
                            &at.child("docs").child(member),
                            DiagnosticCode::UndefinedReference,
                            Severity::Error,
                            format!(
                                "documentation names unknown member `{member}` of enum `{name}`"
                            ),
                        );
                    }
                }
            }
        }
    }
}
