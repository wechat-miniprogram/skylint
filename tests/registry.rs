//! 规则注册表的自检：这些不变量一旦破坏，`--ignore`、CI 过滤与规则文档会一起失真。

use std::collections::HashSet;
use std::path::PathBuf;

use skylint::Registry;
use skylint::rules::Target;

#[test]
fn rule_ids_are_unique_and_namespaced() {
    let entries = Registry::builtin().entries();
    assert!(!entries.is_empty());

    let mut seen = HashSet::new();
    for (meta, target) in &entries {
        // `Both` 方向既可能是两端渲染差异（`skyline/`），也可能是与渲染器无关的
        // 通用问题（`general/`）：后者在 WebView 时代同样成立，只是迁移时更容易暴露。
        let namespaced = match target {
            Target::Webview => meta.id.starts_with("webview/"),
            Target::Skyline => meta.id.starts_with("skyline/"),
            Target::Both => meta.id.starts_with("skyline/") || meta.id.starts_with("general/"),
        };
        assert!(
            namespaced,
            "{} 的前缀与方向 {} 不符，应为 skyline/（两端渲染差异）或 general/（与渲染器无关）",
            meta.id,
            target.as_str()
        );
        assert!(seen.insert(meta.id), "{} 重复注册", meta.id);
        assert!(!meta.description.trim().is_empty(), "{} 没有说明", meta.id);
    }
}

/// 两个方向都必须有规则：只有 Skyline 规则的注册表说明反向接线没生效。
#[test]
fn both_targets_have_rules() {
    assert!(
        !Registry::builtin()
            .for_target(Target::Webview)
            .entries()
            .is_empty()
    );
    assert!(
        !Registry::builtin()
            .for_target(Target::Skyline)
            .entries()
            .is_empty()
    );
}

/// `docs/RULES.md` 必须与注册表一致。漂了就重生成：
/// `cargo run --example rules_doc`。
#[test]
fn rules_doc_is_current() {
    let path = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("docs/RULES.md");
    let actual = std::fs::read_to_string(&path)
        .unwrap_or_else(|err| panic!("读不到 {}: {err}", path.display()));
    assert!(
        actual == Registry::builtin().rules_document(),
        "{} 与注册表不一致。跑 `cargo run --example rules_doc` 重生成",
        path.display()
    );
}

/// 计算样式断言的自检：声明得对不对，能在 `cargo test` 里先拦住，不必等一轮视觉回归。
///
/// - `visual_style_props` 比的属性必须真在 Skyline 的计算样式集合里：声明一个 Skyline 根本
///   不产出的属性，两端都会是 `undefined`，`same` 用例会假通过。
/// - `visual_style_absent_props` 断言「Skyline 侧不该有这个属性」，只对 `differ` 用例有意义
///   （`same` 用例要求两端一致，和「Skyline 取不到」自相矛盾）。
/// - 两种声明都必须写成 kebab-case 的 CSS 属性名，别把开发者侧的 camelCase 写进来。
#[test]
fn visual_style_declarations_are_well_formed() {
    let supported: HashSet<&str> = skylint::rules::SKYLINE_COMPUTED_PROPERTIES
        .iter()
        .copied()
        .collect();
    let (mut compared_count, mut absent_count) = (0, 0);

    for (meta, cases, _, _, _, style) in Registry::builtin().visual_cases() {
        for (decls, is_absent) in [(style.compared, false), (style.absent, true)] {
            for (target, properties) in decls {
                assert!(
                    cases
                        .iter()
                        .any(|case| case.target == *target && !target.is_empty()),
                    "{} 的计算样式断言指向的 target `{target}` 不是该规则任何用例的选择器（空串是整页模式，没有节点身份）",
                    meta.id
                );
                let matched: Vec<_> = cases.iter().filter(|case| case.target == *target).collect();
                if is_absent {
                    assert!(
                        matched
                            .iter()
                            .all(|case| case.expect == skylint::rules::VisualExpect::Differ),
                        "{} 对 `{target}` 声明了 styleAbsent，但该 target 下有 same 用例：                         「Skyline 取不到值」和「两端一致」不能同时成立",
                        meta.id
                    );
                }
                for property in properties.iter() {
                    assert!(
                        !property.is_empty()
                            && property
                                .chars()
                                .all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || c == '-'),
                        "{} 声明的 `{property}` 不是 kebab-case 的 CSS 属性名",
                        meta.id
                    );
                    if is_absent {
                        absent_count += 1;
                    } else {
                        compared_count += 1;
                        assert!(
                            supported.contains(property),
                            "{} 声明了 `{property}`，它不在 Skyline 计算样式集合里；                             这类属性要用 `visual_style_absent_props`（见 src/rules/style_props.rs）",
                            meta.id
                        );
                    }
                }
            }
        }
    }
    assert!(compared_count > 0, "没有任何规则声明 visual_style_props");
    let _ = absent_count;
}
