use std::fmt::Write as _;

use crate::runner::{RunRequestResult, RunRequestStatus, RunResult, RunStatus};

/// Deterministic report formats rendered from a completed [`RunResult`].
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum ReportFormat {
    Json,
    Junit,
    Html,
}

impl ReportFormat {
    /// Parse a report format name. Names are matched case-insensitively.
    pub fn parse(value: &str) -> Option<Self> {
        match value.to_ascii_lowercase().as_str() {
            "json" => Some(Self::Json),
            "junit" => Some(Self::Junit),
            "html" => Some(Self::Html),
            _ => None,
        }
    }

    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Json => "json",
            Self::Junit => "junit",
            Self::Html => "html",
        }
    }
}

/// Render `result` in the requested deterministic report format.
///
/// Reports contain only metadata, redacted errors and assertion results already
/// present in [`RunResult`]. They never include response bodies, headers,
/// resolved URLs, runtime secrets or dataset values.
pub fn render_report(result: &RunResult, format: ReportFormat) -> String {
    match format {
        ReportFormat::Json => render_json_report(result),
        ReportFormat::Junit => render_junit_report(result),
        ReportFormat::Html => render_html_report(result),
    }
}

/// Render the canonical JSON representation of `RunResult`, identical to the
/// CLI stdout schema, pretty-printed with a trailing newline.
pub fn render_json_report(result: &RunResult) -> String {
    let mut output =
        serde_json::to_string_pretty(result).expect("RunResult serialization cannot fail");
    output.push('\n');
    output
}

fn seconds(milliseconds: u128) -> String {
    format!("{}.{:03}", milliseconds / 1000, milliseconds % 1000)
}

fn status_name(status: RunStatus) -> &'static str {
    match status {
        RunStatus::Passed => "passed",
        RunStatus::Failed => "failed",
        RunStatus::Cancelled => "cancelled",
    }
}

fn request_status_name(status: RunRequestStatus) -> &'static str {
    match status {
        RunRequestStatus::Passed => "passed",
        RunRequestStatus::Failed => "failed",
        RunRequestStatus::Error => "error",
        RunRequestStatus::Cancelled => "cancelled",
    }
}

fn xml_allowed(character: char) -> bool {
    matches!(
        character,
        '\u{9}' | '\u{A}' | '\u{D}' | '\u{20}'..='\u{D7FF}' | '\u{E000}'..='\u{FFFD}' | '\u{10000}'..='\u{10FFFF}'
    )
}

fn escape_xml(value: &str, attribute: bool) -> String {
    let mut output = String::with_capacity(value.len());
    for character in value.chars() {
        if !xml_allowed(character) {
            output.push('\u{FFFD}');
            continue;
        }
        match character {
            '&' => output.push_str("&amp;"),
            '<' => output.push_str("&lt;"),
            '>' => output.push_str("&gt;"),
            '"' => output.push_str("&quot;"),
            '\'' => output.push_str("&apos;"),
            '\n' if attribute => output.push_str("&#10;"),
            '\r' if attribute => output.push_str("&#13;"),
            '\t' if attribute => output.push_str("&#9;"),
            _ => output.push(character),
        }
    }
    output
}

fn xml_text(value: &str) -> String {
    escape_xml(value, false)
}

fn xml_attr(value: &str) -> String {
    escape_xml(value, true)
}

fn junit_label(row: &RunRequestResult) -> String {
    let base = row
        .name
        .as_deref()
        .filter(|name| !name.is_empty())
        .unwrap_or(&row.path);
    let mut label = format!("{base} · iteration {}", row.iteration);
    if let Some(environment) = row.environment.as_deref().filter(|name| !name.is_empty()) {
        write!(label, " · environment {environment}").expect("writing to a String cannot fail");
    }
    label
}

fn junit_details(row: &RunRequestResult) -> String {
    let mut details = String::new();
    let _ = writeln!(details, "status: {}", request_status_name(row.status));
    let _ = writeln!(details, "iteration: {}", row.iteration);
    if let Some(environment) = &row.environment {
        let _ = writeln!(details, "environment: {environment}");
    }
    let _ = writeln!(details, "path: {}", row.path);
    if let Some(name) = &row.name {
        let _ = writeln!(details, "name: {name}");
    }
    if let Some(method) = &row.method {
        let _ = writeln!(details, "method: {method}");
    }
    if let Some(status) = row.http_status {
        let _ = writeln!(details, "httpStatus: {status}");
    }
    if let Some(bytes) = row.body_bytes {
        let _ = writeln!(details, "bodyBytes: {bytes}");
    }
    let _ = writeln!(details, "elapsedMs: {}", row.elapsed_ms);
    let _ = writeln!(details, "attempts: {}", row.attempts);
    if let Some(error) = &row.error {
        let _ = writeln!(details, "error: {error}");
    }
    if !row.assertions.is_empty() {
        let _ = writeln!(details, "assertions:");
        for check in &row.assertions {
            let _ = writeln!(
                details,
                "- {} #{} [{}]: {}",
                check.kind, check.index, check.status, check.message
            );
        }
    }
    if details.ends_with('\n') {
        details.pop();
    }
    details
}

