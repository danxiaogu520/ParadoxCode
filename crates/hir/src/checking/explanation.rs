//! Language-neutral evidence retained by both direct and expanded checks.
use rules::{
    ir::{MatcherId, RulesIr, Symbol},
    query::QueryState,
};
use text::{UiLanguage, localized};

/// A failed check with the actual operands needed to explain it later.
#[derive(Clone, Debug, Eq, Hash, PartialEq)]
pub enum Explanation {
    Syntax(parser::SyntaxError),
    TokenLimit {
        limit: u32,
        quoted: bool,
    },
    MissingOperator(String),
    Operator(String),
    Suffix {
        value: String,
        suffix: String,
    },
    LiteralId(u32),
    DecimalPoint(String),
    Octal {
        digits: String,
        parsed: u64,
    },
    Exponent {
        value: String,
        integer: bool,
    },
    Truncated {
        value: String,
        retained: String,
        places: u8,
    },
    EmptyLogic {
        key: String,
        value: bool,
    },
    MultiNot,
    SingleLogic(String),
    Constant(bool),
    ConstantGuard {
        key: String,
        guard: String,
        value: bool,
    },
    MissingGuard {
        key: String,
        guard: String,
    },
    EmptyBlock(String),
    Orphan(String),
    SelectorOrder(String),
    DuplicateBranch(String),
    Selector {
        selector: Symbol,
        state: QueryState,
    },
    Branch {
        key: String,
        matchers: Vec<MatcherId>,
    },
    EmptyBody(String),
    ConditionalScope {
        selector: String,
        read: String,
        scope: String,
        command: String,
    },
    NoOverload,
    Unkeyed(String),
    Dependent(String),
    Shape(String),
    UnknownKey(String),
    InvalidContext {
        key: String,
        actual: Vec<String>,
        expected: Vec<Symbol>,
    },
    Operand {
        key: String,
        value: String,
        actual: Option<String>,
    },
    Value {
        key: String,
        value: Option<String>,
        field: Option<rules::ir::FieldId>,
    },
    InvalidForm,
    Count {
        label: String,
        count: u32,
        min: u32,
        max: Option<u32>,
    },
    UnknownParameter {
        key: String,
        parameter: String,
    },
    MissingParameters {
        key: String,
        names: Vec<String>,
    },
}

impl Explanation {
    /// Nested allocations retained by a cloned finding.
    #[must_use]
    pub fn payload_bytes(&self) -> usize {
        use Explanation::*;
        match self {
            Syntax(error) => error.payload_bytes(),
            MissingOperator(s)
            | Operator(s)
            | DecimalPoint(s)
            | SingleLogic(s)
            | EmptyBlock(s)
            | Orphan(s)
            | SelectorOrder(s)
            | DuplicateBranch(s)
            | EmptyBody(s)
            | Unkeyed(s)
            | Dependent(s)
            | Shape(s)
            | UnknownKey(s)
            | Exponent { value: s, .. }
            | Octal { digits: s, .. }
            | EmptyLogic { key: s, .. }
            | Count { label: s, .. } => s.len(),
            ConstantGuard { key, guard, .. }
            | MissingGuard { key, guard }
            | Suffix {
                value: key,
                suffix: guard,
            }
            | Truncated {
                value: key,
                retained: guard,
                ..
            }
            | UnknownParameter {
                key,
                parameter: guard,
            } => key.len() + guard.len(),
            Branch { key, matchers } => key.len() + std::mem::size_of_val(matchers.as_slice()),
            ConditionalScope {
                selector,
                read,
                scope,
                command,
            } => selector.len() + read.len() + scope.len() + command.len(),
            InvalidContext {
                key,
                actual,
                expected,
            } => {
                key.len()
                    + std::mem::size_of_val(actual.as_slice())
                    + actual.iter().map(String::len).sum::<usize>()
                    + std::mem::size_of_val(expected.as_slice())
            }
            Operand { key, value, actual } => {
                key.len() + value.len() + actual.as_ref().map_or(0, String::len)
            }
            Value { key, value, .. } => key.len() + value.as_ref().map_or(0, String::len),
            MissingParameters { key, names } => {
                key.len()
                    + std::mem::size_of_val(names.as_slice())
                    + names.iter().map(String::len).sum::<usize>()
            }
            TokenLimit { .. }
            | LiteralId(_)
            | MultiNot
            | Constant(_)
            | Selector { .. }
            | NoOverload
            | InvalidForm => 0,
        }
    }

