//! What the cards and lines of each diagram mean. A view's legend names only what that
//! view can draw.

use beamarium_protocol::View;

/// The small drawing next to a legend entry.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Sample {
    /// A card with the accent border: a supervisor, a node, or the process a view is about.
    AccentCard {
        thick: bool,
    },
    PlainCard,
    /// The dashed card that stands for children not shown.
    GroupCard,
    /// A card in the color it flashes after a restart.
    FlashCard,
    /// A faded card: a child that is not running, or a node that did not answer.
    FadedCard,
    Line {
        dashed: bool,
        arrow: bool,
    },
    /// A card with the border of a mailbox at least this long.
    Mailbox(u64),
    /// The magnifying glass that shows on a card while its process is read.
    Glass,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Entry {
    pub sample: Sample,
    pub text: &'static str,
}

const fn entry(sample: Sample, text: &'static str) -> Entry {
    Entry { sample, text }
}

const SOLID: Sample = Sample::Line {
    dashed: false,
    arrow: false,
};
const MAILBOXES: [Entry; 2] = [
    entry(Sample::Mailbox(100), "Mailbox of 100 or more"),
    entry(Sample::Mailbox(1000), "Mailbox of 1,000 or more"),
];

pub fn entries(view: &View) -> Vec<Entry> {
    let mut entries = match view {
        View::Cluster => {
            return vec![
                entry(Sample::AccentCard { thick: false }, "Node"),
                entry(Sample::FadedCard, "No answer"),
                entry(SOLID, "Connected"),
            ];
        }
        View::Tree { .. } => vec![
            entry(Sample::AccentCard { thick: false }, "Supervisor"),
            entry(Sample::PlainCard, "Worker"),
            entry(Sample::GroupCard, "Children not shown"),
            entry(Sample::FlashCard, "Just restarted"),
            entry(Sample::FadedCard, "Not running"),
            entry(SOLID, "Supervises"),
        ],
        View::Neighborhood { .. } => vec![
            entry(Sample::AccentCard { thick: true }, "This process"),
            entry(Sample::PlainCard, "Process"),
            entry(SOLID, "Linked"),
            entry(
                Sample::Line {
                    dashed: true,
                    arrow: true,
                },
                "Monitors",
            ),
        ],
    };
    entries.extend(MAILBOXES);
    entries.push(entry(Sample::Glass, "Being read by Beamarium"));
    entries
}

#[cfg(test)]
mod tests {
    use super::*;

    fn texts(view: &View) -> Vec<&'static str> {
        entries(view).iter().map(|e| e.text).collect()
    }

    #[test]
    fn each_view_names_its_own_lines_and_no_others() {
        let tree = texts(&View::Tree {
            app: None,
            page_size: 50,
            shown: vec![],
        });
        assert!(tree.contains(&"Supervises") && tree.contains(&"Children not shown"));
        assert!(!tree.contains(&"Linked") && !tree.contains(&"Monitors"));

        let near = texts(&View::Neighborhood {
            pid: "<0.1.0>".into(),
            depth: 1,
        });
        assert!(near.contains(&"Linked") && near.contains(&"Monitors"));
        assert!(!near.contains(&"Supervises"));

        assert_eq!(texts(&View::Cluster), ["Node", "No answer", "Connected"]);
    }

    #[test]
    fn only_a_monitor_is_drawn_dashed_with_an_arrow() {
        for view in [
            View::Cluster,
            View::Tree {
                app: None,
                page_size: 50,
                shown: vec![],
            },
            View::Neighborhood {
                pid: "<0.1.0>".into(),
                depth: 1,
            },
        ] {
            for e in entries(&view) {
                if let Sample::Line { dashed, arrow } = e.sample {
                    assert_eq!(dashed && arrow, e.text == "Monitors", "{}", e.text);
                    assert_eq!(dashed, arrow);
                }
            }
        }
    }
}
