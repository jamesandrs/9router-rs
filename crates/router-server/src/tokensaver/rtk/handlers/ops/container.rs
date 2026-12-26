//! Docker/compose + kubectl/oc. Adapted from pin
//! `src/cmds/cloud/container.rs`; see `super` docs.
//! Byte-shaped on `--format` tab rows and `-o json`;
//! semantic on plain tables. Log dedup + tail cap.

use super::super::{Verdict, asks_help};
use super::{capped, clean_lines, join_overflow, join_trimmed};
use serde_json::Value;
use std::fmt::Write as _;

const MAX_ITEMS: usize = 20;

pub(super) fn handle(prog: &str, args: &[String], out: &str) -> (&'static str, Verdict) {
    if asks_help(args) {
        return ("container", Verdict::Passthrough);
    }
    match prog {
        "docker" => ("docker", docker(args, out)),
        "kubectl" | "oc" => ("kubectl", kubectl(args, out)),
        _ => ("container", Verdict::Unclaimed),
    }
}

fn done(body: String) -> Verdict {
    if body.trim().is_empty() {
        Verdict::Passthrough
    } else {
        Verdict::Transformed(body)
    }
}

// --- docker / compose ---

fn docker(args: &[String], out: &str) -> Verdict {
    let sub = args.first().map_or("", String::as_str);
    match sub {
        "ps" => docker_ps(args, out),
        "images" | "image" => docker_images(out),
        "logs" => done(format!(
            "[docker] Logs for {}:\n{}",
            args.get(1).map_or("", String::as_str),
            log_compact(out)
        )),
        "compose" => match args.get(1).map_or("", String::as_str) {
            "ps" => compose_ps(out),
            "logs" => {
                if out.trim().is_empty() {
                    done("[compose] No logs".to_string())
                } else {
                    done(format!("[compose] Logs:\n{}", log_compact(out)))
                }
            }
            "build" => compose_build(out),
            _ => Verdict::Unclaimed,
        },
        "build" => compose_build(out),
        _ => Verdict::Unclaimed,
    }
}

fn compact_ports(ports: &str) -> String {
    if ports.trim().is_empty() {
        return "-".to_string();
    }
    let nums: Vec<&str> = ports
        .split(',')
        .filter_map(|p| p.split("->").next().and_then(|x| x.split(':').next_back()))
        .map(str::trim)
        .filter(|p| !p.is_empty())
        .collect();
    if nums.len() <= 3 {
        nums.join(", ")
    } else {
        format!("{}, … +{}", nums[..2].join(", "), nums.len() - 2)
    }
}

fn container_line(id: &str, name: &str, image: &str, status: &str, ports: &str) -> String {
    let short_image = image.split('/').next_back().unwrap_or(image);
    let compact = compact_ports(ports);
    let suffix = if compact == "-" {
        String::new()
    } else {
        format!(" [{compact}]")
    };
    format!(
        "  {} {} ({}) {}{}",
        &id[..12.min(id.len())],
        name,
        short_image,
        status.trim(),
        suffix
    )
}

