//! Register declarations and file roots before instantiating schemas.

use super::{At, FieldContext, Lowering, SchemaSource, escape_pointer};
use crate::compile::{SchemaRef, parse_schema_key};
use crate::expr::{self};
use crate::ir::{
    Binding, DocumentParser, EnumId, EnumInfo, EnumRow, FileResolution, FileRule, LinkInfo,
    RegisterInfo, RootRule, ScopeRef, SubtypeInfo, Symbol, TraitArgument, TraitId, TraitImpl,
    TraitInfo, TypeId, TypeInfo, TypeResolution,
};
use crate::matcher::FileMatcher;
use crate::source::{
    EnumSpec, ImplSpec, ImplValue, RootSpec, SourceFileResolution, SourceParser, TraitSpec,
    TypeResolution as SourceTypeResolution,
};
use std::collections::BTreeMap;

impl<'a> Lowering<'a> {
    // ---- registration ----------------------------------------------------

    /// Merges the named sections of every source into one namespace each.
    pub(super) fn register_names(&mut self) {
        let sources = self.sources;
        for (file_name, file) in sources {
            // Alias-only sources have no runtime provenance.
            if !file.aliases.is_empty()
                && file.schemas.is_empty()
                && file.traits.is_empty()
                && file.enums.is_empty()
                && file.mixins.is_empty()
                && file.types.is_empty()
                && file.scopes.is_none()
                && file.files.is_empty()
            {
                continue;
            }
            // A source file name is data, so it keeps its spelling.
            let file_symbol = self.strings.intern_verbatim(file_name);
            for (key, spec) in &file.schemas {
                let Ok((name, formals)) = parse_schema_key(key) else {
                    continue;
                };
                let base = self.strings.intern_folded(&name);
                let formals = formals
                    .iter()
                    .map(|formal| self.strings.intern_folded(formal))
                    .collect();
                self.schema_defs.entry(base).or_insert(SchemaSource {
                    spec,
                    formals,
                    at: At {
                        file: file_symbol,
                        pointer: format!("/schemas/{}", escape_pointer(key)),
                    },
                });
            }
            for (name, spec) in &file.traits {
                let symbol = self.strings.intern_folded(name);
                if self.trait_ids.contains_key(&symbol) {
                    continue;
                }
                let id = TraitId(u32::try_from(self.traits.len()).expect("trait overflow"));
                self.trait_ids.insert(symbol, id);
                let info = self.trait_info(symbol, spec);
                self.traits.push(info);
            }
            for (name, spec) in &file.enums {
                let symbol = self.strings.intern_folded(name);
                if self.enum_ids.contains_key(&symbol) {
                    continue;
                }
                let id = EnumId(u32::try_from(self.enums.len()).expect("enum overflow"));
                self.enum_ids.insert(symbol, id);
                let info = self.enum_info(symbol, spec);
                self.enums.push(info);
            }
            for (name, spec) in &file.mixins {
                let symbol = self.strings.intern_folded(name);
                let at = At {
                    file: file_symbol,
                    pointer: format!("/mixins/{}", escape_pointer(name)),
                };
                self.mixins.entry(symbol).or_insert((spec, at));
            }
            if let Some(scopes) = &file.scopes {
                self.scope_source.get_or_insert((
                    scopes,
                    At {
                        file: file_symbol,
                        pointer: "/scopes".to_owned(),
                    },
                ));
            }
            for (name, rule) in &file.files {
                self.file_defs.push((
                    self.strings.intern_folded(name),
                    rule,
                    At {
                        file: file_symbol,
                        pointer: format!("/files/{}", escape_pointer(name)),
                    },
                ));
            }
        }
    }

    fn trait_info(&mut self, name: Symbol, _spec: &TraitSpec) -> TraitInfo {
        TraitInfo { name }
    }