fn failure_summary(row: &RunRequestResult) -> String {
    let total = row.assertions.len();
    let not_passed = row
        .assertions
        .iter()
        .filter(|check| check.status != "passed")
        .count();
    if total == 0 || not_passed == 0 {
        "Request checks failed".into()
    } else {
        format!("{not_passed} of {total} checks did not pass")
    }
}

/// Render a JUnit XML report with one `<testcase>` per executed request result.
///
/// Counts are derived from `result.results`: `failed` results are failures,
/// `error` results are errors and `cancelled` results are skipped. Time is the
/// sum of per-request elapsed milliseconds formatted as seconds. No timestamp
/// is emitted, keeping the output reproducible.
pub fn render_junit_report(result: &RunResult) -> String {
    let total_ms = result
        .results
        .iter()
        .fold(0u128, |sum, row| sum + u128::from(row.elapsed_ms));
    let tests = result.results.len();
    let failures = result
        .results
        .iter()
        .filter(|row| row.status == RunRequestStatus::Failed)
        .count();
    let errors = result
        .results
        .iter()
        .filter(|row| row.status == RunRequestStatus::Error)
        .count();
    let skipped = result
        .results
        .iter()
        .filter(|row| row.status == RunRequestStatus::Cancelled)
        .count();
    let time = seconds(total_ms);
    let mut output = String::new();
    output.push_str("<?xml version=\"1.0\" encoding=\"UTF-8\"?>\n");
    let _ = writeln!(
        output,
        "<testsuites name=\"NimblePost\" tests=\"{tests}\" failures=\"{failures}\" errors=\"{errors}\" skipped=\"{skipped}\" time=\"{time}\">"
    );
    let _ = writeln!(
        output,
        "  <testsuite name=\"NimblePost\" tests=\"{tests}\" failures=\"{failures}\" errors=\"{errors}\" skipped=\"{skipped}\" time=\"{time}\">"
    );
    for row in &result.results {
        let classname = xml_attr(&row.path);
        let name = xml_attr(&junit_label(row));
        let time = seconds(u128::from(row.elapsed_ms));
        match row.status {
            RunRequestStatus::Passed => {
                if row.assertions.is_empty() {
                    let _ = writeln!(
                        output,
                        "    <testcase classname=\"{classname}\" name=\"{name}\" time=\"{time}\"/>"
                    );
                } else {
                    let _ = writeln!(
                        output,
                        "    <testcase classname=\"{classname}\" name=\"{name}\" time=\"{time}\">"
                    );
                    let _ = writeln!(
                        output,
                        "      <system-out>{}</system-out>",
                        xml_text(&junit_details(row))
                    );
                    output.push_str("    </testcase>\n");
                }
            }
            RunRequestStatus::Failed => {
                let summary = xml_attr(&failure_summary(row));
                let _ = writeln!(
                    output,
                    "    <testcase classname=\"{classname}\" name=\"{name}\" time=\"{time}\">"
                );
                let _ = writeln!(
                    output,
                    "      <failure type=\"AssertionFailure\" message=\"{summary}\">{}</failure>",
                    xml_text(&junit_details(row))
                );
                output.push_str("    </testcase>\n");
            }
            RunRequestStatus::Error => {
                let summary = xml_attr(row.error.as_deref().unwrap_or("Request execution failed"));
                let _ = writeln!(
                    output,
                    "    <testcase classname=\"{classname}\" name=\"{name}\" time=\"{time}\">"
                );
                let _ = writeln!(
                    output,
                    "      <error type=\"ExecutionError\" message=\"{summary}\">{}</error>",
                    xml_text(&junit_details(row))
                );
                output.push_str("    </testcase>\n");
            }
            RunRequestStatus::Cancelled => {
                let _ = writeln!(
                    output,
                    "    <testcase classname=\"{classname}\" name=\"{name}\" time=\"{time}\">"
                );
                output.push_str("      <skipped message=\"Run cancelled\"/>\n");
                if !row.assertions.is_empty() {
                    let _ = writeln!(
                        output,
                        "      <system-out>{}</system-out>",
                        xml_text(&junit_details(row))
                    );
                }
                output.push_str("    </testcase>\n");
            }
        }
    }
    output.push_str("  </testsuite>\n</testsuites>\n");
    output
}

