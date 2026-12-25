//! R5 fixtures. `byte_*`: shaped output matching the
//! upstream transform at pin (inline-test shapes).
//! `semantic_*`: plain output mapped where upstream
//! injects flags/exec. Provenance: rtk-ai/rtk v1.4.0
//! `53db0fe` Apache `src/cmds/` inline tests, text-only.

use super::super::super::catalog;
use super::super::compress_with_handlers;
use std::fmt::Write as _;

fn run(command: &str, stdout: &str) -> String {
    compress_with_handlers(catalog::builtin(), command, stdout, None).output
}

#[test]
fn byte_npm_filter_and_empty_ok() {
    let out = run(
        "npm run build",
        "\n> project@1.0.0 build\n> next build\n\nnpm WARN deprecated inflight@1.0.6: old\nnpm WARN deprecated glob@7.2.3: old\nnpm notice\nnpm notice New major version available\n\n   Creating an optimized production build...\n   ✓ Build completed\n",
    );
    assert_eq!(
        out,
        "> next build\n   Creating an optimized production build...\n   ✓ Build completed"
    );
    assert_eq!(run("npm install", "npm WARN old\nnpm notice hi\n"), "ok");
    // Empty stdout never synthesizes success.
    assert_eq!(run("npm install", ""), "");
}

#[test]
fn byte_pnpm_install_and_failure() {
    let out = run(
        "pnpm install",
        "Progress: resolved 10, reused 10, downloaded 0, added 0\nPackages: +42\n++++++++++++++++++++++++++++++++++++++++\nProgress: resolved 42, done\nDone in 1.2s\n",
    );
    assert!(out.contains("++++"), "{out}");
    assert!(!out.contains("Progress"), "{out}");
    let fail = run(
        "pnpm install",
        "Progress: resolved 1\n╭──────────╮\n│ Update available! 9.0.0 │\n╰──────────╯\nERR_PNPM_FETCH_404 GET https://user:tok123@registry.npmjs.org/x: Not Found - 404\n",
    );
    assert!(fail.contains("ERR_PNPM_FETCH_404"), "{fail}");
    assert!(!fail.contains("Update available"), "{fail}");
    assert!(!fail.contains("tok123"), "userinfo redacted: {fail}");
}

#[test]
fn byte_pnpm_json_list_outdated() {
    let out = run(
        "pnpm list --json",
        r#"[{"name":"my-project","version":"1.0.0","dependencies":{"express":{"version":"4.18.2"}}}]"#,
    );
    assert_eq!(
        out,
        "2 packages (2 prod / 0 dev)\n[prod]\n  my-project 1.0.0\n  express 4.18.2"
    );
    let out = run(
        "pnpm outdated --format json",
        r#"{"express":{"current":"4.18.2","latest":"4.19.0","wanted":"4.18.2"}}"#,
    );
    assert_eq!(out, "1 outdated packages (of 1)\nexpress: 4.18.2 → 4.19.0");
    // never-worse: upstream guard also returns raw {} here.
    assert_eq!(run("pnpm outdated", "{}"), "{}");
}

#[test]
fn semantic_pnpm_plain_list_and_yarn() {
    let out = run(
        "pnpm list",
        "Legend: production dependency, optional only, dev only\n\nmy-project@1.0.0 /home/user/my-project\n\ndependencies:\nreact@18.0.0\ndevDependencies:\neslint@8.0.0\n",
    );
    assert_eq!(
        out,
        "3 packages (2 prod / 1 dev)\n[prod]\n  my-project 1.0.0\n  react 18.0.0\n[dev]\n  eslint 8.0.0"
    );
    let out = run(
        "yarn install",
        "yarn install v1.22.0\n[1/4] Resolving packages...\n[2/4] Fetching packages...\nsuccess Saved lockfile.\nDone in 2.00s.\n",
    );
    assert_eq!(out, "success Saved lockfile.\nDone in 2.00s.");
}

#[test]
fn byte_bun_pkg_pm_ls_deno() {
    assert_eq!(
        run(
            "bun remove express",
            "bun remove v1.2.20 (6ad208bc)\n- express@4.18.2\n1 package removed [7.00ms]\n"
        ),
        "- express@4.18.2\n1 package removed [7.00ms]"
    );
    let out = run(
        "bun pm ls",
        "/home/u/app node_modules\n├── axios@1.6.0\n├── express@4.18.2\n└── lodash@4.17.21\n",
    );
    assert_eq!(out, "3 deps\naxios@1.6.0\nexpress@4.18.2\nlodash@4.17.21");
    assert_eq!(
        run(
            "deno check main.ts",
            "Download https://deno.land/std/mod.ts\nCheck file:///app/main.ts\nerror: Expected ';' at main.ts:5:10\n"
        ),
        "Check file:///app/main.ts\nerror: Expected ';' at main.ts:5:10"
    );
}

