use anyhow::{Context, bail};

#[derive(Clone, Debug)]
pub struct Config {
    pub database_url: String,
    pub frontend_url: String,
    pub kite_redirect_url: String,
    pub demo_mode: bool,
    pub kite_base_url: String,
    pub amfi_nav_url: String,
    pub mfapi_base_url: String,
    pub finapi_base_url: String,
    pub openfin_base_url: String,
    pub nse_equity_master_url: String,
    pub nse_quote_url: String,
    pub mf_breakdown_dir: String,
    pub demo_data_dir: String,
    pub python_backend_url: String,
    pub bind_addr: String,
}

impl Config {
    pub fn from_env() -> anyhow::Result<Self> {
        let demo_mode = match std::env::var("DEMO_MODE") {
            Ok(raw) => parse_bool(&raw).context("DEMO_MODE")?,
            Err(_) => false,
        };
        Ok(Self {
            database_url: strip_asyncpg(&env_or(
                "DATABASE_URL",
                "postgresql+asyncpg://portfolio:portfolio@db:5432/portfolio",
            )),
            frontend_url: env_or("FRONTEND_URL", "http://localhost:5173"),
            kite_redirect_url: env_or(
                "KITE_REDIRECT_URL",
                "http://localhost:8000/api/v1/kite/auth/callback",
            ),
            demo_mode,
            kite_base_url: env_or("KITE_BASE_URL", "https://api.kite.trade"),
            amfi_nav_url: env_or(
                "AMFI_NAV_URL",
                "https://www.amfiindia.com/spages/NAVAll.txt",
            ),
            mfapi_base_url: env_or("MFAPI_BASE_URL", "https://api.mfapi.in/mf"),
            finapi_base_url: env_or("FINAPI_BASE_URL", "https://finapi.upvaly.com/api/mf"),
            openfin_base_url: env_or("OPENFIN_BASE_URL", "https://openfin.pocketedge.in/api/v1"),
            nse_equity_master_url: env_or(
                "NSE_EQUITY_MASTER_URL",
                "https://nsearchives.nseindia.com/content/equities/EQUITY_L.csv",
            ),
            nse_quote_url: env_or(
                "NSE_QUOTE_URL",
                "https://www.nseindia.com/api/NextApi/apiClient/GetQuoteApi",
            ),
            mf_breakdown_dir: env_or("MF_BREAKDOWN_DIR", "data/mf_portfolio_breakdown"),
            demo_data_dir: env_or("DEMO_DATA_DIR", "data/demo"),
            python_backend_url: env_or("PYTHON_BACKEND_URL", "http://app:8000"),
            bind_addr: env_or("BIND_ADDR", "0.0.0.0:8000"),
        })
    }
}

fn env_or(key: &str, default: &str) -> String {
    std::env::var(key).unwrap_or_else(|_| default.to_string())
}

fn strip_asyncpg(url: &str) -> String {
    url.replace("+asyncpg", "")
}

fn parse_bool(raw: &str) -> anyhow::Result<bool> {
    match raw.trim().to_ascii_lowercase().as_str() {
        "1" | "true" | "t" | "yes" | "y" | "on" => Ok(true),
        "0" | "false" | "f" | "no" | "n" | "off" => Ok(false),
        other => bail!("invalid boolean {other:?}"),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn strips_asyncpg_driver() {
        assert_eq!(
            strip_asyncpg("postgresql+asyncpg://u:p@db:5432/x"),
            "postgresql://u:p@db:5432/x"
        );
        assert_eq!(strip_asyncpg("postgres://u:p@h/x"), "postgres://u:p@h/x");
    }

    #[test]
    fn parses_pydantic_booleans() {
        for raw in ["1", "true", "True", "t", "yes", "Y", "on", " TRUE "] {
            assert!(parse_bool(raw).unwrap(), "{raw}");
        }
        for raw in ["0", "false", "False", "f", "no", "N", "off"] {
            assert!(!parse_bool(raw).unwrap(), "{raw}");
        }
        assert!(parse_bool("maybe").is_err());
        assert!(parse_bool("").is_err());
    }
}
