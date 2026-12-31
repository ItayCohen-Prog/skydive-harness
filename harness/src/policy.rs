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
        if verdict == Verdict::Deny || target.name.trim().is_empty() {
            return Verdict::Deny;
        }
        let Some(context) = view.context(target) else {
            return Verdict::Deny;
        };
        let mut review = view.truncated;
        for other in view.same_label(target) {
            // An ephemeral ID cannot tell a reviewer which Save is which.
            if view.context(other).is_none_or(|path| path == context) {
                return Verdict::Deny;
            }
            review = true;
        }
        if review { Verdict::Ask } else { verdict }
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
        assert_eq!(policy.decide(&view, &target, &call), Verdict::Deny);
        view.nodes = vec![
            Node::new(1, 0, "frame", "Draft"),
            Node::new(1, 1, "frame", "Final"),
            Node::new(1, 2, "button", "Save"),
            Node::new(1, 3, "button", "Save"),
        ];
        view.nodes[2].parent = Some(1000);
        view.nodes[3].parent = Some(1001);
        let target = view.nodes[2].clone();
        let call = Call::Invoke {
            id: target.id,
            action: "click".into(),
        };
        assert_eq!(policy.decide(&view, &target, &call), Verdict::Ask);
        view.nodes[1].name = "Draft".into();
        assert_eq!(policy.decide(&view, &target, &call), Verdict::Deny);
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
