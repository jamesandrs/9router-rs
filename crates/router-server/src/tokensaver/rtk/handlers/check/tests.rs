//! R4 fixtures. `byte_` tests replay upstream-shaped
//! output formats (inline-test shapes at the pin);
//! `semantic_` tests map plain output where upstream
//! injected JSON/quiet flags. Provenance per family in
//! module docs; exact summary counts asserted throughout.

use super::super::super::{Passthrough, catalog, compress_with_handlers};
use std::fmt::Write as _;

fn run(command: &str, stdout: &str) -> String {
    compress_with_handlers(catalog::builtin(), command, stdout, None).output
}

#[test]
fn byte_cargo_test_aggregate_and_failures() {
    let ok = "running 15 tests\ntest a ... ok\n\ntest result: ok. 15 passed; 0 failed; 0 ignored; \
              0 measured; 0 filtered out; finished in 0.01s\n";
    assert_eq!(
        run("cargo test", ok),
        "cargo test: 15 passed (1 suite, 0.01s)"
    );
    let fail = "running 2 tests\ntest tests::bad ... FAILED\n\nfailures:\n\n---- tests::bad stdout ----\n\
                thread 'tests::bad' panicked at src/lib.rs:10:5:\nassertion `left == right` failed\n  left: 1\n right: 2\n\n\
                failures:\n    tests::bad\n\ntest result: FAILED. 1 passed; 1 failed; 0 ignored; \
                0 measured; 0 filtered out; finished in 0.02s\n";
    let out = run("cargo test", fail);
    assert!(out.contains("FAILURES (1):"), "{out}");
    assert!(out.contains("tests::bad stdout"), "{out}");
    assert!(out.contains("src/lib.rs:10:5"), "{out}");
    assert!(
        out.contains("test result: FAILED. 1 passed; 1 failed"),
        "{out}"
    );
}

#[test]
fn byte_cargo_build_clippy_nextest() {
    let build = "   Compiling foo v0.1.0\n   Compiling bar v0.2.0\n    Finished dev [unoptimized] target(s) in 1.00s\n";
    assert_eq!(
        run("cargo build", build),
        "cargo build (2 crates compiled)\nFinished dev [unoptimized] target(s) in 1.00s"
    );
    let clippy = "    Checking foo v0.1.0\nwarning: unused variable: `x`\n  --> src/main.rs:3:9\n   |\n3 |     let x = 1;\n   |         ^\n   |\n   = note: `#[warn(unused_variables)]` on by default\n\n    Finished dev target(s) in 0.50s\n";
    let out = run("cargo clippy", clippy);
    assert!(
        out.starts_with("cargo clippy: 0 errors, 1 warnings"),
        "{out}"
    );
    assert!(out.contains("src/main.rs:3:9"), "{out}");
    assert_eq!(
        run(
            "cargo clippy",
            "    Checking foo v0.1.0\n    Finished dev target(s) in 0.50s\n"
        ),
        "cargo clippy: No issues found"
    );
    let nextest = "Starting 50 tests across 2 binaries (3 tests skipped)\n        PASS [   0.010s] foo tests::a\n\
                   Summary [   0.500s] 50 tests run: 50 passed, 3 skipped\n";
    assert_eq!(
        run("cargo nextest run", nextest),
        "cargo nextest: 50 passed, 3 skipped (2 binaries, 0.500s)"
    );
    // Empty stdout never synthesizes success (stderr separate).
    let out = compress_with_handlers(catalog::builtin(), "cargo build", "", Some("error: boom\n"));
    assert_eq!(out.output, "error: boom\n");
    assert_eq!(out.passthrough, Some(Passthrough::UnknownCommand));
}