/// Shaped tab rows (`--format`) byte-shaped upstream;
/// plain `docker ps` table semantic via header offsets.
fn docker_ps(args: &[String], out: &str) -> Verdict {
    let all = args.iter().any(|a| a == "-a" || a == "--all");
    let lines: Vec<String> = clean_lines(out)
        .into_iter()
        .filter(|l| !l.trim().is_empty())
        .collect();
    let mut running: Vec<String> = Vec::new();
    let mut stopped: Vec<String> = Vec::new();
    for line in &lines {
        if line.contains('\t') {
            let parts: Vec<&str> = line.split('\t').collect();
            // ps -a shaped: State ID Names Status Image Ports
            if parts.len() >= 6
                && matches!(
                    parts[0],
                    "running" | "restarting" | "exited" | "created" | "paused" | "dead"
                )
            {
                let entry = container_line(parts[1], parts[2], parts[4], parts[3], parts[5]);
                if matches!(parts[0], "running" | "restarting") {
                    running.push(entry);
                } else {
                    stopped.push(entry);
                }
            } else if parts.len() >= 4 {
                running.push(container_line(
                    parts[0],
                    parts[1],
                    parts[3],
                    parts[2],
                    parts.get(4).copied().unwrap_or(""),
                ));
            }
        }
    }
    if running.is_empty() && stopped.is_empty() {
        // Plain table: slice rows by header column offsets.
        let Some(header) = lines.first() else {
            return Verdict::Passthrough;
        };
        if !header.starts_with("CONTAINER ID") {
            return Verdict::Unclaimed;
        }
        let cols: Vec<usize> = ["IMAGE", "COMMAND", "CREATED", "STATUS", "PORTS", "NAMES"]
            .iter()
            .filter_map(|c| header.find(c))
            .collect();
        if cols.len() < 6 {
            return Verdict::Unclaimed;
        }
        for line in &lines[1..] {
            let cell = |from: usize, to: usize| -> &str {
                if from >= line.len() {
                    ""
                } else {
                    line[from..to.min(line.len())].trim()
                }
            };
            let id = cell(0, cols[0]);
            let image = cell(cols[0], cols[1]);
            let status = cell(cols[3], cols[4]);
            let ports = cell(cols[4], cols[5]);
            let name = cell(cols[5], line.len());
            let entry = container_line(id, name, image, status, ports);
            if status.starts_with("Up") || all && !status.starts_with("Exited") {
                if status.starts_with("Exited") || status.starts_with("Created") {
                    stopped.push(entry);
                } else {
                    running.push(entry);
                }
            } else {
                stopped.push(entry);
            }
        }
    }
    let mut body = format!("[docker] {} running:\n", running.len());
    if !all && stopped.is_empty() {
        body = format!("[docker] {} containers:\n", running.len());
    }
    body.push_str(&capped(running.clone(), "more"));
    if running.len() > MAX_ITEMS {
        // capped() already appended the overflow line.
    }
    if !stopped.is_empty() {
        let _ = write!(
            body,
            "\n[docker] {} stopped/exited:\n{}",
            stopped.len(),
            capped(stopped, "more")
        );
    }
    done(body.trim_end().to_string())
}

fn docker_images(out: &str) -> Verdict {
    let lines: Vec<String> = clean_lines(out)
        .into_iter()
        .filter(|l| !l.trim().is_empty())
        .collect();
    let mut images: Vec<(String, String)> = Vec::new();
    for line in &lines {
        if line.contains('\t') {
            let parts: Vec<&str> = line.split('\t').collect();
            if parts.len() >= 2 {
                images.push((parts[0].to_string(), parts[1].to_string()));
            }
        }
    }
    if images.is_empty() {
        let Some(header) = lines.first() else {
            return Verdict::Passthrough;
        };
        if !header.starts_with("REPOSITORY") {
            return Verdict::Unclaimed;
        }
        let tag_at = header.find("TAG").unwrap_or(0);
        let size_at = header.rfind("SIZE").unwrap_or(header.len());
        for line in &lines[1..] {
            let repo = line[..tag_at.min(line.len())].trim();
            let rest: Vec<&str> = line[tag_at.min(line.len())..].split_whitespace().collect();
            let tag = rest.first().copied().unwrap_or("");
            let size = if size_at < line.len() {
                line[size_at..].trim()
            } else {
                rest.last().copied().unwrap_or("")
            };
            images.push((format!("{repo}:{tag}"), size.to_string()));
        }
    }
    if images.is_empty() {
        return Verdict::Unclaimed;
    }
    let mut total_mb = 0.0f64;
    for (_, size) in &images {
        if let Some(n) = size
            .strip_suffix("GB")
            .and_then(|x| x.trim().parse::<f64>().ok())
        {
            total_mb += n * 1024.0;
        } else if let Some(n) = size
            .strip_suffix("MB")
            .and_then(|x| x.trim().parse::<f64>().ok())
        {
            total_mb += n;
        }
    }
    let total_display = if total_mb > 1024.0 {
        format!("{:.1}GB", total_mb / 1024.0)
    } else {
        format!("{total_mb:.0}MB")
    };
    let mut body = format!("[docker] {} images ({total_display})\n", images.len());
    let entries: Vec<String> = images
        .iter()
        .map(|(image, size)| format!("  {image} [{size}]"))
        .collect();
    let total = entries.len();
    body.push_str(&join_overflow(
        &entries.into_iter().take(50).collect::<Vec<_>>(),
        total,
        50,
        "more",
    ));
    done(body)
}

