//! M3 provider policy. No automatic network calls or trading tools.
use serde::Serialize;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum Provider {
    Groq,
    Gemini,
    OpenRouter,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Selection {
    provider: Provider,
    model: &'static str,
}

impl Selection {
    pub fn parse(provider: &str, model: &str) -> Result<Self, &'static str> {
        let (provider, model) = match (provider, model) {
            ("groq", "openai/gpt-oss-20b") => (Provider::Groq, "openai/gpt-oss-20b"),
            ("groq", "openai/gpt-oss-120b") => (Provider::Groq, "openai/gpt-oss-120b"),
            ("groq", "qwen/qwen3.8-27b") => (Provider::Groq, "qwen/qwen3.8-27b"),
            ("gemini", "gemini-3.5-flash-lite") => (Provider::Gemini, "gemini-3.5-flash-lite"),
            ("openrouter", "openrouter/free") => (Provider::OpenRouter, "openrouter/free"),
            _ => return Err("provider or model is not allowlisted"),
        };
        Ok(Self { provider, model })
    }
}

pub fn authorize(
    enabled: Option<&str>,
    free_tier_confirmed: Option<&str>,
    paid_fallback: Option<&str>,
) -> Result<(), &'static str> {
    if enabled != Some("true") {
        return Err("AI probe is disabled");
    }
    if free_tier_confirmed != Some("true") {
        return Err("operator must confirm a non-billing free-tier account");
    }
    if paid_fallback.unwrap_or("false") != "false" {
        return Err("paid fallback is forbidden");
    }
    Ok(())
}

#[derive(Debug, Serialize)]
pub struct ProbeResult {
    pub provider: Provider,
    pub requested_model: &'static str,
    pub success: bool,
    pub input_tokens: Option<u64>,
    pub output_tokens: Option<u64>,
    pub total_tokens: Option<u64>,
    pub reasoning_tokens: Option<u64>,
    pub elapsed_ms: u128,
}

#[cfg(feature = "ai-rig")]
mod hosted {
    use super::*;
    use rig_core::{
        completion::{CompletionRequest, CompletionResponse},
        providers::{
            gemini, groq, openrouter,
            openrouter::extension::{MaxPrice, OpenRouterOptions, ProviderPreferences},
        },
    };
    use std::time::{Duration, Instant};

    const PROMPT: &str = "Connectivity test. Reply with exactly OK and nothing else.";

    async fn request(selection: Selection) -> Result<CompletionResponse, &'static str> {
        let request = CompletionRequest::new(PROMPT).max_tokens(512_u64);
        let response = match selection.provider {
            Provider::Groq => {
                groq::from_env()
                    .map_err(|_| "Groq credentials unavailable")?
                    .chat(selection.model)
                    .call(request)
                    .await
            }
            Provider::Gemini => {
                gemini::Gemini::from_env()
                    .map_err(|_| "Gemini credentials unavailable")?
                    .completion(selection.model)
                    .call(request)
                    .await
            }
            Provider::OpenRouter => {
                let prices = MaxPrice::new()
                    .prompt(0.0)
                    .completion(0.0)
                    .request(0.0)
                    .image(0.0);
                let options = OpenRouterOptions::new()
                    .provider(ProviderPreferences::new().max_price(prices));
                openrouter::from_env()
                    .map_err(|_| "OpenRouter credentials unavailable")?
                    .chat(selection.model)
                    .call(request.provider_option(options))
                    .await
            }
        };
        // Never print raw provider errors (which may contain request data).
        response.map_err(|_| "provider request failed")
    }

    pub async fn probe(selection: Selection) -> Result<ProbeResult, &'static str> {
        crate::config::Config::from_env().map_err(|_| "unsafe app configuration")?;
        authorize(
            std::env::var("AI_PROBE_ENABLED").ok().as_deref(),
            std::env::var("AI_FREE_TIER_CONFIRMED").ok().as_deref(),
            std::env::var("AI_PAID_FALLBACK").ok().as_deref(),
        )?;
        let start = Instant::now();
        let response = tokio::time::timeout(Duration::from_secs(30), request(selection))
            .await
            .map_err(|_| "provider timeout")??;
        let success = response.error.is_none()
            && response.aborted.is_none()
            && response.text().trim() == "OK";
        Ok(ProbeResult {
            provider: selection.provider,
            requested_model: selection.model,
            success,
            input_tokens: response.usage.input_tokens,
            output_tokens: response.usage.output_tokens,
            total_tokens: response.usage.total_tokens,
            reasoning_tokens: response.usage.reasoning_tokens,
            elapsed_ms: start.elapsed().as_millis(),
        })
    }
}

#[cfg(feature = "ai-rig")]
pub use hosted::probe;

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn fixed_allowlist_rejects_paid_and_unknown_models() {
        assert!(Selection::parse("groq", "openai/gpt-oss-20b").is_ok());
        assert!(Selection::parse("gemini", "gemini-3.5-flash-lite").is_ok());
        assert!(Selection::parse("openrouter", "openrouter/free").is_ok());
        for (provider, model) in [
            ("openrouter", "openai/gpt-5"),
            ("groq", "groq/compound"),
            ("gemini", "gemini-4-argon"),
            ("custom", "openrouter/free"),
            ("openrouter", "unknown:free"),
        ] {
            assert!(Selection::parse(provider, model).is_err());
        }
    }

    #[test]
    fn authorization_is_explicit_and_fail_closed() {
        assert!(authorize(Some("true"), Some("true"), Some("false")).is_ok());
        assert!(authorize(None, Some("true"), None).is_err());
        assert!(authorize(Some("true"), None, None).is_err());
        assert!(authorize(Some("true"), Some("true"), Some("true")).is_err());
        assert!(authorize(Some("true"), Some("true"), Some("invalid")).is_err());
    }
}
