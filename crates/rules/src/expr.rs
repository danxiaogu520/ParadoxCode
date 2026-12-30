//! The type-expression mini-syntax (see `crates/rules/LANGUAGE.md`).
//!
//! Type expressions are spelled as short strings in rule sources —
//! `'yes'`, `int[1..10]`, `ref<event.country>`, `'monthly_{ref<governor>}'`,
//! `a | b` — and appear wherever a key or value type is expected. This module
//! owns the grammar and the parser; it is deliberately independent of the
//! source model so parse errors can be reported with the caller's provenance
//! (source file + JSON pointer + the expression-internal column below).
//!
//! Lexical rules:
//!
//! - Identifiers are `[A-Za-z_][A-Za-z0-9_]*`; `impl` is reserved as the
//!   trait-argument introducer.
//! - Numbers (range bounds) are `-?[0-9]+(\.[0-9]+)?`, without exponents.
//! - Whitespace outside literals is insignificant between tokens and at the
//!   ends of the expression.
//! - Inside `'...'` literals the backslash escapes `\'`, `\{`, `\}`, `\\`;
//!   `{` opens a hole holding a nested expression; every other character,
//!   including `}`, is literal text. A literal without holes is a constant,
//!   a literal with holes is a template.

use std::fmt;

/// A parsed type expression: the `|`-separated alternatives of `expr` in the
/// grammar, tried in written order at match time.
#[derive(Clone, Debug, PartialEq)]
pub struct Expr {
    pub alternatives: Vec<Primary>,
}

impl Expr {
    pub(crate) fn expand_aliases<E>(
        self,
        resolve: &mut impl FnMut(&str) -> Result<Self, E>,
    ) -> Result<Self, E> {
        let mut alternatives = Vec::with_capacity(self.alternatives.len());
        for primary in self.alternatives {
            match primary {
                Primary::Alias(name) => alternatives.extend(resolve(&name)?.alternatives),
                Primary::Literal(parts) => {
                    let parts = parts
                        .into_iter()
                        .map(|part| match part {
                            LiteralPart::Hole(hole) => {
                                hole.expand_aliases(resolve).map(LiteralPart::Hole)
                            }
                            part => Ok(part),
                        })
                        .collect::<Result<_, _>>()?;
                    alternatives.push(Primary::Literal(parts));
                }
                primary => alternatives.push(primary),
            }
        }
        Ok(Self { alternatives })
    }
}

/// One alternative of an [`Expr`]: one `prim [range]`, `ctor<arg>`, `path`,
/// literal, or bare parameter.
#[derive(Clone, Debug, PartialEq)]
pub enum Primary {
    /// `scalar`, `int[1..]`, `float`, `bool`, `date`, `loc`, `link`.
    Scalar {
        kind: ScalarKind,
        range: Option<Range>,
    },
    /// `ref<event>`, `ref<event.country>`, `ref<event.$S>`.
    Ref(Argument),
    /// `def<country_flag>`: defines a symbol at this position.
    Def(Argument),
    /// `enum<country_tags>`: one member of a named enum.
    Enum(Argument),
    /// `scope<country>`: a scope expression.
    Scope(Argument),
    /// `alias<country>`: a named expression to expand before semantic checks.
    Alias(String),
    /// `path` or `path<gfx>`: a file-path scalar, optionally a path category.
    Path { category: Option<String> },
    /// `'yes'` (constant) or `'monthly_{ref<power>}'` (template).
    Literal(Vec<LiteralPart>),
    /// A schema-field key or value projection.
    Query(FieldQuery),
    /// `$S`: a formal parameter of the enclosing parameterized schema.
    Param(Param),
}

/// A projection of the declared fields of one schema.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct FieldQuery {
    /// Explicit, non-parameterized source schema name.
    pub schema: String,
    /// Key matcher or scalar value matcher of each selected field.
    pub projection: QueryProjection,
    /// Optional field selection; required for `valuesof`.
    pub selector: Option<QuerySelector>,
    /// Retain declarations accepting this entry scope.
    pub scope_accepts: Option<String>,
    /// Match the authored spelling of exact schema keys.
    pub exact_case: bool,
    /// Retain declarations accepting this script shape.
    pub shape: Option<QueryShape>,
    /// Retain declarations with any listed numeric or boolean value branch.
    pub value_kind_any: Vec<QueryValueKind>,
    /// Retain declarations advertising this capability.
    pub capability: Option<String>,
    /// Require a scalar call with no supplied arguments.
    pub call_args_none: bool,
}

