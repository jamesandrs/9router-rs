//! Cloud/container: aws, docker, kubectl/oc, psql.
//! Adapted from pin `src/cmds/cloud/{aws_cmd,container,
//! psql_cmd}.rs`. Byte-shaped on shaped input (aws JSON
//! filters, kubectl `-o json` pods/services, docker
//! `--format` tab rows, compose tab rows, psql table/
//! expanded). Semantic on plain tables (upstream injects
//! `--output json` / `--format` / `-o json`). Secrets:
//! `secretsmanager get-secret-value` never emits the
//! secret value; generic aws JSON is key-redacted;
//! psql secret-named columns are masked. Error-shaped
//! output is handled by the shell passthrough.

use super::super::{Verdict, asks_help};
use super::{capped, clean_lines, join_overflow, join_trimmed, redact_json, secret_key};
use serde_json::Value;
use std::fmt::Write as _;

const MAX_ITEMS: usize = 20;

pub(super) fn handle(prog: &str, args: &[String], out: &str) -> (&'static str, Verdict) {
    if asks_help(args) {
        return ("cloud", Verdict::Passthrough);
    }
    match prog {
        "aws" => ("aws", aws(args, out)),
        "docker" | "kubectl" | "oc" => super::container::handle(prog, args, out),
        "psql" => ("psql", psql(out)),
        _ => ("cloud", Verdict::Unclaimed),
    }
}

fn done(body: String) -> Verdict {
    if body.trim().is_empty() {
        Verdict::Passthrough
    } else {
        Verdict::Transformed(body)
    }
}

fn s<'a>(v: &'a Value, key: &str) -> &'a str {
    v[key].as_str().unwrap_or("?")
}

fn shorten_arn(arn: &str) -> &str {
    let slash = arn.rsplit('/').next().unwrap_or(arn);
    if slash == arn {
        arn.rsplit(':').next().unwrap_or(arn)
    } else {
        slash
    }
}

fn aws_compute(svc: &str, op: &str, v: &Value) -> Option<String> {
    match (svc, op) {
        ("sts", "get-caller-identity") => Some(format!("AWS: {} {}", s(v, "Account"), s(v, "Arn"))),
        ("ec2", "describe-instances") => aws_ec2(v),
        ("ecs", "list-services") => v["serviceArns"].as_array().map(|arns| {
            capped(
                arns.iter()
                    .map(|a| shorten_arn(a.as_str().unwrap_or("?")).to_string())
                    .collect(),
                "services",
            )
        }),
        ("ecs", "describe-services") => v["services"].as_array().map(|svcs| {
            capped(
                svcs.iter()
                    .map(|svc| {
                        format!(
                            "{} {} {}/{} ({})",
                            s(svc, "serviceName"),
                            s(svc, "status"),
                            svc["runningCount"].as_i64().unwrap_or(0),
                            svc["desiredCount"].as_i64().unwrap_or(0),
                            s(svc, "launchType")
                        )
                    })
                    .collect(),
                "services",
            )
        }),
        ("ecs", "describe-tasks") => v["tasks"].as_array().map(|tasks| {
            capped(
                tasks
                    .iter()
                    .map(|t| {
                        format!(
                            "{} {} {}",
                            shorten_arn(s(t, "taskArn")),
                            s(t, "lastStatus"),
                            shorten_arn(s(t, "taskDefinitionArn"))
                        )
                    })
                    .collect(),
                "tasks",
            )
        }),
        ("rds", "describe-db-instances") => v["DBInstances"].as_array().map(|dbs| {
            capped(
                dbs.iter()
                    .map(|db| {
                        format!(
                            "{} {} {} {} {} {}:{}",
                            s(db, "DBInstanceIdentifier"),
                            s(db, "Engine"),
                            s(db, "EngineVersion"),
                            s(db, "DBInstanceClass"),
                            s(db, "DBInstanceStatus"),
                            db["Endpoint"]["Address"].as_str().unwrap_or("-"),
                            db["Endpoint"]["Port"].as_i64().unwrap_or(0)
                        )
                    })
                    .collect(),
                "instances",
            )
        }),
        ("cloudformation", "list-stacks") => aws_cfn(v, "StackSummaries"),
        ("cloudformation", "describe-stacks") => aws_cfn(v, "Stacks"),
        ("cloudformation", "describe-stack-events") => aws_cfn_events(v),
        _ => None,
    }
}

