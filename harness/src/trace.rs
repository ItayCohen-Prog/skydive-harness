//! Versioned JSONL. Replay is a strict reader and never constructs a live driver.
use crate::{
    engine::{Outcome, Source, Spec},
    eval::Fixture,
    policy::Verdict,
    protocol::{Call, MAX_NODES, Observation},
};
use anyhow::{Context, Result, bail, ensure};
use serde::{Deserialize, Serialize};
use std::{
    fs::{File, OpenOptions},
    io::{BufRead, BufReader, Read, Write},
    os::unix::fs::OpenOptionsExt,
    path::Path,
    time::Instant,
};

const MAX_LINE: u64 = 1024 * 1024;

#[derive(Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Record {
    pub seq: u32,
    pub elapsed_us: u64,
    pub event: Event,
}

#[derive(Debug, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case", deny_unknown_fields)]
pub enum Event {
    Start { version: u8, spec: Spec },
    Observe { step: u32, view: Observation },
    Propose { call: Call },
    Gate { verdict: Verdict, permitted: bool },
    Applied,
    End { outcome: Outcome },
}

pub struct Trace {
    file: File,
    start: Instant,
    seq: u32,
}

impl Trace {
    pub fn create(path: &Path) -> Result<Self> {
        let file = OpenOptions::new()
            .create_new(true)
            .write(true)
            .mode(0o600)
            .open(path)
            .with_context(|| format!("Cannot create new trace {path:?}"))?;
        Ok(Self {
            file,
            start: Instant::now(),
            seq: 0,
        })
    }

    pub(crate) fn record(&mut self, event: Event) -> Result<()> {
        let record = Record {
            seq: self.seq,
            elapsed_us: self.start.elapsed().as_micros() as u64,
            event,
        };
        let mut line = serde_json::to_vec(&record)?;
        line.push(b'\n');
        ensure!(line.len() as u64 <= MAX_LINE, "Trace event too large");
        self.file.write_all(&line)?;
        self.seq += 1;
        Ok(())
    }
}

#[derive(Serialize, Debug)]
pub struct Report {
    pub outcome: Outcome,
    pub steps: u32,
    pub elapsed_us: u64,
    pub passed: Option<bool>,
}

enum Phase {
    Start,
    Observe,
    Propose,
    Gate(Verdict),
    Apply,
    End(Outcome),
}

/// Validate the original policy, decisions and outcomes while streaming the
/// timeline. Nothing read here can cause a desktop or network operation.
pub fn replay(path: &Path, mut visit: impl FnMut(&Record)) -> Result<Report> {
    let mut reader = BufReader::new(File::open(path)?);
    let mut phase = Phase::Start;
    let mut spec = None;
    let mut fixture = None;
    let mut view = None;
    let mut call = None;
    let mut steps = 0;
    let mut last = 0;
    for seq in 0.. {
        let mut line = Vec::new();
        reader
            .by_ref()
            .take(MAX_LINE)
            .read_until(b'\n', &mut line)?;
        ensure!(
            line.ends_with(b"\n"),
            "Incomplete or oversized trace at record {seq}"
        );
        let record: Record = serde_json::from_slice(&line).context("Malformed trace record")?;
        ensure!(
            seq == record.seq && record.elapsed_us >= last,
            "Invalid sequence or time at record {seq}"
        );
        last = record.elapsed_us;
        visit(&record);
        phase = match (&phase, record.event) {
            (
                Phase::Start,
                Event::Start {
                    version: 1,
                    spec: config,
                },
            ) => {
                config.validate()?;
                if let Source::Fixture(task) = config.source {
                    fixture = Some(Fixture::new(task));
                }
                spec = Some(config);
                Phase::Observe
            }
            (
                Phase::Observe,
                Event::Observe {
                    step,
                    view: current,
                },
            ) => {
                ensure!(
                    step == steps + 1 && current.nodes.len() <= MAX_NODES,
                    "Invalid step"
                );
                for (i, node) in current.nodes.iter().enumerate() {
                    ensure!(
                        node.id == step * 1000 + i as u32
                            && node
                                .parent
                                .is_none_or(|p| (step * 1000..node.id).contains(&p)),
                        "Invalid node ID"
                    );
                }
                if let Some(f) = &fixture {
                    ensure!(
                        current == f.snapshot(step),
                        "Fixture diverged at step {step}"
                    );
                }
                steps = step;
                view = Some(current);
                Phase::Propose
            }
            (Phase::Propose, Event::Propose { call: next }) => {
                let current = view.as_ref().unwrap();
                let next_phase = match next.target(current) {
                    Err(_) => Phase::End(Outcome::InvalidCall),
                    Ok(Some(target)) => Phase::Gate(spec.as_ref().unwrap().policy.decide(
                        &current.app,
                        target,
                        &next,
                    )),
                    Ok(None) if matches!(next, Call::Wait {}) => Phase::Apply,
                    Ok(None) => Phase::End(Outcome::Finished),
                };
                call = Some(next);
                next_phase
            }
            (Phase::Gate(expected), Event::Gate { verdict, permitted }) => {
                ensure!(
                    verdict == *expected
                        && (verdict == Verdict::Ask || (verdict == Verdict::Allow) == permitted),
                    "Inconsistent authorization at step {steps}"
                );
                if permitted {
                    Phase::Apply
                } else {
                    Phase::End(Outcome::Denied)
                }
            }
            (Phase::Apply, Event::Applied) => {
                let applied = call.take().unwrap();
                if let Some(f) = &mut fixture
                    && !matches!(applied, Call::Wait {})
                {
                    f.apply(view.as_ref().unwrap(), &applied)?;
                }
                if steps == spec.as_ref().unwrap().steps {
                    Phase::End(Outcome::StepLimit)
                } else {
                    Phase::Observe
                }
            }
            (phase, Event::End { outcome }) => {
                match phase {
                    Phase::Start => bail!("Missing trace header"),
                    Phase::End(expected) => ensure!(outcome == *expected, "Unexpected outcome"),
                    _ => ensure!(
                        matches!(
                            outcome,
                            Outcome::Cancelled | Outcome::TimedOut | Outcome::Error
                        ),
                        "Premature end"
                    ),
                }
                ensure!(reader.fill_buf()?.is_empty(), "Trailing trace data");
                return Ok(Report {
                    outcome,
                    steps,
                    elapsed_us: last,
                    passed: fixture.map(|f| outcome == Outcome::Finished && f.passed()),
                });
            }
            _ => bail!("Unexpected event at record {seq}"),
        };
    }
    unreachable!()
}
