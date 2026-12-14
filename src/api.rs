//! Minecraft Services client.
//!
//! Reads: the Java profile, rename eligibility, name availability and the
//! public owner lookup. Writes: exactly two claim requests,
//!
//! - `PUT /minecraft/profile/name/{name}` renames an existing Java profile;
//! - `POST /minecraft/profile` creates the Java profile of an account that does
//!   not have one yet (a newly bought or redeemed account) with the target name.
//!
//! Claim requests are built ahead of time ([`PreparedClaim`]) so the dispatch
//! path only has to hand an already serialized request to the connection pool.

use std::fmt::{self, Display};
use std::time::{Duration, SystemTime};

use anyhow::{Result, anyhow, bail};
use reqwest::header::{ACCEPT, AUTHORIZATION, CONTENT_TYPE, HeaderValue, RETRY_AFTER};
use reqwest::{Client, Method, Request, RequestBuilder, Response, StatusCode};
use serde::{Deserialize, de::DeserializeOwned};
use uuid::Uuid;
use zeroize::Zeroizing;

const ORIGIN: &str = "https://api.minecraftservices.com";
const PROFILE: &str = "/minecraft/profile";
const ELIGIBILITY: &str = "/minecraft/profile/namechange";
const LOOKUP: &str = "/minecraft/profile/lookup/name";
const MAX_JSON_BYTES: usize = 256 * 1024;
pub const MAX_TOKEN_BYTES: usize = 8192;

/// An authenticated Minecraft Services session for one account.
pub struct Minecraft {
    client: Client,
    authorization: HeaderValue,
    origin: String,
}

/// How a claim takes the name.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ClaimMethod {
    /// Rename the existing Java profile with this UUID.
    Rename(Uuid),
    /// Create the account's first Java profile with the target name.
    Create,
}

impl ClaimMethod {
    pub fn label(self) -> &'static str {
        match self {
            Self::Rename(_) => "rename",
            Self::Create => "profile creation",
        }
    }
}

pub struct PreparedClaim<'a> {
    name: &'a str,
    method: ClaimMethod,
    request: Request,
}

#[derive(Clone, Debug, Deserialize)]
pub struct Profile {
    pub name: String,
    pub id: String,
}

impl Profile {
    pub fn uuid(&self) -> Result<Uuid> {
        Uuid::parse_str(&self.id)
            .map_err(|_| anyhow!("Minecraft returned an invalid profile UUID."))
    }
}

/// Whether an account already owns a Java profile.
#[derive(Clone, Debug)]
pub enum ProfileState {
    Existing(Profile),
    /// The account owns Java Edition but has never picked a name.
    NoProfile,
}

/// Result of `GET /minecraft/profile/name/{name}/available`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Availability {
    Available,
    /// Someone holds the name, or it is in its post-change hold.
    Taken,
    /// Minecraft blocks the name.
    NotAllowed,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum ClaimOutcome {
    Claimed,
    Unavailable,
    RateLimited(Option<Duration>),
    Rejected(String),
    Uncertain(String),
}

/// A read that Minecraft Services rate limited. Runs stop before dispatch on it.
#[derive(Clone, Copy, Debug)]
pub struct ReadRateLimit(pub Option<Duration>);

impl Display for ReadRateLimit {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self.0 {
            Some(delay) => write!(
                formatter,
                "Minecraft Services limited requests (HTTP 429). Retry-After is {} seconds",
                crate::format::whole_seconds(delay)
            ),
            None => formatter
                .write_str("Minecraft Services limited requests (HTTP 429). Try again later"),
        }
    }
}

impl std::error::Error for ReadRateLimit {}

/// The account has no Java profile (HTTP 404 on the profile read).
#[derive(Clone, Copy, Debug)]
struct MissingProfile;

impl Display for MissingProfile {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter.write_str(
            "Minecraft Services could not find an existing Java profile for this account (HTTP 404)",
        )
    }
}