#[test]
fn byte_go_test_json_and_golangci_json() {
    let json = "{\"Action\":\"run\",\"Package\":\"example.com/foo\",\"Test\":\"TestBar\"}\n\
                {\"Action\":\"pass\",\"Package\":\"example.com/foo\",\"Test\":\"TestBar\",\"Elapsed\":0.5}\n\
                {\"Action\":\"pass\",\"Package\":\"example.com/foo\",\"Elapsed\":0.6}\n";
    assert_eq!(
        run("go test ./...", json),
        "Go test: 1 passed in 1 packages"
    );
    assert_eq!(
        run(
            "golangci-lint run",
            "{\"Issues\":[],\"Report\":{\"Linters\":[{\"Name\":\"errcheck\",\"Enabled\":true},{\"Name\":\"govet\",\"Enabled\":true}]}}\n"
        ),
        "golangci-lint: No issues found"
    );
    let issue = "{\"Issues\":[{\"FromLinter\":\"errcheck\",\"Text\":\"unchecked\",\"Pos\":{\"Filename\":\"main.go\",\"Line\":10,\"Column\":2},\"SourceLines\":[\"    foo()\"]}]}\n";
    let out = run("golangci-lint run", issue);
    assert!(out.contains("golangci-lint: 1 issues in 1 files"), "{out}");
    assert!(out.contains("errcheck (1x)"), "{out}");
    assert!(out.contains("main.go:10:2"), "{out}");
}

#[test]
fn semantic_go_plain_build_vet() {
    let plain = "=== RUN   TestBad\n    main_test.go:12: expected 1 got 2\n--- FAIL: TestBad (0.00s)\n\
                 === RUN   TestOk\n--- PASS: TestOk (0.00s)\nFAIL\nFAIL\texample.com/foo\t0.100s\n";
    let out = run("go test ./...", plain);
    assert!(out.contains("[FAIL] TestBad"), "{out}");
    assert!(out.contains("main_test.go:12"), "{out}");
    assert!(out.contains("FAIL\texample.com/foo"), "{out}");
    assert!(!out.contains("TestOk"), "{out}");
    let build = "go: downloading example.com/dep v1.0.0\ngo: downloading example.com/other v2.0.0\n# example.com/foo\n./main.go:10:5: undefined: missing\n./main.go:15:2: cannot use x\n";
    assert_eq!(
        run("go build ./...", build),
        "Go build: 2 errors\n1. ./main.go:10:5: undefined: missing\n2. ./main.go:15:2: cannot use x"
    );
    let vet = "go: downloading example.com/dep v1.0.0\ngo: downloading example.com/other v2.0.0\n# example.com/foo\n./main.go:42:2: Printf format %d has arg x of wrong type string\n./util.go:15:5: unreachable code\n./util.go:20:2: struct literal uses unkeyed fields\n";
    assert!(run("go vet ./...", vet).starts_with("Go vet: 3 issues"));
    // Silent success stays silent (passthrough, no synthesis).
    assert_eq!(run("go build ./...", ""), "");
}

#[test]
fn byte_pytest_summary_failures() {
    let out_text = "============================= test session starts ==============================\n\
                    collected 3 items\n\ntests/test_a.py .F.                                                          [100%]\n\n\
                    =================================== FAILURES ===================================\n\
                    _________________________________ test_bad __________________________________\n\n\
                    def test_bad():\n>       assert 1 == 2\nE       assert 1 == 2\n\ntests/test_a.py:5: AssertionError\n\
                    =========================== short test summary info ============================\n\
                    FAILED tests/test_a.py::test_bad - assert 1 == 2\n\
                    ========================= 1 failed, 2 passed in 0.10s =========================\n";
    let out = run("pytest", out_text);
    assert!(
        out.starts_with("Pytest: 2 passed, 1 failed in 0.10s"),
        "{out}"
    );
    assert!(out.contains("[FAIL] test_bad"), "{out}");
    assert!(out.contains("tests/test_a.py:5"), "{out}");
    let ok = "collected 2 items\n\ntests/test_a.py .. [100%]\n\n============================== 2 passed in 0.05s ===============================\n";
    assert_eq!(run("python -m pytest", ok), "Pytest: 2 passed in 0.05s");
}