fn compose_ps(out: &str) -> Verdict {
    let lines: Vec<String> = clean_lines(out)
        .into_iter()
        .filter(|l| !l.trim().is_empty())
        .collect();
    if lines.is_empty() {
        return done("[compose] 0 services".to_string());
    }
    let mut entries: Vec<String> = Vec::new();
    for line in &lines {
        if line.contains('\t') {
            let parts: Vec<&str> = line.split('\t').collect();
            if parts.len() >= 4 {
                let short = parts[1].split('/').next_back().unwrap_or(parts[1]);
                let compact = compact_ports(parts[3]);
                let suffix = if compact == "-" {
                    String::new()
                } else {
                    format!(" [{compact}]")
                };
                entries.push(format!("  {} ({}) {}{}", parts[0], short, parts[2], suffix));
            }
        }
    }
    if entries.is_empty() {
        // Plain compose table: NAME IMAGE COMMAND SERVICE
        // CREATED STATUS PORTS — keep name/status/ports.
        let Some(header) = lines.first() else {
            return Verdict::Passthrough;
        };
        if !header.starts_with("NAME") {
            return Verdict::Unclaimed;
        }
        let image_at = header.find("IMAGE").unwrap_or(0);
        let status_at = header.find("STATUS").unwrap_or(0);
        let ports_at = header.rfind("PORTS").unwrap_or(header.len());
        for line in &lines[1..] {
            let name = line[..image_at.min(line.len())].trim();
            let image = line[image_at.min(line.len())..]
                .split_whitespace()
                .next()
                .unwrap_or("");
            let short = image.split('/').next_back().unwrap_or(image);
            let status = if status_at < line.len() {
                line[status_at..ports_at.min(line.len())].trim()
            } else {
                ""
            };
            let ports = if ports_at < line.len() {
                line[ports_at..].trim()
            } else {
                ""
            };
            let compact = compact_ports(ports);
            let suffix = if compact == "-" {
                String::new()
            } else {
                format!(" [{compact}]")
            };
            entries.push(format!("  {name} ({short}) {status}{suffix}"));
        }
    }
    if entries.is_empty() {
        return Verdict::Unclaimed;
    }
    let total = entries.len();
    done(format!(
        "[compose] {total} services:\n{}",
        join_overflow(
            &entries.into_iter().take(MAX_ITEMS).collect::<Vec<_>>(),
            total,
            MAX_ITEMS,
            "more"
        )
    ))
}

fn compose_build(out: &str) -> Verdict {
    if out.trim().is_empty() {
        return done("[compose] Build: no output".to_string());
    }
    let lines = clean_lines(out);
    let mut body = String::new();
    if let Some(line) = lines
        .iter()
        .find(|l| l.contains("Building") && l.contains("FINISHED"))
        .or_else(|| lines.iter().find(|l| l.contains("Building")))
    {
        let _ = writeln!(body, "[compose] {}", line.trim());
    } else if lines
        .iter()
        .any(|l| l.contains("ERROR") || l.contains("error:"))
    {
        body.push_str("[compose] Build:\n");
        for line in lines
            .iter()
            .filter(|l| l.contains("ERROR") || l.contains("error:"))
            .take(10)
        {
            let _ = writeln!(body, "  {}", line.trim());
        }
        return done(body.trim_end().to_string());
    } else {
        return Verdict::Unclaimed;
    }
    let mut services: Vec<String> = Vec::new();
    for line in &lines {
        if let Some(start) = line.find('[')
            && let Some(end) = line[start + 1..].find(']')
        {
            let svc = line[start + 1..start + 1 + end]
                .split_whitespace()
                .next()
                .unwrap_or("");
            if !svc.is_empty() && svc != "+" && !services.contains(&svc.to_string()) {
                services.push(svc.to_string());
            }
        }
    }
    if !services.is_empty() {
        let _ = writeln!(body, "  Services: {}", services.join(", "));
    }
    let steps = lines
        .iter()
        .filter(|l| l.trim_start().starts_with("=> "))
        .count();
    if steps > 0 {
        let _ = write!(body, "  Steps: {steps}");
    }
    done(body.trim_end().to_string())
}

/// Log dedup: consecutive duplicates collapse with
/// `(xN)`, tail cap 100 lines (upstream `--tail 100`
/// injection + log dedup; semantic on full output).
pub(super) fn log_compact(out: &str) -> String {
    let lines = clean_lines(out);
    let mut deduped: Vec<String> = Vec::new();
    let mut run = 0usize;
    for line in &lines {
        if deduped.last().is_some_and(|l| l == line) {
            run += 1;
        } else {
            if run > 0
                && let Some(last) = deduped.last_mut()
            {
                *last = format!("{last} (x{})", run + 1);
            }
            run = 0;
            deduped.push(line.clone());
        }
    }
    if run > 0
        && let Some(last) = deduped.last_mut()
    {
        *last = format!("{last} (x{})", run + 1);
    }
    if deduped.len() > 100 {
        let omitted = deduped.len() - 100;
        let mut kept = vec![format!("... ({omitted} earlier lines omitted)")];
        kept.extend(deduped[deduped.len() - 100..].iter().cloned());
        return kept.join("\n");
    }
    join_trimmed(&deduped)
}

