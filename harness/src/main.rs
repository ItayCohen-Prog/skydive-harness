mod model;

use anyhow::{Context, Result, bail, ensure};
use clap::{Args, Parser, Subcommand};
use model::{Chat, Model};
use serde_json::json;
use skydive_harness::{
    atspi::{self, Linux},
    engine::{Outcome, Reviewer, Source, Spec, run, run_until},
    eval::{Fixture, Task},
    policy::Policy,
    protocol::{Call, Desktop, Node, Observation, decode},
    trace::{self, Event, Trace},
};
use std::{
    fs::{self, DirBuilder, OpenOptions},
    io::{BufRead, BufReader, Read, Write},
    os::unix::fs::DirBuilderExt,
    path::{Path, PathBuf},
    process::ExitCode,
    time::{SystemTime, UNIX_EPOCH},
};

#[derive(Parser)]
#[command(
    version,
    about,
    after_help = "Start with 'skydive-harness eval'. Only 'run' can change a live app."
)]
struct Cli {
    #[command(subcommand)]
    command: Command,
}

#[derive(Subcommand)]
enum Command {
    /// List registered applications and their current AT-SPI bus owners
    Apps,
    /// Print one app's accessible tree without connecting to a model
    Inspect {
        #[arg(long)]
        app: String,
    },
    /// Give a model bounded access to one currently registered app
    Run {
        /// Unique bus owner from 'apps', e.g. :1.42
        #[arg(long)]
        app: String,
        #[arg(long)]
        task: String,
        /// New private JSONL file (default under XDG_STATE_HOME)
        #[arg(long)]
        trace: Option<PathBuf>,
        #[command(flatten)]
        options: Options,
    },
    /// Run resettable tasks. Without a model this uses the offline reference agent
    Eval {
        /// Restrict the suite to one task
        #[arg(long, value_enum)]
        case: Option<Task>,
        /// New trace directory for this suite
        #[arg(long)]
        out: Option<PathBuf>,
        #[command(flatten)]
        options: Options,
    },
    /// Check and play a trace offline. No model, desktop or approval required
    Replay {
        file: PathBuf,
        /// Emit every recorded event as JSON Lines, then the replay report
        #[arg(long)]
        json: bool,
    },
}

#[derive(Args)]
struct Options {
    /// Exchange one JSON line per turn over stdin/stdout
    #[arg(long, conflicts_with = "endpoint")]
    stdio: bool,
    /// Full Chat Completions URL. Sends the task, app labels and call history
    #[arg(long, requires = "model")]
    endpoint: Option<String>,
    #[arg(long, requires = "endpoint")]
    model: Option<String>,
    /// Environment variable name containing a bearer key
    #[arg(long, requires = "endpoint")]
    key_env: Option<String>,
    /// Exact-match JSON policy. Live actions default to ask
    #[arg(long)]
    policy: Option<PathBuf>,
    /// Prompt on /dev/tty for ask decisions. Otherwise they are denied
    #[arg(long)]
    interactive: bool,
    #[arg(long, default_value_t=16, value_parser=clap::value_parser!(u32).range(1..=100))]
    steps: u32,
    /// Per-run wall clock budget, including approvals
    #[arg(long, default_value_t=120, value_parser=clap::value_parser!(u32).range(1..=3600))]
    seconds: u32,
}

impl Options {
    fn model(&self, offline: bool) -> Result<Model> {
        match (&self.endpoint, &self.model) {
            (Some(url), Some(name)) => {
                Ok(Model::Chat(Chat::new(url, name, self.key_env.as_deref())?))
            }
            _ if self.stdio => Ok(Model::Stdio { pending: None }),
            _ if offline => Ok(Model::Reference),
            _ => bail!("Select --stdio or --endpoint URL --model NAME"),
        }
    }

    fn spec(&self, source: Source, task: String) -> Result<Spec> {
        let policy = match &self.policy {
            Some(path) => {
                let mut data = Vec::new();
                fs::File::open(path)?.take(65537).read_to_end(&mut data)?;
                ensure!(data.len() <= 65536, "Policy exceeds 64 KiB");
                decode(&data).context("Invalid policy")?
            }
            None if matches!(source, Source::Fixture(_)) => {
                decode(include_bytes!("../examples/fixture-policy.json"))?
            }
            None => Policy::default(),
        };
        let agent = self
            .model
            .clone()
            .unwrap_or_else(|| if self.stdio { "stdio" } else { "reference" }.into());
        let spec = Spec {
            source,
            task,
            agent,
            policy,
            seconds: self.seconds,
            steps: self.steps,
        };
        spec.validate()?;
        Ok(spec)
    }
}