#[test]
fn semantic_python_lint_grouped() {
    let ruff = "src/a.py:1:8: F401 [*] `os` imported but unused\n  |\n1 | import os\n  |        ^^\n  |\n  = help: Remove unused import: `os`\n\
                src/a.py:3:1: E501 Line too long (100 > 88)\n  |\n3 | x = some_very_long_function_call(argument_one, argument_two, argument_three, argument_four)\n  | ^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^\n\
                src/b.py:2:8: F401 [*] `sys` imported but unused\n  |\n2 | import sys\n  |        ^^^\n  |\n  = help: Remove unused import: `sys`\nFound 3 errors.\n[*] 2 fixable with the `--fix` option.\n";
    let out = run("ruff check .", ruff);
    assert!(out.starts_with("Ruff: 3 issues in 2 files"), "{out}");
    assert!(out.contains("F401 (2x)"), "{out}");
    assert!(out.contains("src/b.py:2:8"), "{out}");
    // Never-worse: the raw success line is already shorter.
    assert_eq!(
        run("ruff check .", "All checks passed!\n"),
        "All checks passed!\n"
    );
    let mypy = "src/a.py:10: error: Incompatible types  [assignment]\nsrc/a.py:12:5: error: Name \"x\" is not defined  [name-defined]\n\
                Found 2 errors in 1 file (checked 3 source files)\n";
    let out = run("mypy src", mypy);
    assert!(out.contains("src/a.py:10"), "{out}");
    assert!(out.contains("Found 2 errors in 1 file"), "{out}");
    assert_eq!(
        run("mypy src", "Success: no issues found in 3 source files\n"),
        "Success: no issues found in 3 source files"
    );
    let flake = &"src/a.py:1:80: E501 line too long
"
    .repeat(10);
    assert!(run("flake8 src", flake.as_str()).contains("E501 (10x)"));
    let mut sql = String::new();
    for i in 1..=6 {
        let _ = write!(
            sql,
            "== [models/m{i}.sql] FAIL\nL:   {i} | P:   5 | LT01 | Expected single whitespace between comma and naked identifier.\n"
        );
    }
    sql.push_str(
        "All Finished!
",
    );
    let out = run("sqlfluff lint models", &sql);
    assert!(out.contains("models/m1.sql:1:5"), "{out}");
    assert!(out.contains("LT01 (6x)"), "{out}");
}

#[test]
fn semantic_js_test_and_lint() {
    let vitest = " ✓ src/a.test.ts (2 tests) 5ms\n ❯ src/b.test.ts (1 test | 1 failed) 7ms\n\
                  FAIL  src/b.test.ts > adds\nAssertionError: expected 1 to be 2\n at src/b.test.ts:10:5\n\n\
                  Test Files  1 failed | 1 passed (2)\n     Tests  1 failed | 2 passed (3)\n";
    let out = run("vitest run", vitest);
    assert!(out.contains("[FAIL] src/b.test.ts > adds"), "{out}");
    assert!(out.contains("Tests  1 failed | 2 passed (3)"), "{out}");
    let jest = "PASS src/ok1.test.js\nPASS src/ok2.test.js\nPASS src/ok3.test.js\nFAIL src/a.test.js\n  ✕ adds (5 ms)\n    expect(received).toBe(expected)\n      at Object.<anonymous> (src/a.test.js:10:5)\n\
                Test Suites: 1 failed, 1 total\nTests:       1 failed, 2 passed, 3 total\n";
    let out = run("jest", jest);
    assert!(
        out.contains("Tests:       1 failed, 2 passed, 3 total"),
        "{out}"
    );
    assert!(out.contains("[FAIL]"), "{out}");
    let mocha = "  2 passing (10ms)\n  1 failing\n\n  1) adds:\n     AssertionError: expected 1 to equal 2\n      at Context.<anonymous> (test/a.js:10:5)\n";
    let out = run("mocha", mocha);
    assert!(out.contains("1 failing"), "{out}");
    assert!(out.contains("test/a.js:10:5"), "{out}");
    let tsc = "src/a.ts(10,5): error TS2304: Cannot find name 'x'.\n\n10 const value = x + 1;\n            ~\n\nsrc/b.ts(3,1): error TS2304: Cannot find name 'y'.\n\n3 y();\n  ~\n\nFound 2 errors in 2 files.\n";
    let out = run("tsc --noEmit", tsc);
    assert!(out.starts_with("TypeScript: 2 errors"), "{out}");
    assert!(out.contains("TS2304 (2x)"), "{out}");
    assert!(out.contains("src/b.ts:3:1"), "{out}");
    let eslint = "/src/a.js\n  1:7  error  'x' is defined but never used  no-unused-vars\n  2:1  warning  Unexpected console statement  no-console\n  3:7  error  'y' is defined but never used  no-unused-vars\n  4:7  error  'z' is defined but never used  no-unused-vars\n\n\
                  ✖ 4 problems (3 errors, 1 warning)\n  0 errors and 1 warning potentially fixable with the `--fix` option.\n";
    let out = run("eslint src", eslint);
    assert!(out.starts_with("Lint: 3 errors, 1 warnings"), "{out}");
    assert!(out.contains("no-unused-vars (3x)"), "{out}");
    assert!(out.contains("/src/a.js:1:7"), "{out}");
    let prettier = "Checking formatting...\n[warn] src/a.js\n[warn] src/b.js\n[warn] src/c.js\n[warn] src/d.js\n[warn] Code style issues found in 4 files. Run Prettier to fix.\n";
    let out = run("prettier --check src", prettier);
    assert!(out.contains("Prettier: 4 files need formatting"), "{out}");
    assert!(out.contains("src/a.js"), "{out}");
}

