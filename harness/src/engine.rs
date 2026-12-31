//! One bounded decision at a time, with a write-ahead record before mutation.
use crate::{
    eval::Task,
    policy::{Policy, Verdict},
    protocol::{Agent, Call, Desktop, MAX_STEPS, MAX_TEXT, Node, Observation, Turn},
    trace::{Event, Trace},
};
use anyhow::{Result, ensure};
use serde::{Deserialize, Serialize};
use std::time::Duration;

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case", deny_unknown_fields)]
pub enum Source {
    Fixture(Task),
    AtSpi { owner: String },
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Spec {
    pub source: Source,
    pub task: String,
    pub agent: String,
    pub policy: Policy,
    pub steps: u32,
    pub seconds: u32,
}

impl Spec {
    pub fn validate(&self) -> Result<()> {
        ensure!(
            (1..=MAX_STEPS).contains(&self.steps),
            "Use 1 to {MAX_STEPS} steps"
        );
        ensure!((1..=3600).contains(&self.seconds), "Use 1 to 3600 seconds");
        ensure!(
            !self.task.trim().is_empty() && self.task.len() <= MAX_TEXT,
            "Provide a task of up to {MAX_TEXT} bytes"
        );
        ensure!(!self.agent.trim().is_empty(), "Missing agent");
        match &self.source {
            Source::Fixture(task) => ensure!(self.task == task.prompt(), "Fixture task mismatch"),
            Source::AtSpi { owner } => crate::atspi::validate_owner(owner)?,
        }
        self.policy.validate()
    }
}

#[derive(Debug, Copy, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Outcome {
    Finished,
    Denied,
    InvalidCall,
    StepLimit,
    TimedOut,
    Cancelled,
    Error,
}

pub trait Reviewer {
    fn approve(
        &mut self,
        view: &Observation,
        target: &Node,
        call: &Call,
    ) -> impl Future<Output = bool>;
}

pub async fn run(
    spec: &Spec,
    desktop: &mut impl Desktop,
    agent: &mut impl Agent,
    reviewer: &mut impl Reviewer,
    trace: &mut Trace,
) -> Result<Outcome> {
    run_until(
        spec,
        desktop,
        agent,
        reviewer,
        trace,
        tokio::signal::ctrl_c(),
    )
    .await
}

/// Drive one run with a caller-owned cancellation source. A suite can keep
/// its signal subscription alive across case boundaries.
pub async fn run_until(
    spec: &Spec,
    desktop: &mut impl Desktop,
    agent: &mut impl Agent,
    reviewer: &mut impl Reviewer,
    trace: &mut Trace,
    cancelled: impl Future<Output = std::io::Result<()>>,
) -> Result<Outcome> {
    spec.validate()?;
    let deadline = trace.begin(spec)?;
    let result = tokio::select! {
        biased;
        signal = cancelled => signal.map(|_| Outcome::Cancelled).map_err(Into::into),
        _ = tokio::time::sleep_until(deadline.into()) => Ok(Outcome::TimedOut),
        result = drive(spec,desktop,agent,reviewer,trace,deadline) => result,
    };
    trace.finish(result)
}

async fn drive(
    spec: &Spec,
    desktop: &mut impl Desktop,
    agent: &mut impl Agent,
    reviewer: &mut impl Reviewer,
    trace: &mut Trace,
    deadline: std::time::Instant,
) -> Result<Outcome> {
    let mut history = vec![];
    for step in 1..=spec.steps {
        let view = desktop.observe(step).await?;
        trace.record(Event::Observe {
            step,
            view: view.clone(),
        })?;
        let call = agent
            .next(Turn {
                task: &spec.task,
                step,
                remaining: spec.steps - step + 1,
                observation: &view,
                history: &history,
            })
            .await?;
        trace.record(Event::Propose { call: call.clone() })?;
        let Ok(target) = call.target(&view) else {
            return Ok(Outcome::InvalidCall);
        };
        if let Some(target) = target {
            let verdict = spec.policy.decide(&view, target, &call);
            let permitted = match verdict {
                Verdict::Deny => false,
                Verdict::Allow => true,
                Verdict::Ask => reviewer.approve(&view, target, &call).await,
            };
            trace.record(Event::Gate { verdict, permitted })?;
            if !permitted {
                return Ok(Outcome::Denied);
            }
            desktop.execute(step, &view, &call, deadline).await?;
        } else if matches!(call, Call::Wait {}) {
            tokio::time::sleep(Duration::from_millis(250)).await;
        } else {
            return Ok(Outcome::Finished);
        }
        trace.record(Event::Applied {})?;
        history.push(call);
    }
    Ok(Outcome::StepLimit)
}
