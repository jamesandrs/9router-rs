//! Segment classification for compound reduction:
//! silent / marker / candidate / opaque, wrapper
//! unwrapping, and pipeline-cap stages. See the
//! parent module docs for the reduction contract.

use super::super::shell_words;
use super::{Segment, clean_segment, reduce_depth, strip_group};

pub(super) enum Seg {
    Silent,
    Marker,
    Candidate(Vec<String>),
    Opaque,
}

pub(super) fn classify_group(group: &[&Segment], depth: usize) -> Seg {
    let first = classify_segment(&group[0].text, depth);
    if group.len() == 1 {
        return first;
    }
    // Pipeline: only a producing first stage capped by
    // tail/head/identity-cat stages keeps the blob a
    // subset of the candidate's output.
    let Seg::Candidate(words) = first else {
        return Seg::Opaque;
    };
    if group[1..].iter().all(|seg| is_cap_stage(&seg.text)) {
        Seg::Candidate(words)
    } else {
        Seg::Opaque
    }
}

/// `tail`/`head` with flag/number args only (no file
/// operand, no follow) or identity `cat` (flags only).
fn is_cap_stage(text: &str) -> bool {
    let Some(cleaned) = clean_segment(text) else {
        return false;
    };
    if cleaned.stdout_to_file {
        return false;
    }
    let Some(words) = shell_words(cleaned.text.trim()) else {
        return false;
    };
    let Some((prog, args)) = words.split_first() else {
        return false;
    };
    // --help/--version print the cap tool's own text:
    // the blob is not a subset of the candidate output.
    if args
        .iter()
        .any(|a| matches!(a.as_str(), "--help" | "--version" | "-h" | "-V"))
    {
        return false;
    }
    let number = |v: &str| {
        let v = v.strip_prefix('+').unwrap_or(v);
        !v.is_empty() && v.bytes().all(|b| b.is_ascii_digit())
    };
    match prog.as_str() {
        "cat" => args.iter().all(|a| {
            matches!(
                a.as_str(),
                "-n" | "-b"
                    | "-s"
                    | "-v"
                    | "-e"
                    | "-t"
                    | "-a"
                    | "-E"
                    | "-T"
                    | "--number"
                    | "--number-nonblank"
                    | "--squeeze-blank"
                    | "--show-ends"
                    | "--show-tabs"
                    | "--show-nonprinting"
                    | "--show-all"
            )
        }),
        "tail" | "head" => {
            let mut i = 0;
            while i < args.len() {
                let arg = &args[i];
                if matches!(arg.as_str(), "-n" | "-c" | "--lines" | "--bytes") {
                    // Missing/non-numeric value: the cap
                    // errors instead of capping.
                    match args.get(i + 1) {
                        Some(v) if number(v) => i += 2,
                        _ => return false,
                    }
                    continue;
                }
                if let Some(v) = arg
                    .strip_prefix("--lines=")
                    .or_else(|| arg.strip_prefix("--bytes="))
                {
                    if !number(v) {
                        return false;
                    }
                    i += 1;
                    continue;
                }
                if matches!(
                    arg.as_str(),
                    "-q" | "-v" | "--quiet" | "--verbose" | "--silent"
                ) {
                    i += 1;
                    continue;
                }
                // Combined short cap: -50, -n50, +50.
                let digits = arg
                    .strip_prefix('-')
                    .map(|v| {
                        v.strip_prefix('n')
                            .or_else(|| v.strip_prefix('c'))
                            .unwrap_or(v)
                    })
                    .or_else(|| arg.strip_prefix('+'));
                if digits.is_some_and(number) {
                    i += 1;
                    continue;
                }
                return false; // file operand / follow / unknown flag
            }
            true
        }
        _ => false,
    }
}

fn classify_segment(text: &str, depth: usize) -> Seg {
    let Some(cleaned) = clean_segment(text) else {
        return Seg::Opaque;
    };
    let trimmed = cleaned.text.trim();
    if trimmed.is_empty() {
        return Seg::Silent;
    }
    if cleaned.stdout_to_file {
        // Output went to a file/`/dev/null`; the blob
        // holds none of it, whatever the program was.
        return Seg::Silent;
    }
    if let Some(rest) = trimmed.strip_prefix("! ") {
        return classify_segment(rest, depth);
    }
    if let Some(inner) = strip_group(trimmed) {
        return match reduce_depth(inner, depth + 1) {
            Some((words, _)) => Seg::Candidate(words),
            None => Seg::Opaque,
        };
    }
    let Some(words) = shell_words(trimmed) else {
        return Seg::Opaque;
    };
    if words.is_empty() {
        return Seg::Silent;
    }
    classify_words(words, cleaned.has_subst, depth)
}