    fn binding(&mut self, spec: &crate::source::BindingSpec) -> Binding {
        let loc = spec
            .loc
            .as_deref()
            .map(|text| self.strings.intern_verbatim(text));
        let sprite = spec
            .sprite
            .as_deref()
            .map(|text| self.strings.intern_verbatim(text));
        Binding {
            strip_prefix: spec
                .strip_prefix
                .as_deref()
                .map(|s| self.strings.intern_verbatim(s)),
            loc,
            preview_fallback: spec
                .preview_fallback
                .as_deref()
                .map(|text| self.strings.intern_verbatim(text)),
            sprite,
            required: spec.required.unwrap_or(false),
        }
    }

    fn doc_key(&mut self, name: &str, exact: bool, numeric_id_max: Option<u32>) -> Symbol {
        let name = TypeInfo::canonical_identifier(numeric_id_max, name);
        if exact {
            self.strings.intern_verbatim(&name)
        } else {
            self.strings.intern_folded(&name)
        }
    }

    fn member_docs(
        &mut self,
        docs: &BTreeMap<String, String>,
        exact: bool,
        numeric_id_max: Option<u32>,
    ) -> BTreeMap<Symbol, Symbol> {
        docs.iter()
            .map(|(name, text)| {
                let key = self.doc_key(name, exact, numeric_id_max);
                (key, self.strings.intern_verbatim(text))
            })
            .collect()
    }

    fn enum_info(&mut self, name: Symbol, spec: &EnumSpec) -> EnumInfo {
        let localisation = match spec {
            EnumSpec::Members(_) => Box::default(),
            EnumSpec::Localised(spec) => spec
                .localisation
                .iter()
                .map(|(label, template)| {
                    (
                        self.strings.intern_verbatim(label),
                        self.strings.intern_verbatim(template),
                    )
                })
                .collect(),
        };
        let rows = spec
            .members()
            .iter()
            .map(|member| EnumRow {
                name: self.strings.intern_folded(member),
                spelling: self.strings.intern_verbatim(member),
            })
            .collect::<Vec<_>>();
        EnumInfo {
            case_sensitive: matches!(spec, EnumSpec::Localised(spec) if spec.case_sensitive),
            docs: match spec {
                EnumSpec::Members(_) => BTreeMap::default(),
                EnumSpec::Localised(spec) => {
                    self.member_docs(&spec.docs, spec.case_sensitive, None)
                }
            },
            localisation,
            name,
            rows: rows.into_boxed_slice(),
        }
    }

    /// Assigns every type id, then fills the contents that need matchers.
    pub(super) fn register_types(&mut self) {
        let sources = self.sources;
        for (_file_name, file) in sources {
            for (name, spec) in &file.types {
                let symbol = self.strings.intern_folded(name);
                if self.type_ids.contains_key(&symbol) {
                    continue;
                }
                let id = TypeId(u32::try_from(self.types.len()).expect("type overflow"));
                self.type_ids.insert(symbol, id);
                self.type_defs.push((symbol, spec));
                let mut builtin = Vec::new();
                for member in spec.builtin.iter().flatten() {
                    builtin.push(self.strings.intern_verbatim(member));
                }
                let docs = self.member_docs(&spec.docs, spec.case_sensitive, spec.numeric_id_max);
                let definition_suggestions = if spec.suggest_documented_names {
                    spec.docs
                        .keys()
                        .map(|name| self.strings.intern_verbatim(name))
                        .collect()
                } else {
                    Box::default()
                };
                let mut prefixes: Vec<_> = spec.doc_prefixes.iter().collect();
                prefixes.sort_by_key(|(key, _)| std::cmp::Reverse(key.len()));
                let doc_prefixes = prefixes
                    .into_iter()
                    .map(|(prefix, doc)| {
                        (
                            self.strings.intern_verbatim(prefix),
                            self.strings.intern_verbatim(doc),
                        )
                    })
                    .collect();
                self.types.push(TypeInfo {
                    name: symbol,
                    resolution: match spec.resolution {
                        Some(SourceTypeResolution::Replace) => TypeResolution::Replace,
                        Some(SourceTypeResolution::First) => TypeResolution::First,
                        _ => TypeResolution::Independent,
                    },
                    subtypes: Vec::new(),
                    numeric_id_max: spec.numeric_id_max,
                    case_sensitive: spec.case_sensitive,
                    capture_scope: spec.capture_scope,
                    track_callers: spec.track_callers,
                    open: spec.open.unwrap_or(false),
                    builtin: builtin.into_boxed_slice(),
                    docs,
                    parameter_docs: BTreeMap::new(),
                    doc_prefixes,
                    definition_suggestions,
                    trait_impls: Vec::new(),
                });
            }
        }
    }

