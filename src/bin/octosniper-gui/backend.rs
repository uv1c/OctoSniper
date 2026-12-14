//! The QML-facing backend.
//!
//! Each action runs as one job on a worker thread with its own single-threaded
//! Tokio runtime, so the UI never blocks. Engine events come back to the Qt
//! thread through `queued_callback` and are re-emitted as signals. Only one job
//! runs at a time; `cancel` resolves the job's cancel future, which a live run
//! treats like Ctrl+C.

use std::{future::Future, path::PathBuf, pin::Pin, thread, time::Duration};

use anyhow::{Context, Result, bail};
use octosniper::{
    RunStatus, accounts,
    api::{self, Availability, Minecraft},
    benchmark, error_status,
    format::describe_clock,
    http, network, proxies,
    report::{Event, Level, Reporter, countdown_text},
    snipe::{
        self, LiveAccount, ScheduledRun,
        setup::{self, TimeSource},
        watch::{self, DropWatch, WatchOptions, WatchTarget, WindowSource},
    },
    timing::{plan::MIN_INTERVAL, sync},
};
use qmetaobject::prelude::*;
use qmetaobject::{QPointer, queued_callback};
use serde::Deserialize;
use tokio::sync::oneshot;

/// What the QML form sends for a snipe, as JSON.
#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct SnipeForm {
    name: String,
    /// `exact`, `namemc`, `threename`, `soon`, `watch`, or the drop-window
    /// trackers `watchnamemc` and `watchthreename`.
    timing: String,
    #[serde(default)]
    exact: String,
    #[serde(default)]
    first: String,
    #[serde(default)]
    last: String,
    #[serde(default)]
    zone: String,
    #[serde(default)]
    lead_ms: u64,
    #[serde(default = "default_every")]
    every_secs: u64,
    #[serde(default = "default_minutes")]
    watch_minutes: u64,
    #[serde(default)]
    tokens_file: String,
    #[serde(default)]
    token: String,
    #[serde(default)]
    live: bool,
}

fn default_every() -> u64 {
    30
}

fn default_minutes() -> u64 {
    1440
}

enum Message {
    Event(Event),
    Done(String),
}

/// Forwards engine events to the Qt thread.
struct Bridge<F: Fn(Message) + Send + Sync>(F);

impl<F: Fn(Message) + Send + Sync> Reporter for Bridge<F> {
    fn event(&self, event: Event) {
        (self.0)(Message::Event(event));
    }
}

type Job = Box<
    dyn FnOnce(
            &dyn Reporter,
            oneshot::Receiver<()>,
        ) -> Pin<Box<dyn Future<Output = Result<RunStatus>> + '_>>
        + Send,
>;

#[derive(QObject, Default)]
pub struct Backend {
    base: qt_base_class!(trait QObject),

    busy: qt_property!(bool; NOTIFY busy_changed),
    busy_changed: qt_signal!(),
    countdown: qt_property!(QString; NOTIFY countdown_changed),
    countdown_changed: qt_signal!(),

    /// A line of output. `level`: 0 info, 1 success, 2 warning, 3 error.
    line: qt_signal!(level: i32, text: QString),
    /// A job ended. `status` is a short summary such as "Success".
    finished: qt_signal!(status: QString),

    version: qt_method!(fn(&self) -> QString),
    default_tokens_path: qt_method!(fn(&self) -> QString),
    snipe: qt_method!(fn(&mut self, form: QString)),
    cancel: qt_method!(fn(&mut self)),
    check_tokens: qt_method!(fn(&mut self, tokens_file: QString, token: QString)),
    clock_check: qt_method!(fn(&mut self)),
    ping: qt_method!(fn(&mut self)),
    run_benchmark: qt_method!(fn(&mut self)),
    test_proxies: qt_method!(fn(&mut self, path: QString)),
    lookup: qt_method!(fn(&mut self, name: QString)),
    availability: qt_method!(fn(&mut self, name: QString, tokens_file: QString, token: QString)),

    cancel_sender: Option<oneshot::Sender<()>>,
}

impl Backend {
    fn version(&self) -> QString {
        env!("CARGO_PKG_VERSION").into()
    }

    fn default_tokens_path(&self) -> QString {
        let local = PathBuf::from("tokens.txt");
        let path = if local.is_file() {
            std::path::absolute(&local).unwrap_or(local)
        } else {
            std::env::current_exe()
                .map(|exe| exe.with_file_name("tokens.txt"))
                .unwrap_or(local)
        };
        path.display().to_string().into()
    }

    fn snipe(&mut self, form: QString) {
        let form: SnipeForm = match serde_json::from_str(&form.to_string()) {
            Ok(form) => form,
            Err(error) => return self.emit_line(Level::Error, &format!("Invalid form: {error}")),
        };
        self.spawn(Box::new(move |reporter, cancel| {
            Box::pin(snipe_job(form, reporter, cancel))
        }));
    }

