use std::{net::SocketAddr, path::PathBuf};

#[derive(Debug, PartialEq, Eq)]
pub struct Config {
    pub bind_addr: SocketAddr,
    pub state_dir: PathBuf,
}

impl Config {
    pub fn from_env() -> Result<Self, String> {
        Self::from_lookup(|key| match std::env::var(key) {
            Ok(value) => Ok(Some(value)),
            Err(std::env::VarError::NotPresent) => Ok(None),
            Err(_) => Err(format!("{key} must be valid UTF-8")),
        })
    }

    pub fn from_lookup(
        get: impl Fn(&str) -> Result<Option<String>, String>,
    ) -> Result<Self, String> {
        if get("TRADING_MODE")?.as_deref().unwrap_or("paper") != "paper" {
            return Err("M1 supports paper mode only".into());
        }
        for key in ["ORDERS_ENABLED", "AI_PAID_FALLBACK"] {
            if get(key)?.as_deref().unwrap_or("false") != "false" {
                return Err(format!("{key} must be false in M1"));
            }
        }
        let bind_addr: SocketAddr = get("BIND_ADDR")?
            .unwrap_or_else(|| "127.0.0.1:8787".into())
            .parse()
            .map_err(|_| "invalid BIND_ADDR".to_owned())?;
        if !bind_addr.ip().is_loopback() {
            return Err("BIND_ADDR must be loopback in M1".into());
        }
        let state_dir = PathBuf::from(get("STATE_DIR")?.unwrap_or_else(|| "./state".into()));
        if state_dir.as_os_str().is_empty() {
            return Err("STATE_DIR must not be empty".into());
        }
        Ok(Self {
            bind_addr,
            state_dir,
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn config(values: &[(&str, &str)]) -> Result<Config, String> {
        Config::from_lookup(|key| {
            Ok(values
                .iter()
                .find(|(name, _)| *name == key)
                .map(|(_, value)| (*value).to_owned()))
        })
    }

    #[test]
    fn safe_defaults() {
        let c = config(&[]).unwrap();
        assert_eq!(c.bind_addr.to_string(), "127.0.0.1:8787");
        assert_eq!(c.state_dir, PathBuf::from("./state"));
    }

    #[test]
    fn rejects_unsafe_or_invalid_configuration() {
        for pair in [
            ("TRADING_MODE", "live"),
            ("TRADING_MODE", "demo"),
            ("ORDERS_ENABLED", "true"),
            ("ORDERS_ENABLED", "maybe"),
            ("AI_PAID_FALLBACK", "true"),
            ("BIND_ADDR", "0.0.0.0:8787"),
            ("BIND_ADDR", "invalid"),
            ("STATE_DIR", ""),
        ] {
            assert!(config(&[pair]).is_err(), "accepted {pair:?}");
        }
    }

    #[test]
    fn accepts_explicit_safe_config() {
        let c = config(&[("BIND_ADDR", "127.0.0.1:9000"), ("STATE_DIR", "/tmp/bot")]).unwrap();
        assert_eq!(c.bind_addr.port(), 9000);
        assert_eq!(c.state_dir, PathBuf::from("/tmp/bot"));
    }

    #[test]
    fn lookup_errors_fail_closed() {
        assert!(Config::from_lookup(|_| Err("bad environment".into())).is_err());
    }
}