    /// Render independently of the language in which a template was first checked.
    #[must_use]
    pub fn render(&self, lang: UiLanguage, ir: &RulesIr) -> String {
        use Explanation::*;
        match self {
            Syntax(error) => error.localized_message(lang),
            TokenLimit {
                limit,
                quoted: true,
            } => localized!(
                lang,
                "the script reader discards quoted strings longer than {limit} bytes after decoding escapes",
                "转义解码后超过 {limit} 字节的带引号字符串会被游戏丢弃",
            ),
            TokenLimit { limit, .. } => localized!(
                lang,
                "the script reader keeps only the first {limit} bytes of this unquoted token",
                "游戏只保留此无引号标记的前 {limit} 个字节",
            ),
            MissingOperator(key) => localized!(
                lang,
                "missing `=` after `{key}`",
                "`{key}` 后缺少 `=`",
            ),
            Operator(op) => localized!(
                lang,
                "unsupported script operator `{op}`, expected one of `{}`",
                "不支持脚本运算符 `{op}`，请使用以下运算符之一：`{}`",
                ir.game.profile.script_operators.join("`, `")
            ),
            Suffix { value, suffix } => localized!(
                lang,
                "unrecognized scope suffix `@{suffix}` makes `{value}` a literal name",
                "无法识别作用域后缀 `@{suffix}`，`{value}` 会被当作字面名称",
            ),
            LiteralId(min) => localized!(
                lang,
                "this reader ignores literal IDs below {min} and resolves a scope instead",
                "游戏会忽略小于 {min} 的字面 ID，转而解析作用域",
            ),
            DecimalPoint(value) => localized!(
                lang,
                "this reader requires an integer part before the decimal point in `{value}`",
                "`{value}` 的小数点前需要整数部分",
            ),
            Octal { digits, parsed } => localized!(
                lang,
                "a leading zero selects octal, so this reader interprets the integer digits `{digits}` as `{parsed}`",
                "前导零表示八进制，因此游戏将整数部分 `{digits}` 读取为 `{parsed}`",
            ),
            Exponent { value, integer } => {
                let reason = if *integer {
                    lang.pick(
                        "this integer reader does not accept exponent notation",
                        "此处的整数不支持科学计数法",
                    )
                } else {
                    lang.pick(
                        "this fixed-point reader does not accept exponent notation",
                        "此处的定点数不支持科学计数法",
                    )
                };
                localized!(
                    lang,
                    "`{value}` loses precision because {reason}",
                    "`{value}` 会损失精度，原因是{reason}",
                )
            }
            Truncated {
                value,
                retained,
                places,
            } => {
                let reason = if *places == 0 {
                    localized!(
                        lang,
                        "this integer reader uses `{retained}`",
                        "游戏只读取整数部分 `{retained}`",
                    )
                } else {
                    localized!(
                        lang,
                        "this fixed-point reader keeps only the first {places} fractional digits and reads `{retained}`",
                        "游戏只保留小数点后的前 {places} 位，读取为 `{retained}`",
                    )
                };
                localized!(
                    lang,
                    "`{value}` loses precision because {reason}",
                    "`{value}` 会损失精度，原因是{reason}",
                )
            }
            EmptyLogic { key, value } => localized!(
                lang,
                "empty `{key}` container is always {value}",
                "空的 `{key}` 容器始终为 {value}",
            ),
            MultiNot => lang.pick(
                "`NOT` with multiple conditions is true only when none of them hold (an AND of NOTs).",
                "`NOT` 包含多个条件时，只有所有条件均不成立才为真。",
            ).into(),
            SingleLogic(key) => localized!(
                lang,
                "`{key}` with a single condition is equivalent to the condition itself; the wrapper can be removed",
                "`{key}` 仅含一个条件，与该条件本身等价，可以移除外层代码块",
            ),
            Constant(value) => localized!(
                lang,
                "this logic container is always {value}",
                "此逻辑容器始终为 {value}",
            ),
            ConstantGuard {
                key,
                guard,
                value: true,
            } => localized!(
                lang,
                "`{guard}` of this `{key}` is always true; the branch wrapper is redundant",
                "此 `{key}` 的 `{guard}` 恒为真，可以移除外层分支",
            ),
            ConstantGuard { key, guard, .. } => localized!(
                lang,
                "`{guard}` of this `{key}` is always false; the branch can never run",
                "此 `{key}` 的 `{guard}` 恒为假，分支永远不会执行",
            ),
            MissingGuard { key, guard } => localized!(
                lang,
                "`{key}` without `{guard}` executes its body unconditionally; the condition belongs in a `{guard}` block",
                "缺少 `{guard}` 时，`{key}` 会无条件执行。请将条件放入 `{guard}` 块",
            ),
            EmptyBlock(key) => localized!(
                lang,
                "`{key}` block has an empty body",
                "`{key}` 块的内容为空",
            ),
            Orphan(key) => localized!(
                lang,
                "orphan `{key}`: it must directly follow an `if`/`else_if` block or be nested inside one",
                "孤立的 `{key}` 必须紧跟 `if` 或 `else_if` 块，或嵌套在其中",
            ),
            SelectorOrder(key) => localized!(
                lang,
                "place `{key}` before the first switch case so its key can be read",
                "请将 `{key}` 放在第一个 switch 分支前，以便游戏读取其键",
            ),
            DuplicateBranch(key) => localized!(
                lang,
                "duplicate `{key}` branch is unreachable because the switch runs only the first match",
                "switch 仅执行第一个匹配项，因此重复的 `{key}` 分支永远不会执行",
            ),
            Selector { selector, state } => {
                super::query_selector_explanation(lang, ir, *selector, *state)
            }
            Branch { key, matchers } => {
                let expected = matchers
                    .iter()
                    .map(|id| super::matcher_label(lang, ir, *id))
                    .collect::<Vec<_>>()
                    .join(lang.pick(" or ", " 或 "));
                localized!(
                    lang,
                    "expected {expected} for `{key}` branch",
                    "`{key}` 分支需要 {expected}",
                )
            }
            EmptyBody(key) => localized!(lang, "{key} has an empty body", "{key} 的内容为空"),
            ConditionalScope {
                selector,
                read,
                scope,
                command,
            } => localized!(
                lang,
                "If `{selector}` finds no match, `{read}` keeps its initial `{scope}` scope, which cannot run `{command}`",
                "若 `{selector}` 找不到匹配项，`{read}` 会保留初始作用域 `{scope}`，无法执行 `{command}`",
            ),
            NoOverload => lang.pick(
                "no rule overload accepts this complete block",
                "没有匹配整个代码块的规则",
            ).into(),
            Unkeyed(value) => localized!(
                lang,
                "unkeyed value `{value}` does not satisfy its container rule",
                "无键值 `{value}` 不符合所在代码块的规则",
            ),
            Dependent(key) => localized!(
                lang,
                "`{key}` does not satisfy its dependent value query",
                "`{key}` 不符合关联值查询的要求",
            ),
            Shape(key) => localized!(
                lang,
                "`{key}` has an incompatible value shape",
                "`{key}` 的值类型不匹配",
            ),
            UnknownKey(key) => localized!(lang, "unknown key `{key}`", "未知的键 `{key}`"),
            InvalidContext { key, actual, .. } if !actual.is_empty() => {
                let actual = actual.join("/");
                localized!(
                    lang,
                    "`{key}` is not available in scope `{actual}`",
                    "`{key}` 在 `{actual}` 作用域中不可用",
                )
            }
            InvalidContext { key, .. } => localized!(
                lang,
                "`{key}` is not valid in this scope",
                "`{key}` 在此作用域中无效",
            ),
            Operand {
                key,
                value,
                actual: Some(actual),
            } => localized!(
                lang,
                "`{value}` resolves to `{actual}`, which `{key}` cannot use as its operand in this call",
                "`{value}` 解析为 `{actual}`，`{key}` 在本次调用中不能将其用作操作数",
            ),
            Operand { key, value, .. } => localized!(
                lang,
                "scope operand `{value}` is not valid for `{key}` in this call",
                "本次调用中的作用域操作数 `{value}` 对 `{key}` 无效",
            ),
            Value {
                key,
                value: Some(value),
                ..
            } => localized!(
                lang,
                "value `{value}` of `{key}` does not satisfy its rule",
                "`{key}` 的值 `{value}` 不符合规则",
            ),
            Value { key, .. } => localized!(
                lang,
                "value of `{key}` does not satisfy its rule",
                "`{key}` 的值不符合规则",
            ),
            InvalidForm => lang.pick(
                "container does not satisfy any allowed field form",
                "代码块不符合任何允许的字段形式",
            ).into(),
            Count {
                label,
                count,
                min,
                max,
            } => {
                let max = max.map_or(String::new(), |max| localized!(
                    lang,
                    ", maximum {max}",
                    "，最多 {max} 个",
                ));
                localized!(
                    lang,
                    "container field count for `{label}` violates its rule: found {count}, minimum {min}{max}",
                    "代码块中 `{label}` 的数量不符合规则，实际有 {count} 个，至少需要 {min} 个{max}",
                )
            }
            UnknownParameter { key, parameter } => localized!(
                lang,
                "unexpected parameter `{parameter}` of scripted `{key}`",
                "脚本 `{key}` 不接受参数 `{parameter}`",
            ),
            MissingParameters { key, names } => localized!(
                lang,
                "scripted `{key}` is missing required parameter(s) {}",
                "脚本 `{key}` 缺少必填参数 {}",
                names.join(", "),
            ),
        }
    }
}
