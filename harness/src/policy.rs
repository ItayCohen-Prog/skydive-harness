//! Denial takes precedence, independent of rule order.
use crate::protocol::{Call, Node, Observation};
use anyhow::{Result, ensure};
use serde::{Deserialize, Serialize};

#[derive(Debug, Copy, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Verdict {
    Deny,
    Ask,
    Allow,
}

#[derive(Debug, Default, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
enum Fallback {
    Deny,
    #[default]
    Ask,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
enum Tool {
    SetText,
    Invoke,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Rule {
    tool: Tool,
    app: String,
    role: String,
    name: String,
    action: Option<String>,
    effect: Verdict,
}

#[derive(Debug, Default, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Policy {
    #[serde(default)]
    default: Fallback,
    #[serde(default)]
    rules: Vec<Rule>,
}

impl Policy {
    pub fn validate(&self) -> Result<()> {
        for rule in &self.rules {
            ensure!(
                [&rule.app, &rule.name, &rule.role]
                    .iter()
                    .all(|s| !s.trim().is_empty()),
                "Rules require an exact app, role and name"
            );
            match rule.tool {
                Tool::Invoke => ensure!(
                    rule.action.as_ref().is_some_and(|s| !s.trim().is_empty()),
                    "invoke needs an action"
                ),
                Tool::SetText => {
                    ensure!(rule.action.is_none(), "set_text cannot specify an action")
                }
            }
        }
        Ok(())
    }

    pub fn decide(&self, view: &Observation, target: &Node, call: &Call) -> Verdict {
        let verdict = self.match_rule(&view.app, target, call);
        // A rule such as "Save" can't distinguish two windows. Never
        // automatically authorize an ambiguous or partially observed target.
        if verdict == Verdict::Allow
            && (view.truncated
                || view.nodes.iter().any(|other| {
                    other.id != target.id && other.name == target.name && other.role == target.role
                }))
        {
            return Verdict::Ask;
        }
        verdict
    }

    fn match_rule(&self, app: &str, target: &Node, call: &Call) -> Verdict {
        let mut result = None;
        for rule in &self.rules {
            if rule.app != app || rule.name != target.name || rule.role != target.role {
                continue;
            }
            let matches = match (&rule.tool, call) {
                (Tool::Invoke, Call::Invoke { action, .. }) => rule.action.as_ref() == Some(action),
                (Tool::SetText, Call::SetText { .. }) => true,
                _ => false,
            };
            if matches {
                match rule.effect {
                    Verdict::Deny => return Verdict::Deny,
                    Verdict::Ask => result = Some(Verdict::Ask),
                    Verdict::Allow => {
                        result.get_or_insert(Verdict::Allow);
                    }
                }
            }
        }
        result.unwrap_or(match self.default {
            Fallback::Deny => Verdict::Deny,
            Fallback::Ask => Verdict::Ask,
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn duplicated_or_partial_trees_require_review() {
        let policy: Policy =
            serde_json::from_str(include_str!("../examples/fixture-policy.json")).unwrap();
        let target = Node::new(1, 0, "button", "Save");
        let call = Call::Invoke {
            id: target.id,
            action: "click".into(),
        };
        let mut view = Observation {
            app: "Notebook".into(),
            nodes: vec![target.clone()],
            truncated: false,
        };
        assert_eq!(policy.decide(&view, &target, &call), Verdict::Allow);
        view.truncated = true;
        assert_eq!(policy.decide(&view, &target, &call), Verdict::Ask);
        view.truncated = false;
        view.nodes.push(Node::new(1, 1, "button", "Save"));
        assert_eq!(policy.decide(&view, &target, &call), Verdict::Ask);
    }

    #[test]
    fn strict_schema_and_safe_defaults() {
        for bad in [
            r#"{"default":"allow"}"#,
            r#"{"ruless":[]}"#,
            r#"{"rules":[{}]}"#,
        ] {
            assert!(serde_json::from_str::<Policy>(bad).is_err());
        }
        let mut policy = Policy::default();
        let target = Node::new(1, 0, "button", "Save");
        let call = Call::Invoke {
            id: target.id,
            action: "click".into(),
        };
        assert_eq!(policy.match_rule("Demo", &target, &call), Verdict::Ask);
        for effect in [Verdict::Allow, Verdict::Ask, Verdict::Deny] {
            policy.rules.push(serde_json::from_value(json!({"app":"Demo","role":"button","name":"Save","tool":"invoke","action":"click","effect":effect})).unwrap());
            policy.validate().unwrap();
            assert_eq!(policy.match_rule("Demo", &target, &call), effect);
            policy.rules.reverse();
            assert_eq!(policy.match_rule("Demo", &target, &call), effect);
            assert_eq!(policy.match_rule("Elsewhere", &target, &call), Verdict::Ask);
        }
        policy.rules[0].action = None;
        assert!(policy.validate().is_err());
    }
}