#[test]
fn byte_pip_json_and_semantic_plain() {
    let out = run(
        "pip list --format=json",
        r#"[{"name":"pytest","version":"7.4.0"},{"name":"requests","version":"2.31.0"},{"name":"rich","version":"13.0.0"}]"#,
    );
    assert_eq!(
        out,
        "pip list: 3 packages\n\n[P]\n  pytest (7.4.0)\n\n[R]\n  requests (2.31.0)\n  rich (13.0.0)"
    );
    let out = run(
        "pip list --outdated --format=json",
        r#"[{"name":"requests","version":"2.31.0","latest_version":"2.32.0","latest_filetype":"wheel"},{"name":"pytest","version":"7.4.0","latest_version":"8.0.0","latest_filetype":"wheel"}]"#,
    );
    assert!(out.contains("1. requests (2.31.0 → 2.32.0)"), "{out}");
    let plain = run(
        "pip3 list",
        "Package    Version\n---------- -------\npytest     7.4.0\nrequests   2.31.0\n",
    );
    assert!(plain.contains("pip list: 2 packages"), "{plain}");
    let install = run(
        "pip install requests",
        "Collecting requests\n  Downloading requests-2.31.0.whl (62 kB)\nInstalling collected packages: requests\nSuccessfully installed requests-2.31.0\n",
    );
    assert_eq!(install, "Successfully installed requests-2.31.0");
}

#[test]
fn semantic_uv_run_cap_and_diagnostics() {
    // uv sync stays TOML fallback (unclaimed shape).
    let sync = run("uv sync", "Resolved 8 packages in 12ms\n");
    assert_ne!(sync, "");
    let mut big = String::new();
    for i in 0..120 {
        let _ = writeln!(big, "line{i}");
    }
    let out = run("uv run script.py", &big);
    assert!(out.contains("... (70 lines omitted)"), "{out}");
    assert!(out.contains("line0") && out.contains("line119"));
    let tb = run(
        "uv run app.py",
        "Traceback (most recent call last):\n  File \"app.py\", line 10, in <module>\n    run()\n  File \"app.py\", line 5, in run\n    raise RuntimeError('kaboom')\nRuntimeError: kaboom\n",
    );
    assert!(tb.contains("File \"app.py\", line 10"), "{tb}");
    assert!(tb.contains("RuntimeError: kaboom"), "{tb}");
    assert!(!tb.contains("    run()"), "{tb}");
}

#[test]
fn byte_aws_filters_and_secret_redaction() {
    assert_eq!(
        run(
            "aws sts get-caller-identity",
            r#"{"Account":"123456789012","Arn":"arn:aws:iam::123456789012:user/dev","UserId":"AIDEXAMPLE"}"#
        ),
        "AWS: 123456789012 arn:aws:iam::123456789012:user/dev"
    );
    let secret = run(
        "aws secretsmanager get-secret-value --secret-id prod/db",
        r#"{"Name":"prod/db","ARN":"arn:aws:secretsmanager:us-east-1:1:secret:prod/db","VersionId":"v1","SecretString":"hunter2-secret"}"#,
    );
    assert!(!secret.contains("hunter2"), "{secret}");
    assert!(secret.contains("[value redacted]"), "{secret}");
    let generic = run(
        "aws configure list",
        "NAME VALUE TYPE LOCATION\naccess_key AKIAIOSFODNN7EXAMPLE env\nsecret_key wJalrXUtnFEMI/K7MDENG/bPxRfiCYEXAMPLEKEY env\n",
    );
    assert!(!generic.contains("AKIAIOSFODNN7EXAMPLE"), "{generic}");
    let ec2 = run(
        "aws ec2 describe-instances",
        r#"{"Reservations":[{"Instances":[{"InstanceId":"i-123","State":{"Name":"running"},"InstanceType":"t3.micro","PrivateIpAddress":"10.0.0.5","Tags":[{"Key":"Name","Value":"web"}]}]}]}"#,
    );
    assert!(ec2.contains("EC2: 1 instances"), "{ec2}");
    assert!(ec2.contains("i-123 running t3.micro"), "{ec2}");
    let s3 = run("aws s3 ls", "2026-12-25 10:00:00 1234 file.txt\n");
    assert_eq!(s3, "2026-12-25 10:00:00 1234 file.txt");
}

