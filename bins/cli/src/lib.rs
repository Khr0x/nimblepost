pub mod mcp;

pub fn parse_variable(text: &str) -> std::result::Result<(String, String), String> {
    let (name, value) = text.split_once('=').ok_or("Use NAME=VALUE")?;
    if name.is_empty() {
        return Err("Variable name cannot be empty".into());
    }
    Ok((name.into(), value.into()))
}