    pub(super) fn fill_types(&mut self) {
        let defs = self.type_defs.clone();
        for (name, spec) in defs {
            let Some(type_id) = self.type_ids.get(&name).copied() else {
                continue;
            };
            let mut subtypes = Vec::with_capacity(spec.subtypes.len());
            for subtype_name in spec.subtypes.keys() {
                subtypes.push(SubtypeInfo {
                    name: self.strings.intern_folded(subtype_name),
                });
            }
            let trait_impls = self.lower_trait_impls(&spec.trait_impls);
            let mut parameter_docs = BTreeMap::new();
            for (script, notes) in &spec.parameter_docs {
                let key = self.doc_key(script, spec.case_sensitive, spec.numeric_id_max);
                let docs = match notes {
                    crate::source::ParameterDocsSpec::Inline(notes) => {
                        crate::ir::ParameterDocs::Inline(self.member_docs(notes, true, None))
                    }
                    crate::source::ParameterDocsSpec::Schema(body) => {
                        let Some(id) = self.ensure_body(&FieldContext::closed(), body, None) else {
                            continue;
                        };
                        crate::ir::ParameterDocs::Schema(id)
                    }
                };
                parameter_docs.insert(key, docs);
            }
            let info = &mut self.types[type_id.index()];
            info.parameter_docs = parameter_docs;
            info.subtypes = subtypes;
            info.trait_impls = trait_impls;
        }
    }

    fn lower_trait_impls(&mut self, impls: &BTreeMap<String, ImplSpec>) -> Vec<TraitImpl> {
        let mut out = Vec::with_capacity(impls.len());
        for (trait_name, spec) in impls {
            let symbol = self.strings.intern_folded(trait_name);
            let Some(trait_id) = self.trait_ids.get(&symbol).copied() else {
                continue;
            };
            let mut arguments = Vec::with_capacity(spec.0.len());
            for (argument, value) in &spec.0 {
                let argument = self.strings.intern_folded(argument);
                let value = match value {
                    ImplValue::Text(text) => TraitArgument::Text(self.strings.intern_folded(text)),
                    ImplValue::Binding(binding) => TraitArgument::Binding(self.binding(binding)),
                };
                arguments.push((argument, value));
            }
            out.push(TraitImpl {
                trait_id,
                arguments,
            });
        }
        out
    }

    pub(super) fn fill_scopes(&mut self) {
        let Some((spec, at)) = self.scope_source.clone() else {
            return;
        };
        let mut types = Vec::with_capacity(spec.types.len());
        for name in &spec.types {
            types.push(self.strings.intern_folded(name));
        }
        self.scopes.types = types.into_boxed_slice();
        let mut registers = Vec::with_capacity(spec.registers.len());
        for (name, register) in &spec.registers {
            let name = self.strings.intern_folded(name);
            registers.push(RegisterInfo {
                name,
                role: register.role,
                chain: register.chain.unwrap_or(false),
                chain_separator: register
                    .chain_separator
                    .as_deref()
                    .map(|separator| self.strings.intern_verbatim(separator)),
            });
        }
        self.scopes.registers = registers.into_boxed_slice();
        self.scopes.single_link_keys = spec.single_link_keys;
        let mut compat = Vec::with_capacity(spec.compat.len());
        for entry in &spec.compat {
            let actual = self.strings.intern_folded(&entry.actual);
            let expected = self.strings.intern_folded(&entry.expected);
            compat.push((actual, expected));
        }
        self.scopes.compat = compat.into_boxed_slice();
        let mut links = Vec::with_capacity(spec.links.len());
        for (name, link) in &spec.links {
            let Ok(parts) = expr::parse_template(name) else {
                continue;
            };
            let pattern = self.lower_template(&FieldContext::closed(), &parts, &at);
            let mut from = Vec::with_capacity(link.from.len());
            for scope in &link.from {
                from.push(self.scope_ref(scope));
            }
            let to = self.scope_ref(&link.to);
            links.push(LinkInfo {
                value_only: link.value_only,
                name: self.strings.intern_verbatim(name),
                pattern,
                from: from.into_boxed_slice(),
                to,
            });
        }
        self.scopes.links = links.into_boxed_slice();
    }