/// Which part of each matching field is projected.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum QueryProjection {
    Keys,
    Values,
}

/// A fixed field name or the scalar value of an enclosing sibling field.
#[derive(Clone, Debug, Eq, PartialEq)]
pub enum QuerySelector {
    Literal(String),
    Sibling(String),
}

/// The script shape accepted by a queried field.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum QueryShape {
    Scalar,
    Block,
}

/// The supported scalar kinds for a query's value-kind filter.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum QueryValueKind {
    Int,
    Float,
    Bool,
}

/// The scalar spellings accepted by `prim` in the grammar.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum ScalarKind {
    /// `scalar`: any scalar.
    Scalar,
    /// `int`: an integer, optionally range-bounded.
    Int,
    /// `float`: a floating-point number, optionally range-bounded.
    Float,
    /// `decimal`: optional minus, decimal digits and an optional fractional part.
    Decimal,
    /// `bool`: `yes` / `no`.
    Bool,
    /// `date`: a campaign date.
    Date,
    /// `loc`: a localisation key.
    Loc,
    /// `link`: any scope link, register, or prefixed link (keys only).
    Link,
}

impl ScalarKind {
    fn from_keyword(keyword: &str) -> Option<Self> {
        Some(match keyword {
            "scalar" => Self::Scalar,
            "int" => Self::Int,
            "float" => Self::Float,
            "decimal" => Self::Decimal,
            "bool" => Self::Bool,
            "date" => Self::Date,
            "loc" => Self::Loc,
            "link" => Self::Link,
            _ => return None,
        })
    }
}

/// An inclusive numeric range `[min..max]`; either bound may be omitted.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Range {
    pub min: Option<Number>,
    pub max: Option<Number>,
}

/// A range bound. Stored as `f64`; integer ranges additionally require
/// whole-number bounds (checked by the parser).
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Number(pub f64);

impl Number {
    #[must_use]
    pub fn is_integral(self) -> bool {
        self.0.fract() == 0.0
    }
}

/// The `<...>` argument of `ref` / `def` / `enum` / `scope`.
#[derive(Clone, Debug, PartialEq)]
pub enum Argument {
    /// `event`, `event.country`, `event.$S`: a dotted path of names and parameters.
    Path(Vec<Segment>),
    /// `estate strip_prefix estate_`: a path whose member name loses an affix
    /// before it is substituted (the legacy template `strip_prefix`).
    Stripped {
        /// The dotted path.
        segments: Vec<Segment>,
        /// Affix removed from the resolved member name.
        strip_prefix: String,
    },
}

impl Argument {
    /// The dotted path, for both path-carrying forms.
    #[must_use]
    pub fn segments(&self) -> Option<&[Segment]> {
        match self {
            Self::Path(segments) | Self::Stripped { segments, .. } => Some(segments),
        }
    }
}

/// One dot-separated segment of an [`Argument::Path`].
#[derive(Clone, Debug, PartialEq)]
pub enum Segment {
    Name(String),
    Param(Param),
}

/// `$name`: a formal parameter of the enclosing parameterized schema.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct Param {
    pub name: String,
}

/// One piece of a literal: literal text or a `{expr}` hole.
#[derive(Clone, Debug, PartialEq)]
pub enum LiteralPart {
    Text(String),
    Hole(Expr),
}

/// A parse failure with the byte offset and the 1-based character column of
/// the offending position inside the expression string.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct ParseError {
    /// Byte offset into the expression string.
    pub offset: usize,
    /// 1-based character column of `offset`.
    pub column: usize,
    /// Human-readable description of the problem.
    pub message: String,
}

impl fmt::Display for ParseError {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(formatter, "{} (at column {})", self.message, self.column)
    }
}

impl std::error::Error for ParseError {}