fn aws_data(svc: &str, op: &str, v: &Value) -> Option<String> {
    match (svc, op) {
        ("lambda", "list-functions") => v["Functions"].as_array().map(|fns| {
            capped(
                fns.iter()
                    .map(|f| {
                        format!(
                            "{} {} {}MB {}s",
                            s(f, "FunctionName"),
                            s(f, "Runtime"),
                            f["MemorySize"].as_i64().unwrap_or(0),
                            f["Timeout"].as_i64().unwrap_or(0)
                        )
                    })
                    .collect(),
                "functions",
            )
        }),
        ("lambda", "get-function") => {
            let cfg = &v["Configuration"];
            Some(format!(
                "{} {} {}MB {}s {}",
                s(cfg, "FunctionName"),
                s(cfg, "Runtime"),
                cfg["MemorySize"].as_i64().unwrap_or(0),
                cfg["Timeout"].as_i64().unwrap_or(0),
                s(cfg, "Handler")
            ))
        }
        ("iam", "list-roles") => v["Roles"].as_array().map(|roles| {
            capped(
                roles
                    .iter()
                    .map(|r| format!("{} {}", s(r, "RoleName"), s(r, "Arn")))
                    .collect(),
                "roles",
            )
        }),
        ("iam", "list-users") => v["Users"].as_array().map(|users| {
            capped(
                users
                    .iter()
                    .map(|u| format!("{} {}", s(u, "UserName"), s(u, "Arn")))
                    .collect(),
                "users",
            )
        }),
        ("logs", "get-log-events" | "filter-log-events") => aws_log_events(v),
        ("dynamodb", "scan" | "query") => v["Items"].as_array().map(|items| {
            let mut lines = vec![format!("DynamoDB: {} items", items.len())];
            for item in items.iter().take(MAX_ITEMS) {
                let mut item = item.clone();
                redact_json(&mut item);
                lines.push(format!(
                    "  {}",
                    serde_json::to_string(&unwrap_ddb(&item)).unwrap_or_default()
                ));
            }
            if items.len() > MAX_ITEMS {
                lines.push(format!("  … +{} more items", items.len() - MAX_ITEMS));
            }
            lines.join("\n")
        }),
        ("s3api", "list-objects-v2") => v["Contents"].as_array().map(|objs| {
            let mut lines = vec![format!("S3: {} objects", objs.len())];
            for obj in objs.iter().take(MAX_ITEMS) {
                lines.push(format!(
                    "  {} ({}B)",
                    s(obj, "Key"),
                    obj["Size"].as_i64().unwrap_or(0)
                ));
            }
            if objs.len() > MAX_ITEMS {
                lines.push(format!("  … +{} more objects", objs.len() - MAX_ITEMS));
            }
            lines.join("\n")
        }),
        _ => None,
    }
}

fn aws_misc(svc: &str, op: &str, v: &Value) -> Option<String> {
    match (svc, op) {
        ("eks", "describe-cluster") => {
            let c = &v["cluster"];
            Some(format!(
                "EKS: {} {} {} {}",
                s(c, "name"),
                s(c, "status"),
                s(c, "version"),
                s(c, "endpoint")
            ))
        }
        ("sqs", "receive-message") => v["Messages"].as_array().map(|msgs| {
            let mut lines = vec![format!("SQS: {} messages", msgs.len())];
            for msg in msgs.iter().take(MAX_ITEMS) {
                lines.push(format!("  {}", s(msg, "MessageId")));
            }
            lines.join("\n")
        }),
        ("ec2", "describe-security-groups") => v["SecurityGroups"].as_array().map(|groups| {
            capped(
                groups
                    .iter()
                    .map(|g| {
                        let rules =
                            g["IpPermissions"]
                                .as_array()
                                .map_or_else(String::new, |perms| {
                                    perms
                                        .iter()
                                        .map(|p| {
                                            format!(
                                                "{} {}-{}",
                                                s(p, "IpProtocol"),
                                                p["FromPort"].as_i64().unwrap_or(-1),
                                                p["ToPort"].as_i64().unwrap_or(-1)
                                            )
                                        })
                                        .collect::<Vec<_>>()
                                        .join(", ")
                                });
                        format!("{} {} [{}]", s(g, "GroupId"), s(g, "GroupName"), rules)
                    })
                    .collect(),
                "security groups",
            )
        }),
        _ => None,
    }
}

