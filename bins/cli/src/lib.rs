pub mod mcp;

use nimblepost_core::{MAX_RUN_CONCURRENCY, MAX_RUN_DELAY_MS, MAX_RUN_ITERATIONS, MAX_RUN_RETRIES};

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