#[test]
fn byte_docker_shaped_semantic_plain() {
    let shaped = run(
        "docker ps --format x",
        "abc123def456\tweb\tUp 2 hours\tregistry.example.com/app/web:latest\t0.0.0.0:8080->80/tcp\n",
    );
    assert!(shaped.contains("[docker] 1 containers:"), "{shaped}");
    assert!(
        shaped.contains("abc123def456 web (web:latest) Up 2 hours [8080]"),
        "{shaped}"
    );
    let plain = run(
        "docker ps",
        "CONTAINER ID   IMAGE          COMMAND       CREATED       STATUS       PORTS                    NAMES\nabc123def456   app/web:latest \"nginx\"       2 hours ago   Up 2 hours   0.0.0.0:8080->80/tcp     web\n",
    );
    assert!(
        plain.contains("web (web:latest) Up 2 hours [8080]"),
        "{plain}"
    );
    let images = run(
        "docker images",
        "REPOSITORY   TAG       IMAGE ID       CREATED       SIZE\napp/web      latest    abc123         2 hours ago   120MB\nredis        7         def456         3 days ago    30MB\n",
    );
    assert!(images.contains("[docker] 2 images (150MB)"), "{images}");
    let compose = run(
        "docker compose ps",
        "web\tregistry.example.com/team/app/web:latest\tUp 2 hours\t0.0.0.0:8080->80/tcp, [::]:8080->80/tcp\ndb\tdocker.io/library/postgres:16\tUp 2 hours\t0.0.0.0:5432->5432/tcp, [::]:5432->5432/tcp\n",
    );
    assert!(compose.contains("[compose] 2 services:"), "{compose}");
    let logs = run("docker logs web", &"boot\n".repeat(10));
    assert!(logs.contains("boot (x10)"), "{logs}");
}

#[test]
fn byte_kubectl_json_semantic_plain() {
    let pods = run(
        "kubectl get pods -o json",
        r#"{"items":[{"metadata":{"namespace":"prod","name":"web-1"},"status":{"phase":"Running","containerStatuses":[{"restartCount":2}]}},{"metadata":{"namespace":"prod","name":"api-1"},"status":{"phase":"Pending"}}]}"#,
    );
    assert!(pods.contains("2 pods: 1, 1 pending, 2 restarts"), "{pods}");
    assert!(pods.contains("prod/api-1 Pending"), "{pods}");
    let plain = run(
        "kubectl get pods",
        "NAME     READY   STATUS             RESTARTS   AGE\nweb-1    1/1     Running            0          2d\napi-1    0/1     CrashLoopBackOff   5          1h\n",
    );
    assert!(plain.contains("2 pods: 1, 1 [x], 5 restarts"), "{plain}");
    assert!(plain.contains("-/api-1 CrashLoopBackOff"), "{plain}");
    let svc = run(
        "kubectl get services -o json",
        r#"{"items":[{"metadata":{"namespace":"prod","name":"web"},"spec":{"type":"ClusterIP","ports":[{"port":80,"targetPort":8080}]}}]}"#,
    );
    assert!(svc.contains("1 services:"), "{svc}");
    assert!(svc.contains("prod/web ClusterIP [80→8080]"), "{svc}");
}

#[test]
fn byte_psql_table_expanded_secret_column() {
    let table = run(
        "psql -c 'select id, name from users'",
        " id | name  \n----+-------\n  1 | alice \n  2 | bob   \n(2 rows)\n",
    );
    assert_eq!(table, "id\tname\n1\talice\n2\tbob");
    let secret = run(
        "psql -c 'select id, password from users'",
        " id | password \n----+----------\n  1 | hunter2  \n(1 row)\n",
    );
    assert!(!secret.contains("hunter2"), "{secret}");
    assert!(secret.contains("[REDACTED]"), "{secret}");
    let expanded = run(
        "psql -x -c 'select 1'",
        "-[ RECORD 1 ]-\nid   | 1\nname | alice\n-[ RECORD 2 ]-\nid   | 2\nname | bob\n",
    );
    assert_eq!(expanded, "[1] id=1 name=alice\n[2] id=2 name=bob");
}

#[test]
fn semantic_curl_headers_json_cap_redaction() {
    let out = run(
        "curl -i https://api.example.com/me",
        "HTTP/2 200\ncontent-type: application/json\nset-cookie: session=abc123; HttpOnly\nauthorization: Bearer tok-secret-123\n\n{\"name\":\"dev\",\"api_key\":\"sk-live-123\"}\n",
    );
    assert!(out.contains("HTTP/2 200"), "{out}");
    assert!(!out.contains("abc123"), "{out}");
    assert!(!out.contains("tok-secret-123"), "{out}");
    assert!(!out.contains("sk-live-123"), "{out}");
    assert!(out.contains("\"name\":\"dev\""), "{out}");
    let long = "x".repeat(900);
    let capped = run("curl https://example.com/big", &long);
    assert!(capped.contains("(900 bytes total)"), "{capped}");
    assert!(capped.len() < 600);
    // JSON never truncated mid-document.
    let json = format!("{{\"data\":\"{}\"}}", "y".repeat(900));
    let out = run("curl https://example.com/j", &json);
    assert_eq!(out.len(), json.len());
}