#[test]
fn semantic_js_build_playwright_prisma() {
    let next = "  ▲ Next.js 15.0.0\n   Creating an optimized production build ...\n\
                Failed to compile.\n\n./src/a.tsx:10:5\nType error: Property 'x' does not exist.\n";
    let out = run("next build", next);
    assert!(out.contains("Failed to compile"), "{out}");
    assert!(out.contains("Type error"), "{out}");
    let ng = "Error: src/a.ts:10:5 - error TS2304: Cannot find name 'x'.\n\n✖ Failed to compile.\n";
    assert!(run("ng build", ng).contains("TS2304"));
    let pw = "  1) [chromium] › tests/a.spec.ts:3:1 › loads ─────\n    Error: expect(locator).toBeVisible() failed\n\n  1 failed\n  2 passed (5s)\n";
    let out = run("playwright test", pw);
    assert!(out.contains("tests/a.spec.ts:3:1"), "{out}");
    assert!(out.contains("1 failed"), "{out}");
    assert!(out.contains("2 passed (5s)"), "{out}");
    let prisma = "Prisma schema loaded from prisma/schema.prisma\nError: P1001: Can't reach database server at localhost:5432\n";
    assert!(run("prisma migrate dev", prisma).contains("P1001"));
    let generated = "Environment variables loaded\n✔ Generated Prisma Client (v6.0.0) to ./node_modules/@prisma/client in 50ms\n";
    assert!(run("prisma generate", generated).contains("Generated Prisma Client"));
}

#[test]
fn semantic_jvm_families() {
    let gradle = "> Task :compileJava\n> Task :test FAILED\n\nFooTest > testBad() FAILED\n    org.opentest4j.AssertionFailedError at FooTest.java:20\n\n\
                  3 tests completed, 1 failed\n\nFAILURE: Build failed with an exception.\n* What went wrong:\nExecution failed for task ':test'.\n\nBUILD FAILED in 5s\n";
    let out = run("./gradlew test", gradle);
    assert!(out.contains("FooTest > testBad() FAILED"), "{out}");
    assert!(out.contains("3 tests completed, 1 failed"), "{out}");
    assert!(out.contains("BUILD FAILED"), "{out}");
    assert_eq!(
        run(
            "gradle build",
            "> Task :compileJava\n\nBUILD SUCCESSFUL in 2s\n"
        ),
        "BUILD SUCCESSFUL in 2s"
    );
    let mvn = "[INFO] Running FooTest\n[ERROR] Tests run: 3, Failures: 1, Errors: 0, Skipped: 0\n\
               [ERROR] FooTest.testBad:20 expected: <1> but was: <2>\n[INFO] BUILD FAILURE\n";
    let out = run("mvn test", mvn);
    assert!(out.contains("Tests run: 3, Failures: 1"), "{out}");
    assert!(out.contains("FooTest.testBad:20"), "{out}");
    let sbt = "[info] compiling 2 Scala sources\n[error] src/Main.scala:10:5: not found: value x\n\
               [error] one error found\n[error] (Compile / compileIncremental) Compilation failed\n";
    let out = run("sbt compile", sbt);
    assert!(out.contains("src/Main.scala:10:5"), "{out}");
    assert!(!out.contains("compiling 2"), "{out}");
}

