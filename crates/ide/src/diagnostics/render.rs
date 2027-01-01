//! The only conversion of analysis findings into editor-facing strings.
use super::{Finding, LuaIssue, Reason};
use crate::ir::semantic::{
    describe, diagnostic_description, form_failure_message, indefinite_article, matcher_key_name,
    misplaced_template_hint,
};
use crate::messages::did_you_mean;
use crate::{Diagnostic, QuickFix, RelatedLocation};
use engine::AnalysisSnapshot;
use rules::ir::{RulesIr, Shape};
use text::{UiLanguage, localized};

pub(super) fn render(snapshot: &AnalysisSnapshot, findings: Vec<Finding>) -> Vec<Diagnostic> {
    let ir = snapshot.ir();
    let lang = snapshot.ui_language();
    findings.into_iter().map(|f| f.render(ir, lang)).collect()
}

impl Finding {
    pub(crate) fn render(self, ir: &RulesIr, lang: UiLanguage) -> Diagnostic {
        let text = |msg: Reason| msg.render(ir, lang);
        let expected = match &self.message {
            Reason::Constraint {
                explanation: hir::checking::Explanation::InvalidContext { expected, .. },
                ..
            } if !expected.is_empty() => Some(
                expected
                    .iter()
                    .map(|&id| format!("`{}`", ir.strings().resolve(id)))
                    .collect::<Vec<_>>()
                    .join(lang.pick(" or ", " 或 ")),
            ),
            _ => self.expected.map(text),
        };
        Diagnostic {
            code: self.code,
            severity: self.severity,
            range: self.range,
            message: text(self.message),
            certainty: self.certainty,
            expected,
            notes: self.notes.into_iter().map(text).collect(),
            related: self
                .related
                .into_iter()
                .map(|site| RelatedLocation {
                    location: site.location,
                    message: text(site.message),
                })
                .collect(),
            tags: self.tags,
            provenance: self.provenance,
            fixes: self
                .fixes
                .into_iter()
                .map(|fix| QuickFix {
                    title: text(fix.title),
                    range: fix.range,
                    new_text: fix.new_text,
                    preferred: fix.preferred,
                    applicability: fix.applicability,
                })
                .collect(),
        }
    }
}

fn quoted(items: &[String], separator: &str) -> String {
    items
        .iter()
        .map(|item| format!("`{item}`"))
        .collect::<Vec<_>>()
        .join(separator)
}

