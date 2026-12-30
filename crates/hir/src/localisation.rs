//! The localisation inline vocabulary is a set of scalar dictionaries in the compiled IR.
//! Command values list accepted receivers. Scope values name the resulting receiver.
//! A runtime target can be supplied by the caller, so unknown links retain an unknown type.

use parser::localisation_text::{Fragment, Kind, Part, fragments};
use rules::ir::{FieldId, FieldValue, Matcher, RulesIr, SchemaId, Shape};

use crate::{HirReference, HirReferenceOrigin};

/// A named text command or scope in the selected rules package.
#[derive(Clone, Copy)]
pub struct Entry<'a> {
    /// Canonical completion spelling.
    pub name: &'a str,
    /// Human-readable explanation from the rule.
    pub doc: Option<&'a str>,
    ir: &'a RulesIr,
    id: FieldId,
}

impl<'a> Entry<'a> {
    /// Literal values in a dictionary row.
    pub fn literals(self) -> impl Iterator<Item = &'a str> {
        let ids = match &self.ir.field(self.id).value {
            FieldValue::Scalar(id) => match self.ir.matcher(*id) {
                Matcher::Union(ids) => ids.as_ref(),
                _ => std::slice::from_ref(id),
            },
            _ => &[],
        };
        ids.iter().filter_map(move |id| match self.ir.matcher(*id) {
            Matcher::Literal(name) => Some(self.ir.strings().resolve(*name)),
            _ => None,
        })
    }

    /// Accepted receivers of a command, or the result type of a link.
    pub fn scopes(self) -> impl Iterator<Item = &'a str> {
        self.literals()
    }

    /// Accepted input types of a scope selector. An omitted constraint leaves
    /// caller-dependent links available on any object.
    pub fn inputs(self) -> impl Iterator<Item = &'a str> {
        self.ir
            .field(self.id)
            .scope
            .iter()
            .flat_map(|effect| effect.scopes_in.iter())
            .map(move |id| self.ir.strings().resolve(*id))
    }

    /// Whether a scope selector is available on the current object.
    #[must_use]
    pub fn link_accepts(self, receiver: Option<&str>) -> bool {
        receiver.is_none_or(|kind| {
            self.inputs().next().is_none() || self.inputs().any(|input| input == kind)
        })
    }

    /// Unknown receivers are deliberately unconstrained.
    #[must_use]
    pub fn accepts(self, receiver: Option<&str>) -> bool {
        receiver.is_none_or(|kind| self.scopes().any(|scope| scope == "any" || scope == kind))
    }
}

/// Exact, case-insensitive lookup with source spellings preserved.
#[derive(Clone, Copy)]
pub struct Dictionary<'a> {
    ir: &'a RulesIr,
    schema: Option<SchemaId>,
}

impl<'a> Dictionary<'a> {
    fn entry(self, id: FieldId) -> Option<Entry<'a>> {
        let field = self.ir.field(id);
        let Matcher::Literal(name) = self.ir.matcher(field.key) else {
            return None;
        };
        Some(Entry {
            name: self.ir.strings().resolve(*name),
            doc: field.doc.map(|doc| self.ir.strings().resolve(doc)),
            ir: self.ir,
            id,
        })
    }

    /// Looks up a command or link by source spelling.
    #[must_use]
    pub fn get(self, name: &str) -> Option<Entry<'a>> {
        self.entry(
            self.ir
                .lookup_exact(self.schema?, name, Shape::Scalar)
                .next()?,
        )
    }

    /// Enumerates the declared vocabulary for completion.
    pub fn entries(self) -> impl Iterator<Item = Entry<'a>> {
        self.schema
            .into_iter()
            .flat_map(move |s| self.ir.fields(s))
            .filter_map(move |id| self.entry(id))
    }
}

/// One vocabulary shared by indexing, highlighting, completion and validation.
#[derive(Clone, Copy)]
pub struct Vocabulary<'a> {
    /// Terminal built-in text commands.
    pub commands: Dictionary<'a>,
    /// Symbol kinds supplying `Get<translated name>Name` commands.
    pub name_commands: Dictionary<'a>,
    /// Scope selectors.
    pub scopes: Dictionary<'a>,
}