#[test]
fn semantic_dotnet_php_ruby() {
    let dotnet = "  Passed Foo.Tests.Ok [1 ms]\n  Failed Foo.Tests.Bad [5 ms]\n  Error Message:\n   Assert.Equal() Failure\n  Stack Trace:\n     at Foo.Tests.Bad() in /src/Tests.cs:line 20\n\n\
                  Failed!  - Failed:     1, Passed:     1, Skipped:     0, Total:     2\n";
    let out = run("dotnet test", dotnet);
    assert!(out.contains("[FAIL] Foo.Tests.Bad"), "{out}");
    assert!(out.contains("Failed:     1, Passed:     1"), "{out}");
    assert!(!out.contains("Foo.Tests.Ok"), "{out}");
    let phpunit = "PHPUnit 11.0 by Sebastian Bergmann.\n\n.F. 3 / 3 (100%)\n\nThere was 1 failure:\n\n\
                   1) FooTest::testBad\nFailed asserting that 1 matches expected 2.\n\n/src/FooTest.php:20\n\n\
                   FAILURES!\nTests: 3, Assertions: 3, Failures: 1.\n";
    let out = run("phpunit", phpunit);
    assert!(out.contains("[FAIL] FooTest::testBad"), "{out}");
    assert!(out.contains("/src/FooTest.php:20"), "{out}");
    assert!(
        out.contains("Tests: 3, Assertions: 3, Failures: 1."),
        "{out}"
    );
    assert_eq!(
        run("phpunit", "OK (3 tests, 3 assertions)\n"),
        "OK (3 tests, 3 assertions)"
    );
    let phpstan = " ------ ------------------------------------ \n  Line   src/Foo.php\n ------ ------------------------------------ \n  20     Call to undefined method Foo::bar().\n ------ ------------------------------------ \n\n [ERROR] Found 1 error\n";
    let out = run("phpstan analyse", phpstan);
    assert!(out.contains("src/Foo.php:20"), "{out}");
    assert!(out.contains("Found 1 error"), "{out}");
    let rspec = "Failures:\n\n  1) Foo adds\n     Failure/Error: expect(1).to eq(2)\n       expected: 2\n            got: 1\n     # ./spec/foo_spec.rb:10:in `block'\n\n\
                 Finished in 0.1 seconds\n3 examples, 1 failure\n\nFailed examples:\n\nrspec ./spec/foo_spec.rb:10 # Foo adds\n";
    let out = run("rspec", rspec);
    assert!(out.contains("[FAIL] Foo adds"), "{out}");
    assert!(out.contains("3 examples, 1 failure"), "{out}");
    assert!(out.contains("rspec ./spec/foo_spec.rb:10"), "{out}");
    let rubocop = "Inspecting 2 files\n.C\n\nOffenses:\n\nsrc/a.rb:10:5: C: [Correctable] Style/StringLiterals: Prefer single-quoted strings.\n\n\
                   2 files inspected, 1 offense detected, 1 offense autocorrectable\n";
    let out = run("rubocop", rubocop);
    assert!(out.contains("src/a.rb:10:5"), "{out}");
    assert!(
        out.contains("2 files inspected, 1 offense detected"),
        "{out}"
    );
}

#[test]
fn byte_ctest_success_failure_no_tests() {
    assert_eq!(
        run(
            "ctest",
            "Test project /tmp/build\nNo tests were found!!!\nErrors while running CTest\n"
        ),
        "ctest: no tests found\nErrors while running CTest"
    );
    let fail = "Test project /tmp/build\n    Start 1: ok_case\n1/2 Test #1: ok_case ..........................   Passed    0.01 sec\n\
                2/2 Test #2: failing_case .....................***Failed    0.02 sec\nexpected: 42\nactual:   41\n\n\
                50% tests passed, 1 tests failed out of 2\n\nTotal Test time (real) =   0.03 sec\n\n\
                Errors while running CTest\nUse \"--rerun-failed --output-on-failure\" to re-run the failed cases verbosely.\n";
    let out = run("ctest", fail);
    assert!(
        out.starts_with("ctest: 1/2 passed, 1 failed (0.03 sec)"),
        "{out}"
    );
    assert!(out.contains("#2 failing_case (Failed, 0.02 sec)"), "{out}");
    assert!(out.contains("expected: 42"), "{out}");
    assert!(out.contains("Errors while running CTest"), "{out}");
    let ok = "1/2 Test #1: a ....   Passed    0.01 sec\n2/2 Test #2: b ....   Passed    0.05 sec\n\n100% tests passed, 0 tests failed out of 2\n\nTotal Test time (real) =   0.06 sec\n";
    let out = run("ctest", ok);
    assert!(out.starts_with("ctest: 2/2 passed (0.06 sec)"), "{out}");
    assert!(out.contains("slowest:"), "{out}");
}