/// Parses one type expression.
///
/// # Errors
///
/// Returns a [`ParseError`] carrying the expression-internal column of the
/// first offending character.
pub fn parse(source: &str) -> Result<Expr, ParseError> {
    let mut cursor = Cursor::new(source);
    let expression = cursor.parse_expr()?;
    cursor.skip_whitespace();
    if let Some(rest) = cursor.peek() {
        return Err(cursor.error(
            cursor.position,
            format!("unexpected trailing input starting at `{rest}`"),
        ));
    }
    Ok(expression)
}

/// Parses a bare template — literal text with `{expr}` holes and no enclosing
/// quotes — as used for scope-link keys such as `event_target:{ref<event_target>}`.
///
/// # Errors
///
/// Returns a [`ParseError`] like [`parse`].
pub fn parse_template(source: &str) -> Result<Vec<LiteralPart>, ParseError> {
    let mut cursor = Cursor::new(source);
    let parts = cursor.parse_literal_parts(false)?;
    cursor.skip_whitespace();
    if !cursor.is_at_end() {
        return Err(cursor.error(cursor.position, "unexpected trailing input"));
    }
    Ok(parts)
}

struct Cursor<'source> {
    source: &'source str,
    position: usize,
}

impl<'source> Cursor<'source> {
    fn new(source: &'source str) -> Self {
        Self {
            source,
            position: 0,
        }
    }

    fn is_at_end(&self) -> bool {
        self.position >= self.source.len()
    }

    fn peek(&self) -> Option<char> {
        self.source[self.position..].chars().next()
    }

    fn bump(&mut self) -> Option<char> {
        let next = self.peek()?;
        self.position += next.len_utf8();
        Some(next)
    }

    fn skip_whitespace(&mut self) {
        while self.peek().is_some_and(char::is_whitespace) {
            self.position += self.peek().map_or(0, char::len_utf8);
        }
    }

    fn error(&self, offset: usize, message: impl Into<String>) -> ParseError {
        ParseError {
            offset,
            column: self.source[..offset].chars().count() + 1,
            message: message.into(),
        }
    }

    fn expect(&mut self, expected: char) -> Result<(), ParseError> {
        self.skip_whitespace();
        match self.peek() {
            Some(found) if found == expected => {
                self.bump();
                Ok(())
            }
            Some(found) => Err(self.error(
                self.position,
                format!("expected `{expected}`, found `{found}`"),
            )),
            None => Err(self.error(
                self.position,
                format!("expected `{expected}`, found end of input"),
            )),
        }
    }

    fn read_ident(&mut self) -> Result<String, ParseError> {
        self.skip_whitespace();
        let start = self.position;
        match self.peek() {
            Some(first) if first.is_ascii_alphabetic() || first == '_' => {
                self.bump();
            }
            Some(found) => {
                return Err(self.error(start, format!("expected an identifier, found `{found}`")));
            }
            None => {
                return Err(self.error(start, "expected an identifier, found end of input"));
            }
        }
        while self
            .peek()
            .is_some_and(|next| next.is_ascii_alphanumeric() || next == '_')
        {
            self.bump();
        }
        Ok(self.source[start..self.position].to_owned())
    }

    fn parse_expr(&mut self) -> Result<Expr, ParseError> {
        let mut alternatives = vec![self.parse_primary()?];
        loop {
            self.skip_whitespace();
            if self.peek() != Some('|') {
                break;
            }
            self.bump();
            alternatives.push(self.parse_primary()?);
        }
        Ok(Expr { alternatives })
    }

