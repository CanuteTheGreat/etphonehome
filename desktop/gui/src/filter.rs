use crate::message::Message;
use etphonehome_common::{filter::Protocol, FilterAction, FilterConfig, FilterMode, FilterRule};
use iced::{
    widget::{button, column, container, pick_list, radio, row, text, text_input, toggler},
    Element, Length,
};

/// A rule taken out by Delete, with the place it had, so that "Undo" can put it back.
pub type UndoSlot = Option<(usize, FilterRule)>;

#[derive(Debug, Clone)]
pub enum Edit {
    Toggle,
    Mode(FilterMode),
    Log,
    Add,
    Delete(usize),
    Undo,
    Move(usize, usize),
    Rule(usize, Field),
}

#[derive(Debug, Clone)]
pub enum Field {
    Enabled,
    Action(FilterAction),
    Protocol(Option<Protocol>),
    Id(String),
    Source(String),
    Destination(String),
    SourcePort(String),
    DestinationPort(String),
    Description(String),
}

/// Drop-down entries. They carry the words the user reads; the stored values stay as they were.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct Choice<T>(T, &'static str);

impl<T> std::fmt::Display for Choice<T> {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(self.1)
    }
}

const ACTIONS: [Choice<FilterAction>; 2] = [
    Choice(FilterAction::Block, "Block"),
    Choice(FilterAction::Allow, "Allow"),
];
const PROTOCOLS: [Choice<Option<Protocol>>; 4] = [
    Choice(None, "Any protocol"),
    Choice(Some(Protocol::Tcp), "TCP"),
    Choice(Some(Protocol::Udp), "UDP"),
    Choice(Some(Protocol::Icmp), "ICMP"),
];
const MODES: [Choice<FilterMode>; 2] = [
    Choice(FilterMode::Blacklist, "Allow all except the rules"),
    Choice(FilterMode::Whitelist, "Block all except the rules"),
];

/// Edit without undo memory (tests and callers that do not show the undo bar).
#[cfg(test)]
pub fn apply(f: &mut FilterConfig, edit: Edit) {
    apply_with_undo(f, &mut None, edit)
}

