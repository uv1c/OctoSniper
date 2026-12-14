//! HTTPS client configuration.
//!
//! Every Minecraft Services request goes through one shared [`Client`], so the
//! connection that preflight reads open is still warm at dispatch. HTTP/2 is
//! negotiated through ALPN when the server offers it: a whole account group then
//! multiplexes its claim requests over that single connection instead of
//! opening one TLS session per account at the moment of the drop.

use std::time::Duration;

use anyhow::{Context, Result};
use reqwest::{Client, ClientBuilder, redirect::Policy, tls::Version};

/// Upper bound for any single Minecraft Services request.
pub const REQUEST_TIMEOUT: Duration = Duration::from_secs(5);
const CONNECT_TIMEOUT: Duration = Duration::from_secs(3);
/// HTTP/2 PING interval that keeps an idle connection open during long waits.
const KEEP_ALIVE_INTERVAL: Duration = Duration::from_secs(20);
const POOL_IDLE_TIMEOUT: Duration = Duration::from_secs(15 * 60);

pub const USER_AGENT: &str = concat!("OctoSniper/", env!("CARGO_PKG_VERSION"));

/// A builder with the hardened defaults. Callers may add a proxy for probes.
pub fn builder() -> ClientBuilder {
    Client::builder()
        .https_only(true)
        .min_tls_version(Version::TLS_1_2)
        .no_proxy()
        .redirect(Policy::none())
        .retry(reqwest::retry::never())
        .referer(false)
        .user_agent(USER_AGENT)
        .tcp_nodelay(true)
        .pool_idle_timeout(POOL_IDLE_TIMEOUT)
        .http2_keep_alive_interval(KEEP_ALIVE_INTERVAL)
        .http2_keep_alive_while_idle(true)
        .http2_keep_alive_timeout(CONNECT_TIMEOUT)
        .connect_timeout(CONNECT_TIMEOUT)
        .timeout(REQUEST_TIMEOUT)
}

pub fn client() -> Result<Client> {
    builder()
        .build()
        .context("Could not initialize the HTTPS client.")
}
