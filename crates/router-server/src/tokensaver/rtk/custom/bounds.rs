use super::super::handlers::{CHECK_COMMANDS, HANDLER_COMMANDS, OPS_COMMANDS};
use super::super::registry::{LoadWarning, Registry};
use super::super::schema::FilterFile;
use super::types::SourceWarning;
use super::{MAX_LINE_CAP, MAX_PATTERN_CHARS, MAX_RULES, MAX_TEXT_CHARS};

fn valid_filter_name(name: &str) -> bool {
    !name.is_empty()
        && name.len() <= 64
        && name
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || matches!(c, '.' | '_' | '-'))
        && name
            .chars()
            .next()
            .is_some_and(|c| c.is_ascii_alphanumeric())
}

/// Per-filter bounds; over-bound filters drop with a
/// warning, the rest of the file still loads.
pub(super) fn bound_filters(file: &mut FilterFile, warnings: &mut Vec<SourceWarning>) {
    file.filters.retain(|name, def| {
        let patterns = 1
            + usize::from(def.exclude_command.is_some())
            + def.replace.len()
            + def.match_output.len()
            + def.strip_lines_matching.len()
            + def.keep_lines_matching.len();
        let too_long = |text: &str| text.chars().count() > MAX_PATTERN_CHARS;
        let bad = if !valid_filter_name(name) {
            Some("name")
        } else if patterns > MAX_RULES
            || def.replace.len() > MAX_RULES
            || def.match_output.len() > MAX_RULES
            || def.strip_lines_matching.len() > MAX_RULES
            || def.keep_lines_matching.len() > MAX_RULES
        {
            Some("rule-count")
        } else if too_long(&def.match_command)
            || def.exclude_command.as_deref().is_some_and(too_long)
            || def.replace.iter().any(|r| too_long(&r.pattern))
            || def
                .match_output
                .iter()
                .any(|r| too_long(&r.pattern) || r.unless.as_deref().is_some_and(too_long))
            || def.strip_lines_matching.iter().any(|p| too_long(p))
            || def.keep_lines_matching.iter().any(|p| too_long(p))
        {
            Some("pattern-length")
        } else if def
            .description
            .as_deref()
            .is_some_and(|t| t.chars().count() > MAX_TEXT_CHARS)
            || def
                .on_empty
                .as_deref()
                .is_some_and(|t| t.chars().count() > MAX_TEXT_CHARS)
            || def
                .replace
                .iter()
                .any(|r| r.replacement.chars().count() > MAX_TEXT_CHARS)
            || def
                .match_output
                .iter()
                .any(|r| r.message.chars().count() > MAX_TEXT_CHARS)
        {
            Some("text-length")
        } else if [
            def.truncate_lines_at,
            def.head_lines,
            def.tail_lines,
            def.max_lines,
        ]
        .iter()
        .any(|cap| cap.is_some_and(|n| n > MAX_LINE_CAP))
        {
            Some("line-cap")
        } else {
            None
        };
        if let Some(field) = bad {
            let mut warning = SourceWarning::filter("bound-exceeded", name);
            warning.detail = Some(field.to_string());
            warnings.push(warning);
            false
        } else {
            true
        }
    });
    // Inline tests are dashboard-irrelevant here and a
    // content-echo risk in warnings; drop them.
    file.tests.clear();
}

pub(super) fn map_load_warnings(warnings: Vec<LoadWarning>, out: &mut Vec<SourceWarning>) {
    for warning in warnings {
        out.push(match warning {
            LoadWarning::ParseError { .. } => SourceWarning::new("parse-error"),
            LoadWarning::UnsupportedSchema { version, .. } => {
                let mut w = SourceWarning::new("unsupported-schema");
                w.detail = Some(version.to_string());
                w
            }
            LoadWarning::UnanchoredMatch { filter, .. } => {
                SourceWarning::filter("unanchored-match", &filter)
            }
            LoadWarning::CompileError { filter, .. } => {
                SourceWarning::filter("compile-error", &filter)
            }
            LoadWarning::ShadowedReserved {
                filter, command, ..
            } => {
                let mut w = SourceWarning::filter("shadowed-reserved", &filter);
                w.detail = Some(command);
                w
            }
        });
    }
}

/// A custom filter matching a claimed handler command
/// only fires on shapes the handler leaves unclaimed.
pub(super) fn shadow_handler_warnings(registry: &Registry, warnings: &mut Vec<SourceWarning>) {
    let claimed: Vec<&str> = HANDLER_COMMANDS
        .iter()
        .chain(CHECK_COMMANDS)
        .chain(OPS_COMMANDS)
        .copied()
        .collect();
    for filter in registry.filters() {
        if let Some(prog) = claimed.iter().find(|p| filter.match_regex.is_match(p)) {
            let mut w = SourceWarning::filter("shadow-handler", &filter.name);
            w.detail = Some((*prog).to_string());
            warnings.push(w);
        }
    }
}