pub fn apply_with_undo(f: &mut FilterConfig, undo: &mut UndoSlot, edit: Edit) {
    use Edit::*;
    match edit {
        Toggle => f.enabled = !f.enabled,
        Log => f.log_blocked = !f.log_blocked,
        Mode(m) => f.mode = m,
        Add => {
            *undo = None;
            f.rules.push(FilterRule {
                id: String::new(),
                enabled: false,
                action: FilterAction::Block,
                protocol: None,
                dest_ip: None,
                dest_port: None,
                source_ip: None,
                source_port: None,
                description: None,
            })
        }
        Delete(i) if i < f.rules.len() => {
            *undo = Some((i, f.rules.remove(i)));
        }
        Undo => {
            if let Some((i, rule)) = undo.take() {
                f.rules.insert(i.min(f.rules.len()), rule);
            }
        }
        Move(i, j) if i < f.rules.len() && j < f.rules.len() => {
            *undo = None;
            f.rules.swap(i, j)
        }
        Rule(i, field) => {
            let Some(r) = f.rules.get_mut(i) else { return };
            let optional = |v: String| (!v.is_empty()).then_some(v);
            match field {
                Field::Enabled => r.enabled = !r.enabled,
                Field::Action(a) => r.action = a,
                Field::Protocol(p) => r.protocol = p,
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

/// The library's wording names config keys; the window says what the user sees.
fn plain(detail: &str) -> String {
    let mut detail = detail.to_string();
    for (key, label) in [
        ("dest_port", "destination port"),
        ("source_port", "source port"),
        ("dest_ip", "destination address"),
        ("source_ip", "source address"),
    ] {
        detail = detail.replace(&format!(": {key} "), &format!(": {label} "));
        detail = detail.replace(&format!("{key} \""), &format!("{label} \""));
    }
    detail
}

/// One line for the footer under the editor, and whether the profile may be saved.
/// Errors come first and are shown in the error colour by the caller (second value of the
/// tuple is `usable`; the text starts with "Can't save" when it is not).
pub fn status(f: &FilterConfig) -> (String, bool) {
    let c = f.check();
    let text = match c.problem.as_ref() {
        // The sentence that says what to write stands under the field itself; the footer only
        // says why Save is off and where to look.
        Some(_) if !c.unsupported.is_empty() => format!(
            "Can't save yet: rule {} has a wrong entry (marked above). Fix it or switch the rule off.",
            c.unsupported[0].index
        ),
        Some(problem) => {
            // Keep even a pasted, very long ID or port list out of the fixed footer.
            let mut detail = plain(problem);
            if detail.chars().count() > 240 {
                detail = detail.chars().take(200).collect();
                detail.push_str("… Check the rule or disable it.");
            }
            format!("Can't save yet: {detail}")
        }
        None if f.enabled => "Ready to save".to_string(),
        None => "Filter is off. Nothing is blocked.".to_string(),
    };
    (text, c.usable())
}

/// Says how much room is left, but only when it is getting tight (more than 80 percent used).
pub fn room_note(f: &FilterConfig) -> Option<String> {
    let c = f.check();
    if c.problem.is_some() {
        return None; // the error says it already
    }
    let used =
        (c.wire_bytes as f64 / c.max_wire_bytes as f64).max(c.rules as f64 / c.max_rules as f64);
    if used <= 0.8 {
        return None;
    }
    let by_bytes = match c.wire_bytes.checked_div(c.rules) {
        None => usize::MAX,
        Some(per_rule) => c.max_wire_bytes.saturating_sub(c.wire_bytes) / per_rule.max(1),
    };
    let more = by_bytes.min(c.max_rules.saturating_sub(c.rules));
    Some(match more {
        0 => "The filter is full: no more rules fit. Remove or merge rules, or shorten rule names."
            .to_string(),
        1 => "The filter is nearly full: about 1 more rule fits.".to_string(),
        n => format!("The filter is nearly full: about {n} more rules fit."),
    })
}

fn danger_input(theme: &iced::Theme, status: text_input::Status, bad: bool) -> text_input::Style {
    let mut style = text_input::default(theme, status);
    if bad {
        style.border.color = theme.extended_palette().danger.strong.color;
        style.border.width = 2.0;
    }
    style
}

pub fn view(f: &FilterConfig, undo: Option<&(usize, FilterRule)>) -> Element<'static, Message> {
    use Edit::*;
    use Message::Filter;
    let mut content = column![
        text("Traffic filter").size(24),
        row![
            toggler(f.enabled)
                .label(if f.enabled { "Filter on" } else { "Filter off" })
                .on_toggle(|_| Filter(Toggle)),
            toggler(f.log_blocked)
                .label("Write blocked traffic to the log")
                .on_toggle(|_| Filter(Log)),
        ]
        .spacing(24),
        column![
            text("Everything that no rule matches:"),
            radio(MODES[0].1, FilterMode::Blacklist, Some(f.mode), |m| Filter(
                Mode(m)
            )),
            radio(MODES[1].1, FilterMode::Whitelist, Some(f.mode), |m| Filter(
                Mode(m)
            )),
        ]
        .spacing(4),
        text(
            "Blank addresses and ports match anything. New rules are off until you switch them on."
        )
        .size(14)
    ]
    .spacing(8);
    for (i, r) in f.rules.iter().enumerate() {
        let problem = (f.enabled && r.enabled)
            .then(|| r.spec_problem_field())
            .flatten();
        let bad = |field: &'static str| problem.as_ref().is_some_and(|(k, _)| *k == field);
        let input = move |hint: &'static str,
                          v: &Option<String>,
                          field: fn(String) -> Field,
                          key: &'static str| {
            let is_bad = bad(key);
            text_input(hint, v.as_deref().unwrap_or_default())
                .on_input(move |s| Filter(Rule(i, field(s))))
                .style(move |t, s| danger_input(t, s, is_bad))
        };
        // The line under the field that is wrong: what is wrong and what to write.
        let error_under = |keys: [&'static str; 2]| -> Option<Element<'static, Message>> {
            match &problem {
                Some((k, why)) if keys.contains(k) => {
                    Some(text(plain(why)).size(14).style(text::danger).into())
                }
                _ => None,
            }
        };
        content = content.push(
            container(
                column![
                    row![
                        text(format!("Rule {}", i + 1)).width(64),
                        toggler(r.enabled)
                            .label(if r.enabled { "On" } else { "Off" })
                            .width(Length::Shrink)
                            .on_toggle(move |_| Filter(Rule(i, Field::Enabled))),
                        pick_list(
                            ACTIONS,
                            ACTIONS.iter().find(|a| a.0 == r.action).copied(),
                            move |a: Choice<FilterAction>| Filter(Rule(i, Field::Action(a.0)))
                        )
                        .width(82),
                        pick_list(
                            PROTOCOLS,
                            PROTOCOLS
                                .iter()
                                .find(|p| p.0 == r.protocol
                                    || (p.0.is_none() && r.protocol == Some(Protocol::Any)))
                                .copied(),
                            move |p: Choice<Option<Protocol>>| Filter(Rule(
                                i,
                                Field::Protocol(p.0)
                            ))
                        )
                        .width(118),
                        iced::widget::space::horizontal(),
                        button(text("Up"))
                            .padding(5)
                            .style(button::secondary)
                            .on_press_maybe(i.checked_sub(1).map(|j| Filter(Move(i, j)))),
                        button(text("Down"))
                            .padding(5)
                            .style(button::secondary)
                            .on_press_maybe(
                                (i + 1 < f.rules.len()).then_some(Filter(Move(i, i + 1)))
                            ),
                        button(text("Delete"))
                            .padding(5)
                            .style(button::danger)
                            .on_press(Filter(Delete(i)))
                    ]
                    .spacing(6)
                    .align_y(iced::Alignment::Center),
                    row![
                        column![
                            text("Name").size(13),
                            text_input(&format!("rule-{}", i + 1), &r.id)
                                .on_input(move |s| Filter(Rule(i, Field::Id(s))))
                        ]
                        .spacing(2)
                        .width(Length::Fill),
                        column![
                            text("Description").size(13),
                            input("Optional", &r.description, Field::Description, "")
                        ]
                        .spacing(2)
                        .width(Length::Fill),
                    ]
                    .spacing(6),
                    row![
                        text("From").width(55),
                        input(
                            "Source IP or CIDR",
                            &r.source_ip,
                            Field::Source,
                            "source_ip"
                        ),
                        input(
                            "Source ports",
                            &r.source_port,
                            Field::SourcePort,
                            "source_port"
                        )
                    ]
                    .spacing(6),
                    column(error_under(["source_ip", "source_port"])),
                    row![
                        text("To").width(55),
                        input(
                            "Destination IP or CIDR",
                            &r.dest_ip,
                            Field::Destination,
                            "dest_ip"
                        ),
                        input(
                            "Ports, e.g. 80,443",
                            &r.dest_port,
                            Field::DestinationPort,
                            "dest_port"
                        )
                    ]
                    .spacing(6),
                    column(error_under(["dest_ip", "dest_port"])),
                ]
                .spacing(5),
            )
            .padding(8)
            .style(container::bordered_box),
        );
    }
    let mut add = row![button(text("Add rule")).on_press(Filter(Add))]
        .spacing(12)
        .align_y(iced::Alignment::Center);
    if let Some((i, _)) = undo {
        add = add
            .push(text(format!("Rule {} deleted.", i + 1)))
            .push(button(text("Undo")).padding(5).on_press(Filter(Undo)));
    }
    content.push(add).into()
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
            Rule(1, Field::Action(FilterAction::Allow)),
            Rule(1, Field::Protocol(Some(Protocol::Tcp))),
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
        assert!(
            status(&f).0.contains("rule 1 has a wrong entry"),
            "{}",
            status(&f).0
        );
        let (field, why) = f.rules[0].spec_problem_field().unwrap();
        assert_eq!(field, "dest_port");
        assert!(plain(&why).starts_with("destination port "), "{why}");
        apply(&mut f, Rule(0, Field::Enabled));
        assert!(status(&f).1);
    }
    #[test]
    fn room_is_named_in_words_only_when_more_than_80_percent_is_used() {
        let mut f = FilterConfig::default();
        apply(&mut f, Toggle);
        assert_eq!(room_note(&f), None);
        apply(&mut f, Add);
        assert_eq!(room_note(&f), None, "small filter says nothing");
        let wire = |f: &FilterConfig| f.check().wire_bytes;
        // 79 percent of the 65535 bytes: still quiet.
        let n = 65535 * 79 / 100 - wire(&f);
        apply(&mut f, Rule(0, Field::Id("a".repeat(n))));
        assert_eq!(room_note(&f), None, "{} bytes", wire(&f));
        // 85 percent: one rule of that size is there, so not even one more fits
        let n = 65535 * 85 / 100 - wire(&f) + f.rules[0].id.len();
        apply(&mut f, Rule(0, Field::Id("a".repeat(n))));
        let note = room_note(&f).unwrap();
        assert!(
            note.contains("full") && note.contains("no more rules fit"),
            "{note}"
        );
        // many small rules: a count in words, no byte numbers
        let mut f = FilterConfig::default();
        for _ in 0..900 {
            apply(&mut f, Add);
        }
        let note = room_note(&f).unwrap();
        assert!(
            note.starts_with("The filter is nearly full: about "),
            "{note}"
        );
        assert!(note.ends_with(" more rules fit."), "{note}");
        assert!(!note.contains("bytes") && !note.contains("65535"), "{note}");
    }
    #[test]
    fn at_the_wire_limit_the_filter_is_usable_and_one_byte_more_is_refused() {
        let mut f = FilterConfig::default();
        apply(&mut f, Toggle);
        apply(&mut f, Add);
        apply(&mut f, Rule(0, Field::Id("a".into())));
        let n = 65536 - f.check().wire_bytes;
        apply(&mut f, Rule(0, Field::Id("a".repeat(n))));
        let (line, ok) = status(&f);
        assert!(ok && line == "Ready to save", "{line}");
        f.rules[0].id.push('a');
        let (line, ok) = status(&f);
        assert!(!ok && line.starts_with("Can't save yet: "), "{line}");
    }
    #[test]
    fn delete_can_be_undone_in_place_and_other_edits_forget_it() {
        let mut f = FilterConfig::default();
        let mut undo = None;
        for (i, id) in ["a", "b", "c"].into_iter().enumerate() {
            apply_with_undo(&mut f, &mut undo, Add);
            apply_with_undo(&mut f, &mut undo, Rule(i, Field::Id(id.into())));
        }
        apply_with_undo(&mut f, &mut undo, Delete(1));
        assert_eq!(
            f.rules.iter().map(|r| r.id.as_str()).collect::<Vec<_>>(),
            ["a", "c"]
        );
        apply_with_undo(&mut f, &mut undo, Undo);
        assert_eq!(
            f.rules.iter().map(|r| r.id.as_str()).collect::<Vec<_>>(),
            ["a", "b", "c"]
        );
        assert!(undo.is_none());
        apply_with_undo(&mut f, &mut undo, Delete(2));
        apply_with_undo(&mut f, &mut undo, Add);
        apply_with_undo(&mut f, &mut undo, Undo);
        assert_eq!(f.rules.len(), 3, "undo after another change does nothing");
    }
    #[test]
    fn rules_are_counted_from_one_in_the_window_and_the_message() {
        let mut f = FilterConfig::default();
        apply(&mut f, Toggle);
        apply(&mut f, Add);
        apply(&mut f, Add);
        apply(&mut f, Rule(1, Field::DestinationPort("99999".into())));
        apply(&mut f, Rule(1, Field::Enabled));
        assert!(status(&f).0.contains("rule 2 has"), "{}", status(&f).0);
        assert_eq!(f.check().unsupported[0].index, 2);
        assert!(f.check().problem.unwrap().contains("filter rule 2 "));
    }
}
