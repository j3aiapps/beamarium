//! One diagram's data and its subscription, with no GPUI and no clock.

use std::collections::{BTreeMap, BTreeSet};
use std::path::PathBuf;

use beamarium_protocol::{Edge, GraphDiff, Shown, ToShell, Vertex, VertexInfo, View};

/// The vertices and edges a subscription last reported.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct Graph {
    vertices: BTreeMap<String, Vertex>,
    edges: BTreeSet<Edge>,
    /// Bumped when the cards or edges to lay out change. A change of stats alone keeps it, so
    /// a refresh that only moves a mailbox count never lays out again.
    structure: u64,
}

/// A diff that does not fit the graph, such as one that changes a vertex it never added.
#[derive(Debug, PartialEq, Eq)]
pub struct Desync;

impl Graph {
    pub fn replace(&mut self, data: beamarium_protocol::Graph) {
        self.vertices = data
            .vertices
            .into_iter()
            .map(|v| (v.id.clone(), v))
            .collect();
        self.edges = data.edges.into_iter().collect();
        self.structure += 1;
    }

    /// Applies `diff` whole or not at all, and returns the ids that restarted.
    pub fn apply(&mut self, diff: GraphDiff) -> Result<Vec<String>, Desync> {
        let fits = diff
            .added
            .iter()
            .all(|v| !self.vertices.contains_key(&v.id))
            && diff
                .changed
                .iter()
                .all(|v| self.vertices.contains_key(&v.id))
            && diff.removed.iter().all(|id| self.vertices.contains_key(id))
            && diff.edges_removed.iter().all(|e| self.edges.contains(e));
        if !fits {
            return Err(Desync);
        }
        let mut moved = !diff.added.is_empty()
            || !diff.removed.is_empty()
            || !diff.edges_added.is_empty()
            || !diff.edges_removed.is_empty();
        for id in &diff.removed {
            self.vertices.remove(id);
        }
        for v in diff.added {
            self.vertices.insert(v.id.clone(), v);
        }
        for v in diff.changed {
            let old = &self.vertices[&v.id];
            moved |=
                old.label != v.label || old.rank != v.rank || shape(&old.info) != shape(&v.info);
            self.vertices.insert(v.id.clone(), v);
        }
        for e in &diff.edges_removed {
            self.edges.remove(e);
        }
        self.edges.extend(diff.edges_added);
        if moved {
            self.structure += 1;
        }
        Ok(diff.restarted)
    }

    pub fn vertices(&self) -> impl Iterator<Item = &Vertex> {
        self.vertices.values()
    }

    pub fn vertex(&self, id: &str) -> Option<&Vertex> {
        self.vertices.get(id)
    }

    pub fn edges(&self) -> impl Iterator<Item = &Edge> {
        self.edges.iter()
    }

    pub fn len(&self) -> usize {
        self.vertices.len()
    }

    pub fn is_empty(&self) -> bool {
        self.vertices.is_empty()
    }

    pub fn structure(&self) -> u64 {
        self.structure
    }
}

/// What decides a card's size and text layout: its kind, and a group's count.
fn shape(info: &VertexInfo) -> (u8, u64) {
    match info {
        VertexInfo::Node { .. } => (0, 0),
        VertexInfo::Supervisor { .. } => (1, 0),
        VertexInfo::Worker { .. } => (2, 0),
        VertexInfo::Group { hidden, .. } => (3, *hidden),
        VertexInfo::Process { .. } => (4, 0),
    }
}

/// A request the feed wants sent.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Ask {
    Subscribe {
        project: PathBuf,
        node: String,
        view: View,
    },
    Unsubscribe {
        sub: u64,
    },
}

/// What a core message did to the feed.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Accepted {
    /// It was for another subscription, or out of order.
    Ignored,
    Replaced,
    Changed {
        restarted: Vec<String>,
    },
    Ended,
    /// It did not fit, so the feed asks for a fresh snapshot.
    Resync(Vec<Ask>),
}

