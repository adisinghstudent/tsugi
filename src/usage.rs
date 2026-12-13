//! How much of an account's limits is used: what `/usage` shows in Claude Code.

use std::fmt;
use std::time::Duration;

use anyhow::{Context, Result, bail};
use jiff::{Timestamp, tz::TimeZone};
use serde_json::Value;
use ureq::tls::TlsConfig;
#[cfg(target_os = "macos")]
use ureq::tls::{RootCerts, TlsProvider};

pub struct Usage {
    five_hour: Window,
    week: Window,
    /// The fullest of the weekly limits for a single model, in percent.
    models: f64,
}

struct Window {
    used: f64,
    resets: Option<Timestamp>,
}

pub fn fetch(token: &str) -> Result<Usage> {
    #[cfg(not(target_os = "macos"))]
    let tls = TlsConfig::default();
    #[cfg(target_os = "macos")]
    let tls = TlsConfig::builder().provider(TlsProvider::NativeTls).root_certs(RootCerts::PlatformVerifier).build();
    let agent: ureq::Agent =
        ureq::Agent::config_builder().tls_config(tls).timeout_global(Some(Duration::from_secs(20))).http_status_as_error(false).build().into();
    let mut answer = agent
        .get(format!("{}/api/oauth/usage", api()))
        .header("authorization", format!("Bearer {token}"))
        .header("anthropic-beta", "oauth-2025-04-20")
        .call()
        .context("can't reach Anthropic")?;
    match answer.status().as_u16() {
        200 => Usage::parse(&serde_json::from_str(&answer.body_mut().read_to_string()?)?),
        401 => bail!("the sign-in has run out; Claude Code renews it when it's next used"),
        code => bail!("Anthropic didn't say how much is used ({code})"),
    }
}

/// Tokens go to Anthropic and nowhere else; a debug build can be pointed at a stand-in.
fn api() -> String {
    #[cfg(debug_assertions)]
    if let Ok(url) = std::env::var("TSUGI_TEST_API") {
        return url;
    }
    "https://api.anthropic.com".into()
}

impl Usage {
    fn parse(v: &Value) -> Result<Usage> {
        // Neither window there means the answer changed, not that nothing is used.
        if v.get("five_hour").is_none() || v.get("seven_day").is_none() {
            bail!("Anthropic's usage answer has changed: tsugi needs an update");
        }
        let limits = v["limits"].as_array().into_iter().flatten();
        let models = limits.filter(|l| l["scope"]["model"].is_object()).filter_map(|l| l["percent"].as_f64()).fold(0.0, f64::max);
        Ok(Usage { five_hour: Window::parse(&v["five_hour"])?, week: Window::parse(&v["seven_day"])?, models })
    }

    /// The fuller of the two, in percent.
    pub fn used(&self) -> f64 {
        self.five_hour.used.max(self.week.used)
    }

    /// The same, counting the limits for a single model.
    pub fn with_models(&self) -> f64 {
        self.used().max(self.models)
    }
}

impl Window {
    /// `null` is a window that hasn't started.
    fn parse(v: &Value) -> Result<Window> {
        if v.is_null() {
            return Ok(Window { used: 0.0, resets: None });
        }
        let used = v["utilization"].as_f64().context("Anthropic's usage answer has changed: tsugi needs an update")?;
        Ok(Window { used, resets: v["resets_at"].as_str().and_then(|t| t.parse().ok()) })
    }
}

impl fmt::Display for Usage {
    fn fmt(&self, f: &mut fmt::Formatter) -> fmt::Result {
        write!(f, "5 hours {:>3.0}%   week {:>3.0}%", self.five_hour.used, self.week.used)?;
        let fuller = if self.five_hour.used >= self.week.used { &self.five_hour } else { &self.week };
        match fuller.resets {
            Some(at) => write!(f, "   resets {}", at.to_zoned(TimeZone::system()).strftime("%a %H:%M")),
            None => Ok(()),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn the_fuller_window_counts() {
        let u = Usage::parse(
            &json!({"five_hour": {"utilization": 96.0, "resets_at": "2026-12-12T20:00:00.5+00:00"}, "seven_day": {"utilization": 5.0, "resets_at": null}}),
        )
        .unwrap();
        assert_eq!(u.used(), 96.0);
        assert!(u.five_hour.resets.is_some());
        assert_eq!(Usage::parse(&json!({"five_hour": null, "seven_day": null})).unwrap().used(), 0.0);
    }

    #[test]
    fn a_models_own_limit_counts_apart() {
        let limits = json!([{"percent": 99, "scope": null}, {"percent": 97, "scope": {"model": {"display_name": "Fable"}}}]);
        let u = Usage::parse(&json!({"five_hour": null, "seven_day": {"utilization": 10.0}, "limits": limits})).unwrap();
        assert_eq!((u.used(), u.with_models()), (10.0, 97.0));
    }

    #[test]
    fn an_answer_it_does_not_know_is_not_zero() {
        assert!(Usage::parse(&json!({})).is_err());
        assert!(Usage::parse(&json!({"five_hour": {}, "seven_day": null})).is_err());
    }
}