    fn parse_primary(&mut self) -> Result<Primary, ParseError> {
        self.skip_whitespace();
        let start = self.position;
        match self.peek() {
            None => Err(self.error(start, "expected a type expression, found end of input")),
            Some('$') => Ok(Primary::Param(self.parse_param()?)),
            Some('\'') => Ok(Primary::Literal(self.parse_literal_parts(true)?)),
            Some(first) if first.is_ascii_alphabetic() || first == '_' => {
                let keyword = self.read_ident()?;
                if let Some(kind) = ScalarKind::from_keyword(&keyword) {
                    let range = self.parse_range(kind)?;
                    return Ok(Primary::Scalar { kind, range });
                }
                match keyword.as_str() {
                    "keysof" | "valuesof" => {
                        let projection = if keyword == "keysof" {
                            QueryProjection::Keys
                        } else {
                            QueryProjection::Values
                        };
                        self.parse_query(projection).map(Primary::Query)
                    }
                    "alias" => {
                        self.expect('<')?;
                        let name = self.read_ident()?;
                        self.expect('>')?;
                        Ok(Primary::Alias(name))
                    }
                    "path" => {
                        self.skip_whitespace();
                        let category = if self.peek() == Some('<') {
                            self.bump();
                            let name = self.read_ident()?;
                            self.expect('>')?;
                            Some(name)
                        } else {
                            None
                        };
                        Ok(Primary::Path { category })
                    }
                    "ref" | "def" | "enum" | "scope" => {
                        self.expect('<')?;
                        let argument = self.parse_argument()?;
                        self.expect('>')?;
                        Ok(match keyword.as_str() {
                            "ref" => Primary::Ref(argument),
                            "def" => Primary::Def(argument),
                            "enum" => Primary::Enum(argument),
                            "scope" => {
                                if !matches!(&argument, Argument::Path(path) if matches!(path.as_slice(), [_] | [Segment::Name(_), Segment::Name(_)]))
                                {
                                    return Err(self.error(
                                        start,
                                        "expected scope<type> or scope<type.operand_enum>",
                                    ));
                                }
                                Primary::Scope(argument)
                            }
                            _ => unreachable!("constructor checked above"),
                        })
                    }
                    "quoted" => Err(self.error(
                        start,
                        "`quoted<…>` was removed; script text is consumed only by Templates",
                    )),
                    _ => Err(self.error(start, format!("unknown type expression `{keyword}`"))),
                }
            }
            Some(found) => Err(self.error(
                start,
                format!("expected a type expression, found `{found}`"),
            )),
        }
    }

    fn parse_query(&mut self, projection: QueryProjection) -> Result<FieldQuery, ParseError> {
        self.expect('<')?;
        let mut query = FieldQuery {
            schema: self.read_ident()?,
            projection,
            selector: None,
            scope_accepts: None,
            exact_case: false,
            shape: None,
            value_kind_any: Vec::new(),
            capability: None,
            call_args_none: false,
        };
        let mut seen = std::collections::BTreeSet::new();
        loop {
            self.skip_whitespace();
            if self.peek() != Some(',') {
                break;
            }
            self.bump();
            self.skip_whitespace();
            let offset = self.position;
            let filter = self.read_ident()?;
            if !seen.insert(filter.clone()) {
                return Err(self.error(offset, format!("duplicate query filter `{filter}`")));
            }
            self.expect('=')?;
            match filter.as_str() {
                "key" => query.selector = Some(self.parse_query_selector()?),
                "scope_accepts" => query.scope_accepts = Some(self.read_ident()?),
                "shape" => {
                    let shape = self.read_ident()?;
                    query.shape = Some(match shape.as_str() {
                        "scalar" => QueryShape::Scalar,
                        "block" => QueryShape::Block,
                        _ => {
                            return Err(
                                self.error(offset, format!("unknown query shape `{shape}`"))
                            );
                        }
                    });
                }
                "value_kind_any" => {
                    self.expect('(')?;
                    loop {
                        let kind_offset = self.position;
                        let kind = self.read_ident()?;
                        query.value_kind_any.push(match kind.as_str() {
                            "int" => QueryValueKind::Int,
                            "float" => QueryValueKind::Float,
                            "bool" => QueryValueKind::Bool,
                            _ => {
                                return Err(self.error(
                                    kind_offset,
                                    format!("unknown query value kind `{kind}`"),
                                ));
                            }
                        });
                        self.skip_whitespace();
                        if self.peek() != Some('|') {
                            break;
                        }
                        self.bump();
                    }
                    self.expect(')')?;
                }
                "case" => {
                    if self.read_ident()? != "exact" {
                        return Err(self.error(offset, "`case` supports only `exact`"));
                    }
                    query.exact_case = true;
                }
                "call_args" => {
                    let arguments = self.read_ident()?;
                    if arguments != "none" {
                        return Err(self.error(offset, "`call_args` supports only `none`"));
                    }
                    query.call_args_none = true;
                }
                "capability" => query.capability = Some(self.read_ident()?),
                _ => return Err(self.error(offset, format!("unknown query filter `{filter}`"))),
            }
        }
        self.expect('>')?;
        if projection == QueryProjection::Values && query.selector.is_none() {
            return Err(self.error(self.position, "`valuesof` requires a `key` selector"));
        }
        if projection == QueryProjection::Values && query.shape == Some(QueryShape::Block) {
            return Err(self.error(
                self.position,
                "`valuesof` projects scalar values; `shape=block` is invalid",
            ));
        }
        if query.call_args_none && query.shape != Some(QueryShape::Scalar) {
            return Err(self.error(self.position, "`call_args=none` requires `shape=scalar`"));
        }
        Ok(query)
    }