#[derive(Debug, Clone, PartialEq, Eq)]
enum Link {
    /// Nothing asked: hidden, no node up, or no core.
    Idle,
    /// Subscribed as `sub`; `seq` is the last message applied, 0 before the snapshot.
    Live { sub: u64, seq: u64 },
    /// The core ended the subscription. It stays ended until the node is reported again.
    Ended { reason: String },
}

/// One diagram's subscription as the shell sees it. A message counts only for the current
/// subscription id, which covers a node restart, a pause, an expand, and a recenter alike,
/// because each of those subscribes anew.
#[derive(Debug, Clone)]
pub struct Feed {
    project: PathBuf,
    view: View,
    node: Option<String>,
    connected: bool,
    visible: bool,
    link: Link,
    graph: Graph,
}

impl Feed {
    pub fn new(project: PathBuf, view: View) -> Feed {
        Feed {
            project,
            view,
            node: None,
            connected: false,
            visible: false,
            link: Link::Idle,
            graph: Graph::default(),
        }
    }

    pub fn view(&self) -> &View {
        &self.view
    }

    pub fn graph(&self) -> &Graph {
        &self.graph
    }

    pub fn sub(&self) -> Option<u64> {
        match self.link {
            Link::Live { sub, .. } => Some(sub),
            _ => None,
        }
    }

    pub fn seq(&self) -> Option<u64> {
        match self.link {
            Link::Live { seq, .. } => Some(seq),
            _ => None,
        }
    }

    pub fn ended(&self) -> Option<&str> {
        match &self.link {
            Link::Ended { reason } => Some(reason),
            _ => None,
        }
    }

    pub fn node_name(&self) -> Option<&str> {
        self.node.as_deref()
    }

    /// The node that is up for the project, reported on every node state change. A different
    /// node clears the graph, and any report retries an ended subscription.
    pub fn node(&mut self, up: Option<String>) -> Vec<Ask> {
        let mut asks = self.drop_link();
        if up != self.node {
            self.graph = Graph::default();
            self.node = up;
        }
        asks.extend(self.sync());
        asks
    }

    pub fn core_status(&mut self, connected: bool) -> Vec<Ask> {
        self.connected = connected;
        // A core that went away holds no subscription, so nothing is unsubscribed.
        if !connected && matches!(self.link, Link::Live { .. }) {
            self.link = Link::Idle;
        }
        self.sync()
    }

    pub fn set_visible(&mut self, visible: bool) -> Vec<Ask> {
        self.visible = visible;
        self.sync()
    }

    /// Lists one more page of the group's supervisor.
    pub fn expand(&mut self, group: &str) -> Vec<Ask> {
        let Some(VertexInfo::Group {
            supervisor, shown, ..
        }) = self.graph.vertex(group).map(|v| v.info.clone())
        else {
            return vec![];
        };
        let View::Tree {
            page_size,
            shown: pages,
            ..
        } = &mut self.view
        else {
            return vec![];
        };
        // Counted from what was asked, so a second click before the new page arrives still
        // adds a page.
        let step = *page_size;
        match pages.iter_mut().find(|s| s.supervisor == supervisor) {
            Some(s) => s.count = s.count.max(shown) + step,
            None => pages.push(Shown {
                supervisor,
                count: shown + step,
            }),
        }
        self.restart()
    }

    /// Watches another view, keeping the graph on screen until its snapshot arrives.
    pub fn set_view(&mut self, view: View) -> Vec<Ask> {
        self.view = view;
        self.restart()
    }

    fn restart(&mut self) -> Vec<Ask> {
        let mut asks = self.drop_link();
        asks.extend(self.sync());
        asks
    }

    fn drop_link(&mut self) -> Vec<Ask> {
        match std::mem::replace(&mut self.link, Link::Idle) {
            Link::Live { sub, .. } => vec![Ask::Unsubscribe { sub }],
            _ => vec![],
        }
    }