// --- kubectl / oc ---

fn kubectl(args: &[String], out: &str) -> Verdict {
    let sub = args.first().map_or("", String::as_str);
    match sub {
        "get" => {
            let resource = args.get(1).map_or("", String::as_str);
            match resource {
                "pods" | "pod" | "po" => kubectl_pods(out),
                "services" | "service" | "svc" => kubectl_services(out),
                _ => Verdict::Unclaimed,
            }
        }
        "logs" => done(format!(
            "Logs for {}:\n{}",
            args.get(1).map_or("", String::as_str),
            log_compact(out)
        )),
        "describe" | "top" => diag_keep(out),
        _ => Verdict::Unclaimed,
    }
}

fn diag_keep(out: &str) -> Verdict {
    let lines = clean_lines(out);
    let kept: Vec<String> = lines
        .iter()
        .filter(|l| {
            let t = l.trim_start();
            t.starts_with("Name:")
                || t.starts_with("Namespace:")
                || t.starts_with("Status:")
                || t.starts_with("Warning")
                || t.contains("Error")
                || t.contains("CrashLoop")
                || t.starts_with("Events:")
        })
        .cloned()
        .collect();
    if kept.is_empty() {
        Verdict::Unclaimed
    } else {
        done(kept.join("\n"))
    }
}

/// JSON tier byte-shaped upstream; plain table semantic.
#[derive(Default)]
struct PodCounts {
    total: usize,
    running: usize,
    pending: usize,
    failed: usize,
    restarts: i64,
    issues: Vec<String>,
}

fn count_pods_json(out: &str) -> Option<Result<PodCounts, Verdict>> {
    let Ok(v) = serde_json::from_str::<Value>(out.trim()) else {
        return None;
    };
    let pods = v["items"].as_array()?;
    let mut counts = PodCounts::default();
    if pods.is_empty() {
        return Some(Err(done("No pods found".to_string())));
    }
    counts.total = pods.len();
    for pod in pods {
        let ns = pod["metadata"]["namespace"].as_str().unwrap_or("-");
        let name = pod["metadata"]["name"].as_str().unwrap_or("-");
        let phase = pod["status"]["phase"].as_str().unwrap_or("Unknown");
        if let Some(containers) = pod["status"]["containerStatuses"].as_array() {
            for c in containers {
                counts.restarts += c["restartCount"].as_i64().unwrap_or(0);
            }
        }
        match phase {
            "Running" => counts.running += 1,
            "Pending" => {
                counts.pending += 1;
                counts.issues.push(format!("{ns}/{name} Pending"));
            }
            "Failed" | "Error" => {
                counts.failed += 1;
                counts.issues.push(format!("{ns}/{name} {phase}"));
            }
            _ => {
                if let Some(containers) = pod["status"]["containerStatuses"].as_array() {
                    for c in containers {
                        if let Some(w) = c["state"]["waiting"]["reason"].as_str()
                            && (w.contains("CrashLoop") || w.contains("Error"))
                        {
                            counts.failed += 1;
                            counts.issues.push(format!("{ns}/{name} {w}"));
                        }
                    }
                }
            }
        }
    }
    Some(Ok(counts))
}

fn count_pods_plain(out: &str) -> Result<PodCounts, Verdict> {
    let mut counts = PodCounts::default();
    let lines: Vec<String> = clean_lines(out)
        .into_iter()
        .filter(|l| !l.trim().is_empty())
        .collect();
    let Some(header) = lines.first() else {
        return Err(Verdict::Passthrough);
    };
    if !header.contains("NAME") || !header.contains("STATUS") {
        return Err(Verdict::Unclaimed);
    }
    let has_ns = header.starts_with("NAMESPACE");
    for line in &lines[1..] {
        let parts: Vec<&str> = line.split_whitespace().collect();
        let (ns, name, status, restart_col) = if has_ns && parts.len() >= 6 {
            (parts[0], parts[1], parts[3], parts[4])
        } else if parts.len() >= 5 {
            ("-", parts[0], parts[2], parts[3])
        } else {
            continue;
        };
        counts.total += 1;
        counts.restarts += restart_col.parse::<i64>().unwrap_or(0);
        match status {
            "Running" | "Completed" | "Succeeded" => counts.running += 1,
            "Pending" | "ContainerCreating" => {
                counts.pending += 1;
                counts.issues.push(format!("{ns}/{name} {status}"));
            }
            _ => {
                counts.failed += 1;
                counts.issues.push(format!("{ns}/{name} {status}"));
            }
        }
    }
    if counts.total == 0 {
        return Err(Verdict::Unclaimed);
    }
    Ok(counts)
}

