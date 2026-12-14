//! Telegram notifications (Bot API `sendMessage`). Failures are logged, never fatal.
//! The token is never logged.

use crate::config::Config;
use std::time::Duration;

#[derive(Clone)]
pub struct Telegram {
    client: reqwest::Client,
    url: Option<String>,
    chat_id: String,
}

impl Telegram {
    pub fn new(cfg: &Config) -> Self {
        let client = reqwest::Client::builder()
            .timeout(Duration::from_secs(15))
            .build()
            .unwrap_or_default();
        let url = cfg.telegram_enabled().then(|| {
            format!(
                "{}/bot{}/sendMessage",
                cfg.telegram_api.trim_end_matches('/'),
                cfg.telegram_token
            )
        });
        Self {
            client,
            url,
            chat_id: cfg.telegram_chat_id.clone(),
        }
    }

    pub fn enabled(&self) -> bool {
        self.url.is_some()
    }

    pub async fn send(&self, text: &str) {
        let Some(url) = &self.url else { return };
        let form = [("chat_id", self.chat_id.as_str()), ("text", text)];
        match self.client.post(url).form(&form).send().await {
            Ok(r) if r.status().is_success() => {}
            Ok(r) => tracing::warn!(status = %r.status(), "Telegram refused the message"),
            // `without_url` keeps the token out of the log.
            Err(e) => tracing::warn!(error = %e.without_url(), "Telegram unreachable"),
        }
    }
}