const SILENT: &[&str] = &[
    "cd", "pushd", "popd", "export", "set", "unset", "alias", "unalias", "true", ":", "umask",
    "shift", "readonly", "local", "declare", "typeset", "return", "break", "continue", "exit",
    "test", "[", "[[", "sleep", "wait", "kill", "hash", "ulimit", "jobs", "fg", "bg", "disown",
    "suspend",
];

const CONTROL: &[&str] = &[
    "if", "then", "else", "elif", "fi", "for", "while", "until", "do", "done", "case", "esac",
    "function", "select", "{", "}", "((", "eval", "xargs", "parallel", "watch", "entr",
];

fn classify_words(mut words: Vec<String>, has_subst: bool, depth: usize) -> Seg {
    if depth > 3 || words.is_empty() {
        return Seg::Opaque;
    }
    let prog = words[0].rsplit('/').next().unwrap_or(&words[0]).to_string();
    words[0].clone_from(&prog);
    if SILENT.contains(&prog.as_str()) {
        return Seg::Silent;
    }
    // `source`/`.` run arbitrary code and file-mutating
    // commands print errors (merged into the blob) even
    // without -v: claiming the blob for the candidate
    // would silently drop that output.
    if matches!(
        prog.as_str(),
        "source" | "." | "mkdir" | "touch" | "rm" | "cp" | "mv" | "chmod" | "chown" | "ln"
    ) {
        return Seg::Opaque;
    }
    if CONTROL.contains(&prog.as_str()) {
        return Seg::Opaque;
    }
    match prog.as_str() {
        "echo" | "printf" => {
            if has_subst {
                Seg::Opaque
            } else {
                Seg::Marker
            }
        }
        "bash" | "sh" | "zsh" | "dash" | "ksh" | "mksh" | "ash" | "fish" => shell_dash_c(&words)
            .map_or(Seg::Opaque, |inner| match reduce_depth(&inner, depth + 1) {
                Some((inner_words, _)) => Seg::Candidate(inner_words),
                None => Seg::Opaque,
            }),
        "pwsh" | "powershell" => words
            .iter()
            .position(|a| a.eq_ignore_ascii_case("-command") || a == "-c")
            .and_then(|i| words.get(i + 1))
            .map_or(Seg::Opaque, |inner| match reduce_depth(inner, depth + 1) {
                Some((inner_words, _)) => Seg::Candidate(inner_words),
                None => Seg::Opaque,
            }),
        "cmd" => words
            .iter()
            .position(|a| a.eq_ignore_ascii_case("/c"))
            .map_or(Seg::Opaque, |i| {
                let inner = words[i + 1..].join(" ");
                match reduce_depth(&inner, depth + 1) {
                    Some((inner_words, _)) => Seg::Candidate(inner_words),
                    None => Seg::Opaque,
                }
            }),
        "python" | "python3" | "node" | "deno" | "bun" | "ruby" | "perl" | "php" | "lua"
        | "rscript"
            if words[1..]
                .iter()
                .any(|a| matches!(a.as_str(), "-c" | "-e" | "--eval")) =>
        {
            Seg::Opaque
        }
        _ => match unwrap_wrapper(&prog, &words) {
            Some(inner) => classify_words(inner, has_subst, depth + 1),
            None if is_wrapper(&prog) => Seg::Opaque,
            None => Seg::Candidate(words),
        },
    }
}

fn shell_dash_c(words: &[String]) -> Option<String> {
    let mut i = 1;
    while i < words.len() {
        let arg = &words[i];
        if arg == "--" {
            return None;
        }
        if arg.starts_with('-') && !arg.starts_with("--") && arg.contains('c') {
            return words.get(i + 1).cloned();
        }
        if arg.starts_with('-') {
            i += 1;
        } else {
            return None; // script file
        }
    }
    None
}

fn is_wrapper(prog: &str) -> bool {
    matches!(
        prog,
        "timeout"
            | "nice"
            | "stdbuf"
            | "env"
            | "sudo"
            | "doas"
            | "command"
            | "builtin"
            | "exec"
            | "nohup"
            | "time"
            | "setsid"
            | "ionice"
    )
}