fn aws_specialized(svc: &str, op: &str, v: &Value) -> Option<String> {
    aws_compute(svc, op, v)
        .or_else(|| aws_data(svc, op, v))
        .or_else(|| aws_misc(svc, op, v))
}

fn aws(args: &[String], out: &str) -> Verdict {
    let svc = args.first().map_or("", String::as_str);
    let op = args.get(1).map_or("", String::as_str);
    // Text operations first (no JSON upstream either).
    match (svc, op) {
        ("s3", "ls") => return aws_s3_ls(out),
        ("s3", "sync" | "cp" | "mv" | "rm") => return aws_s3_transfer(out),
        ("secretsmanager", "get-secret-value") => return aws_secret(out),
        // Credential display: transform so the ops-shell
        // redaction masks key ids / secret values.
        ("configure", _) => return done(join_trimmed(&clean_lines(out))),
        _ => {}
    }
    let Ok(mut v) = serde_json::from_str::<Value>(out.trim()) else {
        return Verdict::Unclaimed;
    };
    let body = aws_specialized(svc, op, &v);
    if let Some(body) = body {
        return done(body);
    }
    // Generic structured op: compact JSON, values
    // preserved except secret-named keys (upstream
    // json_cmd compact depth 4; minify is semantic).
    let structured = op.starts_with("describe-")
        || op.starts_with("list-")
        || op.starts_with("get-")
        || matches!(op, "scan" | "query" | "receive-message");
    if structured {
        redact_json(&mut v);
        if let Ok(compact) = serde_json::to_string(&v) {
            return done(compact);
        }
    }
    Verdict::Unclaimed
}

fn aws_ec2(v: &Value) -> Option<String> {
    let reservations = v["Reservations"].as_array()?;
    let mut instances = Vec::new();
    for res in reservations {
        if let Some(insts) = res["Instances"].as_array() {
            for inst in insts {
                let name = inst["Tags"]
                    .as_array()
                    .and_then(|tags| tags.iter().find(|t| t["Key"].as_str() == Some("Name")))
                    .and_then(|t| t["Value"].as_str())
                    .unwrap_or("-");
                let sgs: Vec<&str> = inst["SecurityGroups"]
                    .as_array()
                    .map_or_else(Vec::new, |arr| {
                        arr.iter().filter_map(|g| g["GroupId"].as_str()).collect()
                    });
                instances.push(format!(
                    "{} {} {} {} pub:{} vpc:{} subnet:{} sg:[{}] ({})",
                    s(inst, "InstanceId"),
                    inst["State"]["Name"].as_str().unwrap_or("?"),
                    s(inst, "InstanceType"),
                    inst["PrivateIpAddress"].as_str().unwrap_or("-"),
                    inst["PublicIpAddress"].as_str().unwrap_or("-"),
                    inst["VpcId"].as_str().unwrap_or("-"),
                    inst["SubnetId"].as_str().unwrap_or("-"),
                    if sgs.is_empty() {
                        "-".to_string()
                    } else {
                        sgs.join(",")
                    },
                    name
                ));
            }
        }
    }
    let total = instances.len();
    let mut lines = vec![format!("EC2: {total} instances")];
    for inst in instances.iter().take(MAX_ITEMS) {
        lines.push(format!("  {inst}"));
    }
    if total > MAX_ITEMS {
        lines.push(format!("  … +{} more", total - MAX_ITEMS));
    }
    Some(lines.join("\n"))
}

fn aws_cfn(v: &Value, key: &str) -> Option<String> {
    let stacks = v[key].as_array()?;
    let mut lines = Vec::new();
    for stack in stacks.iter().take(MAX_ITEMS) {
        let date = stack["LastUpdatedTime"]
            .as_str()
            .or_else(|| stack["CreationTime"].as_str())
            .unwrap_or("?");
        lines.push(format!(
            "{} {} {}",
            s(stack, "StackName"),
            s(stack, "StackStatus"),
            &date[..10.min(date.len())]
        ));
        if let Some(outputs) = stack["Outputs"].as_array() {
            for out in outputs {
                lines.push(format!(
                    "  {}={}",
                    s(out, "OutputKey"),
                    s(out, "OutputValue")
                ));
            }
        }
    }
    Some(join_overflow(&lines, stacks.len(), MAX_ITEMS, "stacks"))
}