impl<'a> Vocabulary<'a> {
    /// Select the inline dictionaries embedded with the localisation parser.
    #[must_use]
    pub fn new(ir: &'a RulesIr) -> Self {
        let dictionary = |name| Dictionary {
            ir,
            schema: ir.schema_by_name(name),
        };
        Self {
            commands: dictionary("localisation_commands_body"),
            name_commands: dictionary("localisation_name_commands"),
            scopes: dictionary("localisation_scopes"),
        }
    }

    /// Terminal property names are compared byte for byte in the game's text lookup.
    #[must_use]
    pub fn command(self, name: &str) -> Option<Entry<'a>> {
        self.commands.get(name).filter(|entry| entry.name == name)
    }

    /// English spellings to offer when no translation for a family is loaded.
    #[must_use]
    pub fn english_names(self, family: &str) -> Dictionary<'a> {
        let ir = self.name_commands.ir;
        Dictionary {
            ir,
            schema: ir.schema_by_name(&format!("localisation_english_{family}_names")),
        }
    }

    /// Classify a non-terminal segment whose following command may read a variable.
    #[must_use]
    pub fn link_kind(self, name: &str, next: &str) -> &'static str {
        if self.scopes.get(name).is_some() {
            "scope"
        } else if self
            .command(next)
            .is_some_and(|e| e.scopes().eq(["variable"]))
        {
            "variable"
        } else if !name.is_empty() && name.bytes().all(|b| b.is_ascii_digit()) {
            "province_id"
        } else if name.len() == 3
            && name
                .bytes()
                .all(|b| b.is_ascii_uppercase() || b.is_ascii_digit())
        {
            "country_tag"
        } else {
            "event_target"
        }
    }

    /// Infer a receiver only when the segment has a known result.
    #[must_use]
    pub fn receiver(self, name: &str, next: &str) -> Option<&'a str> {
        match self.link_kind(name, next) {
            "scope" => self
                .scopes
                .get(name)?
                .scopes()
                .find(|scope| *scope != "any"),
            "country_tag" => Some("country"),
            "province_id" => Some("province"),
            "variable" => Some("variable"),
            _ => None,
        }
    }
}

pub(crate) fn collect_references(
    parsed: &parser::ParsedFile,
    ir: &RulesIr,
    out: &mut Vec<HirReference>,
) {
    let words = Vocabulary::new(ir);
    for entry in parsed.root().children() {
        for fragment in fragments(parsed, entry).filter(|f| f.closed && !f.body.text.is_empty()) {
            collect_fragment(words, fragment, out);
        }
    }
}

fn collect_fragment(words: Vocabulary<'_>, fragment: Fragment<'_>, out: &mut Vec<HirReference>) {
    let mut push = |kind: &str, part: Part<'_>| {
        if !part.text.is_empty() {
            out.push(HirReference {
                dispatch: None,
                kind: vfs::intern_shard_string(kind),
                name: part.text.to_owned(),
                range: part.range,
                origin: if kind == "localisation" {
                    HirReferenceOrigin::OptionalLocalisation
                } else {
                    HirReferenceOrigin::Semantic
                },
                subtype: None,
            });
        }
    };
    match fragment.kind {
        Kind::Parameter => push("localisation", fragment.body),
        Kind::Flag => push("country_tag", fragment.body),
        Kind::Colour => {}
        Kind::Dynamic => {
            let mut parts = fragment.parts().peekable();
            let mut previous = None;
            while let Some(part) = parts.next() {
                if let Some(next) = parts.peek() {
                    let kind = words.link_kind(part.text, next.text);
                    if kind != "scope" {
                        push(kind, part);
                    }
                    previous = Some(part.text);
                } else if words.scopes.get(part.text).is_none() {
                    let receiver = previous.and_then(|name| words.receiver(name, part.text));
                    // A native command on another object does not shadow a script here.
                    if !words
                        .command(part.text)
                        .is_some_and(|cmd| cmd.accepts(receiver))
                    {
                        push("defined_text", part);
                    }
                }
            }
        }
    }
}