impl std::error::Error for MissingProfile {}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct Eligibility {
    name_change_allowed: bool,
}

#[derive(Deserialize)]
struct AvailabilityBody {
    status: String,
}

#[derive(Deserialize)]
struct Failure {
    details: Option<FailureDetails>,
}

#[derive(Deserialize)]
struct FailureDetails {
    status: Option<String>,
}

impl Minecraft {
    pub fn new(client: Client, token: String) -> Result<Self> {
        let token = Zeroizing::new(token);
        let token = bearer_value(&token);
        let unpadded = token.trim_end_matches('=');
        if unpadded.is_empty()
            || token.len() > MAX_TOKEN_BYTES
            || !unpadded.bytes().all(|byte| {
                byte.is_ascii_alphanumeric()
                    || matches!(byte, b'-' | b'.' | b'_' | b'~' | b'+' | b'/')
            })
        {
            bail!("Expected a Minecraft Services bearer token");
        }

        let header = Zeroizing::new(format!("Bearer {token}"));
        let mut authorization = HeaderValue::from_str(&header)
            .map_err(|_| anyhow!("Expected a Minecraft Services bearer token"))?;
        authorization.set_sensitive(true);

        Ok(Self {
            client,
            authorization,
            origin: ORIGIN.to_owned(),
        })
    }

    /// Point the client at a local fixture server. Test support only.
    #[doc(hidden)]
    pub fn with_test_origin(client: Client, token: String, origin: String) -> Result<Self> {
        let mut minecraft = Self::new(client, token)?;
        minecraft.origin = origin;
        Ok(minecraft)
    }

    /// The account's Java profile. Errors if the account has none.
    pub async fn profile(&self) -> Result<Profile> {
        let profile: Profile = self.get(PROFILE, "read the Java profile").await?;
        if !valid_profile(&profile) {
            bail!("Minecraft Services returned an invalid Java profile");
        }
        Ok(profile)
    }

    /// Like [`Self::profile`], but an account without a profile is not an error.
    pub async fn profile_state(&self) -> Result<ProfileState> {
        match self.profile().await {
            Ok(profile) => Ok(ProfileState::Existing(profile)),
            Err(error) if error.is::<MissingProfile>() => Ok(ProfileState::NoProfile),
            Err(error) => Err(error),
        }
    }

    pub async fn eligible(&self) -> Result<bool> {
        let eligibility: Eligibility = self
            .get(ELIGIBILITY, "read name-change eligibility")
            .await?;
        Ok(eligibility.name_change_allowed)
    }

    /// Whether Minecraft would accept the name right now.
    pub async fn availability(&self, name: &str) -> Result<Availability> {
        ensure_username(name)?;
        let body: AvailabilityBody = self
            .get(
                &format!("{PROFILE}/name/{name}/available"),
                "check name availability",
            )
            .await?;
        match body.status.as_str() {
            "AVAILABLE" => Ok(Availability::Available),
            "DUPLICATE" => Ok(Availability::Taken),
            "NOT_ALLOWED" => Ok(Availability::NotAllowed),
            _ => bail!("Minecraft Services returned an unknown availability status"),
        }
    }

