//! The script `grant <perfil>` prints for its shell function to evaluate.

/// Shells the terminal integration supports.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Shell {
    Zsh,
    Bash,
    Fish,
}

impl Shell {
    pub const ALL: [Self; 3] = [Self::Zsh, Self::Bash, Self::Fish];

    pub fn name(self) -> &'static str {
        match self {
            Self::Zsh => "zsh",
            Self::Bash => "bash",
            Self::Fish => "fish",
        }
    }

    pub fn parse(name: &str) -> Option<Self> {
        Self::ALL.into_iter().find(|shell| shell.name() == name)
    }

    /// Quotes `value` as one literal word for this shell.
    pub fn quote(self, value: &str) -> String {
        match self {
            // Inside single quotes POSIX shells take everything literally, a
            // newline included; a quote closes, is escaped and reopens.
            Self::Zsh | Self::Bash => format!("'{}'", value.replace('\'', r"'\''")),
            // fish only interprets `\\` and `\'` inside single quotes.
            Self::Fish => format!("'{}'", value.replace('\\', r"\\").replace('\'', r"\'")),
        }
    }
}

/// Every variable a previous `grant` (or another tool) may have left that
/// would change which credentials AWS CLI and the SDKs pick.
pub const CLEARED: [&str; 8] = [
    "AWS_ACCESS_KEY_ID",
    "AWS_SECRET_ACCESS_KEY",
    "AWS_SESSION_TOKEN",
    "AWS_SECURITY_TOKEN",
    "AWS_CREDENTIAL_EXPIRATION",
    "AWS_PROFILE",
    "AWS_REGION",
    "AWS_DEFAULT_REGION",
];

/// Clears `CLEARED` and then sets `values` in order. Values with a NUL byte
/// cannot live in the environment and are refused.
pub fn script(shell: Shell, values: &[(&str, &str)]) -> Result<String, String> {
    if values.iter().any(|(_, value)| value.contains('\0')) {
        return Err("AWS CLI devolvió un valor que no cabe en una variable de entorno.".into());
    }
    let mut out = String::new();
    for name in CLEARED {
        out.push_str(&match shell {
            Shell::Zsh | Shell::Bash => format!("unset {name}\n"),
            Shell::Fish => format!("set -e {name}\n"),
        });
    }
    for (name, value) in values {
        debug_assert!(name.bytes().all(|b| b.is_ascii_uppercase() || b == b'_'));
        let value = shell.quote(value);
        out.push_str(&match shell {
            Shell::Zsh | Shell::Bash => format!("export {name}={value}\n"),
            Shell::Fish => format!("set -gx {name} {value}\n"),
        });
    }
    Ok(out)
}
