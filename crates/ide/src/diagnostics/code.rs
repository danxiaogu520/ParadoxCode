//! One registry for public ids, documentation and default severities.
use crate::Severity;

macro_rules! codes {
    ($($variant:ident => $id:literal, $level:ident;)*) => {
        /// Public categories. A code is independent of the language used to describe it.
        #[derive(Clone, Copy, Debug, Eq, Hash, Ord, PartialEq, PartialOrd)]
        pub enum DiagnosticCode { $($variant,)* }

        impl DiagnosticCode {
            /// Stable order used by the diagnostic reference.
            pub const ALL: &'static [Self] = &[$(Self::$variant,)*];

            #[must_use]
            pub const fn as_str(self) -> &'static str {
                match self { $(Self::$variant => $id,)* }
            }

            #[must_use]
            pub fn parse_name(name: &str) -> Option<Self> {
                match name { $($id => Some(Self::$variant),)* _ => None }
            }

            #[must_use]
            pub const fn severity(self) -> Severity {
                match self { $(Self::$variant => Severity::$level,)* }
            }
        }
    };
}

codes! {
    UnexpectedToken => "syntax.unexpected-token", Error;
    MissingValue => "syntax.missing-value", Error;
    UnclosedString => "syntax.unclosed-string", Error;
    UnclosedBlock => "syntax.unclosed-block", Error;
    UnclosedParameter => "syntax.unclosed-parameter", Error;
    MissingAssignment => "syntax.missing-assignment", Error;
    TokenLimit => "value.token-too-long", Warning;
    InvalidOperator => "syntax.invalid-operator", Error;
    UnknownKey => "schema.unknown-field", Error;
    UnexpectedItem => "schema.unexpected-item", Error;
    InvalidShape => "schema.invalid-shape", Error;
    MissingRequiredField => "schema.missing-required-field", Error;
    DuplicateField => "schema.duplicate-field", Error;
    InvalidCombination => "schema.invalid-combination", Error;
    InvalidSelector => "schema.invalid-selector", Error;
    DeprecatedField => "schema.deprecated-field", Warning;
    InvalidBoolean => "value.invalid-boolean", Error;
    InvalidNumber => "value.invalid-number", Error;
    OutOfRange => "value.out-of-range", Error;
    InvalidEnum => "value.invalid-enum", Error;
    InvalidDate => "value.invalid-date", Error;
    InvalidValue => "value.invalid", Error;
    ReaderWarning => "value.reader-warning", Warning;
    UnresolvedReference => "reference.unresolved", Error;
    LoadTimeReference => "reference.load-time", Warning;
    AmbiguousDefinition => "definition.ambiguous", Warning;
    InvalidContext => "scope.invalid-context", Error;
    InvalidOperand => "scope.invalid-operand", Error;
    UnknownTarget => "scope.unknown-target", Error;
    ConditionalScope => "scope.possible-mismatch", Information;
    EmptyScopeContract => "scope.empty-contract", Error;
    ModifierScopeMismatch => "scope.modifier-mismatch", Information;
    InvalidArgument => "template.invalid-argument", Error;
    UnknownArgument => "template.unknown-argument", Error;
    MissingArgument => "template.missing-argument", Error;
    DuplicateArgument => "template.duplicate-argument", Warning;
    NestedConditional => "template.nested-conditional", Error;
    DynamicDefinitionCycle => "template.recursive-call", Information;
    LogicalContainer => "flow.logical-container", Warning;
    ConstantCondition => "flow.constant-condition", Warning;
    MissingLimit => "flow.missing-limit", Warning;
    EmptyBlock => "flow.empty-block", Warning;
    OrphanElse => "flow.orphan-else", Error;
    MissingPrerequisite => "eu4.mission.missing-prerequisite", Error;
    DependencyCycle => "eu4.mission.dependency-cycle", Error;
    IllegalPlacement => "eu4.mission.illegal-placement", Warning;
    InvalidPosition => "eu4.mission.invalid-position", Warning;
    UnknownTexturePath => "asset.missing-file", Error;
    UnknownLocalisationKey => "localisation.missing-key", Warning;
    InvalidLocalisationEntry => "localisation.invalid-entry", Error;
    UnclosedLocalisationString => "localisation.unclosed-string", Error;
    MalformedLocalisationExpression => "localisation.malformed-expression", Warning;
    UnknownLocalisationCommand => "localisation.unknown-command", Warning;
    LocalisationScopeMismatch => "localisation.scope-mismatch", Warning;
    LocalisationMixedEncoding => "encoding.mixed", Error;
    LocalisationUnencodableCodePoint => "encoding.unencodable", Warning;
    UnsupportedScriptEncoding => "encoding.unsupported-script", Warning;
    AnalysisIncomplete => "analysis.incomplete", Information;
    Truncated => "analysis.truncated", Information;
    InvalidSuppression => "suppression.invalid", Warning;
    UnusedSuppression => "suppression.unused", Hint;
}

impl DiagnosticCode {
    /// Scope proofs depend on the enclosing scope path. Value and reader
    /// failures on the same token remain independent.
    pub(crate) const fn depends_on_scope(self) -> bool {
        matches!(
            self,
            Self::InvalidContext | Self::InvalidOperand | Self::ConditionalScope
        )
    }

    /// Match a whole id, a domain or a nested domain. Only a final .* is special.
    #[must_use]
    pub fn matches(self, selector: &str) -> bool {
        selector == self.as_str()
            || selector
                .strip_suffix('*')
                .is_some_and(|prefix| prefix.ends_with('.') && self.as_str().starts_with(prefix))
    }

    #[must_use]
    pub fn valid_selector(selector: &str) -> bool {
        Self::parse_name(selector).is_some()
            || (selector.ends_with(".*") && Self::ALL.iter().any(|id| id.matches(selector)))
    }
}

#[cfg(test)]
mod tests {
    use super::DiagnosticCode as Code;

    #[test]
    fn ids_round_trip_and_match_on_segment_boundaries() {
        for &code in Code::ALL {
            assert_eq!(Code::parse_name(code.as_str()), Some(code));
            assert!(code.as_str().split('.').all(|part| {
                !part.is_empty()
                    && part
                        .bytes()
                        .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'-')
            }));
        }
        assert!(Code::IllegalPlacement.matches("eu4.*"));
        assert!(Code::IllegalPlacement.matches("eu4.mission.*"));
        for invalid in ["", "*", "eu4.miss*", "unknown.*", "scope.", "WrongScope"] {
            assert!(!Code::valid_selector(invalid));
        }
    }
}
