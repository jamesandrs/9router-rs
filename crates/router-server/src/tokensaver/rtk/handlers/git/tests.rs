use super::*;

fn text(v: Verdict) -> String {
    match v {
        Verdict::Transformed(s) => s,
        _ => panic!("expected transformed"),
    }
}

#[test]
fn status_porcelain_byte() {
    // Upstream inline fixture shape (format_status_output).
    let out = status(&[], "## main...origin/main\n M src/lib.rs\n?? new.txt\n");
    assert_eq!(out, "* main...origin/main\n M src/lib.rs\n?? new.txt");
    assert_eq!(
        status(&[], "## main\n"),
        "* main\nclean — nothing to commit"
    );
    assert_eq!(format_status_inner("", None), "Clean working tree");
}

#[test]
fn status_long_semantic() {
    let raw = "On branch main\nChanges not staged for commit:\n  (use \"git add <file>...\")\n\tmodified:   src/lib.rs\n\nno changes added to commit\n";
    let out = status(&[], raw);
    assert!(out.contains("modified:   src/lib.rs"));
    assert!(!out.contains("(use"));
}

#[test]
fn compact_diff_byte_shape() {
    let diff = "diff --git a/src/lib.rs b/src/lib.rs\n--- a/src/lib.rs\n+++ b/src/lib.rs\n@@ -1,3 +1,3 @@\n ctx\n-old\n+new\n";
    let out = compact_diff(diff, 500);
    assert_eq!(
        out,
        "\nsrc/lib.rs\n@@ -1,3 +1,3 @@\n ctx\n-old\n+new\n  +1 -1"
    );
}

#[test]
fn log_injected_and_plain() {
    let injected = "abc1234 fix thing (2 hours ago) <Jayden>\nbody line\nSigned-off-by: X\n---END---\ndef5678 second (1 day ago) <Jayden>\n---END---\n";
    let out = text(log(&[], injected));
    assert_eq!(
        out,
        "abc1234 fix thing (2 hours ago) <Jayden>\n  body line\ndef5678 second (1 day ago) <Jayden>"
    );
    let plain =
        "commit abc1234def5678\nAuthor: A <a@b>\nDate: today\n\n    fix thing\n\n    body\n";
    assert_eq!(text(log(&[], plain)), "abc1234 fix thing\n  body");
    let oneline: String = (0..15).fold(String::new(), |mut acc, i| {
        use std::fmt::Write as _;
        let _ = writeln!(acc, "hash{i} subject {i}");
        acc
    });
    let out = text(log(&[], &oneline));
    assert!(out.ends_with("... +5 more"));
}

#[test]
fn branch_stash_commit_checkout() {
    let branches = "* main\n  dev\n  remotes/origin/HEAD -> origin/main\n  remotes/origin/main\n  remotes/origin/feat\n";
    assert_eq!(
        text(branch(&[], branches)),
        "* main\n  dev\n  remote-only (1):\n    feat\n"
    );
    assert_eq!(
        filter_stash_list("stash@{0}: WIP on main: abc1234 fix\n"),
        "stash@{0}: abc1234 fix"
    );
    assert_eq!(parse_commit_output("[main abc1234def] msg"), "ok abc1234");
    assert_eq!(parse_commit_output("hook output"), "ok");
    assert_eq!(
        checkout_success(&[], "Switched to a new branch 'feat'\n"),
        "ok feat (new)"
    );
}

#[test]
fn write_confirmations() {
    assert_eq!(push("Everything up-to-date\n"), "ok (up-to-date)");
    assert_eq!(push("   abc..def  main -> main\n"), "ok main");
    assert_eq!(pull("Already up to date.\n"), "ok (up-to-date)");
    assert_eq!(
        pull(" 3 files changed, 10 insertions(+), 2 deletions(-)\n"),
        "ok 3 files +10 -2"
    );
    assert_eq!(
        fetch(" * [new branch] feat -> origin/feat\n"),
        "ok fetched (1 new refs)"
    );
}