fn escape_html(value: &str) -> String {
    let mut output = String::with_capacity(value.len());
    for character in value.chars() {
        match character {
            '&' => output.push_str("&amp;"),
            '<' => output.push_str("&lt;"),
            '>' => output.push_str("&gt;"),
            '"' => output.push_str("&quot;"),
            '\'' => output.push_str("&#39;"),
            '\0' => output.push('\u{FFFD}'),
            character if character.is_control() && !matches!(character, '\n' | '\r' | '\t') => {
                output.push('\u{FFFD}');
            }
            _ => output.push(character),
        }
    }
    output
}

fn html_status(status: RunRequestStatus) -> &'static str {
    match status {
        RunRequestStatus::Passed => "passed",
        RunRequestStatus::Failed => "failed",
        RunRequestStatus::Error => "error",
        RunRequestStatus::Cancelled => "cancelled",
    }
}

fn html_checks(row: &RunRequestResult) -> String {
    if row.assertions.is_empty() {
        return "—".into();
    }
    let count = row.assertions.len();
    let open = if row.status == RunRequestStatus::Passed {
        ""
    } else {
        " open"
    };
    let mut output = String::new();
    let _ = write!(
        output,
        "<details{open}><summary>{count} check{}</summary><ul>",
        if count == 1 { "" } else { "s" }
    );
    for check in &row.assertions {
        let _ = write!(
            output,
            "<li><code>{} #{}</code> {}: {}</li>",
            escape_html(check.kind),
            check.index,
            escape_html(check.status),
            escape_html(check.message)
        );
    }
    output.push_str("</ul></details>");
    output
}

