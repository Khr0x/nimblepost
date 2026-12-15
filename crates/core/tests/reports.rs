use nimblepost_core::{
    AssertionResult, ReportFormat, RunRequestResult, RunRequestStatus, RunResult, RunStatus,
    render_html_report, render_json_report, render_junit_report, render_report,
};
use serde_json::{Value, json};

fn result_with(
    status: RunStatus,
    iterations: usize,
    environments: Vec<&str>,
    results: Vec<RunRequestResult>,
) -> RunResult {
    let passed = results
        .iter()
        .filter(|row| row.status == RunRequestStatus::Passed)
        .count();
    let failed = results
        .iter()
        .filter(|row| row.status == RunRequestStatus::Failed)
        .count();
    let errors = results
        .iter()
        .filter(|row| row.status == RunRequestStatus::Error)
        .count();
    RunResult {
        status,
        iterations,
        delay_ms: 25,
        fail_fast: true,
        concurrency: 2,
        retries: 1,
        retry_delay_ms: 10,
        environments: environments.into_iter().map(str::to_owned).collect(),
        planned: results.len() + 1,
        executed: results.len(),
        passed,
        failed,
        errors,
        results,
    }
}

fn row(
    iteration: usize,
    environment: Option<&str>,
    path: &str,
    name: Option<&str>,
    method: Option<&str>,
    status: RunRequestStatus,
    elapsed_ms: u64,
) -> RunRequestResult {
    RunRequestResult {
        iteration,
        environment: environment.map(str::to_owned),
        path: path.into(),
        name: name.map(str::to_owned),
        method: method.map(str::to_owned),
        status,
        http_status: Some(200),
        elapsed_ms,
        body_bytes: Some(42),
        attempts: 1,
        assertions: Vec::new(),
        error: None,
    }
}

fn check(kind: &'static str, status: &'static str, message: &'static str) -> AssertionResult {
    AssertionResult {
        kind,
        index: 1,
        status,
        message,
        numeric_comparison: None,
    }
}

#[test]
fn json_report_matches_the_runner_contract_and_is_deterministic() {
    let mut passed = row(
        1,
        Some("dev"),
        "users/list.yml",
        Some("List users"),
        Some("GET"),
        RunRequestStatus::Passed,
        12,
    );
    passed
        .assertions
        .push(check("declarative", "passed", "Condition matched"));
    let result = result_with(RunStatus::Passed, 2, vec!["dev"], vec![passed]);
    let report = render_json_report(&result);
    assert!(report.ends_with('\n'));
    let value: Value = serde_json::from_str(&report).unwrap();
    assert_eq!(value, serde_json::to_value(&result).unwrap());
    assert_eq!(value["status"], "passed");
    assert_eq!(value["environments"], json!(["dev"]));
    assert_eq!(value["results"][0]["assertions"][0]["status"], "passed");
    assert_eq!(render_json_report(&result), report);
    assert_eq!(render_report(&result, ReportFormat::Json), report);
    assert_eq!(ReportFormat::parse("JSON"), Some(ReportFormat::Json));
    assert_eq!(ReportFormat::parse("junit").unwrap().as_str(), "junit");
    assert_eq!(ReportFormat::parse("html"), Some(ReportFormat::Html));
    assert_eq!(ReportFormat::parse("xml"), None);
}

#[test]
fn junit_report_counts_escaping_times_and_details() {
    let mut passed = row(
        1,
        Some("dev"),
        "requests/ok.yml",
        Some("Pass <ok> & \"quoted\" 'x'"),
        Some("GET"),
        RunRequestStatus::Passed,
        12,
    );
    passed
        .assertions
        .push(check("declarative", "passed", "Condition <matched> & ok"));
    let mut failed = row(
        2,
        Some("qa&<env>"),
        "requests/a&b.yml",
        Some("Failed <script> & \"quoted\" 'x'\u{1}"),
        Some("POST"),
        RunRequestStatus::Failed,
        25,
    );
    failed
        .assertions
        .push(check("declarative", "passed", "First ok"));
    failed
        .assertions
        .push(check("script", "failed", "Second <failed> & \"bad\" 'x'"));
    let mut error = row(
        3,
        Some("qa"),
        "requests/error.yml",
        None,
        Some("GET"),
        RunRequestStatus::Error,
        40,
    );
    error.error = Some("line1\n<boom & \"quoted\">".into());
    error.http_status = None;
    error.body_bytes = None;
    let cancelled = row(
        4,
        None,
        "requests/cancel.yml",
        Some("Cancel <later>"),
        Some("GET"),
        RunRequestStatus::Cancelled,
        5,
    );
    let result = result_with(
        RunStatus::Failed,
        3,
        vec!["dev", "qa&<env>"],
        vec![passed, failed, error, cancelled],
    );
    let report = render_junit_report(&result);
    assert_eq!(render_junit_report(&result), report);
    assert_eq!(render_report(&result, ReportFormat::Junit), report);
    assert!(report.starts_with("<?xml version=\"1.0\" encoding=\"UTF-8\"?>\n"));
    assert!(report.ends_with("</testsuites>\n"));
    assert!(report.contains(
        "<testsuites name=\"NimblePost\" tests=\"4\" failures=\"1\" errors=\"1\" skipped=\"1\" time=\"0.082\">"
    ));
    assert!(report.contains(
        "<testsuite name=\"NimblePost\" tests=\"4\" failures=\"1\" errors=\"1\" skipped=\"1\" time=\"0.082\">"
    ));
    assert!(report.contains(
        "classname=\"requests/a&amp;b.yml\" name=\"Failed &lt;script&gt; &amp; &quot;quoted&quot; &apos;x&apos;\u{FFFD} · iteration 2 · environment qa&amp;&lt;env&gt;\" time=\"0.025\""
    ));
    assert!(report.contains("name=\"Pass &lt;ok&gt; &amp; &quot;quoted&quot; &apos;x&apos; · iteration 1 · environment dev\""));
    assert!(report.contains("classname=\"requests/error.yml\" name=\"requests/error.yml · iteration 3 · environment qa\""));
    assert!(report.contains("name=\"Cancel &lt;later&gt; · iteration 4\""));
    assert!(
        report
            .contains("<failure type=\"AssertionFailure\" message=\"1 of 2 checks did not pass\">")
    );
    assert!(report.contains("Second &lt;failed&gt; &amp; &quot;bad&quot; &apos;x&apos;"));
    assert!(report.contains(
        "<error type=\"ExecutionError\" message=\"line1&#10;&lt;boom &amp; &quot;quoted&quot;&gt;\">"
    ));
    assert!(report.contains("<skipped message=\"Run cancelled\"/>"));
    assert!(report.contains("Condition &lt;matched&gt; &amp; ok"));
    assert!(report.contains("bodyBytes: 42"));
    assert!(!report.contains("<script>"));
    assert!(!report.contains('\u{1}'));
    assert!(report.matches("<testcase ").count() == 4);
}