fn render_pods(counts: PodCounts) -> Verdict {
    let PodCounts {
        total,
        running,
        pending,
        failed,
        restarts,
        issues,
    } = counts;
    let mut parts = Vec::new();
    if running > 0 {
        parts.push(format!("{running}"));
    }
    if pending > 0 {
        parts.push(format!("{pending} pending"));
    }
    if failed > 0 {
        parts.push(format!("{failed} [x]"));
    }
    if restarts > 0 {
        parts.push(format!("{restarts} restarts"));
    }
    let mut body = format!("{total} pods: {}", parts.join(", "));
    if !issues.is_empty() {
        body.push_str("\n[warn] Issues:\n");
        let issue_total = issues.len();
        body.push_str(&join_overflow(
            &issues
                .into_iter()
                .take(10)
                .map(|i| format!("  {i}"))
                .collect::<Vec<_>>(),
            issue_total,
            10,
            "more",
        ));
    }
    done(body)
}

fn kubectl_pods(out: &str) -> Verdict {
    let counts = match count_pods_json(out) {
        Some(Ok(counts)) => counts,
        Some(Err(verdict)) => return verdict,
        None => match count_pods_plain(out) {
            Ok(counts) => counts,
            Err(verdict) => return verdict,
        },
    };
    render_pods(counts)
}

fn kubectl_services(out: &str) -> Verdict {
    if let Ok(v) = serde_json::from_str::<Value>(out.trim())
        && let Some(services) = v["items"].as_array()
    {
        if services.is_empty() {
            return done("No services found".to_string());
        }
        let entries: Vec<String> = services
            .iter()
            .map(|svc| {
                let ports: Vec<String> =
                    svc["spec"]["ports"]
                        .as_array()
                        .map_or_else(Vec::new, |arr| {
                            arr.iter()
                                .map(|p| {
                                    let port = p["port"].as_i64().unwrap_or(0);
                                    let target = p["targetPort"]
                                        .as_i64()
                                        .or_else(|| {
                                            p["targetPort"].as_str().and_then(|x| x.parse().ok())
                                        })
                                        .unwrap_or(port);
                                    if port == target {
                                        format!("{port}")
                                    } else {
                                        format!("{port}→{target}")
                                    }
                                })
                                .collect()
                        });
                format!(
                    "  {}/{} {} [{}]",
                    svc["metadata"]["namespace"].as_str().unwrap_or("-"),
                    svc["metadata"]["name"].as_str().unwrap_or("-"),
                    svc["spec"]["type"].as_str().unwrap_or("-"),
                    ports.join(",")
                )
            })
            .collect();
        let total = entries.len();
        return done(format!(
            "{total} services:\n{}",
            join_overflow(
                &entries.into_iter().take(MAX_ITEMS).collect::<Vec<_>>(),
                total,
                MAX_ITEMS,
                "more"
            )
        ));
    }
    // Plain table: [NAMESPACE] NAME TYPE CLUSTER-IP
    // EXTERNAL-IP PORT(S) AGE
    let lines: Vec<String> = clean_lines(out)
        .into_iter()
        .filter(|l| !l.trim().is_empty())
        .collect();
    let Some(header) = lines.first() else {
        return Verdict::Passthrough;
    };
    if !header.contains("NAME") || !header.contains("CLUSTER-IP") {
        return Verdict::Unclaimed;
    }
    let has_ns = header.starts_with("NAMESPACE");
    let mut entries = Vec::new();
    for line in &lines[1..] {
        let parts: Vec<&str> = line.split_whitespace().collect();
        let (scope, label, kind, port_list) = if has_ns && parts.len() >= 7 {
            (parts[0], parts[1], parts[2], parts[5])
        } else if parts.len() >= 6 {
            ("-", parts[0], parts[1], parts[4])
        } else {
            continue;
        };
        entries.push(format!("  {scope}/{label} {kind} [{port_list}]"));
    }
    if entries.is_empty() {
        return Verdict::Unclaimed;
    }
    let total = entries.len();
    done(format!(
        "{total} services:\n{}",
        join_overflow(
            &entries.into_iter().take(MAX_ITEMS).collect::<Vec<_>>(),
            total,
            MAX_ITEMS,
            "more"
        )
    ))
}