    pub fn prepare_claim<'a>(
        &self,
        name: &'a str,
        method: ClaimMethod,
    ) -> Result<PreparedClaim<'a>> {
        ensure_username(name)?;
        let builder = match method {
            ClaimMethod::Rename(_) => self
                .request(Method::PUT, &format!("{PROFILE}/name/{name}"))
                .header(CONTENT_TYPE, "application/json"),
            ClaimMethod::Create => self
                .request(Method::POST, PROFILE)
                .header(CONTENT_TYPE, "application/json")
                .body(format!(r#"{{"profileName":"{name}"}}"#)),
        };
        let request = builder
            .build()
            .map_err(|_| anyhow!("Could not prepare the claim request"))?;
        Ok(PreparedClaim {
            name,
            method,
            request,
        })
    }

    pub async fn claim(&self, prepared: PreparedClaim<'_>) -> ClaimOutcome {
        let PreparedClaim {
            name,
            method,
            request,
        } = prepared;
        let response = match self.client.execute(request).await {
            Ok(response) => response,
            Err(error) => {
                let message = if error.is_timeout() {
                    "The claim request timed out"
                } else {
                    "Could not complete the claim request"
                };
                return ClaimOutcome::Uncertain(message.into());
            }
        };

        let status = response.status();
        match status {
            StatusCode::OK => match read_json::<Profile>(response).await {
                Some(profile)
                    if profile.name.eq_ignore_ascii_case(name)
                        && matches_method(&profile, method) =>
                {
                    ClaimOutcome::Claimed
                }
                _ => ClaimOutcome::Uncertain(
                    "Minecraft Services returned HTTP 200 without a matching Java profile".into(),
                ),
            },
            StatusCode::TOO_MANY_REQUESTS => ClaimOutcome::RateLimited(retry_after(&response)),
            StatusCode::UNAUTHORIZED => ClaimOutcome::Rejected(
                "Minecraft Services rejected the bearer token (HTTP 401). Supply a fresh token"
                    .into(),
            ),
            StatusCode::NOT_FOUND => ClaimOutcome::Rejected(MissingProfile.to_string()),
            StatusCode::BAD_REQUEST | StatusCode::FORBIDDEN | StatusCode::CONFLICT => {
                let reason = read_json::<Failure>(response)
                    .await
                    .and_then(|failure| failure.details)
                    .and_then(|details| details.status);
                match reason.as_deref() {
                    Some("DUPLICATE") => ClaimOutcome::Unavailable,
                    Some("NOT_ALLOWED") => ClaimOutcome::Rejected(format!(
                        "Minecraft Services disallowed the name (HTTP {})",
                        status.as_u16()
                    )),
                    _ => ClaimOutcome::Rejected(format!(
                        "Minecraft Services refused the {} (HTTP {})",
                        method.label(),
                        status.as_u16()
                    )),
                }
            }
            _ if status.is_client_error() && status != StatusCode::REQUEST_TIMEOUT => {
                ClaimOutcome::Rejected(format!(
                    "Minecraft Services refused the {} (HTTP {})",
                    method.label(),
                    status.as_u16()
                ))
            }
            _ => ClaimOutcome::Uncertain(format!(
                "Minecraft Services returned HTTP {} without confirming the claim",
                status.as_u16()
            )),
        }
    }

    fn request(&self, method: Method, path: &str) -> RequestBuilder {
        self.client
            .request(method, format!("{}{path}", self.origin))
            .header(AUTHORIZATION, self.authorization.clone())
            .header(ACCEPT, "application/json")
    }

    async fn get<T: DeserializeOwned>(&self, path: &str, operation: &str) -> Result<T> {
        let response = self
            .request(Method::GET, path)
            .send()
            .await
            .map_err(|error| request_error(&error, operation))?;
        match response.status() {
            StatusCode::OK => read_json(response).await.ok_or_else(|| {
                anyhow!(
                    "Minecraft Services returned an invalid response while trying to {operation}"
                )
            }),
            StatusCode::UNAUTHORIZED => {
                bail!(
                    "Minecraft Services rejected the bearer token (HTTP 401). Supply a fresh token"
                )
            }
            StatusCode::NOT_FOUND => Err(MissingProfile.into()),
            StatusCode::TOO_MANY_REQUESTS => Err(ReadRateLimit(retry_after(&response)).into()),
            status => bail!(
                "Minecraft Services returned HTTP {} while trying to {operation}",
                status.as_u16()
            ),
        }
    }
}

/// Public lookup of the profile that currently holds a name. Needs no token.
///
/// `None` means no profile holds it, which does **not** mean it can be claimed:
/// a recently changed name stays on hold, and blocked names have no owner. Use
/// [`Minecraft::availability`] for the authoritative answer.
pub async fn lookup_owner(client: &Client, name: &str) -> Result<Option<Profile>> {
    lookup_owner_at(client, ORIGIN, name).await
}

