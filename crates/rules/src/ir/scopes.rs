//! Scope identities, registers and links between scopes.

use super::{Interner, PatternPart, RulesIr, Symbol};

impl RulesIr {
    // Preserve declaration order even when the same initial occurs in
    // separate runs. A leading hole or empty prefix needs the full scan.
    pub(super) fn scope_link_ranges(&self) -> Option<Box<[std::ops::Range<usize>]>> {
        if self.scopes.links.is_empty() {
            return None;
        }
        let mut ranges = vec![0..0; 256];
        for (index, link) in self.scopes.links.iter().enumerate() {
            let PatternPart::Text(first) = link.pattern.first()? else {
                return None;
            };
            let byte = self.strings.resolve(*first).as_bytes().first()?;
            let range = &mut ranges[usize::from(byte.to_ascii_lowercase())];
            if range.end == 0 {
                range.start = index;
            }
            range.end = index + 1;
        }
        Some(ranges.into_boxed_slice())
    }

    /// Ordered superset of links whose pattern can start with this key.
    /// Callers still check the complete pattern and its permitted scopes.
    #[must_use]
    pub fn scope_link_candidates(&self, key: &str) -> &[LinkInfo] {
        let links = &self.scopes.links;
        if let Some(first) = key.as_bytes().first()
            && let Some(ranges) = self.prepared().and_then(|rules| rules.link_ranges.as_ref())
        {
            return &links[ranges[usize::from(first.to_ascii_lowercase())].clone()];
        }
        links
    }
}
use serde::{Deserialize, Serialize};

/// The scope model.
#[derive(Clone, Debug, Default, Serialize, Deserialize)]
pub struct ScopeModel {
    /// In key position, require one link or one unchained register.
    #[serde(default)]
    pub single_link_keys: bool,
    /// Scope type names; `any` is not listed.
    pub types: Box<[Symbol]>,
    /// Registers.
    pub registers: Box<[RegisterInfo]>,
    /// Links, including templates.
    pub links: Box<[LinkInfo]>,
    /// Compatibility overrides.
    pub compat: Box<[(Symbol, Symbol)]>,
}

impl ScopeModel {
    /// Resolves a declared register spelling or chain, returning a one-based depth.
    #[must_use]
    pub fn register(&self, strings: &Interner, name: &str) -> Option<(&RegisterInfo, usize)> {
        self.registers.iter().find_map(|register| {
            let base = strings.resolve(register.name);
            if name.eq_ignore_ascii_case(base) {
                return Some((register, 1));
            }
            if !register.chain {
                return None;
            }
            if let Some(separator) = register.chain_separator {
                let mut rest = name;
                let mut depth = 0;
                while !base.is_empty()
                    && rest
                        .get(..base.len())
                        .is_some_and(|part| part.eq_ignore_ascii_case(base))
                {
                    depth += 1;
                    rest = &rest[base.len()..];
                    if rest.is_empty() {
                        return (depth > 1).then_some((register, depth));
                    }
                    rest = rest.strip_prefix(strings.resolve(separator))?;
                }
                return None;
            }
            let mut base_bytes = base.bytes().filter(|byte| *byte != b'_');
            let first = base_bytes.next()?;
            let mut name_bytes = name.bytes().filter(|byte| *byte != b'_');
            if !name_bytes.next()?.eq_ignore_ascii_case(&first) {
                return None;
            }
            let base_len = 1 + base_bytes.count();
            let name_len = 1 + name_bytes.count();
            (name_len.is_multiple_of(base_len)
                && name
                    .bytes()
                    .filter(|byte| *byte != b'_')
                    .zip(base.bytes().filter(|byte| *byte != b'_').cycle())
                    .all(|(actual, expected)| actual.eq_ignore_ascii_case(&expected)))
            .then_some((register, name_len / base_len))
        })
    }

    /// Whether `name` is a declared scope type or the reserved `any`.
    #[must_use]
    pub fn is_known_scope(&self, strings: &Interner, name: Symbol) -> bool {
        strings.resolve(name) == "any" || self.types.contains(&name)
    }

    /// The first link whose template matches `key` exactly, when the key is a
    /// plain (hole-free) link name.
    #[must_use]
    pub fn link(&self, strings: &Interner, key: Symbol) -> Option<&LinkInfo> {
        let spelling = strings.resolve(key);
        self.links.iter().find(|link| {
            link.pattern.len() == 1
                && match link.pattern[0] {
                    PatternPart::Text(text) => strings.resolve(text).eq_ignore_ascii_case(spelling),
                    PatternPart::Hole(_) => false,
                }
        })
    }
}

/// One scope register.
#[derive(Clone, Copy, Debug, Eq, PartialEq, Serialize, Deserialize)]
pub struct RegisterInfo {
    /// The register name, folded.
    pub name: Symbol,
    /// Game-independent scope slot selected by this spelling.
    pub role: crate::source::RegisterRole,
    /// Whether the register chains (`prev_prev`, `fromfrom`, …).
    pub chain: bool,
    /// Exact join spelling, if specified by the rule pack.
    pub chain_separator: Option<Symbol>,
}

/// One scope link.
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct LinkInfo {
    /// Only scalar operands may use this spelling.
    #[serde(default)]
    pub value_only: bool,
    /// The declared key text (template text), verbatim.
    pub name: Symbol,
    /// The key template.
    pub pattern: Box<[PatternPart]>,
    /// Scopes the link may start from.
    pub from: Box<[ScopeRef]>,
    /// The scope the link lands in.
    pub to: ScopeRef,
}

impl LinkInfo {
    /// Whether the link key carries holes.
    #[must_use]
    pub fn is_template(&self) -> bool {
        self.pattern
            .iter()
            .any(|part| matches!(part, PatternPart::Hole(_)))
    }
}

/// One end of a scope link: a concrete scope type, or `any`.
#[derive(Clone, Copy, Debug, Eq, PartialEq, Serialize, Deserialize)]
pub enum ScopeRef {
    /// The reserved `any`.
    Any,
    /// A declared scope type.
    Type(Symbol),
}

impl ScopeRef {
    /// The named type, when this end is not `any`.
    #[must_use]
    pub const fn type_name(self) -> Option<Symbol> {
        match self {
            Self::Any => None,
            Self::Type(name) => Some(name),
        }
    }
}