impl Reason {
    pub(crate) fn render(self, ir: &RulesIr, lang: UiLanguage) -> String {
        let or = lang.pick(" or ", " 或 ");
        match self {
            Self::Syntax { error } => error.localized_message(lang),
            Self::Limits { limits } => limits
                .iter()
                .map(|limit| limit.localized_message(lang))
                .collect::<Vec<_>>()
                .join(lang.pick("; ", "；")),
            Self::ParseLimit { limit } => limit.localized_message(lang).into(),
            Self::ExpansionDepth => lang.pick(
                "Template consumption exceeded the analysis depth limit",
                "模板展开超出了分析深度限制",
            ).into(),
            Self::Selector { selector, state } => {
                hir::checking::query_selector_explanation(lang, ir, selector, state)
            }
            Self::NoOverload => lang.pick(
                "no rule overload accepts this complete block",
                "没有匹配整个代码块的规则",
            ).into(),
            Self::Shape { key, shape } => {
                let expected = match shape {
                    Some(Shape::Scalar) => lang.pick("a scalar value", "一个标量值"),
                    Some(Shape::Block) => lang.pick("a block", "一个代码块"),
                    None => lang.pick("the declared value shape", "声明的值类型"),
                };
                localized!(lang, "`{key}` expects {expected}", "`{key}` 需要{expected}")
            }
            Self::Branch { key } => localized!(
                lang,
                "invalid branch value `{key}`",
                "无效的分支值 `{key}`",
            ),
            Self::Matchers { ids } => ids
                .iter()
                .map(|id| diagnostic_description(lang, ir, *id))
                .collect::<Vec<_>>()
                .join(or),
            Self::UnknownKey {
                key,
                context,
                block,
                expected,
            } => {
                let context = context.map_or_else(String::new, |kind| {
                    let article = indefinite_article(&kind);
                    if block {
                        localized!(lang, " in {article} `{kind}` block", "（`{kind}` 块中）")
                    } else {
                        localized!(lang, " in {article} `{kind}` definition", "（`{kind}` 定义中）")
                    }
                });
                let expected = expected.map_or_else(String::new, |matcher| {
                    let expected = describe(lang, ir, matcher);
                    localized!(lang, "; expected {expected}", "，应为{expected}")
                });
                localized!(
                    lang,
                    "unknown key `{key}`{context}{expected}",
                    "未知的键 `{key}`{context}{expected}",
                )
            }
            Self::Misplaced {
                key,
                current,
                other,
                schema,
            } => format!(
                "`{key}` {}",
                misplaced_template_hint(lang, ir, &current, &other, schema)
            ),
            Self::Callback { spelling } => localized!(
                lang,
                "On-action names are case-sensitive. Use {spelling} to bind this callback.",
                "On-action 名称区分大小写。请使用 {spelling} 绑定此回调。",
            ),
            Self::Deprecated { key } => localized!(
                lang,
                "`{key}` is deprecated",
                "`{key}` 已弃用",
            ),
            Self::Operand { key, value, actual } if !actual.is_empty() => {
                let actual = quoted(&actual, or);
                localized!(
                    lang,
                    "`{value}` resolves to {actual}, an invalid target for `{key}`",
                    "`{value}` 指向 {actual}，不能作为 `{key}` 的目标",
                )
            }
            Self::Operand { key, value, .. } => localized!(
                lang,
                "invalid scope target `{value}` for `{key}`",
                "`{key}` 的作用域目标 `{value}` 无效",
            ),
            Self::Asset { category, path } => {
                let kind = if category.eq_ignore_ascii_case("gfx") {
                    lang.pick("texture", "贴图")
                } else {
                    &category
                };
                localized!(
                    lang,
                    "{kind} file `{path}` not found in any mod, game, or DLC pack root",
                    "在模组、游戏和 DLC 根目录中均未找到{kind}文件 `{path}`",
                )
            }
            Self::Scalar {
                key,
                value,
                suggestion,
            } => {
                let hint = did_you_mean(lang, suggestion.as_deref());
                localized!(
                    lang,
                    "invalid value `{value}` for `{key}`{hint}",
                    "`{key}` 的值 `{value}` 无效{hint}",
                )
            }
            Self::Form { schema } => form_failure_message(lang, ir, &ir.schema(schema).forms),
            Self::Excess { name, max } => {
                let times = if max == 1 { "time" } else { "times" };
                localized!(
                    lang,
                    "`{name}` may occur at most {max} {times}",
                    "`{name}` 最多可出现 {max} 次",
                )
            }
            Self::Required { matcher, min } => {
                let name = matcher_key_name(lang, ir, matcher);
                if min == 1 {
                    localized!(
                        lang,
                        "this block is missing required key `{name}`",
                        "此代码块缺少必填键 `{name}`",
                    )
                } else {
                    localized!(
                        lang,
                        "`{name}` must occur at least {min} times",
                        "`{name}` 至少要出现 {min} 次",
                    )
                }
            }
            Self::Effective { key, value, first } => {
                let order = if first {
                    lang.pick("first", "第一次")
                } else {
                    lang.pick("last", "最后一次")
                };
                let key = matcher_key_name(lang, ir, key);
                let selected = crate::hover::code_span(&format!("{key} = {value}"));
                localized!(
                    lang,
                    "The game reads the {order} assignment, {selected}.",
                    "游戏采用{order}赋值 {selected}。",
                )
            }
            Self::MissingOperator { key } => localized!(
                lang,
                "missing `=` after `{key}`",
                "`{key}` 后缺少 `=`",
            ),
            Self::Unkeyed { value } => localized!(
                lang,
                "unexpected unkeyed value `{value}`",
                "此处不应出现无键值 `{value}`",
            ),
            Self::Assignment => lang.pick(
                "an assignment such as `key = value`",
                "形如 `key = value` 的赋值语句",
            ).into(),
            Self::Item {
                value,
                overflow: true,
            } => localized!(lang, "value `{value}` is out of range", "值 `{value}` 超出范围"),
            Self::Item { value, .. } => localized!(
                lang,
                "value `{value}` is not valid here",
                "值 `{value}` 在此处无效",
            ),
            Self::Reference {
                kind,
                name,
                suggestion,
            } => {
                let hint = did_you_mean(lang, suggestion.as_deref());
                localized!(lang, "unknown {kind} `{name}`{hint}", "未知的 {kind} `{name}`{hint}")
            }
            Self::Localisation { name, suggestion } => {
                let hint = did_you_mean(lang, suggestion.as_deref());
                localized!(
                    lang,
                    "unknown localisation key `{name}`{hint}",
                    "未知的本地化键 `{name}`{hint}",
                )
            }
            Self::NumericId { kind, name, max } => localized!(
                lang,
                "plain {kind} ID `{name}` is outside 1..={max}",
                "{kind} 的纯数字 ID `{name}` 超出了 1..={max} 的范围",
            ),
            Self::Conflict {
                kind,
                name,
                first: true,
            } => localized!(
                lang,
                "duplicate {kind} ID `{name}` is ignored because the first definition remains active",
                "重复的 {kind} ID `{name}` 已被忽略，首次定义仍然生效",
            ),
            Self::Conflict { name, .. } => localized!(
                lang,
                "definition `{name}` shadows an earlier definition of the same name; the later definition takes effect",
                "`{name}` 覆盖了先前的同名定义，后定义的内容生效",
            ),
            Self::Earlier { name } => localized!(
                lang,
                "earlier definition of `{name}`",
                "`{name}` 的先前定义",
            ),
            Self::Rule { id } => {
                game::rule_documentation(lang, ir.strings().resolve(id)).to_owned()
            }
            Self::Encoding => lang.pick(
                "ParadoxCode does not support this encoding.",
                "ParadoxCode 不支持此编码。",
            ).into(),
            Self::Modifier {
                name,
                class,
                keys,
                application,
            } => localized!(
                lang,
                "modifier `{name}` applies {class}-class attributes ({}) in {application} scope",
                "修正 `{name}` 在 {application} 作用域中使用了 {class} 类属性（{}）",
                keys.join(", "),
            ),
            Self::EmptyContract {
                name,
                root_conflict,
            } => {
                let reason = if root_conflict {
                    lang.pick(
                        "no combination of entry scope and ROOT satisfies every statement in its body",
                        "没有能满足全部语句的入口作用域和 ROOT 组合",
                    )
                } else {
                    lang.pick("no scope satisfies every statement in its body", "没有能满足全部语句的作用域")
                };
                localized!(
                    lang,
                    "dynamic definition `{name}` has an empty inferred entry scope: {reason}",
                    "动态定义 `{name}` 的推断入口作用域为空，{reason}",
                )
            }
            Self::Contract {
                name,
                expected,
                ambient,
            } => {
                if expected.is_empty() {
                    localized!(
                        lang,
                        "dynamic definition `{name}` has no valid entry scope for these parameter bindings",
                        "在这些参数绑定下，动态定义 `{name}` 没有有效的入口作用域",
                    )
                } else {
                    let expected = expected.join(", ");
                    localized!(
                        lang,
                        "dynamic definition `{name}` requires entry scope {expected} but is called in `{ambient}` scope",
                        "动态定义 `{name}` 需要入口作用域 {expected}，当前调用作用域为 `{ambient}`",
                    )
                }
            }
            Self::Recursion { name } => localized!(
                lang,
                "Template `{name}` analysis repeats a binding/scope state with no arguments; expansion remains unknown",
                "分析模板 `{name}` 时再次遇到相同的无参数绑定和作用域，无法确定展开结果",
            ),
            Self::NestedConditional => lang.pick(
                "optional script segments cannot nest because the first closing bracket ends the outer segment",
                "可选脚本片段不能嵌套，第一个右方括号就会结束外层片段",
            ).into(),
            Self::UnknownParameter {
                parameter,
                name,
                known,
            } => {
                let known = known.join(", ");
                localized!(
                    lang,
                    "unexpected parameter `{parameter}` of scripted `{name}` (known: {known})",
                    "脚本 `{name}` 不接受参数 `{parameter}`（已知参数为 {known}）",
                )
            }
            Self::QuotedParameter { parameter, name } => {
                localized!(
                    lang,
                    "parameter `{parameter}` of scripted `{name}` is spliced into a quoted script payload; provide its value as a quoted script",
                    "脚本 `{name}` 的参数 `{parameter}` 会拼接到带引号的脚本中，请使用带引号的脚本作为参数值",
                )
            }
            Self::ScalarParameter { parameter, name } => {
                localized!(
                    lang,
                    "parameter `{parameter}` of scripted `{name}` is used as a scalar value in its body and must be provided as one",
                    "脚本 `{name}` 在定义中将参数 `{parameter}` 用作标量，请传入标量值",
                )
            }
            Self::Argument {
                value,
                parameter,
                name,
                schema,
                rendered,
            } => {
                let reason = schema.map_or_else(
                    || lang.pick(
                        "does not match its usage in the definition body",
                        "与定义中的用法不符",
                    ).to_owned(),
                    |schema| {
                        localized!(
                            lang,
                            "does not name a known {} key",
                            "未指向已知的 {} 键",
                            ir.strings().resolve(ir.schema(schema).name)
                        )
                    },
                );
                let reason = if let Some(rendered) = rendered {
                    localized!(
                        lang,
                        "renders as `{rendered}` at its usage site, which {reason}",
                        "在使用处展开为 `{rendered}`，{reason}",
                    )
                } else {
                    reason
                };
                localized!(
                    lang,
                    "argument `{value}` for parameter `{parameter}` of scripted `{name}` {reason}",
                    "脚本 `{name}` 的参数 `{parameter}` 的值 `{value}` {reason}",
                )
            }
            Self::RepeatedParameter { parameter } => localized!(
                lang,
                "dynamic parameter `{parameter}` is provided more than once and only its first value is used",
                "动态参数 `{parameter}` 重复传入，仅第一个值生效",
            ),
            Self::MissingCall {
                name,
                callee,
                missing,
            } => {
                let listed = quoted(&missing, ", ");
                localized!(
                    lang,
                    "scripted `{name}` calls `{callee}` without required parameter(s) {listed}",
                    "脚本 `{name}` 调用 `{callee}` 时缺少必填参数 {listed}",
                )
            }
            Self::MissingParameters {
                name,
                missing,
                conditional,
                scalar,
            } => {
                let listed = quoted(&missing, ", ");
                if conditional {
                    localized!(
                        lang,
                        "dynamic definition `{name}` requires parameter(s) {listed} in the active branch",
                        "动态定义 `{name}` 的当前分支需要参数 {listed}",
                    )
                } else {
                    let hint = if scalar {
                        lang.pick("; provide them in a parameter block", "，请在参数块中提供")
                    } else {
                        ""
                    };
                    localized!(
                        lang,
                        "dynamic definition `{name}` is missing required parameter(s): {listed}{hint}",
                        "动态定义 `{name}` 缺少必填参数 {listed}{hint}",
                    )
                }
            }
            Self::TemplateOrigin {
                name,
                parameter: Some(parameter),
            } => localized!(
                lang,
                "`{name}` uses the value supplied for `{parameter}` here",
                "`{name}` 在此处使用传给 `{parameter}` 的值",
            ),
            Self::TemplateOrigin { name, .. } => localized!(
                lang,
                "definition of `{name}`",
                "`{name}` 的定义",
            ),
            Self::ExpandedAt { name } => localized!(
                lang,
                "expanded from `{name}` here",
                "此处的代码由 `{name}` 展开",
            ),
            Self::Forwarded { caller, callee } => localized!(
                lang,
                "`{caller}` forwards this argument to `{callee}` here",
                "`{caller}` 在此处将实参传给 `{callee}`",
            ),
            Self::ScopeOrigin { name } => localized!(
                lang,
                "`{name}` introduces this scope",
                "`{name}` 在此处引入该作用域",
            ),
            Self::UnclosedExpression => lang.pick(
                "Missing closing `]` in localisation expression",
                "本地化表达式缺少结束符 `]`",
            ).into(),
            Self::EmptyLink => lang.pick(
                "Expected a scope or command between delimiters",
                "分隔符之间应填写作用域或命令",
            ).into(),
            Self::CommandBeforeEnd { command } => localized!(
                lang,
                "Text command `{command}` must end the expression",
                "文本命令 `{command}` 必须位于表达式末尾",
            ),
            Self::ExpectedCommand { scope } => localized!(
                lang,
                "Expected a text command after scope `{scope}`",
                "作用域 `{scope}` 后需要文本命令",
            ),
            Self::LocalisationScope {
                name,
                expected,
                actual,
            } => localized!(
                lang,
                "`{name}` expects {} scope, found `{actual}`",
                "`{name}` 需要 {} 作用域，当前为 `{actual}`",
                expected.join(or),
            ),
            Self::UnknownCommand {
                name,
                suggestion,
                translated,
                choices,
            } => {
                let hint = did_you_mean(lang, suggestion.as_deref());
                let mut message = localized!(
                    lang,
                    "Unknown localisation command `{name}`{hint}",
                    "未知的本地化命令 `{name}`{hint}",
                );
                let Some(reason) = crate::localisation::content::advice_reason(
                    lang,
                    translated,
                    choices.as_deref(),
                ) else {
                    return message;
                };
                message.push_str(if suggestion.is_some() {
                    lang.pick(" ", "")
                } else {
                    lang.pick(". ", "。")
                });
                message.push_str(&reason);
                message
            }
            Self::LuaKey { path, spelling } => {
                let suffix =
                    spelling.map_or_else(String::new, |k| localized!(
                        lang,
                        ". Lua names are case-sensitive. Use `{k}`",
                        "。Lua 名称区分大小写，请使用 `{k}`",
                    ));
                localized!(
                    lang,
                    "The game does not read the Lua key `{path}`{suffix}",
                    "游戏不会读取 Lua 键 `{path}`{suffix}",
                )
            }
            Self::LuaValue { path, issue } => {
                let reason = match issue {
                    LuaIssue::ExpectedTable => lang.pick("expected a Lua table", "应为 Lua 表"),
                    LuaIssue::NotTable => lang.pick("this value is not a table", "的值不是表"),
                    LuaIssue::IntegerRange => lang.pick("exceeds the integer range", "超出整数范围"),
                    LuaIssue::Fraction => lang.pick(
                        "loses its fractional part when read as an integer",
                        "按整数读取时会丢失小数部分",
                    ),
                    LuaIssue::NumberRange => lang.pick("exceeds the numeric range", "超出数值范围"),
                    LuaIssue::Rounding => lang.pick(
                        "is rounded to the reader's fixed-point precision",
                        "会按游戏读取定点数的精度舍入",
                    ),
                    LuaIssue::Number => lang.pick("requires a Lua number", "需要 Lua 数值"),
                    LuaIssue::Date => lang.pick(
                        "requires a date string such as 1444.11.11",
                        "需要日期字符串，例如 1444.11.11",
                    ),
                    LuaIssue::String => lang.pick("requires a Lua string", "需要 Lua 字符串"),
                };
                format!("`{path}` {reason}")
            }
            Self::InsertEquals { key } => localized!(
                lang,
                "Insert `=` after `{key}`",
                "在 `{key}` 后插入 `=`",
            ),
            Self::Replace { text } => localized!(lang, "Replace with `{text}`", "替换为 `{text}`"),
            Self::ChangeCase { text } => localized!(lang, "Change to {text}", "改为 {text}"),
            Self::Suggest { text } => localized!(
                lang,
                "Did you mean '{text}'?",
                "是否改为“{text}”？",
            ),
            Self::CloseExpression => lang.pick(
                "Close localisation expression",
                "补全本地化表达式",
            ).into(),
            Self::BadDirective { directive } => localized!(
                lang,
                "Invalid or unmatched diagnostic directive `{directive}`",
                "无效或未配对的诊断指令 `{directive}`",
            ),
            Self::UnusedDirective { selector } => localized!(
                lang,
                "This directive does not suppress any `{selector}` diagnostics",
                "此指令没有抑制任何 `{selector}` 诊断",
            ),
            Self::RemoveDirective => lang.pick(
                "Remove unused diagnostic directive",
                "删除未使用的诊断指令",
            ).into(),
            Self::CloseBlock => lang.pick("Close script block", "补全脚本块").into(),
            Self::AddLocalisation { key } => localized!(
                lang,
                "Add `{key}` to a localisation file…",
                "在本地化文件中添加 `{key}`…",
            ),
            Self::RemoveDuplicate { name } => localized!(
                lang,
                "Remove the redundant `{name}` assignment",
                "删除多余的 `{name}` 赋值",
            ),
            Self::OtherOccurrence { name } => localized!(
                lang,
                "`{name}` also occurs here",
                "此处也有 `{name}`",
            ),
            Self::AddLimit => lang.pick(
                "Insert a limit block and fill in the condition",
                "插入 limit 块并填写条件",
            ).into(),
            Self::RemoveIf => lang.pick(
                "Remove the unconditional if and keep its effects",
                "移除无条件的 if 并保留效果",
            ).into(),
            Self::WrapOwner => lang.pick(
                "Run in the province owner's scope",
                "在省份拥有者的作用域中执行",
            ).into(),
            Self::Constraint {
                template,
                explanation,
            } => {
                let message = explanation.render(lang, ir);
                if let Some(name) = template {
                    localized!(lang, "Template `{name}`: {message}", "模板 `{name}`：{message}")
                } else {
                    message
                }
            }
            Self::Mission { issue } => issue.render(lang),
            Self::Read { summary } => summary.render(lang),
        }
    }
}
