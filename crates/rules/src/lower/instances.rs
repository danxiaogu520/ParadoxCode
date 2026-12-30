//! Instantiate parameterized schemas and drain pending body jobs.

use super::{At, FieldContext, Job, Lowering, card};
use crate::compile::{SchemaRef, parse_schema_ref};
use crate::ir::{Schema, SchemaId, Symbol};
use crate::source::SchemaSpec;
use rustc_hash::FxHashMap;

impl<'a> Lowering<'a> {
    // ---- instances -------------------------------------------------------

    pub(super) fn drain_jobs(&mut self) {
        while let Some(job) = self.jobs.pop_front() {
            self.lower_instance(&job);
        }
    }

    /// Monomorphises one schema reference, queueing the instance when new.
    pub(super) fn ensure_instance(
        &mut self,
        context: &FieldContext<'_>,
        reference: &SchemaRef,
    ) -> Option<SchemaId> {
        if reference.name == "self" {
            return None;
        }
        let base = self.strings.intern_folded(&reference.name);
        let source = self.schema_defs.get(&base)?.clone();
        let mut arguments = Vec::with_capacity(source.formals.len());
        for index in 0..source.formals.len() {
            let actual = reference
                .args
                .get(index)
                .and_then(|actual| self.resolve_actual(context, actual));
            arguments.push(actual);
        }
        Some(self.instance(base, arguments))
    }

    /// The schema one `body` string names, resolving `"self"` to `current`.
    pub(super) fn ensure_body(
        &mut self,
        context: &FieldContext<'_>,
        body: &str,
        current: Option<SchemaId>,
    ) -> Option<SchemaId> {
        match parse_schema_ref(body) {
            Ok(reference) if reference.name == "self" => current,
            Ok(reference) => self.ensure_instance(context, &reference),
            Err(_) => None,
        }
    }

    pub(super) fn instance(&mut self, base: Symbol, arguments: Vec<Option<Symbol>>) -> SchemaId {
        let key = (base, arguments.clone().into_boxed_slice());
        if let Some(existing) = self.instances.get(&key) {
            return *existing;
        }
        // `$unbound` is interned only when a source really left an argument
        // out, so its absence is a usable invariant on a valid corpus.
        let unbound = arguments
            .iter()
            .any(Option::is_none)
            .then(|| self.strings.intern_verbatim("$unbound"));
        let id = SchemaId(u32::try_from(self.schemas.len()).expect("schema overflow"));
        let rendered = match unbound {
            Some(symbol) => arguments
                .iter()
                .map(|argument| argument.unwrap_or(symbol))
                .collect(),
            None => arguments
                .iter()
                .map(|argument| argument.expect("a bound argument"))
                .collect(),
        };
        self.schemas.push(Schema {
            name: base,
            arguments: rendered,
            ..Schema::default()
        });
        self.instances.insert(key, id);
        let source = self.schema_defs.get(&base).cloned();
        let (formals, at) = match source {
            Some(source) => (source.formals, source.at),
            None => (
                Vec::new(),
                At {
                    file: self.game_id,
                    pointer: String::new(),
                },
            ),
        };
        let formals = formals.into_iter().zip(arguments).collect();
        self.jobs.push_back(Job {
            schema: id,
            base,
            formals,
            at,
        });
        id
    }

    fn lower_instance(&mut self, job: &Job) {
        let Some(source) = self.schema_defs.get(&job.base).cloned() else {
            return;
        };
        let context = FieldContext {
            formals: &job.formals,
        };
        let at = job.at.clone();
        let (exact, patterns, items, forms) = match source.spec {
            SchemaSpec::Block(block) => {
                let exact = self.lower_exact_fields(&context, job.schema, block, &at);
                let mut patterns = Vec::new();
                for (index, spec) in block.patterns.iter().enumerate() {
                    let field =
                        self.lower_pattern(&context, spec, &at.child("patterns").index(index));
                    patterns.push(field);
                }
                let items = block
                    .items
                    .as_deref()
                    .map(|items| self.lower_expr_text(&context, items));
                let forms = block
                    .forms
                    .iter()
                    .map(|form| {
                        let mut counts = Vec::new();
                        for (name, bounds) in &form.fields {
                            let symbol = self.strings.intern_folded(name);
                            if let Some(ids) = exact.get(&symbol) {
                                counts.push((Box::<[_]>::from(ids.as_slice()), card(bounds)));
                            }
                        }
                        for (index, bounds) in &form.patterns {
                            if let Some(id) = index
                                .parse::<usize>()
                                .ok()
                                .and_then(|index| patterns.get(index))
                            {
                                counts.push((Box::new([*id]), card(bounds)));
                            }
                        }
                        let values = form
                            .values
                            .iter()
                            .map(|(key, expected)| {
                                let name = self.strings.intern_folded(key);
                                crate::ir::FormValue {
                                    field: exact[&name][0],
                                    expected: self.strings.intern_verbatim(expected),
                                }
                            })
                            .collect();
                        crate::ir::BlockForm {
                            values,
                            counts: counts.into_boxed_slice(),
                        }
                    })
                    .collect::<Vec<_>>();
                (exact, patterns, items, forms)
            }
            SchemaSpec::List { list } => {
                let items = self.lower_expr_text(&context, list);
                (FxHashMap::default(), Vec::new(), Some(items), Vec::new())
            }
        };
        let reader = match source.spec {
            SchemaSpec::Block(block) => block.reader.as_ref().and_then(|reader| {
                reader
                    .bind(
                        |_, key| {
                            let name = self.strings.intern_folded(key);
                            exact
                                .get(&name)
                                .and_then(|ids| ids.first())
                                .copied()
                                .ok_or(())
                        },
                        |_, index| patterns.get(index).copied().ok_or(()),
                    )
                    .ok()
                    .map(Box::new)
            }),
            SchemaSpec::List { .. } => None,
        };
        let unmatched_key_docs = match source.spec {
            SchemaSpec::Block(block) => block
                .unmatched_key_docs
                .iter()
                .map(|(key, text)| {
                    (
                        self.strings.intern_verbatim(key),
                        self.strings.intern_verbatim(text),
                    )
                })
                .collect(),
            SchemaSpec::List { .. } => Box::default(),
        };
        let schema = &mut self.schemas[job.schema.index()];
        schema.unmatched_key_docs = unmatched_key_docs;
        schema.reader = reader;
        schema.exact = exact;
        schema.patterns = patterns.into_boxed_slice();
        schema.items = items;
        schema.forms = forms.into_boxed_slice();
        schema.open = matches!(source.spec, SchemaSpec::Block(block) if block.open);
    }
}
