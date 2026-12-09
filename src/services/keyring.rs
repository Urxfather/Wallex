use std::fmt;
use std::io::Write;
use std::process::{Command, Stdio};

const WALLEX_KEYRING_SERVICE: &str = "wallex-admin";
const KEY_ADMIN_TOKEN: &str = "admin-token";
const KEY_API_URL: &str = "api-url";

/// Zero-leakage wrapper so credentials never print in Debug/Display/trace logs.
#[derive(Clone, PartialEq, Eq)]
pub struct SecretString(String);

impl SecretString {
    pub fn new(value: impl Into<String>) -> Self {
        Self(value.into())
    }

    pub fn expose_secret(&self) -> &str {
        &self.0
    }

    pub fn is_empty(&self) -> bool {
        self.0.trim().is_empty()
    }
}

impl fmt::Debug for SecretString {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("SecretString([REDACTED])")
    }
}

impl fmt::Display for SecretString {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("[REDACTED]")
    }
}

/// Secure desktop keyring storage backed by Freedesktop Secret Service (`secret-tool` / GNOME Keyring).
/// Credentials are passed strictly via stdin so they never appear in process arguments or disk files.
#[derive(Clone, Default)]
pub struct DesktopKeyring;

impl DesktopKeyring {
    pub fn store_admin_token(&self, token: &SecretString) -> Result<(), String> {
        let trimmed = token.expose_secret().trim();
        if trimmed.is_empty() {
            return Err("Admin token cannot be empty".into());
        }
        self.store_value(KEY_ADMIN_TOKEN, "Wallex Admin Upload Token", trimmed)
    }

    pub fn load_admin_token(&self) -> Result<Option<SecretString>, String> {
        Ok(self
            .lookup_value(KEY_ADMIN_TOKEN)?
            .map(SecretString::new))
    }

    pub fn clear_admin_token(&self) -> Result<(), String> {
        self.clear_value(KEY_ADMIN_TOKEN)
    }

    pub fn store_api_url(&self, url: &str) -> Result<(), String> {
        let clean = url.trim().trim_end_matches('/');
        if !clean.starts_with("https://") && !clean.starts_with("http://") {
            return Err("Worker URL must start with https:// or http://".into());
        }
        self.store_value(KEY_API_URL, "Wallex Worker API URL", clean)
    }

    pub fn load_api_url(&self) -> Result<Option<String>, String> {
        self.lookup_value(KEY_API_URL)
    }

    fn store_value(&self, account: &str, label: &str, value: &str) -> Result<(), String> {
        let mut child = Command::new("secret-tool")
            .args([
                "store",
                &format!("--label={label}"),
                "service",
                WALLEX_KEYRING_SERVICE,
                "account",
                account,
            ])
            .stdin(Stdio::piped())
            .stdout(Stdio::null())
            .stderr(Stdio::piped())
            .spawn()
            .map_err(|e| format!("Desktop keyring unavailable (secret-tool): {e}"))?;

        if let Some(mut stdin) = child.stdin.take() {
            stdin
                .write_all(value.as_bytes())
                .map_err(|e| format!("Failed writing credential to keyring stdin: {e}"))?;
        }
        let output = child
            .wait_with_output()
            .map_err(|e| format!("Keyring store wait failed: {e}"))?;
        if !output.status.success() {
            let err = String::from_utf8_lossy(&output.stderr).trim().to_string();
            return Err(if err.is_empty() {
                "Failed storing credential in desktop keyring".into()
            } else {
                format!("Keyring error: {err}")
            });
        }
        Ok(())
    }

    fn lookup_value(&self, account: &str) -> Result<Option<String>, String> {
        let output = Command::new("secret-tool")
            .args([
                "lookup",
                "service",
                WALLEX_KEYRING_SERVICE,
                "account",
                account,
            ])
            .output()
            .map_err(|e| format!("Desktop keyring unavailable (secret-tool): {e}"))?;

        if output.status.success() {
            let s = String::from_utf8_lossy(&output.stdout)
                .trim_end_matches(&['\r', '\n'][..])
                .to_string();
            return Ok(if s.is_empty() { None } else { Some(s) });
        }

        let stderr = String::from_utf8_lossy(&output.stderr).trim().to_string();
        if stderr.is_empty() {
            // `secret-tool lookup` exits with code 1 and empty stderr when key is absent.
            Ok(None)
        } else {
            Err(format!("Keyring lookup error: {stderr}"))
        }
    }

    fn clear_value(&self, account: &str) -> Result<(), String> {
        let output = Command::new("secret-tool")
            .args([
                "clear",
                "service",
                WALLEX_KEYRING_SERVICE,
                "account",
                account,
            ])
            .output()
            .map_err(|e| format!("Desktop keyring unavailable (secret-tool): {e}"))?;

        if output.status.success() {
            return Ok(());
        }
        let stderr = String::from_utf8_lossy(&output.stderr).trim().to_string();
        if stderr.is_empty() {
            Ok(())
        } else {
            Err(format!("Keyring clear error: {stderr}"))
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_secret_string_redacts_debug_and_display() {
        let sec = SecretString::new("super-secret-admin-token-12345");
        assert!(!format!("{sec:?}").contains("super-secret"));
        assert!(!format!("{sec}").contains("super-secret"));
        assert_eq!(sec.expose_secret(), "super-secret-admin-token-12345");
    }
}