/// Skip known wrapper flags; unknown flags are opaque:
/// guessing boolean vs value-taking unwraps to a fake
/// program (the flag's operand).
fn skip_flags(
    args: &[String],
    mut i: usize,
    value_flags: &[&str],
    bool_flags: &[&str],
) -> Option<usize> {
    while i < args.len() {
        let arg = &args[i];
        if arg == "--" {
            return Some(i + 1);
        }
        if !arg.starts_with('-') || arg == "-" {
            break;
        }
        let name = arg.split('=').next().unwrap_or(arg);
        if value_flags.contains(&name) {
            i += if arg.contains('=') { 1 } else { 2 };
        } else if bool_flags.contains(&name) && !arg.contains('=') {
            i += 1;
        } else if !arg.starts_with("--")
            && arg.len() > 2
            && arg[1..]
                .chars()
                .all(|c| bool_flags.iter().any(|f| f.len() == 2 && f.ends_with(c)))
        {
            i += 1; // combined short booleans, e.g. sudo -nE
        } else {
            return None;
        }
    }
    (i <= args.len()).then_some(i)
}

/// Inner command words for wrapper programs, `None`
/// when the wrapper shape is not a plain prefix
/// (caller then treats it as opaque, never candidate).
/// No-command wrapper modes: sudo list/validate/kill/
/// background, `command -v/-V`, `env -S` split-string.
fn wrapper_blocked(prog: &str, args: &[String]) -> bool {
    let blocked: &[&str] = match prog {
        "sudo" => &[
            "-b",
            "--background",
            "-l",
            "--list",
            "-v",
            "--validate",
            "-k",
            "-K",
        ],
        "command" => &["-v", "-V"],
        "env" => &["-S", "--split-string"],
        _ => &[],
    };
    args.iter().any(|a| {
        blocked.contains(&a.as_str())
            || (prog == "env" && a.starts_with("--split-string"))
            || (prog == "sudo" && matches!(a.as_str(), "--reset-timestamp" | "--remove-timestamp"))
    })
}

fn unwrap_wrapper(prog: &str, words: &[String]) -> Option<Vec<String>> {
    let args = &words[1..];
    if wrapper_blocked(prog, args) {
        return None;
    }
    let (value, boolean): (&[&str], &[&str]) = match prog {
        "timeout" => (
            &["-k", "-s", "--kill-after", "--signal"],
            &["-v", "--verbose", "--foreground", "--preserve-status"],
        ),
        "nice" => (&["-n", "--adjustment"], &[]),
        "stdbuf" => (&["-i", "-o", "-e", "--input", "--output", "--error"], &[]),
        "env" => (
            &["-u", "--unset"],
            &[
                "-i",
                "--ignore-environment",
                "-0",
                "--null",
                "-v",
                "--debug",
            ],
        ),
        "sudo" => (
            &[
                "-u",
                "-g",
                "-h",
                "-p",
                "-C",
                "-T",
                "-U",
                "-D",
                "-R",
                "--user",
                "--group",
                "--host",
                "--prompt",
                "--close-from",
                "--command-timeout",
                "--other-user",
                "--chdir",
                "--chroot",
            ],
            &[
                "-n",
                "-E",
                "-H",
                "-S",
                "-i",
                "-s",
                "--non-interactive",
                "--preserve-env",
                "--set-home",
                "--stdin",
                "--login",
                "--shell",
            ],
        ),
        "doas" => (&["-u", "-C"], &["-L", "-n", "-s"]),
        "command" => (&[], &["-p"]),
        "builtin" | "nohup" | "setsid" => (&[], &[]),
        "exec" => (&["-a"], &["-c", "-l"]),
        "time" => (
            &["-f", "--format", "-o", "--output"],
            &["-p", "-v", "-a", "--append", "--verbose", "--portability"],
        ),
        "ionice" => (
            &["-c", "-n", "-p", "--class", "--classdata", "--pid"],
            &["-t", "--ignore"],
        ),
        _ => return None,
    };
    let mut i = skip_flags(args, 0, value, boolean)?;
    if prog == "timeout" {
        i += 1; // duration operand
    }
    if prog == "env" {
        while i < args.len() && super::super::is_assignment(&args[i]) {
            i += 1;
        }
    }
    let inner = args.get(i..)?;
    (!inner.is_empty()).then(|| inner.to_vec())
}