    /// Subscribes when the diagram should be live and is not, and the reverse.
    fn sync(&mut self) -> Vec<Ask> {
        let wanted = self.visible && self.connected && self.node.is_some();
        match (&self.link, wanted) {
            (Link::Idle, true) => vec![Ask::Subscribe {
                project: self.project.clone(),
                node: self.node.clone().expect("wanted needs a node"),
                view: self.view.clone(),
            }],
            (Link::Live { .. }, false) => self.drop_link(),
            _ => vec![],
        }
    }

    /// Records that the last `Subscribe` went out as `sub`.
    pub fn subscribed(&mut self, sub: u64) {
        self.link = Link::Live { sub, seq: 0 };
    }

    pub fn accept(&mut self, msg: ToShell) -> Accepted {
        let Link::Live { sub, seq } = self.link else {
            return Accepted::Ignored;
        };
        match msg {
            ToShell::Snapshot {
                sub: s,
                seq: 1,
                graph,
                ..
            } if s == sub && seq == 0 => {
                self.graph.replace(graph);
                self.link = Link::Live { sub, seq: 1 };
                Accepted::Replaced
            }
            ToShell::Diff {
                sub: s,
                seq: next,
                diff,
                ..
            } if s == sub && seq > 0 => {
                if next == seq + 1
                    && let Ok(restarted) = self.graph.apply(diff)
                {
                    self.link = Link::Live { sub, seq: next };
                    Accepted::Changed { restarted }
                } else {
                    Accepted::Resync(self.restart())
                }
            }
            ToShell::Ended { sub: s, reason } if s == sub => {
                self.link = Link::Ended { reason };
                Accepted::Ended
            }
            _ => Accepted::Ignored,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use beamarium_protocol::EdgeKind;

    fn worker(id: &str, pid: &str) -> Vertex {
        Vertex {
            id: id.into(),
            label: id.into(),
            rank: 0,
            pid: Some(pid.into()),
            info: VertexInfo::Worker { mailbox: 0 },
        }
    }

    fn live() -> (Feed, u64) {
        let mut feed = Feed::new("/p".into(), View::Cluster);
        feed.core_status(true);
        feed.set_visible(true);
        let asks = feed.node(Some("n@h".into()));
        assert!(matches!(asks[..], [Ask::Subscribe { .. }]));
        feed.subscribed(7);
        let snapshot = ToShell::Snapshot {
            sub: 7,
            seq: 1,
            cost_us: 1,
            graph: beamarium_protocol::Graph {
                vertices: vec![worker("a", "<0.1.0>")],
                edges: vec![],
            },
        };
        assert_eq!(feed.accept(snapshot), Accepted::Replaced);
        (feed, 7)
    }

    fn diff(sub: u64, seq: u64, diff: GraphDiff) -> ToShell {
        ToShell::Diff {
            sub,
            seq,
            cost_us: 1,
            diff,
        }
    }

    #[test]
    fn a_hidden_diagram_unsubscribes_and_a_shown_one_subscribes_again() {
        let (mut feed, sub) = live();
        assert_eq!(feed.set_visible(false), [Ask::Unsubscribe { sub }]);
        assert_eq!(feed.set_visible(false), []);
        assert!(matches!(
            feed.set_visible(true)[..],
            [Ask::Subscribe { .. }]
        ));
    }

    #[test]
    fn a_message_for_an_older_subscription_is_ignored() {
        let (mut feed, sub) = live();
        feed.set_visible(false);
        feed.set_visible(true);
        feed.subscribed(sub + 1);
        assert_eq!(
            feed.accept(diff(sub, 2, GraphDiff::default())),
            Accepted::Ignored
        );
        assert_eq!(
            feed.accept(ToShell::Ended {
                sub,
                reason: "x".into()
            }),
            Accepted::Ignored
        );
    }

    #[test]
    fn a_stats_change_keeps_the_layout_and_a_restart_is_reported() {
        let (mut feed, sub) = live();
        let before = feed.graph().structure();
        let changed = GraphDiff {
            changed: vec![worker("a", "<0.9.0>")],
            restarted: vec!["a".into()],
            ..Default::default()
        };
        assert_eq!(
            feed.accept(diff(sub, 2, changed)),
            Accepted::Changed {
                restarted: vec!["a".into()]
            }
        );
        assert_eq!(feed.graph().structure(), before);
        let added = GraphDiff {
            added: vec![worker("b", "<0.2.0>")],
            edges_added: vec![Edge {
                from: "a".into(),
                to: "b".into(),
                kind: EdgeKind::Supervises,
            }],
            ..Default::default()
        };
        feed.accept(diff(sub, 3, added));
        assert_eq!(feed.graph().structure(), before + 1);
        assert_eq!(feed.graph().len(), 2);
    }

    #[test]
    fn a_gap_or_a_diff_that_does_not_fit_asks_for_a_fresh_snapshot() {
        let (mut feed, sub) = live();
        let Accepted::Resync(asks) = feed.accept(diff(sub, 3, GraphDiff::default())) else {
            panic!("a skipped seq resyncs");
        };
        assert!(matches!(
            asks[..],
            [Ask::Unsubscribe { .. }, Ask::Subscribe { .. }]
        ));
        feed.subscribed(sub + 1);
        let snapshot = ToShell::Snapshot {
            sub: sub + 1,
            seq: 1,
            cost_us: 1,
            graph: Default::default(),
        };
        feed.accept(snapshot);
        let bad = GraphDiff {
            removed: vec!["nope".into()],
            ..Default::default()
        };
        assert!(matches!(
            feed.accept(diff(sub + 1, 2, bad)),
            Accepted::Resync(_)
        ));
    }

    #[test]
    fn an_ended_feed_waits_for_the_next_node_report() {
        let (mut feed, sub) = live();
        let ended = ToShell::Ended {
            sub,
            reason: "The node is not up".into(),
        };
        assert_eq!(feed.accept(ended), Accepted::Ended);
        assert_eq!(feed.set_visible(true), []);
        assert!(matches!(
            feed.node(Some("n@h".into()))[..],
            [Ask::Subscribe { .. }]
        ));
        assert_eq!(feed.graph().len(), 1, "the same node keeps the graph");
        feed.subscribed(sub + 1);
        feed.node(Some("m@h".into()));
        assert!(feed.graph().is_empty(), "another node clears it");
    }

    #[test]
    fn expanding_a_group_resubscribes_with_one_more_page() {
        let mut feed = Feed::new(
            "/p".into(),
            View::Tree {
                app: None,
                page_size: 50,
                shown: vec![],
            },
        );
        feed.core_status(true);
        feed.set_visible(true);
        feed.node(Some("n@h".into()));
        feed.subscribed(1);
        let group = Vertex {
            id: "n@h/S/+more".into(),
            label: "+9,950 more".into(),
            rank: 50,
            pid: None,
            info: VertexInfo::Group {
                supervisor: "n@h/S".into(),
                shown: 50,
                hidden: 9_950,
            },
        };
        feed.accept(ToShell::Snapshot {
            sub: 1,
            seq: 1,
            cost_us: 1,
            graph: beamarium_protocol::Graph {
                vertices: vec![group],
                edges: vec![],
            },
        });
        let asks = feed.expand("n@h/S/+more");
        let [Ask::Unsubscribe { sub: 1 }, Ask::Subscribe { view, .. }] = &asks[..] else {
            panic!("{asks:?}");
        };
        assert_eq!(
            view,
            &View::Tree {
                app: None,
                page_size: 50,
                shown: vec![Shown {
                    supervisor: "n@h/S".into(),
                    count: 100
                }]
            }
        );
    }
}