fn aws_cfn_events(v: &Value) -> Option<String> {
    let events = v["StackEvents"].as_array()?;
    let mut failed = Vec::new();
    let mut failed_count = 0usize;
    let mut success_count = 0usize;
    for event in events {
        let status = s(event, "ResourceStatus");
        if status.contains("FAILED") || status.contains("ROLLBACK") {
            failed_count += 1;
            if failed.len() < MAX_ITEMS {
                let ts = event["Timestamp"].as_str().unwrap_or("?");
                let rtype = s(event, "ResourceType")
                    .strip_prefix("AWS::")
                    .unwrap_or_else(|| s(event, "ResourceType"));
                let mut line = format!(
                    "{} {} {} {}",
                    &ts[..10.min(ts.len())],
                    s(event, "LogicalResourceId"),
                    rtype,
                    status
                );
                if let Some(reason) = event["ResourceStatusReason"].as_str()
                    && !reason.is_empty()
                {
                    let _ = write!(line, " REASON: {reason}");
                }
                failed.push(line);
            }
        } else {
            success_count += 1;
        }
    }
    let mut lines = vec![format!(
        "CloudFormation: {} events ({failed_count} failed, {success_count} successful)",
        events.len()
    )];
    if !failed.is_empty() {
        lines.push("--- FAILURES ---".to_string());
        lines.extend(failed.iter().map(|f| format!("  {f}")));
    }
    if success_count > 0 {
        lines.push(format!("+ {success_count} successful resources"));
    }
    Some(lines.join("\n"))
}

fn aws_log_events(v: &Value) -> Option<String> {
    let events = v["events"].as_array()?;
    let mut lines = Vec::new();
    for event in events.iter().take(50) {
        let msg = event["message"].as_str().unwrap_or("").trim_end();
        let compact = if msg.starts_with('{') {
            serde_json::from_str::<Value>(msg)
                .ok()
                .and_then(|mut parsed| {
                    redact_json(&mut parsed);
                    serde_json::to_string(&parsed).ok()
                })
                .unwrap_or_else(|| msg.to_string())
        } else {
            msg.to_string()
        };
        lines.push(compact);
    }
    if events.len() > 50 {
        lines.push(format!("… +{} more events", events.len() - 50));
    }
    Some(lines.join("\n"))
}

/// `DynamoDB` typed-value unwrap (`S`/`N`/`BOOL`/`NULL`/`L`/`M`/`SS`/`NS`),
/// depth-capped; other shapes pass through.
fn unwrap_ddb(v: &Value) -> Value {
    match v {
        Value::Object(map) if map.len() == 1 => {
            let (key, val) = map.iter().next().unwrap();
            match key.as_str() {
                "S" | "N" | "BOOL" | "SS" | "NS" => val.clone(),
                "NULL" => Value::Null,
                "L" => Value::Array(
                    val.as_array()
                        .map_or_else(Vec::new, |items| items.iter().map(unwrap_ddb).collect()),
                ),
                "M" => unwrap_ddb(val),
                _ => v.clone(),
            }
        }
        Value::Object(map) => Value::Object(
            map.iter()
                .map(|(k, val)| (k.clone(), unwrap_ddb(val)))
                .collect(),
        ),
        Value::Array(items) => Value::Array(items.iter().map(unwrap_ddb).collect()),
        _ => v.clone(),
    }
}

fn aws_s3_ls(out: &str) -> Verdict {
    let lines: Vec<String> = clean_lines(out)
        .into_iter()
        .filter(|l| !l.trim().is_empty())
        .collect();
    if lines.is_empty() {
        return Verdict::Passthrough;
    }
    let limit = MAX_ITEMS + 10;
    if lines.len() > limit {
        done(format!(
            "{}\n… +{} more items",
            lines[..limit].join("\n"),
            lines.len() - limit
        ))
    } else {
        done(lines.join("\n"))
    }
}

fn aws_s3_transfer(out: &str) -> Verdict {
    let lines = clean_lines(out);
    let done_count = lines
        .iter()
        .filter(|l| {
            let t = l.trim_start();
            t.starts_with("upload:") || t.starts_with("download:") || t.starts_with("copy:")
        })
        .count();
    let errors: Vec<&String> = lines
        .iter()
        .filter(|l| l.contains("error") || l.contains("Error") || l.contains("failed"))
        .collect();
    if done_count == 0 && errors.is_empty() {
        return Verdict::Unclaimed;
    }
    let mut body = format!("s3: {done_count} transferred");
    for err in errors.iter().take(10) {
        let _ = write!(body, "\n{}", err.trim());
    }
    done(body)
}