#[test]
fn html_report_escapes_every_dynamic_value_and_declares_csp() {
    let mut passed = row(
        1,
        Some("qa&<img src=x onerror=alert(1)>"),
        "a&b/\"c\".yml",
        Some("Pass <script>alert(\"x\")</script>\0"),
        Some("G<ET>"),
        RunRequestStatus::Passed,
        12,
    );
    passed.assertions.push(check(
        "<b>kind</b>",
        "passed",
        "<u>message</u> & \"quoted\" 'x'",
    ));
    let mut failed = row(
        2,
        None,
        "requests/fail.yml",
        Some("Fail <b>name</b>"),
        Some("POST"),
        RunRequestStatus::Failed,
        25,
    );
    failed
        .assertions
        .push(check("script", "<i>failed</i>", "Bad <img src=x>"));
    failed.error = Some("Err & \"quoted\" 'x' <script>alert(1)</script>".into());
    let result = result_with(
        RunStatus::Failed,
        2,
        vec!["<dev>&\"'"],
        vec![passed, failed],
    );
    let report = render_html_report(&result);
    assert_eq!(render_html_report(&result), report);
    assert_eq!(render_report(&result, ReportFormat::Html), report);
    assert!(report.starts_with("<!doctype html>\n"));
    assert!(report.contains("default-src 'none'; style-src 'unsafe-inline'"));
    assert!(report.contains("Status: failed"));
    assert!(report.contains(
        r#"<div class="table-scroll" role="region" aria-labelledby="results" tabindex="0">"#
    ));
    assert!(report.contains("overflow-x: auto"));
    assert!(report.contains("</table></div>"));
    assert!(report.contains("<dt>Planned</dt><dd>3</dd>"));
    assert!(report.contains("<dt>Executed</dt><dd>2</dd>"));
    assert!(report.contains("<dt>Failed</dt><dd>1</dd>"));
    assert!(report.contains("<dt>Environments</dt><dd>&lt;dev&gt;&amp;&quot;&#39;</dd>"));
    assert!(report.contains("Pass &lt;script&gt;alert(&quot;x&quot;)&lt;/script&gt;\u{FFFD}"));
    assert!(report.contains("qa&amp;&lt;img src=x onerror=alert(1)&gt;"));
    assert!(report.contains("a&amp;b/&quot;c&quot;.yml"));
    assert!(report.contains("G&lt;ET&gt;"));
    assert!(report.contains("&lt;b&gt;kind&lt;/b&gt; #1"));
    assert!(report.contains("&lt;u&gt;message&lt;/u&gt; &amp; &quot;quoted&quot; &#39;x&#39;"));
    assert!(report.contains("&lt;img src=x&gt;"));
    assert!(report.contains(
        "Err &amp; &quot;quoted&quot; &#39;x&#39; &lt;script&gt;alert(1)&lt;/script&gt;"
    ));
    assert!(report.contains("<details open>"));
    assert!(report.contains("<details>"));
    assert!(!report.contains("<script"));
    assert!(!report.contains("<img "));
    assert!(!report.contains("<b>"));
    assert!(!report.contains("<u>"));
    assert!(!report.contains('\0'));
    assert!(!report.contains('\u{1}'));
}

#[test]
fn reports_handle_cancelled_runs_with_no_executed_requests() {
    let result = result_with(RunStatus::Cancelled, 1, Vec::new(), Vec::new());
    let junit = render_junit_report(&result);
    assert!(junit.contains("tests=\"0\" failures=\"0\" errors=\"0\" skipped=\"0\" time=\"0.000\""));
    let html = render_html_report(&result);
    assert!(html.contains("Status: cancelled"));
    assert!(html.contains("No request executions were recorded."));
    assert!(html.contains("<dt>Environments</dt><dd>—</dd>"));
    let json: Value = serde_json::from_str(&render_json_report(&result)).unwrap();
    assert_eq!(json["status"], "cancelled");
    assert_eq!(json["results"], json!([]));
}
