//! Direct AT-SPI2 calls over the session's accessibility bus. The registry is
//! used for discovery only. A selected application cannot redirect traversal.
use crate::protocol::{Call, Desktop, MAX_NODES, Node, Observation};
use anyhow::{Context, Result, bail, ensure};
use futures_util::{StreamExt, future::try_join_all, stream};
use serde::Serialize;
use std::{
    collections::{HashSet, VecDeque},
    time::Duration,
};
use tokio::time::timeout;
use zbus::{Connection, OwnedObjectPath, Proxy, connection::Builder, proxy::CacheProperties};

const ROOT: &str = "/org/a11y/atspi/accessible/root";
const ACCESSIBLE: &str = "org.a11y.atspi.Accessible";
const ACTION: &str = "org.a11y.atspi.Action";
const EDITABLE: &str = "org.a11y.atspi.EditableText";
const PASSWORD_TEXT: u32 = 40; // AtspiRole, independent of locale
const RPC: Duration = Duration::from_secs(2);
const SCAN: Duration = Duration::from_secs(10);
type Object = (String, OwnedObjectPath);

pub(crate) fn validate_owner(owner: &str) -> Result<()> {
    ensure!(
        owner.starts_with(':') && zbus::names::UniqueName::try_from(owner).is_ok(),
        "Select the unique owner shown by apps, e.g. :1.42"
    );
    Ok(())
}

// Replay must enforce the same contract as the driver, even with no bus.
pub(crate) fn validate_view(view: &Observation, step: u32) -> Result<()> {
    let root = view.nodes.first().context("Missing application root")?;
    ensure!(
        root.name == view.app && root.role == "application" && root.parent.is_none(),
        "Inconsistent application root"
    );
    ensure!(view.nodes.len() <= MAX_NODES, "Too many nodes");
    let start = step * 1000;
    let mut previous_parent = start;
    for (i, node) in view.nodes.iter().enumerate() {
        ensure!(node.id == start + i as u32, "Invalid node ID");
        if i > 0 {
            let parent = node.parent.context("Detached node")?;
            ensure!(
                (previous_parent..node.id).contains(&parent),
                "Invalid parent order"
            );
            previous_parent = parent;
        }
        ensure!(
            !node.role.is_empty()
                && node.role.len() <= 128
                && node.role != "password text"
                && node.name.len() <= 1024
                && node.actions.len() <= 16
                && node.actions.iter().all(|a| !a.is_empty() && a.len() <= 128),
            "Invalid AT-SPI metadata"
        );
        let mut states = [
            "checked", "expanded", "focused", "pressed", "selected", "inactive",
        ]
        .into_iter();
        for state in &node.states {
            ensure!(states.any(|key| key == state), "Invalid widget state");
            if state == "inactive" {
                ensure!(
                    !node.editable && node.actions.is_empty(),
                    "Inactive widget exposed actions"
                );
            }
        }
    }
    Ok(())
}

async fn proxy<'a>(
    bus: &Connection,
    owner: &'a str,
    path: &'a str,
    interface: &'a str,
) -> zbus::Result<Proxy<'a>> {
    zbus::proxy::Builder::new(bus)
        .destination(owner)
        .path(path)
        .interface(interface)
        .cache_properties(CacheProperties::No)
        .build()
        .await
}

async fn connect() -> Result<Connection> {
    let session = Builder::session().method_timeout(RPC).build().await?;
    let launcher = proxy(&session, "org.a11y.Bus", "/org/a11y/bus", "org.a11y.Bus").await?;
    let address: String = launcher
        .call("GetAddress", &())
        .await
        .context("Cannot find accessibility bus. Is at-spi2-core running?")?;
    ensure!(address.starts_with("unix:"), "Expected local AT-SPI bus");
    Ok(Builder::address(address.as_str())
        .method_timeout(RPC)
        .build()
        .await?)
}

async fn roots(bus: &Connection) -> Result<Vec<Object>> {
    let registry = proxy(bus, "org.a11y.atspi.Registry", ROOT, ACCESSIBLE).await?;
    Ok(registry.call("GetChildren", &()).await?)
}

#[derive(Serialize)]
pub struct App {
    pub owner: String,
    pub name: Option<String>,
}

pub async fn apps() -> Result<Vec<App>> {
    timeout(SCAN, async {
        let bus = connect().await?;
        let roots = roots(&bus).await?;
        let bus = &bus;
        let apps = stream::iter(roots)
            .filter(|(owner, _)| std::future::ready(owner.starts_with(':')))
            .map(|(owner, path)| async move {
                let name = match proxy(bus, &owner, path.as_str(), ACCESSIBLE).await {
                    Ok(p) => p.get_property::<String>("Name").await.ok(),
                    Err(_) => None,
                };
                App { owner, name }
            })
            .buffered(8)
            .collect()
            .await;
        Ok(apps)
    })
    .await
    .context("Accessibility registry timed out")?
}

pub struct Linux {
    bus: Connection,
    owner: String,
    root: String,
    paths: Vec<String>,
}

struct Entry {
    node: Node,
    children: Vec<Object>,
}

impl Linux {
    pub async fn open(owner: &str) -> Result<Self> {
        validate_owner(owner)?;
        timeout(SCAN, async {
            let bus = connect().await?;
            let mut candidates = roots(&bus).await?.into_iter().filter(|(o, _)| o == owner);
            let (_, path) = candidates
                .next()
                .context("App is no longer registered. Run apps again")?;
            ensure!(candidates.next().is_none(), "Ambiguous application root");
            Ok(Self {
                bus,
                owner: owner.into(),
                root: path.to_string(),
                paths: vec![],
            })
        })
        .await
        .context("AT-SPI connection timed out")?
    }