const HTML_STYLE: &str = r#":root { color-scheme: light dark; font-family: ui-sans-serif, system-ui, sans-serif; line-height: 1.45; }
body { margin: 0; padding: clamp(1rem, 4vw, 2rem); }
main { max-width: 1200px; margin: 0 auto; }
h1 { margin-top: 0; }
h2 { margin-top: 2rem; }
.summary { display: grid; grid-template-columns: repeat(auto-fit, minmax(min(9rem, 100%), 1fr)); gap: .5rem 1rem; padding: 0; }
.summary div { border: 1px solid #8886; border-radius: .4rem; padding: .5rem .75rem; }
.summary dt { font-size: .8rem; opacity: .75; }
.summary dd { overflow-wrap: anywhere; margin: .15rem 0 0; font-size: 1.15rem; font-weight: 600; }
.status { display: inline-block; border-radius: .35rem; padding: .2rem .6rem; font-weight: 700; border: 1px solid currentColor; }
.table-scroll { overflow-x: auto; }
.table-scroll:focus-visible { outline: 2px solid currentColor; outline-offset: 3px; }
table { font-variant-numeric: tabular-nums; border-collapse: collapse; width: 100%; font-size: .92rem; }
th, td { text-align: left; vertical-align: top; border-bottom: 1px solid #8885; padding: .45rem .5rem; }
th { white-space: nowrap; }
td:nth-child(3), td:nth-child(9) { min-width: 12rem; }
td:nth-child(2), td:nth-child(3), td:nth-child(4), td:last-child { overflow-wrap: anywhere; }
summary { cursor: pointer; }
code, pre { font-family: ui-monospace, SFMono-Regular, Menlo, Consolas, monospace; overflow-wrap: anywhere; }
code { font-size: .88em; }
.badge { font-weight: 600; white-space: nowrap; }
.status-passed, .badge-passed { color: #047857; }
.status-failed, .badge-failed, .badge-error { color: #b42318; }
.status-cancelled, .badge-cancelled { color: #9a6700; }
@media (prefers-color-scheme: dark) {
  .status-passed, .badge-passed { color: #34d399; }
  .status-failed, .badge-failed, .badge-error { color: #f87171; }
  .status-cancelled, .badge-cancelled { color: #fbbf24; }
}
details ul { margin: .35rem 0 0; padding-left: 1.2rem; }
footer { margin-top: 2rem; font-size: .85rem; opacity: .75; }
"#;

/// Render a deterministic, self-contained HTML report.
///
/// Every dynamic value from [`RunResult`] is HTML-escaped. The document has no
/// scripts or external resources and declares a restrictive Content Security
/// Policy.
pub fn render_html_report(result: &RunResult) -> String {
    let status = status_name(result.status);
    let mut output = String::new();
    output.push_str("<!doctype html>\n<html lang=\"en\">\n<head>\n");
    output.push_str("<meta charset=\"utf-8\">\n");
    output.push_str("<meta name=\"viewport\" content=\"width=device-width, initial-scale=1\">\n");
    output.push_str(
        "<meta http-equiv=\"Content-Security-Policy\" content=\"default-src 'none'; style-src 'unsafe-inline'\">\n",
    );
    output.push_str("<title>NimblePost run report</title>\n<style>\n");
    output.push_str(HTML_STYLE);
    output.push_str("</style>\n</head>\n<body>\n<main>\n");
    output.push_str("<h1>NimblePost run report</h1>\n");
    let _ = writeln!(
        output,
        "<p><span class=\"status status-{status}\">Status: {status}</span></p>"
    );
    output.push_str("<section aria-labelledby=\"summary\">\n<h2 id=\"summary\">Summary</h2>\n<dl class=\"summary\">\n");
    let summary = [
        ("Planned", result.planned.to_string()),
        ("Executed", result.executed.to_string()),
        ("Passed", result.passed.to_string()),
        ("Failed", result.failed.to_string()),
        ("Errors", result.errors.to_string()),
        ("Iterations", result.iterations.to_string()),
        (
            "Fail fast",
            if result.fail_fast { "yes" } else { "no" }.into(),
        ),
        ("Delay (ms)", result.delay_ms.to_string()),
        ("Concurrency", result.concurrency.to_string()),
        ("Retries", result.retries.to_string()),
        ("Retry delay (ms)", result.retry_delay_ms.to_string()),
        ("Environments", {
            if result.environments.is_empty() {
                "—".into()
            } else {
                result
                    .environments
                    .iter()
                    .map(|name| escape_html(name))
                    .collect::<Vec<_>>()
                    .join(", ")
            }
        }),
    ];
    for (label, value) in summary {
        let _ = writeln!(output, "<div><dt>{label}</dt><dd>{value}</dd></div>");
    }
    output.push_str("</dl>\n</section>\n<section aria-labelledby=\"results\">\n<h2 id=\"results\">Results</h2>\n");
    if result.results.is_empty() {
        output.push_str("<p>No request executions were recorded.</p>\n");
    } else {
        output.push_str(
            r#"<div class="table-scroll" role="region" aria-labelledby="results" tabindex="0">"#,
        );
        output.push_str("<table>\n<thead>\n<tr><th>Iteration</th><th>Environment</th><th>Request</th><th>Method</th><th>Status</th><th>Response</th><th>Time (ms)</th><th>Attempts</th><th>Checks</th><th>Error</th></tr>\n</thead>\n<tbody>\n");
        for row in &result.results {
            let row_status = html_status(row.status);
            let _ = write!(
                output,
                "<tr><td>{}</td><td>{}</td><td>",
                row.iteration,
                row.environment
                    .as_deref()
                    .filter(|name| !name.is_empty())
                    .map(escape_html)
                    .unwrap_or_else(|| "—".into())
            );
            if let Some(name) = row.name.as_deref().filter(|name| !name.is_empty()) {
                let _ = write!(output, "<strong>{}</strong><br>", escape_html(name));
            }
            let _ = write!(output, "<code>{}</code></td><td>", escape_html(&row.path));
            let _ = write!(
                output,
                "{}</td><td><span class=\"badge badge-{row_status}\">{row_status}</span></td><td>",
                row.method
                    .as_deref()
                    .map(escape_html)
                    .unwrap_or_else(|| "—".into())
            );
            match row.http_status {
                Some(status) => {
                    let _ = write!(output, "{status}");
                    if let Some(bytes) = row.body_bytes {
                        let _ = write!(output, "<br><small>{bytes} B</small>");
                    }
                }
                None => {
                    if let Some(bytes) = row.body_bytes {
                        let _ = write!(output, "—<br><small>{bytes} B</small>");
                    } else {
                        output.push('—');
                    }
                }
            }
            let _ = writeln!(
                output,
                "</td><td>{}</td><td>{}</td><td>{}</td><td>{}</td></tr>",
                row.elapsed_ms,
                row.attempts,
                html_checks(row),
                row.error
                    .as_deref()
                    .map(escape_html)
                    .unwrap_or_else(|| "—".into())
            );
        }
        output.push_str("</tbody>\n</table></div>\n");
    }
    output.push_str("</section>\n<footer>Generated locally by NimblePost from runner metadata. Response bodies, headers, resolved URLs, runtime secrets and dataset values are not included.</footer>\n</main>\n</body>\n</html>\n");
    output
}

// Keep the helper visible to tests without exposing an extra public API.
#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn xml_and_html_escape_special_characters() {
        assert_eq!(xml_text("<&>\"'\n"), "&lt;&amp;&gt;&quot;&apos;\n");
        assert_eq!(xml_attr("a\nb"), "a&#10;b");
        assert_eq!(escape_html("<&>\"'\0"), "&lt;&amp;&gt;&quot;&#39;\u{FFFD}");
    }
}