// Diagnostics are best effort. A parent that pipes stderr without draining
// it must not prevent cancellation, trace finalization or process exit.
async fn diagnostic(message: impl AsRef<str>) {
    use std::os::fd::AsFd;
    let Ok(fd) = std::io::stderr().as_fd().try_clone_to_owned() else {
        return;
    };
    let line = message.as_ref().chars().take(512).collect::<String>();
    let _ = tokio::time::timeout(
        std::time::Duration::from_millis(100),
        model::blocking(move || writeln!(fs::File::from(fd), "{line}")),
    )
    .await;
}

struct Terminal(bool);

impl Reviewer for Terminal {
    async fn approve(&mut self, view: &Observation, target: &Node, call: &Call) -> bool {
        if !self.0 {
            diagnostic("Review required. No --interactive terminal enabled.").await;
            return false;
        }
        // Bind the response to this snapshot and this request. Queued input or
        // a previous answer must not authorize a different operation.
        let Ok(random) = getrandom::u32() else {
            return false;
        };
        let response = format!("approve {}-{:06x}", target.id, random & 0xff_ffff);
        // Debug formatting quotes untrusted labels, including terminal controls.
        let Some(context) = view.context(target) else {
            return false;
        };
        let mut question = format!("\nApp {:?}\n", view.app);
        if view.truncated {
            question.push_str("Warning: partial tree. Some controls were omitted.\n");
        }
        if view.same_label(target).next().is_some() {
            question.push_str("Warning: duplicate label. Check the window and parents below.\n");
        }
        for (role, name) in context {
            question.push_str(&format!("  In {role:?} {name:?}\n"));
        }
        question.push_str(&format!(
            "Target {:?} {:?} · node {}\n{call:?}\nType {response} to allow this one action > ",
            target.role, target.name, target.id
        ));
        model::blocking(move || -> std::io::Result<bool> {
            let mut tty = OpenOptions::new().read(true).write(true).open("/dev/tty")?;
            tty.write_all(question.as_bytes())?;
            let mut answer = String::new();
            BufReader::new(tty).take(64).read_line(&mut answer)?;
            Ok(answer.strip_suffix('\n') == Some(response.as_str()))
        })
        .await
        .is_ok_and(|r| matches!(r, Ok(true)))
    }
}

fn run_dir(out: Option<PathBuf>) -> Result<PathBuf> {
    let path = match out {
        Some(path) => path,
        None => {
            let state = std::env::var_os("XDG_STATE_HOME")
                .map(PathBuf::from)
                .filter(|p| p.is_absolute())
                .or_else(|| std::env::var_os("HOME").map(|h| PathBuf::from(h).join(".local/state")))
                .context("Set XDG_STATE_HOME or supply an output path")?;
            let root = state.join("skydive-harness");
            DirBuilder::new()
                .recursive(true)
                .mode(0o700)
                .create(&root)?;
            root.join(format!(
                "{}-{}",
                SystemTime::now().duration_since(UNIX_EPOCH)?.as_nanos(),
                std::process::id()
            ))
        }
    };
    DirBuilder::new()
        .mode(0o700)
        .create(&path)
        .with_context(|| format!("Expected a new directory {path:?}"))?;
    Ok(path)
}

fn playback(path: &Path, json: bool) -> Result<()> {
    let report = trace::replay(path, |record| {
        if json {
            println!("{}", serde_json::to_string(record).unwrap());
            return;
        }
        print!("{:>8.1} ms  ", record.elapsed_us as f64 / 1000.);
        match &record.event {
            Event::Start { spec, .. } => println!("Task {:?} ({:?})", spec.task, spec.agent),
            Event::Observe { step, view } => {
                println!("Step {step} · {:?} · {} nodes", view.app, view.nodes.len());
                for node in &view.nodes {
                    println!(
                        "             {}  {:?}  {:?}  {:?}",
                        node.id, node.role, node.name, node.states
                    );
                }
            }
            Event::Propose { call } => println!("{call:?}"),
            Event::Gate { verdict, permitted } => {
                println!("Policy {verdict:?} · permitted {permitted}")
            }
            Event::Applied {} => println!("Applied"),
            Event::End { outcome } => println!("{outcome:?}"),
        }
    })?;
    println!("{}", json!({"replay":report}));
    Ok(())
}