    fn parse_query_selector(&mut self) -> Result<QuerySelector, ParseError> {
        self.skip_whitespace();
        let offset = self.position;
        if self.peek() == Some('\'') {
            let parts = self.parse_literal_parts(true)?;
            let mut literal = String::new();
            for part in parts {
                match part {
                    LiteralPart::Text(text) => literal.push_str(&text),
                    LiteralPart::Hole(_) => {
                        return Err(
                            self.error(offset, "a query key selector must be a constant literal")
                        );
                    }
                }
            }
            return Ok(QuerySelector::Literal(literal));
        }
        let name = self.read_ident()?;
        self.skip_whitespace();
        if name == "sibling" && self.peek() == Some('<') {
            self.bump();
            let sibling = self.read_ident()?;
            self.expect('>')?;
            Ok(QuerySelector::Sibling(sibling))
        } else {
            Ok(QuerySelector::Literal(name))
        }
    }

    fn parse_range(&mut self, kind: ScalarKind) -> Result<Option<Range>, ParseError> {
        self.skip_whitespace();
        if self.peek() != Some('[') {
            return Ok(None);
        }
        if !matches!(
            kind,
            ScalarKind::Int | ScalarKind::Float | ScalarKind::Decimal
        ) {
            return Err(self.error(
                self.position,
                "range bounds are only allowed on `int`, `float` and `decimal`",
            ));
        }
        let range_offset = self.position;
        self.bump();
        let min = self.parse_number()?;
        self.expect_dots()?;
        let max = self.parse_number()?;
        self.expect(']')?;
        if kind == ScalarKind::Int {
            for bound in [min, max] {
                if let Some((number, offset)) = bound
                    && !number.is_integral()
                {
                    return Err(self.error(offset, "integer range bounds must be whole numbers"));
                }
            }
        }
        if let (Some((lower, _)), Some((upper, _))) = (min, max)
            && lower.0 > upper.0
        {
            return Err(self.error(
                range_offset,
                format!(
                    "range lower bound {} exceeds upper bound {}",
                    lower.0, upper.0
                ),
            ));
        }
        Ok(Some(Range {
            min: min.map(|(number, _)| number),
            max: max.map(|(number, _)| number),
        }))
    }

    fn expect_dots(&mut self) -> Result<(), ParseError> {
        self.skip_whitespace();
        if self.peek() == Some('.') && self.source[self.position..].starts_with("..") {
            self.bump();
            self.bump();
            return Ok(());
        }
        Err(self.error(self.position, "expected `..`"))
    }

    /// Parses one optional range bound. A `.` only starts a fraction when a
    /// digit follows, so `int[1..10]` does not read `1.` as a broken decimal.
    fn parse_number(&mut self) -> Result<Option<(Number, usize)>, ParseError> {
        self.skip_whitespace();
        let start = self.position;
        if self.peek() == Some('-') {
            self.bump();
            if !self.peek().is_some_and(|next| next.is_ascii_digit()) {
                return Err(self.error(self.position, "expected digits after `-`"));
            }
        } else if !self.peek().is_some_and(|next| next.is_ascii_digit()) {
            return Ok(None);
        }
        while self.peek().is_some_and(|next| next.is_ascii_digit()) {
            self.bump();
        }
        if self.peek() == Some('.')
            && self.source[self.position + 1..]
                .chars()
                .next()
                .is_some_and(|next| next.is_ascii_digit())
        {
            self.bump();
            while self.peek().is_some_and(|next| next.is_ascii_digit()) {
                self.bump();
            }
        }
        let parsed = self.source[start..self.position]
            .parse::<f64>()
            .map_err(|_| self.error(start, "invalid number"))?;
        Ok(Some((Number(parsed), start)))
    }