#[doc(hidden)]
pub async fn lookup_owner_at(client: &Client, origin: &str, name: &str) -> Result<Option<Profile>> {
    ensure_username(name)?;
    let operation = "look up the name";
    let response = client
        .get(format!("{origin}{LOOKUP}/{name}"))
        .header(ACCEPT, "application/json")
        .send()
        .await
        .map_err(|error| request_error(&error, operation))?;
    match response.status() {
        StatusCode::OK => {
            let profile: Profile = read_json(response)
                .await
                .filter(valid_profile)
                .ok_or_else(|| anyhow!("Minecraft Services returned an invalid profile"))?;
            Ok(Some(profile))
        }
        StatusCode::NOT_FOUND | StatusCode::NO_CONTENT => Ok(None),
        StatusCode::TOO_MANY_REQUESTS => Err(ReadRateLimit(retry_after(&response)).into()),
        status => bail!(
            "Minecraft Services returned HTTP {} while trying to {operation}",
            status.as_u16()
        ),
    }
}

fn request_error(error: &reqwest::Error, operation: &str) -> anyhow::Error {
    if error.is_timeout() {
        anyhow!("Timed out trying to {operation}")
    } else {
        anyhow!("Could not reach Minecraft Services to {operation}")
    }
}

fn matches_method(profile: &Profile, method: ClaimMethod) -> bool {
    match method {
        ClaimMethod::Rename(expected) => Uuid::try_parse(&profile.id).ok() == Some(expected),
        ClaimMethod::Create => Uuid::try_parse(&profile.id).is_ok(),
    }
}

/// Strips an optional `Bearer ` prefix and surrounding whitespace.
pub fn bearer_value(value: &str) -> &str {
    let value = value.trim_start();
    match value.get(..7) {
        Some(prefix) if prefix.eq_ignore_ascii_case("Bearer ") => value[7..].trim(),
        _ => value.trim_end(),
    }
}

/// Java usernames are 3–16 ASCII letters, digits or underscores.
pub fn valid_username(name: &str) -> bool {
    (3..=16).contains(&name.len())
        && name
            .bytes()
            .all(|byte| byte.is_ascii_alphanumeric() || byte == b'_')
}

fn ensure_username(name: &str) -> Result<()> {
    if !valid_username(name) {
        bail!("Username must be 3–16 ASCII letters, digits, or underscores");
    }
    Ok(())
}

fn valid_profile(profile: &Profile) -> bool {
    !profile.name.is_empty()
        && !profile.name.chars().any(char::is_control)
        && Uuid::try_parse(&profile.id).is_ok()
}

async fn read_json<T: DeserializeOwned>(mut response: Response) -> Option<T> {
    let mut body = Vec::new();
    while let Some(chunk) = response.chunk().await.ok()? {
        if chunk.len() > MAX_JSON_BYTES - body.len() {
            return None;
        }
        body.extend_from_slice(&chunk);
    }
    serde_json::from_slice(&body).ok()
}

fn retry_after(response: &Response) -> Option<Duration> {
    let value = response.headers().get(RETRY_AFTER)?.to_str().ok()?.trim();
    if !value.is_empty() && value.bytes().all(|byte| byte.is_ascii_digit()) {
        return value.parse().ok().map(Duration::from_secs);
    }

    let until = httpdate::parse_http_date(value).ok()?;
    Some(until.duration_since(SystemTime::now()).unwrap_or_default())
}

#[cfg(test)]
mod tests {
    use std::io::{BufRead, BufReader, Write};
    use std::net::TcpListener;
    use std::thread::{self, JoinHandle};

    use super::*;

    const TEST_TOKEN: &str = "test-token";
    const TEST_PROFILE_ID: Uuid = uuid::uuid!("853c80ef-3c37-49fd-aa49-938b674adae6");
    const PROFILE_JSON: &str = r#"{"id":"853c80ef3c3749fdaa49938b674adae6","name":"Test_Name"}"#;

