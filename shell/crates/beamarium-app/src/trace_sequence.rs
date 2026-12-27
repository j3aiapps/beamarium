//! The Trace tab's sequence diagram: one lane for each process that ran a traced function,
//! its traced calls in its lane, and an arrow for each message between two such processes,
//! in the order the node saw them.

use beamarium_protocol::{TraceEvent, TraceKind};

/// The most lanes drawn. The processes after them are counted, not drawn.
pub const MAX_LANES: usize = 8;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Lane {
    pub pid: String,
    /// The registered name, else the pid.
    pub name: String,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Step {
    /// A call, return, or exception in one lane. `event` indexes the events given.
    Activation {
        lane: usize,
        kind: TraceKind,
        depth: u32,
        text: String,
        event: usize,
    },
    /// A message from one lane to another, or to the same lane.
    Message {
        from: usize,
        to: usize,
        text: String,
    },
}

#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct Sequence {
    pub lanes: Vec<Lane>,
    /// Each step with the node's time of it in microseconds, in time order.
    pub steps: Vec<(u64, Step)>,
    /// Processes past `MAX_LANES`, whose steps are left out.
    pub hidden: usize,
}

impl Sequence {
    pub fn of<'a>(events: impl IntoIterator<Item = &'a TraceEvent>) -> Sequence {
        let mut events: Vec<(usize, &TraceEvent)> = events.into_iter().enumerate().collect();
        // Events from different processes reach the tracer in about time order only.
        events.sort_by_key(|(_, e)| e.at_us);
        let mut seq = Sequence::default();
        let mut extra = std::collections::BTreeSet::new();
        for (ix, event) in &events {
            let from = seq.lane(&event.pid, &mut extra);
            let step = match (event.kind, &event.to) {
                (TraceKind::Send, Some(to)) => {
                    let to = seq.lane(to, &mut extra);
                    from.zip(to).map(|(from, to)| Step::Message {
                        from,
                        to,
                        text: event.text.clone(),
                    })
                }
                (TraceKind::Send, None) => None,
                (kind, _) => from.map(|lane| Step::Activation {
                    lane,
                    kind,
                    depth: event.depth,
                    text: event.text.clone(),
                    event: *ix,
                }),
            };
            seq.steps.extend(step.map(|s| (event.at_us, s)));
        }
        for lane in &mut seq.lanes {
            if let Some(e) = events
                .iter()
                .find(|(_, e)| e.pid == lane.pid && !e.name.is_empty())
            {
                lane.name = e.1.name.clone();
            }
        }
        seq.hidden = extra.len();
        seq
    }

    /// The lane of `pid`, added if there is room.
    fn lane(&mut self, pid: &str, extra: &mut std::collections::BTreeSet<String>) -> Option<usize> {
        if let Some(ix) = self.lanes.iter().position(|l| l.pid == pid) {
            return Some(ix);
        }
        if self.lanes.len() == MAX_LANES {
            extra.insert(pid.to_string());
            return None;
        }
        self.lanes.push(Lane {
            pid: pid.to_string(),
            name: pid.to_string(),
        });
        Some(self.lanes.len() - 1)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn event(pid: &str, kind: TraceKind, at_us: u64, text: &str, to: Option<&str>) -> TraceEvent {
        TraceEvent {
            pid: pid.into(),
            name: if pid == "<0.9.0>" {
                "Counter".into()
            } else {
                String::new()
            },
            kind,
            module: "Counter".into(),
            function: "f".into(),
            arity: 0,
            depth: 0,
            at_us,
            text: text.into(),
            to: to.map(str::to_string),
        }
    }

    #[test]
    fn a_call_to_a_server_reads_as_request_work_and_reply() {
        use TraceKind::*;
        let events = [
            event("<0.5.0>", Call, 1, "Counter.increment()", None),
            event("<0.5.0>", Send, 2, ":increment", Some("<0.9.0>")),
            // Arrived after a later event, so time order puts it back.
            event("<0.9.0>", Return, 5, "{:reply, 1, 1}", None),
            event("<0.9.0>", Call, 3, "handle_call", None),
            event("<0.9.0>", Send, 6, "1", Some("<0.5.0>")),
        ];
        let seq = Sequence::of(&events);
        let names: Vec<_> = seq.lanes.iter().map(|l| l.name.as_str()).collect();
        assert_eq!(names, ["<0.5.0>", "Counter"]);
        let shape: Vec<_> = seq
            .steps
            .iter()
            .map(|(_, s)| match s {
                Step::Activation { lane, kind, .. } => format!("{lane} {kind:?}"),
                Step::Message { from, to, .. } => format!("{from}->{to}"),
            })
            .collect();
        assert_eq!(shape, ["0 Call", "0->1", "1 Call", "1 Return", "1->0"]);
    }

    #[test]
    fn processes_past_the_lane_limit_are_counted_and_left_out() {
        let events: Vec<_> = (0..MAX_LANES + 3)
            .map(|i| {
                event(
                    &format!("<0.{i}.0>"),
                    TraceKind::Call,
                    i as u64,
                    "f()",
                    None,
                )
            })
            .collect();
        let seq = Sequence::of(&events);
        assert_eq!(seq.lanes.len(), MAX_LANES);
        assert_eq!(seq.hidden, 3);
        assert_eq!(seq.steps.len(), MAX_LANES);
    }
}