#[test]
fn routing_shadow_unknown_stderr() {
    // Unclaimed shapes fall back to TOML: dotnet build and
    // mvn spring-boot:run keep their vendored filters.
    let out = compress_with_handlers(
        catalog::builtin(),
        "dotnet build",
        "  Determining projects to restore...\n  All projects are up-to-date for restore.\nBuild succeeded.\n    0 Warning(s)\n    0 Error(s)\n",
        None,
    );
    assert_eq!(out.filter.as_deref(), Some("dotnet-build"), "{out:?}");
    // Unknown command passthrough, no content-detect.
    let out = compress_with_handlers(catalog::builtin(), "frobnicate", "error: x\n", None);
    assert_eq!(out.output, "error: x\n");
    // Stderr appended verbatim after transformed stdout.
    let out = compress_with_handlers(
        catalog::builtin(),
        "cargo test",
        "test result: ok. 1 passed; 0 failed; 0 ignored; 0 measured; 0 filtered out; finished in 0.01s\n",
        Some("warning: raw stderr stays\n"),
    );
    assert_eq!(
        out.output,
        "cargo test: 1 passed (1 suite, 0.01s)\nwarning: raw stderr stays\n"
    );
    // Many failures: every header survives (never hide).
    let mut many = String::new();
    for i in 0..40 {
        let _ = write!(
            many,
            "=== RUN   TestPass{i}\n--- PASS: TestPass{i} (0.00s)\n"
        );
    }
    for i in 0..25 {
        let _ = write!(many, "--- FAIL: Test{i} (0.00s)\n    x_test.go:{i}: boom\n");
    }
    many.push_str("FAIL\texample.com/foo\t0.1s\n");
    let out = run("go test ./...", &many);
    for i in 0..25 {
        assert!(
            out.contains(&format!("[FAIL] Test{i}")),
            "missing {i}: {out}"
        );
    }
    assert!(out.contains("Go test: 25 failed"), "{out}");
}

