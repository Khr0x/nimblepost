pub(crate) fn credential_key(name: &str) -> bool {
    let normalized: String = name
        .bytes()
        .filter(u8::is_ascii_alphanumeric)
        .map(|byte| char::from(byte.to_ascii_lowercase()))
        .collect();
    matches!(
        normalized.as_str(),
        "authorization"
            | "proxyauthorization"
            | "cookie"
            | "setcookie"
            | "accesskey"
            | "key"
            | "secret"
            | "auth"
            | "signature"
    ) || [
        "token",
        "apikey",
        "apisecret",
        "password",
        "clientsecret",
        "privatekey",
    ]
    .iter()
    .any(|suffix| normalized.ends_with(suffix))
}
