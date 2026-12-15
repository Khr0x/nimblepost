pub mod mcp;

mod reports;
pub use reports::ReportPlan;

use std::path::PathBuf;

use nimblepost_core::{
    MAX_RUN_CONCURRENCY, MAX_RUN_DELAY_MS, MAX_RUN_ITERATIONS, MAX_RUN_RETRIES, ReportFormat,
};

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ReportTarget {
    pub format: ReportFormat,
    pub path: PathBuf,
}

pub fn parse_variable(text: &str) -> std::result::Result<(String, String), String> {
    let (name, value) = text.split_once('=').ok_or("Use NAME=VALUE")?;
    if name.is_empty() {
        return Err("Variable name cannot be empty".into());
    }
    Ok((name.into(), value.into()))
}

pub fn parse_iterations(text: &str) -> std::result::Result<usize, String> {
    let value: usize = text
        .parse()
        .map_err(|_| format!("Use an integer from 1 to {MAX_RUN_ITERATIONS}"))?;
    if !(1..=MAX_RUN_ITERATIONS).contains(&value) {
        return Err(format!("Use an integer from 1 to {MAX_RUN_ITERATIONS}"));
    }
    Ok(value)
}

pub fn parse_delay(text: &str) -> std::result::Result<u64, String> {
    let value: u64 = text
        .parse()
        .map_err(|_| format!("Use an integer from 0 to {MAX_RUN_DELAY_MS}"))?;
    if value > MAX_RUN_DELAY_MS {
        return Err(format!("Use an integer from 0 to {MAX_RUN_DELAY_MS}"));
    }
    Ok(value)
}

pub fn parse_concurrency(text: &str) -> std::result::Result<usize, String> {
    let value: usize = text
        .parse()
        .map_err(|_| format!("Use an integer from 1 to {MAX_RUN_CONCURRENCY}"))?;
    if !(1..=MAX_RUN_CONCURRENCY).contains(&value) {
        return Err(format!("Use an integer from 1 to {MAX_RUN_CONCURRENCY}"));
    }
    Ok(value)
}

pub fn parse_retries(text: &str) -> std::result::Result<usize, String> {
    let value: usize = text
        .parse()
        .map_err(|_| format!("Use an integer from 0 to {MAX_RUN_RETRIES}"))?;
    if value > MAX_RUN_RETRIES {
        return Err(format!("Use an integer from 0 to {MAX_RUN_RETRIES}"));
    }
    Ok(value)
}

pub fn parse_report(text: &str) -> std::result::Result<ReportTarget, String> {
    let (format, path) = text
        .split_once(':')
        .ok_or("Use FORMAT:PATH with format json, junit or html")?;
    let format = ReportFormat::parse(format).ok_or("Report format must be json, junit or html")?;
    if path.is_empty() {
        return Err("Report path cannot be empty".into());
    }
    let name = path
        .rsplit(std::path::is_separator)
        .next()
        .unwrap_or_default();
    if matches!(name, "" | "." | "..") {
        return Err("Report path must name a file".into());
    }
    #[cfg(windows)]
    if name.contains(':') || name.ends_with([' ', '.']) || is_device_name(name) {
        return Err("Report path must name a regular file".into());
    }
    Ok(ReportTarget {
        format,
        path: PathBuf::from(path),
    })
}

#[cfg(windows)]
fn is_device_name(name: &str) -> bool {
    let base = name
        .split('.')
        .next()
        .unwrap_or_default()
        .trim_end()
        .to_ascii_uppercase();
    matches!(
        base.as_str(),
        "NUL" | "AUX" | "PRN" | "CON" | "CONIN$" | "CONOUT$"
    ) || matches!(
        base.as_bytes(),
        [b'C', b'O', b'M', b'1'..=b'9'] | [b'L', b'P', b'T', b'1'..=b'9']
    )
}

pub fn validate_report_targets(targets: &[ReportTarget]) -> std::result::Result<(), String> {
    ReportPlan::prepare(targets, None, None).map(|_| ())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn report_parser_accepts_formats_case_insensitively_and_paths_with_colons() {
        let target = parse_report("JSON:reports/result.json").unwrap();
        assert_eq!(target.format, ReportFormat::Json);
        assert_eq!(target.path, PathBuf::from("reports/result.json"));
        let windows = parse_report("junit:C:\\reports\\junit.xml").unwrap();
        assert_eq!(windows.format, ReportFormat::Junit);
        assert_eq!(windows.path, PathBuf::from("C:\\reports\\junit.xml"));
        assert_eq!(
            parse_report("Html:out.html").unwrap().format,
            ReportFormat::Html
        );
    }

    #[test]
    fn report_parser_rejects_bad_format_missing_separator_and_empty_path() {
        for value in [
            "json",
            "xml:report.xml",
            ":report.json",
            "json:",
            "html:out/",
            "json:file/.",
        ] {
            assert!(parse_report(value).is_err(), "{value}");
        }
        let first = parse_report("json:same.json").unwrap();
        let second = parse_report("html:same.json").unwrap();
        assert!(validate_report_targets(&[first.clone(), second]).is_err());
        assert!(
            validate_report_targets(&[first.clone(), parse_report("junit:other.xml").unwrap()])
                .is_ok()
        );
    }
}
