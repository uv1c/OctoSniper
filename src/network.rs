//! Network latency probe for Minecraft Services.
//!
//! Sends a few unauthenticated reads (which return HTTP 401 and touch no
//! account) over one connection and reports the round trip. Half the fastest
//! round trip is a reasonable starting value for `--lead`.

use std::time::{Duration, Instant};

use anyhow::{Context, Result, ensure};
use reqwest::{Client, StatusCode};

use crate::report::Reporter;

const PROBE_URL: &str = "https://api.minecraftservices.com/minecraft/profile";
const PROBE_SPACING: Duration = Duration::from_millis(250);
pub const DEFAULT_PROBES: u8 = 5;
pub const MAX_PROBES: u8 = 20;

pub struct Latency {
    /// Time to open the first connection and get a reply (DNS, TCP, TLS, request).
    pub cold: Duration,
    /// Round trips over the already open connection, sorted.
    pub warm: Vec<Duration>,
    pub http_version: String,
}

impl Latency {
    pub fn suggested_lead(&self) -> Duration {
        self.warm.first().copied().unwrap_or(self.cold) / 2
    }
}

pub async fn probe(client: &Client, probes: u8, reporter: &dyn Reporter) -> Result<Latency> {
    ensure!(
        (1..=MAX_PROBES).contains(&probes),
        "Choose 1 to {MAX_PROBES} probes."
    );
    reporter.info("Measuring the round trip to Minecraft Services...");
    let (cold, http_version) = one(client).await?;
    let mut warm = Vec::with_capacity(usize::from(probes));
    for _ in 0..probes {
        tokio::time::sleep(PROBE_SPACING).await;
        warm.push(one(client).await?.0);
    }
    warm.sort_unstable();
    let latency = Latency {
        cold,
        warm,
        http_version,
    };
    let ms = |duration: Duration| duration.as_secs_f64() * 1000.0;
    reporter.info(&format!(
        "Protocol {}  first request {:.1} ms (includes connection setup)",
        latency.http_version,
        ms(latency.cold)
    ));
    reporter.info(&format!(
        "Warm round trip  min {:.1} ms  median {:.1} ms  max {:.1} ms",
        ms(latency.warm[0]),
        ms(latency.warm[latency.warm.len() / 2]),
        ms(*latency.warm.last().expect("at least one probe"))
    ));
    reporter.success(&format!(
        "Suggested --lead {} ms (half the fastest warm round trip).",
        latency.suggested_lead().as_millis()
    ));
    Ok(latency)
}

async fn one(client: &Client) -> Result<(Duration, String)> {
    let started = Instant::now();
    let response = client
        .get(PROBE_URL)
        .send()
        .await
        .context("Could not reach Minecraft Services.")?;
    let elapsed = started.elapsed();
    ensure!(
        response.status() == StatusCode::UNAUTHORIZED,
        "Minecraft Services returned unexpected HTTP {}.",
        response.status().as_u16()
    );
    let version = format!("{:?}", response.version());
    // Drain the body so the connection returns to the pool.
    let _ = response.bytes().await;
    Ok((elapsed, version))
}