    fn scope_ref(&mut self, name: &str) -> ScopeRef {
        if name == "any" {
            ScopeRef::Any
        } else {
            ScopeRef::Type(self.strings.intern_folded(name))
        }
    }

    // ---- file rules ------------------------------------------------------

    pub(super) fn register_files(&mut self) {
        let defs = self.file_defs.clone();
        let mut files = Vec::with_capacity(defs.len());
        for (name, rule, _at) in defs {
            let parser = match rule.parser.unwrap_or(SourceParser::Script) {
                SourceParser::Script => DocumentParser::Script,
                SourceParser::Localisation => DocumentParser::Localisation,
                SourceParser::Asset => DocumentParser::Asset,
                SourceParser::SyntaxOnly => DocumentParser::SyntaxOnly,
                SourceParser::LuaTable => DocumentParser::LuaTable,
            };
            let resolution = match rule
                .resolution
                .unwrap_or(self.game.profile.default_file_resolution)
            {
                SourceFileResolution::ReplaceByPath => FileResolution::ReplaceByPath,
                SourceFileResolution::Merge => FileResolution::Merge,
            };
            let matcher = FileMatcher {
                path_prefix: match (&rule.file, rule.path.as_str()) {
                    (Some(_), _) | (None, "") => None,
                    (None, path) => Some(path.to_owned()),
                },
                path_exact: rule.file.as_ref().map(|file| {
                    if rule.path.is_empty() {
                        file.clone()
                    } else {
                        format!("{}/{}", rule.path, file)
                    }
                }),
                extensions: rule
                    .ext
                    .iter()
                    .flat_map(|ext| ext.iter().map(ToOwned::to_owned))
                    .collect(),
                path_suffix: None,
                path_exclude_prefixes: rule.exclude.clone(),
                case_sensitive: false,
            };
            let root = self.lower_root(&rule.root);
            files.push(FileRule {
                name,
                matcher,
                parser,
                resolution,
                strict: rule.strict.unwrap_or(false),
                load_warnings: rule
                    .load_warnings
                    .iter()
                    .map(|warning| crate::ir::LoadWarning {
                        key: self.strings.intern_folded(&warning.key),
                        target: self.lower_expr_text(&FieldContext::closed(), &warning.target),
                        unless: warning
                            .unless
                            .as_deref()
                            .map(|raw| self.lower_expr_text(&FieldContext::closed(), raw)),
                        condition: warning.condition,
                        message: self.strings.intern_verbatim(&warning.message),
                    })
                    .collect(),
                root,
            });
        }
        let strings = &self.strings;
        files.sort_by(|left, right| strings.resolve(left.name).cmp(strings.resolve(right.name)));
        self.files = files;
    }

    fn lower_root(&mut self, root: &Option<RootSpec>) -> RootRule {
        match root {
            Some(RootSpec::Schema(name)) => {
                let reference = SchemaRef {
                    name: name.clone(),
                    args: Vec::new(),
                };
                match self.ensure_instance(&FieldContext::closed(), &reference) {
                    Some(schema) => RootRule::Schema(schema),
                    None => RootRule::Opaque,
                }
            }
            Some(RootSpec::Instance(field)) => {
                let context = FieldContext::closed();
                let body = field
                    .body
                    .as_deref()
                    .and_then(|body| self.ensure_body(&context, body, None));
                let def = field.def.as_ref().and_then(|def| self.lower_def(def));
                let scope = self.scope_effect(field.scope.as_ref());
                RootRule::Instance { def, body, scope }
            }
            None => RootRule::Opaque,
        }
    }
}