    fn cancel(&mut self) {
        if let Some(sender) = self.cancel_sender.take() {
            let _ = sender.send(());
            self.emit_line(Level::Warn, "Cancelling...");
        }
    }

    fn check_tokens(&mut self, tokens_file: QString, token: QString) {
        let (tokens_file, token) = (tokens_file.to_string(), token.to_string());
        self.spawn(Box::new(move |reporter, _| {
            Box::pin(async move {
                if !token.trim().is_empty() {
                    let account =
                        setup::single_account(Minecraft::new(http::client()?, token)?, "-").await?;
                    reporter.success(&format!(
                        "{}  ready for {}",
                        account.label,
                        account.method.label()
                    ));
                    return Ok(RunStatus::Success);
                }
                let path = tokens_path(&tokens_file)?;
                let batch = accounts::check_file(&path, http::client()?, reporter).await?;
                Ok(if batch.rate_limit.is_some() {
                    RunStatus::RateLimited
                } else if batch.failures > 0 {
                    RunStatus::Failed
                } else {
                    RunStatus::Success
                })
            })
        }));
    }

    fn clock_check(&mut self) {
        self.spawn(Box::new(|reporter, _| {
            Box::pin(async move {
                reporter.info("Checking UTC against public time sources...");
                let calibration = sync::check().await?;
                reporter.success(&describe_clock(calibration)?);
                Ok(RunStatus::Success)
            })
        }));
    }

    fn ping(&mut self) {
        self.spawn(Box::new(|reporter, _| {
            Box::pin(async move {
                network::probe(&http::client()?, network::DEFAULT_PROBES, reporter).await?;
                Ok(RunStatus::Success)
            })
        }));
    }

    fn run_benchmark(&mut self) {
        self.spawn(Box::new(|reporter, _| {
            Box::pin(benchmark::run(40, reporter))
        }));
    }

    fn test_proxies(&mut self, path: QString) {
        let path = PathBuf::from(path.to_string().trim());
        self.spawn(Box::new(move |reporter, _| {
            Box::pin(async move { proxies::check_file(&path, None, reporter).await })
        }));
    }

    fn lookup(&mut self, name: QString) {
        let name = name.to_string().trim().to_owned();
        self.spawn(Box::new(move |reporter, _| {
            Box::pin(async move {
                setup::check_name(&name)?;
                match api::lookup_owner(&http::client()?, &name).await? {
                    Some(profile) => {
                        reporter.warn(&format!("{name} is held by {} ({}).", profile.name, profile.id));
                        Ok(RunStatus::Failed)
                    }
                    None => {
                        reporter.success(&format!(
                            "No profile holds {name}. It may still be on hold or blocked; check availability to be sure."
                        ));
                        Ok(RunStatus::Success)
                    }
                }
            })
        }));
    }

    fn availability(&mut self, name: QString, tokens_file: QString, token: QString) {
        let (name, tokens_file, token) = (
            name.to_string().trim().to_owned(),
            tokens_file.to_string(),
            token.to_string(),
        );
        self.spawn(Box::new(move |reporter, _| {
            Box::pin(async move {
                setup::check_name(&name)?;
                let checker = checker(&tokens_file, token, reporter).await?;
                Ok(match checker.availability(&name).await? {
                    Availability::Available => {
                        reporter.success(&format!("{name} is available to claim now."));
                        RunStatus::Success
                    }
                    Availability::Taken => {
                        reporter.warn(&format!("{name} is taken or still on hold."));
                        RunStatus::Failed
                    }
                    Availability::NotAllowed => {
                        reporter.error(&format!("Minecraft blocks the name {name}."));
                        RunStatus::Failed
                    }
                })
            })
        }));
    }

    fn emit_line(&self, level: Level, text: &str) {
        self.line(level_code(level), text.into());
    }

    /// Runs `job` on a worker thread unless another job is running.
    fn spawn(&mut self, job: Job) {
        if self.busy {
            return self.emit_line(Level::Warn, "Another task is running. Cancel it first.");
        }
        let (cancel_sender, cancel) = oneshot::channel();
        self.cancel_sender = Some(cancel_sender);
        self.busy = true;
        self.busy_changed();

        let this = QPointer::from(&*self);
        let post = queued_callback(move |message: Message| {
            let Some(pinned) = this.as_pinned() else {
                return;
            };
            let mut backend = pinned.borrow_mut();
            match message {
                Message::Event(Event::Line(level, text)) => backend.emit_line(level, &text),
                Message::Event(Event::Countdown(remaining)) => {
                    backend.countdown = countdown_text(remaining).into();
                    backend.countdown_changed();
                }
                Message::Done(status) => {
                    backend.busy = false;
                    backend.cancel_sender = None;
                    backend.countdown = QString::default();
                    backend.busy_changed();
                    backend.countdown_changed();
                    backend.finished(status.into());
                }
            }
        });

        thread::spawn(move || {
            let bridge = Bridge(post.clone());
            let status = match tokio::runtime::Builder::new_current_thread()
                .enable_all()
                .build()
            {
                Ok(runtime) => runtime.block_on(job(&bridge, cancel)),
                Err(error) => Err(anyhow::Error::new(error).context("Could not start a worker")),
            };
            let status = match status {
                Ok(status) => status,
                Err(error) => {
                    bridge.error(&format!("{error:#}"));
                    error_status(&error)
                }
            };
            post(Message::Done(format!("{status:?}")));
        });
    }
}

