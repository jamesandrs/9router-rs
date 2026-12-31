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
    match prog.as_str() {
        "cat" => args.iter().all(|a| a.starts_with('-') && a.len() > 1),
        "tail" | "head" => {
            let mut i = 0;
            while i < args.len() {
                let arg = &args[i];
                if arg == "-f" || arg == "--follow" || arg.starts_with("--follow=") {
                    return false;
                }
                if matches!(arg.as_str(), "-n" | "-c" | "--lines" | "--bytes") {
                    i += 2;
                    continue;
                }
                if arg.starts_with('-') || arg.starts_with('+') {
                    i += 1;
                    continue;
                }
                return false; // file operand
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
    "test", "[", "[[", "mkdir", "touch", "rm", "cp", "mv", "chmod", "chown", "ln", "sleep", "wait",
    "kill", "source", ".", "hash", "ulimit", "jobs", "fg", "bg", "disown", "suspend",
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
        let verbose = words[1..].iter().any(|a| {
            a == "--verbose" || (a.starts_with('-') && !a.starts_with("--") && a.contains('v'))
        });
        return if verbose && matches!(prog.as_str(), "mkdir" | "rm" | "cp" | "mv" | "ln") {
            Seg::Marker
        } else {
            Seg::Silent
        };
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

/// Inner command words for wrapper programs, `None`
/// when the wrapper shape is not a plain prefix
/// (caller then treats it as opaque, never candidate).
fn unwrap_wrapper(prog: &str, words: &[String]) -> Option<Vec<String>> {
    let args = &words[1..];
    let skip = |mut i: usize, value_flags: &[&str]| -> Option<usize> {
        while i < args.len() {
            let arg = &args[i];
            if arg == "--" {
                return Some(i + 1);
            }
            if !arg.starts_with('-') || arg == "-" {
                break;
            }
            let name = arg.split('=').next().unwrap_or(arg);
            if value_flags.contains(&name) && !arg.contains('=') {
                i += 2;
            } else {
                i += 1;
            }
        }
        Some(i)
    };
    let rest = |i: usize| -> Option<Vec<String>> {
        let inner = args.get(i..)?;
        (!inner.is_empty()).then(|| inner.to_vec())
    };
    match prog {
        "timeout" => {
            // Flags, then the duration operand.
            let i = skip(0, &["-k", "-s", "--kill-after", "--signal"])?;
            rest(i + 1)
        }
        "nice" => rest(skip(0, &["-n", "--adjustment"])?),
        "stdbuf" => rest(skip(
            0,
            &["-i", "-o", "-e", "--input", "--output", "--error"],
        )?),
        "env" => {
            let mut i = skip(0, &["-u", "--unset", "-S", "--split-string"])?;
            if args
                .iter()
                .any(|a| a == "-S" || a.starts_with("--split-string"))
            {
                return None;
            }
            while i < args.len() && super::super::is_assignment(&args[i]) {
                i += 1;
            }
            rest(i)
        }
        "sudo" => {
            if args.iter().any(|a| a == "-b" || a == "--background") {
                return None;
            }
            rest(skip(
                0,
                &[
                    "-u",
                    "-g",
                    "-h",
                    "-p",
                    "-C",
                    "-T",
                    "-U",
                    "--user",
                    "--group",
                    "--host",
                    "--prompt",
                    "--close-from",
                    "--command-timeout",
                    "--other-user",
                ],
            )?)
        }
        "doas" => rest(skip(0, &["-u", "-C"])?),
        "command" => {
            if args.iter().any(|a| a == "-v" || a == "-V") {
                return None;
            }
            rest(skip(0, &[])?)
        }
        "builtin" | "nohup" | "setsid" => rest(skip(0, &[])?),
        "exec" => rest(skip(0, &["-a"])?),
        "time" => rest(skip(0, &["-f", "--format", "-o", "--output"])?),
        "ionice" => rest(skip(
            0,
            &["-c", "-n", "-p", "--class", "--classdata", "--pid"],
        )?),
        _ => None,
    }
}