    fn parse_argument(&mut self) -> Result<Argument, ParseError> {
        self.skip_whitespace();
        if self.peek() == Some('$') {
            // `arg = ... | param`: a bare parameter instantiates the argument.
            return Ok(Argument::Path(vec![Segment::Param(self.parse_param()?)]));
        }
        let first = self.read_ident()?;
        if first == "impl" {
            return Err(self.error(self.position, "trait references are not supported"));
        }
        let mut segments = vec![Segment::Name(first)];
        loop {
            self.skip_whitespace();
            if self.peek() != Some('.') {
                break;
            }
            self.bump();
            segments.push(self.parse_segment()?);
        }
        // `arg = name ["." name] | "impl" name | name "strip_prefix" name`
        self.skip_whitespace();
        if self
            .peek()
            .is_some_and(|found| found.is_ascii_alphabetic() || found == '_')
        {
            let marker = self.read_ident()?;
            if marker == "strip_prefix" {
                let strip_prefix = self.read_ident()?;
                return Ok(Argument::Stripped {
                    segments,
                    strip_prefix,
                });
            }
            return Err(self.error(
                self.position,
                format!("expected `strip_prefix`, found `{marker}`"),
            ));
        }
        Ok(Argument::Path(segments))
    }

    fn parse_segment(&mut self) -> Result<Segment, ParseError> {
        self.skip_whitespace();
        if self.peek() == Some('$') {
            Ok(Segment::Param(self.parse_param()?))
        } else {
            Ok(Segment::Name(self.read_ident()?))
        }
    }

    fn parse_param(&mut self) -> Result<Param, ParseError> {
        self.skip_whitespace();
        if self.peek() != Some('$') {
            return Err(self.error(self.position, "expected `$`"));
        }
        self.bump();
        let name = self.read_ident()?;
        self.skip_whitespace();
        if self.peek() == Some('.') {
            return Err(self.error(self.position, "parameter attributes are not supported"));
        }
        Ok(Param { name })
    }

    /// Parses the body of a `'...'` literal (`quoted`), or a bare template
    /// (link keys) when `quoted` is false.
    fn parse_literal_parts(&mut self, quoted: bool) -> Result<Vec<LiteralPart>, ParseError> {
        let opening = self.position;
        if quoted {
            self.expect('\'')?;
        }
        let mut parts: Vec<LiteralPart> = Vec::new();
        let mut text = String::new();
        loop {
            let Some(next) = self.peek() else {
                if quoted {
                    return Err(self.error(opening, "unterminated literal: missing closing `'`"));
                }
                break;
            };
            match next {
                '\'' if quoted => {
                    self.bump();
                    break;
                }
                '\\' => {
                    self.bump();
                    let Some(escaped) = self.bump() else {
                        return Err(self.error(self.position, "unterminated escape"));
                    };
                    match escaped {
                        '\'' | '{' | '}' | '\\' => text.push(escaped),
                        other => {
                            return Err(self.error(
                                self.position - other.len_utf8() - 1,
                                format!("invalid escape `\\{other}`"),
                            ));
                        }
                    }
                }
                '{' => {
                    self.bump();
                    if !text.is_empty() {
                        parts.push(LiteralPart::Text(std::mem::take(&mut text)));
                    }
                    let hole = self.parse_expr()?;
                    self.expect('}')?;
                    parts.push(LiteralPart::Hole(hole));
                }
                other => {
                    self.bump();
                    text.push(other);
                }
            }
        }
        if !text.is_empty() {
            parts.push(LiteralPart::Text(text));
        }
        Ok(parts)
    }
}

#[cfg(test)]
mod tests;