fn level_code(level: Level) -> i32 {
    match level {
        Level::Info => 0,
        Level::Success => 1,
        Level::Warn => 2,
        Level::Error => 3,
    }
}

fn tokens_path(value: &str) -> Result<PathBuf> {
    let value = value.trim().trim_matches('"');
    if value.is_empty() {
        bail!("Enter a token file path or paste a token.");
    }
    Ok(PathBuf::from(value))
}

/// The token for availability reads: a pasted token, or the first working one
/// in the token list.
async fn checker(tokens_file: &str, token: String, reporter: &dyn Reporter) -> Result<Minecraft> {
    if !token.trim().is_empty() {
        return Minecraft::new(http::client()?, token);
    }
    let batch = accounts::check_file(&tokens_path(tokens_file)?, http::client()?, reporter).await?;
    if let Some(rate_limit) = batch.rate_limit {
        return Err(rate_limit.into());
    }
    batch
        .accounts
        .into_iter()
        .next()
        .map(|account| account.minecraft)
        .context("The token list has no working tokens.")
}

async fn live_accounts(form: &SnipeForm, reporter: &dyn Reporter) -> Result<Vec<LiveAccount>> {
    if !form.token.trim().is_empty() {
        let minecraft = Minecraft::new(http::client()?, form.token.clone())?;
        return Ok(vec![setup::single_account(minecraft, &form.name).await?]);
    }
    setup::accounts_from_file(&tokens_path(&form.tokens_file)?, &form.name, reporter).await
}

async fn snipe_job(
    form: SnipeForm,
    reporter: &dyn Reporter,
    cancel: oneshot::Receiver<()>,
) -> Result<RunStatus> {
    let cancel = async {
        let _ = cancel.await;
    };
    setup::check_name(&form.name)?;

    let every = Duration::from_secs(form.every_secs).max(MIN_INTERVAL);
    let window = match form.timing.as_str() {
        "watchnamemc" => Some(WindowSource::NameMc {
            first: form.first.clone(),
            last: form.last.clone(),
            zone: form.zone.clone(),
        }),
        "watchthreename" => Some(WindowSource::ThreeName),
        _ => None,
    };
    if form.timing == "watch" || window.is_some() {
        let options = WatchOptions {
            every,
            limit: Duration::from_secs(form.watch_minutes * 60),
        };
        let tracking = match window {
            Some(source) => {
                let tracking = DropWatch {
                    every,
                    ..DropWatch::new(watch::resolve_window(&form.name, source, reporter).await?)
                };
                tracking.validate(chrono::Utc::now())?;
                Some(tracking)
            }
            None => {
                options.validate()?;
                None
            }
        };
        let start = async |target: WatchTarget<'_>| match &tracking {
            Some(tracking) => {
                watch::run_window(&form.name, target, tracking, reporter, cancel).await
            }
            None => watch::run(&form.name, target, &options, reporter, cancel).await,
        };
        if !form.live {
            let checker = checker(&form.tokens_file, form.token.clone(), reporter).await?;
            return start(WatchTarget::Notify { checker: &checker }).await;
        }
        let accounts = live_accounts(&form, reporter).await?;
        announce(&accounts, reporter);
        return start(WatchTarget::Claim {
            accounts: &accounts,
        })
        .await;
    }

    let source = match form.timing.as_str() {
        "exact" => TimeSource::Exact(setup::parse_exact_time(&form.exact)?),
        "namemc" => TimeSource::NameMc {
            first: form.first.clone(),
            last: form.last.clone(),
            zone: form.zone.clone(),
        },
        "threename" => TimeSource::ThreeName,
        "soon" => TimeSource::In(Duration::from_secs(120)),
        other => bail!("Unknown timing {other}."),
    };
    let schedule = setup::resolve_schedule(
        &form.name,
        source,
        Duration::from_millis(form.lead_ms),
        reporter,
    )
    .await?;
    if !form.live {
        reporter.info("Preview only. Use Start live to claim.");
        return Ok(RunStatus::Success);
    }
    let accounts = live_accounts(&form, reporter).await?;
    announce(&accounts, reporter);
    let run = ScheduledRun {
        accounts,
        name: &form.name,
        plan: &schedule.plan,
        interval: MIN_INTERVAL,
        timing: schedule.timing,
    };
    snipe::run_scheduled(run, reporter, cancel).await
}

fn announce(accounts: &[LiveAccount], reporter: &dyn Reporter) {
    for account in accounts {
        reporter.info(&format!(
            "Live {} authorized for {}.",
            account.method.label(),
            account.label
        ));
    }
}