    async fn entry(&self, path: &str, step: u32) -> Result<Option<Entry>> {
        let p = proxy(&self.bus, &self.owner, path, ACCESSIBLE).await?;
        let role_id: u32 = p.call("GetRole", &()).await?;
        if role_id == PASSWORD_TEXT {
            return Ok(None);
        }
        let (role, name, states, interfaces, children): (
            String,
            String,
            Vec<u32>,
            Vec<String>,
            Vec<Object>,
        ) = tokio::try_join!(
            p.call("GetRoleName", &()),
            p.get_property("Name"),
            p.call("GetState", &()),
            p.call("GetInterfaces", &()),
            p.call("GetChildren", &())
        )?;
        let bits = states
            .first()
            .copied()
            .context("Missing accessible state")?;
        let has = |bit: u32| bits & (1u32 << bit) != 0;
        // AtspiStateType: defunct/stale objects and hidden or disabled
        // widgets are never valid action targets.
        if has(6) || has(27) {
            return Ok(None);
        }
        ensure!(
            role.len() <= 128 && name.len() <= 1024,
            "Oversized AT-SPI label"
        );
        let mut node = Node::new(step, 0, &role, &name);
        for (bit, label) in [
            (4, "checked"),
            (10, "expanded"),
            (12, "focused"),
            (20, "pressed"),
            (23, "selected"),
        ] {
            if has(bit) {
                node.states.push(label.into());
            }
        }
        let active = has(8) && has(24) && has(25) && has(30);
        if !active {
            node.states.push("inactive".into());
        }
        node.editable = active && has(7) && interfaces.iter().any(|i| i == EDITABLE);
        if active && interfaces.iter().any(|i| i == ACTION) {
            let actions = proxy(&self.bus, &self.owner, path, ACTION).await?;
            let list: Vec<(String, String, String)> = actions.call("GetActions", &()).await?;
            if list.len() <= 16 && list.iter().all(|(a, _, _)| !a.is_empty() && a.len() <= 128) {
                node.actions = list.into_iter().map(|(name, _, _)| name).collect();
            }
        }
        Ok(Some(Entry { node, children }))
    }

    async fn scan(&self, step: u32) -> Result<(Observation, Vec<String>)> {
        let mut queue = VecDeque::from([(self.root.clone(), None)]);
        let mut seen = HashSet::from([self.root.clone()]);
        let mut nodes = vec![];
        let mut paths = vec![];
        let mut truncated = false;
        // Pipeline independent reads, preserving breadth-first order even
        // when D-Bus replies arrive out of order. Refs skip omitted nodes.
        while !queue.is_empty() {
            let batch: Vec<_> = queue.drain(..queue.len().min(8)).collect();
            let entries =
                try_join_all(batch.iter().map(|(path, _)| self.entry(path, step))).await?;
            for ((path, parent), entry) in batch.into_iter().zip(entries) {
                let Some(Entry { mut node, children }) = entry else {
                    continue;
                };
                node.id += nodes.len() as u32;
                node.parent = parent;
                for (owner, child) in children {
                    if seen.len() >= MAX_NODES {
                        truncated = true;
                        break;
                    }
                    if !owner.is_empty() && owner != self.owner {
                        truncated = true;
                        continue;
                    }
                    let child = child.to_string();
                    if seen.insert(child.clone()) {
                        queue.push_back((child, Some(node.id)));
                    }
                }
                paths.push(path);
                nodes.push(node);
            }
        }
        let app = nodes
            .first()
            .context("Missing application root")?
            .name
            .clone();
        let view = Observation {
            app,
            nodes,
            truncated,
        };
        validate_view(&view, step)?;
        Ok((view, paths))
    }
}

impl Desktop for Linux {
    async fn observe(&mut self, step: u32) -> Result<Observation> {
        let (view, paths) = timeout(SCAN, self.scan(step))
            .await
            .context("AT-SPI scan timed out")??;
        self.paths = paths;
        Ok(view)
    }

    async fn execute(
        &mut self,
        step: u32,
        view: &Observation,
        call: &Call,
        deadline: std::time::Instant,
    ) -> Result<()> {
        let target = call.target(view)?.context("Expected a widget")?;
        let index = view.nodes.iter().position(|n| n.id == target.id).unwrap();
        let (current, paths) = timeout(SCAN, self.scan(step))
            .await
            .context("AT-SPI recheck timed out")??;
        ensure!(
            view == &current && paths == self.paths,
            "Desktop changed before dispatch. No action sent"
        );
        let path = &paths[index];
        let accepted: bool = match call {
            Call::Invoke { action, .. } => {
                let mut indices = target
                    .actions
                    .iter()
                    .enumerate()
                    .filter(|(_, a)| *a == action);
                let (i, _) = indices.next().context("Missing action")?;
                ensure!(indices.next().is_none(), "Ambiguous action");
                let proxy = proxy(&self.bus, &self.owner, path, ACTION).await?;
                ensure!(std::time::Instant::now() < deadline, "Action expired");
                proxy.call("DoAction", &(i as i32,)).await?
            }
            Call::SetText { text, .. } => {
                let proxy = proxy(&self.bus, &self.owner, path, EDITABLE).await?;
                ensure!(std::time::Instant::now() < deadline, "Edit expired");
                proxy.call("SetTextContents", &(text.as_str(),)).await?
            }
            _ => bail!("Expected a widget operation"),
        };
        ensure!(accepted, "Application rejected the operation");
        Ok(())
    }
}