#[test]
fn semantic_wget_success_failure_stdout() {
    let ok = run(
        "wget https://example.com/file.tar.gz",
        "--2026-12-25 10:00:00--  https://example.com/file.tar.gz\nLength: 2048 (2.0K) [application/gzip]\nSaving to: 'file.tar.gz'\nfile.tar.gz saved [2048/2048]\n",
    );
    assert_eq!(ok, "example.com/file.tar.gz ok | file.tar.gz | 2.0KB");
    let fail = run(
        "wget https://user:pass123@example.com/missing?token=abc",
        "HTTP request sent, awaiting response... 404 Not Found\nERROR 404: Not Found.\n",
    );
    assert!(fail.contains("FAILED: 404 Not Found"), "{fail}");
    assert!(
        !fail.contains("pass123") && !fail.contains("token=abc"),
        "{fail}"
    );
}

#[test]
fn semantic_wrappers_smart_err_test_format() {
    let smart = run(
        "smart src/main.rs",
        "use serde::Serialize;\nuse std::fmt;\nstruct Config {}\ntrait Handler {}\nasync fn run() {}\nfn helper() {}\n",
    );
    assert!(smart.contains("Rust module"), "{smart}");
    assert!(smart.contains("uses: serde"), "{smart}");
    let err = run(
        "err cargo build",
        "Compiling app v0.1.0\nerror[E0308]: mismatched types\n  --> src/main.rs:5:10\nwarning: unused variable\nFinished dev\n",
    );
    assert!(err.contains("error[E0308]"), "{err}");
    assert!(!err.contains("Compiling"), "{err}");
    assert_eq!(run("err make", "all good\n"), "all good\n");
    let test = run(
        "test cargo test",
        "running 10 tests\ntest a ... ok\ntest b ... FAILED\nfailures: b\ntest result: FAILED. 9 passed; 1 failed\n",
    );
    assert!(test.contains("FAILED"), "{test}");
    assert_eq!(run("test -f Cargo.toml", ""), "");
    let black = run(
        "format black .",
        "would reformat: src/main.py\nreformatted src/other.py\nreformatted src/third.py\nOh no! 💥 💔 💥\n1 file would be reformatted, 3 files would be left unchanged.\n",
    );
    assert!(
        black.contains("Format (black): 1 files need formatting"),
        "{black}"
    );
    assert!(black.contains("1. main.py"), "{black}");
    let black_ok = run(
        "format black .",
        "All done! ✨ 🍰 ✨\n5 files left unchanged.\n\n\n\n\n\n\n\n\n",
    );
    assert_eq!(
        black_ok,
        "Format (black): All files formatted (5 files checked)"
    );
}

#[test]
fn excluded_meta_and_unknown_passthrough() {
    // CLI-meta reserved names stay unclaimed: no handler,
    // no TOML match, verbatim passthrough.
    for cmd in [
        "init",
        "gain",
        "config",
        "discover",
        "rewrite git status",
        "bypass git status",
        "verify",
        "learn",
        "frobnicate --all",
    ] {
        assert_eq!(run(cmd, "hello\n"), "hello\n", "{cmd}");
    }
    // Stderr appended verbatim for claimed shapes.
    let out = compress_with_handlers(
        catalog::builtin(),
        "npm run build",
        "> app@1.0.0 build\nbuilt\n",
        Some("npm ERR! something\n"),
    );
    assert!(out.output.contains("built"), "{}", out.output);
    assert!(
        out.output.ends_with("npm ERR! something\n"),
        "{}",
        out.output
    );
}

#[test]
fn semantic_gt_ast_grep_nix_plain() {
    let gt = run(
        "gt log",
        "◉  feat-branch\n│  abc1234 feat: thing\n◯  main\nHint: run gt submit\n",
    );
    assert!(gt.contains("feat-branch") && !gt.contains("Hint:"), "{gt}");
    let sg = run(
        "ast-grep run -p 'foo($A)'",
        "src/a.rs:10:5: foo(bar);\nsrc/a.rs:20:5: foo(baz);\nsrc/b.rs:3:1: foo(qux);\n",
    );
    assert!(sg.contains("3 matches"), "{sg}");
    assert!(sg.contains("src/a.rs"), "{sg}");
    let nix = run(
        "nix build",
        "copying path '/nix/store/abc' from 'https://cache.nixos.org'...\ndownloading 'https://cache.nixos.org/x.nar'\nerror: builder for '/nix/store/xyz.drv' failed with exit code 1\n",
    );
    assert!(nix.contains("error: builder"), "{nix}");
    assert!(!nix.contains("copying path"), "{nix}");
}
