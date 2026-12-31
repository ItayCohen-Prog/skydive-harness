//! The entire model-facing capability surface. No bus names or paths in calls.
use anyhow::{Context, Result, ensure};
use serde::{Deserialize, Serialize};

/// Decode the named JSON protocol, rejecting positional arrays for structs.
///
/// Serde also accepts sequences for many derived structs and tagged enums.
/// Decode the original bytes directly to retain duplicate-field errors. Then
/// compare supplied fields, including scalar enum tags, with the JSON the
/// typed value emits. Omitted defaults and unrelated provider metadata are OK.
pub fn decode<T: serde::de::DeserializeOwned + Serialize>(bytes: &[u8]) -> Result<T> {
    use serde_json::Value;

    fn matches_shape(schema: &Value, input: &Value) -> bool {
        match (schema, input) {
            (Value::Object(fields), Value::Object(object)) => fields.iter().all(|(key, field)| {
                object
                    .get(key)
                    .is_none_or(|value| matches_shape(field, value))
            }),
            (Value::Array(items), Value::Array(values)) => {
                items.len() == values.len()
                    && items
                        .iter()
                        .zip(values)
                        .all(|(item, value)| matches_shape(item, value))
            }
            // Unit variants must be strings. Serde also permits an
            // externally tagged object with a null payload.
            _ => schema == input,
        }
    }

    let parsed: T = serde_json::from_slice(bytes)?;
    let input = serde_json::from_slice(bytes)?;
    ensure!(
        matches_shape(&serde_json::to_value(&parsed)?, &input),
        "Expected named JSON objects and canonical field values"
    );
    Ok(parsed)
}

pub const MAX_NODES: usize = 256;
pub const MAX_STEPS: u32 = 100;
pub const MAX_TEXT: usize = 4096;

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Observation {
    pub app: String,
    pub nodes: Vec<Node>,
    pub truncated: bool,
}

impl Observation {
    pub fn same_label(&self, target: &Node) -> impl Iterator<Item = &Node> {
        self.nodes.iter().filter(move |node| {
            node.id != target.id && node.name == target.name && node.role == target.role
        })
    }

    /// Named containers, including the window, in display order. Only
    /// visible descriptions can disambiguate controls for an operator.
    pub fn context(&self, target: &Node) -> Option<Vec<(&str, &str)>> {
        let mut ancestors = Vec::new();
        let mut id = target.id;
        let mut next = target.parent;
        while let Some(parent) = next {
            if parent >= id {
                return None;
            }
            let current = self.nodes.iter().find(|node| node.id == parent)?;
            id = parent;
            next = current.parent;
            if !current.name.trim().is_empty() {
                ancestors.push((current.role.as_str(), current.name.as_str()));
            }
        }
        ancestors.reverse();
        Some(ancestors)
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Node {
    pub id: u32,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub parent: Option<u32>,
    pub role: String,
    pub name: String,
    #[serde(skip_serializing_if = "Vec::is_empty", default)]
    pub actions: Vec<String>,
    #[serde(skip_serializing_if = "std::ops::Not::not", default)]
    pub editable: bool,
    #[serde(skip_serializing_if = "Vec::is_empty", default)]
    pub states: Vec<String>,
}

impl Node {
    pub(crate) fn action_index(&self, name: &str) -> Result<usize> {
        let mut indices = self.actions.iter().enumerate().filter(|(_, a)| *a == name);
        let (index, _) = indices.next().context("Unavailable action")?;
        ensure!(indices.next().is_none(), "Ambiguous action");
        Ok(index)
    }

    pub fn new(step: u32, index: usize, role: &str, name: &str) -> Self {
        Self {
            id: step * 1000 + index as u32,
            parent: None,
            role: role.into(),
            name: name.into(),
            actions: vec![],
            editable: false,
            states: vec![],
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "tool", rename_all = "snake_case", deny_unknown_fields)]
pub enum Call {
    Invoke { id: u32, action: String },
    SetText { id: u32, text: String },
    Wait {},
    Finish { summary: String },
}

impl Call {
    pub fn target<'a>(&self, observation: &'a Observation) -> Result<Option<&'a Node>> {
        let id = match self {
            Self::Finish { summary } => {
                ensure!(
                    !summary.trim().is_empty() && summary.len() <= MAX_TEXT,
                    "Invalid summary"
                );
                return Ok(None);
            }
            Self::Wait {} => return Ok(None),
            Self::SetText { id, text } => {
                ensure!(
                    text.len() <= MAX_TEXT && !text.contains('\0'),
                    "Invalid replacement text"
                );
                id
            }
            Self::Invoke { id, .. } => id,
        };
        let target = observation
            .nodes
            .iter()
            .find(|n| n.id == *id)
            .context("Unknown or stale node ID")?;
        match self {
            Self::Invoke { action, .. } => {
                target.action_index(action)?;
            }
            Self::SetText { .. } => ensure!(target.editable, "Node is not editable"),
            _ => unreachable!(),
        }
        Ok(Some(target))
    }
}

/// Each successful call is followed by a fresh observation. Implementations
/// must check target identity and deadline again before dispatch.
pub trait Desktop {
    fn observe(&mut self, step: u32) -> impl Future<Output = Result<Observation>>;
    fn execute(
        &mut self,
        step: u32,
        view: &Observation,
        call: &Call,
        deadline: std::time::Instant,
    ) -> impl Future<Output = Result<()>>;
}

#[derive(Serialize)]
pub struct Turn<'a> {
    pub task: &'a str,
    pub step: u32,
    pub remaining: u32,
    pub observation: &'a Observation,
    /// Successfully executed calls. Older node IDs are never valid targets.
    pub history: &'a [Call],
}

pub trait Agent {
    fn next(&mut self, turn: Turn<'_>) -> impl Future<Output = Result<Call>>;
}
