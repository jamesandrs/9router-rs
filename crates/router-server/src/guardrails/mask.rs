//! Finding-span masking with overlap merge.
//! Split from `guardrails.rs` (slice C); moves only.

use super::types::{Finding, REDACT_MASK};

/// Go `splitMapFindings`: key-only matches keep
/// key-relative offsets and never become mask spans (keys
/// are structure), label-spanning matches rebase to the
/// value with a flat mask, value matches rebase. Spans sort
/// widest-first at the same start so the wider span wins.
pub(super) fn split_map_findings(
    prefix: usize,
    findings: Vec<Finding>,
) -> (Vec<Finding>, Vec<Finding>) {
    let mut kept = Vec::new();
    let mut spans = Vec::new();
    for finding in findings {
        if finding.end <= prefix {
            kept.push(finding);
        } else if finding.start < prefix {
            let flat = Finding {
                start: 0,
                end: finding.end - prefix,
                redacted: REDACT_MASK.to_string(),
                ..finding
            };
            spans.push(flat.clone());
            kept.push(flat);
        } else {
            let rebased = Finding {
                start: finding.start - prefix,
                end: finding.end - prefix,
                ..finding
            };
            spans.push(rebased.clone());
            kept.push(rebased);
        }
    }
    spans.sort_by(|a, b| a.start.cmp(&b.start).then(b.end.cmp(&a.end)));
    (kept, spans)
}

/// Go `maskFindings` with overlap merge: spans sort by
/// start (widest first at a shared start), overlapping
/// spans merge into their union under the earliest/widest
/// span's redaction, so no matched tail survives (Go skips
/// a later-starting overlapping span and can leave its
/// tail — classified divergence, safer). Invalid/empty
/// spans are skipped. The matched text itself is only
/// read to slice around it, never retained.
pub(super) fn mask_findings(text: &str, findings: &[Finding]) -> String {
    let mut spans: Vec<&Finding> = findings
        .iter()
        .filter(|f| f.start < f.end && f.end <= text.len())
        .collect();
    spans.sort_by(|a, b| a.start.cmp(&b.start).then(b.end.cmp(&a.end)));
    let mut out = String::with_capacity(text.len());
    let mut cursor = 0usize;
    let mut iter = spans.into_iter().peekable();
    while let Some(first) = iter.next() {
        if first.start < cursor {
            continue;
        }
        let mut end = first.end;
        while let Some(next) = iter.peek() {
            if next.start > end {
                break;
            }
            end = end.max(next.end);
            iter.next();
        }
        out.push_str(&text[cursor..first.start]);
        out.push_str(if first.redacted.is_empty() {
            REDACT_MASK
        } else {
            &first.redacted
        });
        cursor = end;
    }
    out.push_str(&text[cursor..]);
    out
}