    fn test_minecraft(origin: String) -> Minecraft {
        let client = Client::builder()
            .timeout(Duration::from_secs(3))
            .no_proxy()
            .redirect(reqwest::redirect::Policy::none())
            .retry(reqwest::retry::never())
            .build()
            .unwrap();
        Minecraft::with_test_origin(client, format!("Bearer {TEST_TOKEN}"), origin).unwrap()
    }

    fn read_request(reader: &mut impl BufRead) -> String {
        let mut request = String::new();
        loop {
            let mut line = String::new();
            if reader.read_line(&mut line).unwrap() == 0 || line == "\r\n" {
                return request;
            }
            request.push_str(&line);
        }
    }

    fn mock(status: &str, headers: &str, body: &str) -> (Minecraft, JoinHandle<String>) {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let origin = format!("http://{}", listener.local_addr().unwrap());
        let response = format!(
            "HTTP/1.1 {status}\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n{headers}\r\n{body}",
            body.len()
        );
        let server = thread::spawn(move || {
            let (mut stream, _) = listener.accept().unwrap();
            stream
                .set_read_timeout(Some(Duration::from_secs(3)))
                .unwrap();
            let request = read_request(&mut BufReader::new(&mut stream));
            stream.write_all(response.as_bytes()).unwrap();
            request
        });
        (test_minecraft(origin), server)
    }

    async fn send_claim(minecraft: &Minecraft, name: &str) -> ClaimOutcome {
        minecraft
            .claim(
                minecraft
                    .prepare_claim(name, ClaimMethod::Rename(TEST_PROFILE_ID))
                    .unwrap(),
            )
            .await
    }

