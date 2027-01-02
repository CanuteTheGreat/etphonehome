use crate::message::Message;
use etphonehome_common::{filter::Protocol, FilterAction, FilterConfig, FilterMode, FilterRule};
use iced::{
    widget::{button, column, row, text, text_input},
    Element,
};

#[derive(Debug, Clone)]
pub enum Edit {
    Toggle,
    Mode,
    Log,
    Add,
    Delete(usize),
    Move(usize, usize),
    Rule(usize, Field),
}

#[derive(Debug, Clone)]
pub enum Field {
    Enabled,
    Action,
    Protocol,
    Id(String),
    Source(String),
    Destination(String),
    SourcePort(String),
    DestinationPort(String),
    Description(String),
}

pub fn apply(f: &mut FilterConfig, edit: Edit) {
    use Edit::*;
    match edit {
        Toggle => f.enabled = !f.enabled,
        Log => f.log_blocked = !f.log_blocked,
        Mode => {
            f.mode = match f.mode {
                FilterMode::Blacklist => FilterMode::Whitelist,
                FilterMode::Whitelist => FilterMode::Blacklist,
            }
        }
        Add => f.rules.push(FilterRule {
            id: String::new(),
            enabled: false,
            action: FilterAction::Block,
            protocol: None,
            dest_ip: None,
            dest_port: None,
            source_ip: None,
            source_port: None,
            description: None,
        }),
        Delete(i) if i < f.rules.len() => {
            f.rules.remove(i);
        }
        Move(i, j) if i < f.rules.len() && j < f.rules.len() => f.rules.swap(i, j),
        Rule(i, field) => {
            let Some(r) = f.rules.get_mut(i) else { return };
            let optional = |v: String| (!v.is_empty()).then_some(v);
            match field {
                Field::Enabled => r.enabled = !r.enabled,
                Field::Action => {
                    r.action = match r.action {
                        FilterAction::Allow => FilterAction::Block,
                        FilterAction::Block => FilterAction::Allow,
                    }
                }
                Field::Protocol => {
                    r.protocol = match r.protocol {
                        None | Some(Protocol::Any) => Some(Protocol::Tcp),
                        Some(Protocol::Tcp) => Some(Protocol::Udp),
                        Some(Protocol::Udp) => Some(Protocol::Icmp),
                        Some(Protocol::Icmp) => None,
                    }
                }
                Field::Id(v) => r.id = v,
                Field::Source(v) => r.source_ip = optional(v),
                Field::Destination(v) => r.dest_ip = optional(v),
                Field::SourcePort(v) => r.source_port = optional(v),
                Field::DestinationPort(v) => r.dest_port = optional(v),
                Field::Description(v) => r.description = optional(v),
            }
        }
        _ => {}
    }
}

pub fn status(f: &FilterConfig) -> (String, bool) {
    let c = f.check();
    // Keep even a pasted, very long ID or port list out of the fixed footer.
    let problem = c.problem.as_ref().map(|problem| {
        let mut detail = problem.clone();
        for (key, label) in [
            ("dest_port", "destination port"),
            ("source_port", "source port"),
            ("dest_ip", "destination address"),
            ("source_ip", "source address"),
        ] {
            detail = detail.replace(&format!(": {key} "), &format!(": {label} "));
        }
        if detail.chars().count() > 240 {
            detail = detail.chars().take(200).collect();
            detail.push_str("… Check the rule or disable it.");
        }
        detail
    });
    let verdict = problem.as_deref().unwrap_or(if f.enabled {
        "Ready to send"
    } else {
        "Filter off, ready to send"
    });
    (
        format!(
            "{} / {} bytes · {} / {} rules · {}",
            c.wire_bytes, c.max_wire_bytes, c.rules, c.max_rules, verdict
        ),
        c.usable(),
    )
}

