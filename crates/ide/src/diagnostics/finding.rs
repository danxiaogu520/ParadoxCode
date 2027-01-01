//! Facts are scoped to one snapshot's rule arena. They contain source data
//! and ids, never a pointer into a document or a language-specific message.
use crate::types::{Diagnostic, DiagnosticCode};
use hir::analysis::AnalysisLimit;
use rules::ir::{MatcherId, SchemaId, Shape, Symbol};
use rules::query::QueryState;

pub(crate) type Finding = Diagnostic<Reason>;

impl Finding {
    /// Use the registry default unless the rule or reader supplies its own level.
    pub(crate) fn at(code: DiagnosticCode, range: text::TextRange, reason: Reason) -> Self {
        Self::new(code, code.severity(), range, reason)
    }
}

// The closed-file cache charges all nested buffers, including secondary notes.
// Keeping the accounting next to the variants makes new payloads opt in explicitly.
trait Payload {
    fn extra_bytes(&self) -> usize;
}
impl Payload for String {
    fn extra_bytes(&self) -> usize {
        self.len()
    }
}
impl<T: Payload> Payload for Option<T> {
    fn extra_bytes(&self) -> usize {
        self.as_ref().map_or(0, Payload::extra_bytes)
    }
}
impl<T: Payload> Payload for Vec<T> {
    fn extra_bytes(&self) -> usize {
        std::mem::size_of_val(self.as_slice())
            + self.iter().map(Payload::extra_bytes).sum::<usize>()
    }
}

macro_rules! inline {
    ($($t:ty),+) => { $(impl Payload for $t {
        fn extra_bytes(&self) -> usize { 0 }
    })+ };
}
inline!(
    bool,
    u32,
    AnalysisLimit,
    MatcherId,
    SchemaId,
    Symbol,
    QueryState,
    Shape,
    LuaIssue,
    crate::template::parse::TemplateParseLimit
);

impl Payload for parser::SyntaxError {
    fn extra_bytes(&self) -> usize {
        self.payload_bytes()
    }
}

macro_rules! reasons {
    ($($name:ident $( { $($field:ident: $ty:ty),+ } )?),+ $(,)?) => {
        #[derive(Clone, Debug, Eq, PartialEq, Hash)]
        pub(crate) enum Reason {
            $($name $( { $($field: $ty),+ } )?,)+
        }

        impl Reason {
            pub(super) fn payload_bytes(&self) -> usize {
                match self {
                    $(Self::$name $( { $($field),+ } )? => 0 $( $(+ $field.extra_bytes())+ )?,)+
                }
            }
        }
    }
}

#[derive(Clone, Copy, Debug, Eq, PartialEq, Hash)]
pub(crate) enum LuaIssue {
    ExpectedTable,
    NotTable,
    IntegerRange,
    Fraction,
    NumberRange,
    Rounding,
    Number,
    Date,
    String,
}

reasons! {
    Syntax { error: parser::SyntaxError },
    Limits { limits: Vec<AnalysisLimit> },
    ExpansionDepth,
    ParseLimit { limit: crate::template::parse::TemplateParseLimit },
    Selector { selector: Symbol, state: QueryState },
    NoOverload,
    Shape { key: String, shape: Option<Shape> },
    Branch { key: String },
    Matchers { ids: Vec<MatcherId> },
    UnknownKey { key: String, context: Option<String>, block: bool, expected: Option<MatcherId> },
    Misplaced { key: String, current: String, other: String, schema: SchemaId },
    Callback { spelling: String },
    Deprecated { key: String },
    Operand { key: String, value: String, actual: Vec<String> },
    Asset { category: String, path: String },
    Scalar { key: String, value: String, suggestion: Option<String> },
    Form { schema: SchemaId },
    Excess { name: String, max: u32 },
    Required { matcher: MatcherId, min: u32 },
    Effective { key: MatcherId, value: String, first: bool },
    MissingOperator { key: String },
    Unkeyed { value: String },
    Assignment,
    Item { value: String, overflow: bool },
    Reference { kind: String, name: String, suggestion: Option<String> },
    Localisation { name: String, suggestion: Option<String> },
    NumericId { kind: String, name: String, max: u32 },
    Conflict { kind: String, name: String, first: bool },
    Earlier { name: String },
    Rule { id: Symbol },
    Encoding,
    Modifier { name: String, class: String, keys: Vec<String>, application: String },
    EmptyContract { name: String, root_conflict: bool },
    Contract { name: String, expected: Vec<String>, ambient: String },
    Recursion { name: String },
    NestedConditional,
    UnknownParameter { parameter: String, name: String, known: Vec<String> },
    QuotedParameter { parameter: String, name: String },
    ScalarParameter { parameter: String, name: String },
    Argument { value: String, parameter: String, name: String, schema: Option<SchemaId>, rendered: Option<String> },
    RepeatedParameter { parameter: String },
    MissingCall { name: String, callee: String, missing: Vec<String> },
    MissingParameters { name: String, missing: Vec<String>, conditional: bool, scalar: bool },
    TemplateOrigin { name: String, parameter: Option<String> },
    ExpandedAt { name: String },
    Forwarded { caller: String, callee: String },
    ScopeOrigin { name: String },
    UnclosedExpression,
    EmptyLink,
    CommandBeforeEnd { command: String },
    ExpectedCommand { scope: String },
    LocalisationScope { name: String, expected: Vec<String>, actual: String },
    UnknownCommand { name: String, suggestion: Option<String>, translated: bool, choices: Option<Vec<String>> },
    LuaKey { path: String, spelling: Option<String> },
    LuaValue { path: String, issue: LuaIssue },
    InsertEquals { key: String },
    Replace { text: String },
    ChangeCase { text: String },
    Suggest { text: String },
    CloseExpression,
    CloseBlock,
    BadDirective { directive: String },
    UnusedDirective { selector: String },
    RemoveDirective,
    AddLimit,
    AddLocalisation { key: String },
    RemoveDuplicate { name: String },
    OtherOccurrence { name: String },
    RemoveIf,
    WrapOwner,
    Constraint { template: Option<String>, explanation: hir::checking::Explanation },
    Mission { issue: game::mission::Issue },
    Read { summary: crate::reader::ReadSummary },
}

impl Reason {
    pub(crate) fn limits(coverage: &hir::analysis::AnalysisCoverage) -> Self {
        Self::Limits {
            limits: coverage.limits.iter().copied().collect(),
        }
    }
}

impl Payload for hir::checking::Explanation {
    fn extra_bytes(&self) -> usize {
        self.payload_bytes()
    }
}
impl Payload for game::mission::Issue {
    fn extra_bytes(&self) -> usize {
        self.payload_bytes()
    }
}
impl Payload for crate::reader::ReadSummary {
    fn extra_bytes(&self) -> usize {
        self.payload_bytes()
    }
}