async fn execute(command: Command) -> Result<bool> {
    match command {
        Command::Apps => println!("{}", serde_json::to_string_pretty(&atspi::apps().await?)?),
        Command::Inspect { app } => {
            let view = Linux::open(&app).await?.observe(1).await?;
            println!("{}", serde_json::to_string_pretty(&view)?);
        }
        Command::Replay { file, json } => playback(&file, json)?,
        Command::Run {
            app,
            task,
            trace,
            options,
        } => {
            let mut agent = options.model(false)?;
            let spec = options.spec(Source::AtSpi { owner: app.clone() }, task)?;
            let mut desktop = Linux::open(&app).await?;
            let path = match trace {
                Some(path) => path,
                None => run_dir(None)?.join("run.jsonl"),
            };
            let mut log = Trace::create(&path)?;
            diagnostic(format!("Private trace {path:?}")).await;
            let status = run(
                &spec,
                &mut desktop,
                &mut agent,
                &mut Terminal(options.interactive),
                &mut log,
            )
            .await;
            let mut summary = None;
            let report = trace::replay(&path, |e| {
                if let Event::Propose {
                    call: Call::Finish { summary: s },
                } = &e.event
                {
                    summary = Some(s.clone());
                }
            })?;
            agent
                .report(json!({"result":report,"summary":summary}))
                .await?;
            return Ok(status? == Outcome::Finished);
        }
        Command::Eval { case, out, options } => {
            use tokio::signal::unix::{SignalKind, signal};
            let mut interrupts = signal(SignalKind::interrupt())?;
            let mut model = options.model(true)?;
            let tasks = Task::ALL
                .into_iter()
                .filter(|t| case.is_none_or(|chosen| chosen == *t));
            let specs = tasks
                .map(|t| Ok((t, options.spec(Source::Fixture(t), t.prompt().into())?)))
                .collect::<Result<Vec<_>>>()?;
            let dir = run_dir(out)?;
            diagnostic(format!("Private traces {dir:?}")).await;
            let mut passed = 0;
            for (task, spec) in &specs {
                let name = serde_json::to_value(task)?;
                let path = dir.join(format!("{}.jsonl", name.as_str().unwrap()));
                let mut log = Trace::create(&path)?;
                let mut fixture = Fixture::new(*task);
                let outcome = run_until(
                    spec,
                    &mut fixture,
                    &mut model,
                    &mut Terminal(options.interactive),
                    &mut log,
                    async {
                        interrupts.recv().await;
                        Ok(())
                    },
                )
                .await;
                let report = trace::replay(&path, |_| {})?;
                let success = report.outcome == Outcome::Finished && fixture.passed();
                ensure!(
                    report.passed == Some(success),
                    "Replay disagrees with live grading"
                );
                passed += usize::from(success);
                // Do not drop the signal subscription during replay or
                // reporting. Finish a complete result within its existing
                // budget, but never initiate another model request.
                let delivery = model.report(json!({"case":task,"result":report}));
                tokio::pin!(delivery);
                tokio::select! {
                    biased;
                    _ = interrupts.recv() => {
                        delivery.await?;
                        return Ok(false);
                    }
                    result = &mut delivery => result?,
                }
                if let Err(error) = outcome {
                    diagnostic(format!("Model or driver error: {:?}", format!("{error:#}"))).await;
                }
                // Never reuse an interrupted reader or a stream that may
                // still contain the suffix of an oversized model reply.
                if matches!(
                    report.outcome,
                    Outcome::Cancelled | Outcome::TimedOut | Outcome::Error
                ) {
                    break;
                }
            }
            tokio::select! {
                biased;
                _ = interrupts.recv() => return Ok(false),
                result = model.report(json!({"passed":passed,"total":specs.len()})) => result?,
            }
            return Ok(passed == specs.len());
        }
    }
    Ok(true)
}

#[tokio::main(flavor = "current_thread")]
async fn main() -> ExitCode {
    match execute(Cli::parse().command).await {
        Ok(true) => ExitCode::SUCCESS,
        Ok(false) => ExitCode::FAILURE,
        Err(e) => {
            diagnostic(format!("skydive-harness: {:?}", format!("{e:#}"))).await;
            ExitCode::FAILURE
        }
    }
}