pub fn view(f: &FilterConfig) -> Element<'static, Message> {
    use Edit::*;
    use Message::Filter;
    let mut content = column![
        text("Traffic filter").size(24),
        row![
            button(if f.enabled { "Filter on" } else { "Filter off" }).on_press(Filter(Toggle)),
            button(match f.mode {
                FilterMode::Blacklist => "Default: allow",
                FilterMode::Whitelist => "Default: block",
            })
            .on_press(Filter(Mode)),
            button(if f.log_blocked {
                "Log blocked: on"
            } else {
                "Log blocked: off"
            })
            .on_press(Filter(Log))
        ]
        .spacing(6),
        text("Blank addresses and ports match anything. New rules are disabled.").size(14)
    ]
    .spacing(8);
    for (i, r) in f.rules.iter().enumerate() {
        let input = move |hint: &'static str, v: &Option<String>, field: fn(String) -> Field| {
            text_input(hint, v.as_deref().unwrap_or_default())
                .on_input(move |s| Filter(Rule(i, field(s))))
        };
        content = content.push(
            column![
                row![
                    text(format!("#{i}")).width(40),
                    button(if r.enabled { "On" } else { "Off" })
                        .on_press(Filter(Rule(i, Field::Enabled))),
                    button(text(format!("{:?}", r.action)))
                        .on_press(Filter(Rule(i, Field::Action))),
                    button(match r.protocol.unwrap_or(Protocol::Any) {
                        Protocol::Any => "Any",
                        Protocol::Tcp => "TCP",
                        Protocol::Udp => "UDP",
                        Protocol::Icmp => "ICMP",
                    })
                    .on_press(Filter(Rule(i, Field::Protocol))),
                    button("Up").on_press_maybe(i.checked_sub(1).map(|j| Filter(Move(i, j)))),
                    button("Down")
                        .on_press_maybe((i + 1 < f.rules.len()).then_some(Filter(Move(i, i + 1)))),
                    button("Delete").on_press(Filter(Delete(i)))
                ]
                .spacing(5),
                row![
                    text_input("Rule ID", &r.id).on_input(move |s| Filter(Rule(i, Field::Id(s)))),
                    input("Description", &r.description, Field::Description)
                ]
                .spacing(6),
                row![
                    text("From").width(55),
                    input("Source IP or CIDR", &r.source_ip, Field::Source),
                    input("Source ports", &r.source_port, Field::SourcePort)
                ]
                .spacing(6),
                row![
                    text("To").width(55),
                    input("Destination IP or CIDR", &r.dest_ip, Field::Destination),
                    input("Ports, e.g. 80,443", &r.dest_port, Field::DestinationPort)
                ]
                .spacing(6)
            ]
            .spacing(5)
            .padding([1, 5]),
        );
    }
    content
        .push(button("Add rule").on_press(Filter(Add)))
        .into()
}

#[cfg(test)]
mod tests {
    use super::*;
    use Edit::*;
    #[test]
    fn add_edit_move_toggle_and_delete() {
        let mut f = FilterConfig::default();
        for change in [
            Add,
            Rule(0, Field::Id("first".into())),
            Add,
            Rule(1, Field::Action),
            Rule(1, Field::Protocol),
            Rule(1, Field::Enabled),
            Move(1, 0),
        ] {
            apply(&mut f, change);
        }
        assert_eq!(f.rules[1].id, "first");
        assert_eq!(f.rules[0].protocol, Some(Protocol::Tcp));
        assert_eq!(f.rules[0].action, FilterAction::Allow);
        assert!(f.rules[0].enabled);
        apply(&mut f, Delete(0));
        assert_eq!(f.rules.len(), 1);
        assert!(!f.rules[0].enabled);
    }
    #[test]
    fn invalid_blocks_save_only_when_active() {
        let mut f = FilterConfig::default();
        for change in [
            Add,
            Rule(0, Field::DestinationPort("99999".into())),
            Rule(0, Field::Enabled),
        ] {
            apply(&mut f, change);
        }
        assert!(status(&f).1);
        apply(&mut f, Toggle);
        assert!(!status(&f).1);
        assert!(status(&f).0.contains("destination port"));
        apply(&mut f, Rule(0, Field::Enabled));
        assert!(status(&f).1);
    }
    #[test]
    fn wire_limit_shown_at_boundary() {
        let mut f = FilterConfig::default();
        apply(&mut f, Toggle);
        apply(&mut f, Add);
        apply(&mut f, Rule(0, Field::Id("a".into())));
        let n = 65536 - f.check().wire_bytes;
        apply(&mut f, Rule(0, Field::Id("a".repeat(n))));
        let (line, ok) = status(&f);
        assert!(ok && line.contains("65535 / 65535 bytes") && line.contains("1 / 1024 rules"));
        f.rules[0].id.push('a');
        assert!(!status(&f).1);
        assert!(status(&f).0.contains("65536 / 65535 bytes"));
    }
}