#[test]
fn byte_shaped_json_families() {
    let vitest = r#"{"numTotalTests":3,"numPassedTests":2,"numFailedTests":1,"numPendingTests":0,"testResults":[{"name":"src/b.test.ts","status":"failed","assertionResults":[{"fullName":"adds","status":"failed","failureMessages":["AssertionError: expected 1 to be 2\n at src/b.test.ts:10:5\n at node_modules/vitest/runner.js:1:1"]}]}]}"#;
    let out = run("vitest run --reporter=json", vitest);
    assert!(out.starts_with("PASS (2) FAIL (1)"), "{out}");
    assert!(out.contains("1. adds"), "{out}");
    assert!(!out.contains("node_modules"), "{out}");
    let pw = r#"{"stats":{"expected":2,"unexpected":1,"skipped":0,"duration":7300.5},"suites":[{"title":"a.spec.ts","specs":[{"title":"loads","ok":false,"tests":[{"results":[{"status":"failed","error":{"message":"expect(locator).toBeVisible() failed"}}]}]}]}]}"#;
    let out = run("playwright test --reporter=json", pw);
    assert!(out.starts_with("PASS (2) FAIL (1)"), "{out}");
    assert!(out.contains("1. loads"), "{out}");
    let ruff = r#"[{"code":"F401","message":"`os` imported but unused","filename":"src/a.py","location":{"row":1,"column":8},"fix":{"applicability":"safe","message":"Remove unused import","edits":[{"content":"","location":{"row":1,"column":1},"end_location":{"row":2,"column":1}}]},"url":"https://docs.astral.sh/ruff/rules/unused-import","end_location":{"row":1,"column":10}},{"code":"E501","message":"Line too long","filename":"src/a.py","location":{"row":3,"column":1},"fix":null,"url":"https://docs.astral.sh/ruff/rules/line-too-long","end_location":{"row":3,"column":100}}]"#;
    let out = run("ruff check --output-format=json .", ruff);
    assert!(
        out.starts_with("Ruff: 2 issues in 1 files (1 fixable)"),
        "{out}"
    );
    assert!(out.contains("Top rules:"), "{out}");
    assert!(out.contains("Violations:"), "{out}");
    assert!(out.contains("a.py:1:8 F401"), "{out}");
    let eslint = r#"[{"filePath":"/src/a.js","errorCount":1,"warningCount":0,"fixableErrorCount":0,"fixableWarningCount":0,"source":"const x = 1;\nconsole.log('hello world');\n","messages":[{"ruleId":"no-unused-vars","severity":2,"message":"'x' is defined but never used","line":1,"column":7,"nodeType":"Identifier","messageId":"unusedVar","endLine":1,"endColumn":8}]},{"filePath":"/src/b.js","errorCount":0,"warningCount":0,"fixableErrorCount":0,"fixableWarningCount":0,"messages":[]}]"#;
    let out = run("eslint -f json src", eslint);
    assert!(
        out.starts_with("ESLint: 1 errors, 0 warnings in 1 files"),
        "{out}"
    );
    assert!(out.contains("no-unused-vars (1x)"), "{out}");
    assert!(out.contains("a.js:1:7"), "{out}");
    let phpstan = r#"{"totals":{"errors":0,"file_errors":1},"files":{"src/Foo.php":{"errors":1,"messages":[{"message":"Call to undefined method Foo::bar().","line":20}]}},"errors":[]}"#;
    let out = run("phpstan analyse --error-format=json", phpstan);
    assert!(out.starts_with("phpstan: 1 errors in 1 files"), "{out}");
    assert!(out.contains(":20 Call to undefined"), "{out}");
    let rspec = r#"{"summary":{"example_count":3,"failure_count":1,"pending_count":0,"errors_outside_of_examples_count":0,"duration":0.1},"examples":[{"full_description":"Foo adds","status":"failed","file_path":"./spec/foo_spec.rb","line_number":10,"exception":{"class":"RSpec::Expectations::ExpectationNotMetError","message":"expected: 2\n got: 1","backtrace":["./spec/foo_spec.rb:10:in block"]}}]}"#;
    let out = run("rspec --format json", rspec);
    assert!(
        out.starts_with("RSpec: 2 passed, 1 failed (0.10s)"),
        "{out}"
    );
    assert!(out.contains("1. ✗ Foo adds"), "{out}");
    let rubocop = r#"{"summary":{"offense_count":1,"target_file_count":2},"files":[{"path":"src/a.rb","offenses":[{"cop_name":"Style/StringLiterals","message":"Prefer single-quoted strings.","correctable":true,"location":{"line":10}}]}]}"#;
    let out = run("rubocop --format json", rubocop);
    assert!(out.starts_with("rubocop: 1 offenses (2 files)"), "{out}");
    assert!(out.contains(":10 Style/StringLiterals"), "{out}");
    let sql = r#"[{"filepath":"models/a.sql","violations":[{"code":"LT01","description":"Expected single whitespace between comma and naked identifier.","start_line_no":1,"start_line_pos":5,"start_file_pos":4,"end_line_no":1,"end_line_pos":6,"end_file_pos":5,"fixes":[{"edit_type":"create_before","anchor":{"segment":{"raw":" "}},"edit":[]}]}],"statistics":{"timing":{"linting":0.01}}},{"filepath":"models/b.sql","violations":[],"statistics":{"timing":{"linting":0.01}}}]"#;
    let out = run("sqlfluff lint --format json models", sql);
    assert!(
        out.starts_with("SQLFluff: 1 violations in 1 files (1 fixable)"),
        "{out}"
    );
    assert!(out.contains("LT01 (1x, first at"), "{out}");
}

#[test]
fn byte_sbt_phpunit_and_guards() {
    let sbt = "[info] FooSpec:\n[info] - adds *** FAILED ***\n[info]   1 did not equal 2 (FooSpec.scala:10)\n[info] Tests: succeeded 2, failed 1, canceled 0, ignored 0, pending 0\n[error] Failed tests:\n[error] \tFooSpec\n";
    let out = run("sbt test", sbt);
    assert!(out.starts_with("sbt test: 2 passed, 1 failed"), "{out}");
    assert!(out.contains("[FAIL] adds"), "{out}");
    // Maven without BUILD footer: passthrough unfiltered.
    let mvn = "[ERROR] Tests run: 3, Failures: 1\n[INFO] truncated output\n";
    assert_eq!(run("mvn test", mvn), mvn);
    // Gradle verbose shapes passthrough.
    let gradle = "> Task :test FAILED\nBUILD FAILED in 5s\n";
    assert_eq!(run("gradle test --stacktrace", gradle), gradle);
}