/// Never emit the secret: name/ARN/version only, both
/// JSON and plain shapes.
fn aws_secret(out: &str) -> Verdict {
    if let Ok(v) = serde_json::from_str::<Value>(out.trim()) {
        return done(format!(
            "aws: name={} arn={} version={} [value redacted]",
            s(&v, "Name"),
            s(&v, "ARN"),
            s(&v, "VersionId")
        ));
    }
    if out.trim().is_empty() {
        Verdict::Passthrough
    } else {
        Verdict::Transformed("aws: [value redacted]".to_string())
    }
}

// --- psql (upstream exact) ---

fn psql(out: &str) -> Verdict {
    if out.trim().is_empty() {
        return Verdict::Passthrough;
    }
    if out.contains("-[ RECORD ") {
        return done(psql_expanded(out));
    }
    if out.lines().any(|l| {
        let t = l.trim();
        t.contains("-+-") || t.contains("---+---")
    }) {
        return done(psql_table(out));
    }
    Verdict::Unclaimed
}

fn is_row_count(t: &str) -> bool {
    (t.starts_with('(') && t.ends_with(" rows)")) || (t.starts_with('(') && t.ends_with(" row)"))
}

fn psql_table(out: &str) -> String {
    let mut result: Vec<String> = Vec::new();
    let mut secret_cols: Vec<usize> = Vec::new();
    let mut data_rows = 0usize;
    let mut total_rows = 0usize;
    for line in clean_lines(out) {
        let t = line.trim();
        if t.is_empty()
            || is_row_count(t)
            || (!t.is_empty() && t.chars().all(|c| c == '-' || c == '+'))
        {
            continue;
        }
        if t.contains('|') {
            total_rows += 1;
            if total_rows > 1 {
                data_rows += 1;
            }
            if data_rows <= MAX_ITEMS || total_rows == 1 {
                let cols: Vec<&str> = t.split('|').map(str::trim).collect();
                if total_rows == 1 {
                    secret_cols = cols
                        .iter()
                        .enumerate()
                        .filter(|(_, c)| secret_key(c))
                        .map(|(i, _)| i)
                        .collect();
                    result.push(cols.join("\t"));
                } else {
                    let masked: Vec<String> = cols
                        .iter()
                        .enumerate()
                        .map(|(i, c)| {
                            if secret_cols.contains(&i) && !c.is_empty() {
                                "[REDACTED]".to_string()
                            } else {
                                (*c).to_string()
                            }
                        })
                        .collect();
                    result.push(masked.join("\t"));
                }
            }
        } else {
            result.push(t.to_string());
        }
    }
    if data_rows > MAX_ITEMS {
        result.push(format!("... +{} more rows", data_rows - MAX_ITEMS));
    }
    result.join("\n")
}

fn psql_expanded(out: &str) -> String {
    let mut result: Vec<String> = Vec::new();
    let mut pairs: Vec<String> = Vec::new();
    let mut current: Option<String> = None;
    let mut record_count = 0usize;
    for line in clean_lines(out) {
        let t = line.trim();
        if is_row_count(t) {
            continue;
        }
        if let Some(rest) = t.strip_prefix("-[ RECORD ")
            && let Some(end) = rest.find(" ]-")
        {
            if let Some(rec) = current.take()
                && record_count <= MAX_ITEMS
            {
                result.push(format!("{rec} {}", pairs.join(" ")));
            }
            pairs.clear();
            record_count += 1;
            current = Some(format!("[{}]", &rest[..end]));
        } else if t.contains('|') && current.is_some() {
            if let Some((key, val)) = t.split_once('|') {
                let key = key.trim();
                let val = if secret_key(key) {
                    "[REDACTED]"
                } else {
                    val.trim()
                };
                pairs.push(format!("{key}={val}"));
            }
        } else if !t.is_empty() && current.is_none() {
            result.push(t.to_string());
        }
    }
    if let Some(rec) = current.take()
        && record_count <= MAX_ITEMS
    {
        result.push(format!("{rec} {}", pairs.join(" ")));
    }
    if record_count > MAX_ITEMS {
        result.push(format!("... +{} more records", record_count - MAX_ITEMS));
    }
    result.join("\n")
}