    #[tokio::test]
    async fn reads_own_java_profile_and_rename_eligibility() {
        let (minecraft, server) = mock("200 OK", "", PROFILE_JSON);
        let profile = minecraft.profile().await.unwrap();
        assert_eq!(profile.name, "Test_Name");
        assert_eq!(profile.id, "853c80ef3c3749fdaa49938b674adae6");
        assert!(
            server
                .join()
                .unwrap()
                .starts_with("GET /minecraft/profile HTTP/1.1")
        );

        let (minecraft, server) = mock("200 OK", "", r#"{"nameChangeAllowed":false}"#);
        assert!(!minecraft.eligible().await.unwrap());
        assert!(
            server
                .join()
                .unwrap()
                .starts_with("GET /minecraft/profile/namechange HTTP/1.1")
        );
    }

    #[tokio::test]
    async fn sends_a_bodyless_authorized_put_and_confirms_the_target() {
        let (minecraft, server) = mock("200 OK", "", PROFILE_JSON);
        let prepared = minecraft
            .prepare_claim("Test_Name", ClaimMethod::Rename(TEST_PROFILE_ID))
            .unwrap();
        assert!(prepared.request.body().is_none());
        assert!(prepared.request.headers()[AUTHORIZATION].is_sensitive());
        assert_eq!(minecraft.claim(prepared).await, ClaimOutcome::Claimed);

        let request = server.join().unwrap();
        assert!(request.starts_with("PUT /minecraft/profile/name/Test_Name HTTP/1.1\r\n"));
        let request = request.to_ascii_lowercase();
        assert!(request.contains("\r\nauthorization: bearer test-token\r\n"));
        assert!(request.contains("\r\ncontent-type: application/json\r\n"));
        assert!(!request.contains("transfer-encoding:"));
        assert!(!request.contains("content-length:") || request.contains("content-length: 0\r\n"));
    }

    #[tokio::test]
    async fn preflight_and_prepared_claim_share_one_http_connection() {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let minecraft = test_minecraft(format!("http://{}", listener.local_addr().unwrap()));
        let server = thread::spawn(move || {
            let (stream, _) = listener.accept().unwrap();
            stream
                .set_read_timeout(Some(Duration::from_secs(3)))
                .unwrap();
            let mut reader = BufReader::new(stream);
            let original = r#"{"id":"853c80ef3c3749fdaa49938b674adae6","name":"Original"}"#;
            for (request, body) in [
                ("GET /minecraft/profile HTTP/1.1\r\n", original),
                (
                    "GET /minecraft/profile/namechange HTTP/1.1\r\n",
                    r#"{"nameChangeAllowed":true}"#,
                ),
                (
                    "PUT /minecraft/profile/name/Test_Name HTTP/1.1\r\n",
                    PROFILE_JSON,
                ),
            ] {
                assert!(read_request(&mut reader).starts_with(request));
                write!(
                    reader.get_mut(),
                    "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: keep-alive\r\n\r\n{body}",
                    body.len()
                )
                .unwrap();
            }
        });

        let prepared = minecraft
            .prepare_claim("Test_Name", ClaimMethod::Rename(TEST_PROFILE_ID))
            .unwrap();
        assert_eq!(minecraft.profile().await.unwrap().name, "Original");
        assert!(minecraft.eligible().await.unwrap());
        assert_eq!(minecraft.claim(prepared).await, ClaimOutcome::Claimed);
        server.join().unwrap();
    }

    #[tokio::test]
    async fn retries_only_when_the_response_identifies_an_unavailable_name() {
        let (minecraft, _) = mock("403 Forbidden", "", r#"{"details":{"status":"DUPLICATE"}}"#);
        assert_eq!(
            send_claim(&minecraft, "Test_Name").await,
            ClaimOutcome::Unavailable
        );

        let (minecraft, _) = mock(
            "403 Forbidden",
            "",
            r#"{"details":{"status":"NOT_ALLOWED"}}"#,
        );
        assert!(matches!(
            send_claim(&minecraft, "Test_Name").await,
            ClaimOutcome::Rejected(_)
        ));

        let (minecraft, _) = mock("403 Forbidden", "", "<html>Gateway block</html>");
        assert!(matches!(
            send_claim(&minecraft, "Test_Name").await,
            ClaimOutcome::Rejected(_)
        ));
    }

    #[tokio::test]
    async fn interprets_rate_limits_and_keeps_ambiguous_mutations_separate() {
        let (minecraft, _) = mock("429 Too Many Requests", "Retry-After: 41\r\n", "");
        assert_eq!(
            send_claim(&minecraft, "Test_Name").await,
            ClaimOutcome::RateLimited(Some(Duration::from_secs(41)))
        );

        let (minecraft, _) = mock(
            "429 Too Many Requests",
            "Retry-After: Thu, 01 Jan 1970 00:00:00 GMT\r\n",
            "",
        );
        assert_eq!(
            send_claim(&minecraft, "Test_Name").await,
            ClaimOutcome::RateLimited(Some(Duration::ZERO))
        );

        let (minecraft, _) = mock("200 OK", "", PROFILE_JSON);
        assert!(matches!(
            send_claim(&minecraft, "Other_Name").await,
            ClaimOutcome::Uncertain(_)
        ));

        let (minecraft, _) = mock("204 No Content", "", "");
        assert!(matches!(
            send_claim(&minecraft, "Test_Name").await,
            ClaimOutcome::Uncertain(_)
        ));

        let (minecraft, _) = mock("503 Service Unavailable", "", "");
        assert!(matches!(
            send_claim(&minecraft, "Test_Name").await,
            ClaimOutcome::Uncertain(_)
        ));
    }

    #[tokio::test]
    async fn matching_name_without_the_authorized_uuid_is_uncertain() {
        for body in [
            r#"{"id":"363c80ef3c3749fdaa49938b674adae6","name":"Test_Name"}"#,
            r#"{"name":"Test_Name"}"#,
        ] {
            let (minecraft, server) = mock("200 OK", "", body);
            assert!(matches!(
                send_claim(&minecraft, "Test_Name").await,
                ClaimOutcome::Uncertain(_)
            ));
            server.join().unwrap();
        }
    }

    #[tokio::test]
    async fn rejects_unsafe_input_and_redacts_server_errors() {
        let minecraft = Minecraft::new(Client::new(), TEST_TOKEN.to_owned()).unwrap();
        assert!(minecraft.authorization.is_sensitive());
        assert!(
            minecraft
                .prepare_claim("Bad/Name", ClaimMethod::Create)
                .is_err()
        );

        let (minecraft, _) = mock(
            "401 Unauthorized",
            "",
            r#"{"developerMessage":"test-token"}"#,
        );
        let error = minecraft.profile().await.unwrap_err().to_string();
        assert!(error.contains("HTTP 401"));
        assert!(!error.contains(TEST_TOKEN));
        assert!(Minecraft::new(Client::new(), "token\r\nNew-Header: value".into()).is_err());
    }

    #[tokio::test]
    async fn creates_a_first_profile_with_a_json_body() {
        let (minecraft, server) = mock("200 OK", "", PROFILE_JSON);
        let prepared = minecraft
            .prepare_claim("Test_Name", ClaimMethod::Create)
            .unwrap();
        assert_eq!(
            prepared.request.body().and_then(|body| body.as_bytes()),
            Some(br#"{"profileName":"Test_Name"}"#.as_slice())
        );
        assert_eq!(minecraft.claim(prepared).await, ClaimOutcome::Claimed);
        assert!(
            server
                .join()
                .unwrap()
                .starts_with("POST /minecraft/profile HTTP/1.1\r\n")
        );

        let (minecraft, _) = mock("403 Forbidden", "", r#"{"details":{"status":"DUPLICATE"}}"#);
        let prepared = minecraft
            .prepare_claim("Test_Name", ClaimMethod::Create)
            .unwrap();
        assert_eq!(minecraft.claim(prepared).await, ClaimOutcome::Unavailable);
    }

    #[tokio::test]
    async fn distinguishes_accounts_without_a_profile() {
        let (minecraft, _) = mock("404 Not Found", "", "");
        assert!(matches!(
            minecraft.profile_state().await.unwrap(),
            ProfileState::NoProfile
        ));
        let (minecraft, _) = mock("200 OK", "", PROFILE_JSON);
        assert!(matches!(
            minecraft.profile_state().await.unwrap(),
            ProfileState::Existing(profile) if profile.name == "Test_Name"
        ));
        let (minecraft, _) = mock("429 Too Many Requests", "", "");
        assert!(
            minecraft
                .profile_state()
                .await
                .unwrap_err()
                .is::<ReadRateLimit>()
        );
    }

    #[tokio::test]
    async fn reads_availability_and_public_owner() {
        for (body, expected) in [
            (r#"{"status":"AVAILABLE"}"#, Availability::Available),
            (r#"{"status":"DUPLICATE"}"#, Availability::Taken),
            (r#"{"status":"NOT_ALLOWED"}"#, Availability::NotAllowed),
        ] {
            let (minecraft, server) = mock("200 OK", "", body);
            assert_eq!(minecraft.availability("Test_Name").await.unwrap(), expected);
            assert!(
                server
                    .join()
                    .unwrap()
                    .starts_with("GET /minecraft/profile/name/Test_Name/available HTTP/1.1")
            );
        }

        let (minecraft, server) = mock("200 OK", "", PROFILE_JSON);
        let owner = lookup_owner_at(&minecraft.client, &minecraft.origin, "Test_Name")
            .await
            .unwrap();
        assert_eq!(owner.unwrap().name, "Test_Name");
        let request = server.join().unwrap();
        assert!(request.starts_with("GET /minecraft/profile/lookup/name/Test_Name HTTP/1.1"));
        assert!(!request.to_ascii_lowercase().contains("authorization:"));

        let (minecraft, _) = mock("404 Not Found", "", "");
        assert!(
            lookup_owner_at(&minecraft.client, &minecraft.origin, "Test_Name")
                .await
                .unwrap()
                .is_none()
        );
    }
}
