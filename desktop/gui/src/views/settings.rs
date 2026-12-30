//! Settings view

use iced::widget::{button, column, container, row, scrollable, space, text, text_input};
use iced::{Element, Length};

use crate::app::EtPhoneHomeApp;
use crate::message::Message;

/// Render the settings view
pub fn view(app: &EtPhoneHomeApp) -> Element<'_, Message> {
    let title = text("Settings").size(28);

    // Every setting of the table (config::SETTINGS): the same names, texts and allowed
    // values as `etphonehome config get`, config.example.toml and the docs.
    let mut sections: Vec<Element<Message>> = Vec::new();
    for (section, heading) in [
        ("default", "Connection"),
        ("auth", "Encryption"),
        ("advanced", "Advanced"),
        ("gui", "Appearance"),
    ] {
        let mut items: Vec<Element<Message>> = vec![
            text(heading).size(20).into(),
            space::vertical().height(10).into(),
        ];
        for r in app
            .setting_rows()
            .into_iter()
            .filter(|r| r.section == section)
        {
            let control: Element<Message> = if r.is_bool {
                let on = r.value == "true";
                button(text(if on { "ON" } else { "OFF" }))
                    .padding(10)
                    .style(if on {
                        button::primary
                    } else {
                        button::secondary
                    })
                    .on_press(Message::SettingEdited(r.key.clone(), (!on).to_string()))
                    .into()
            } else {
                let key = r.key.clone();
                text_input("", &r.value)
                    .padding(8)
                    .width(Length::Fixed(160.0))
                    .on_input(move |v| Message::SettingEdited(key.clone(), v))
                    .into()
            };
            items.push(
                column![
                    row![text(r.text), text("").width(Length::Fill), control]
                        .align_y(iced::Alignment::Center),
                    text(format!("{} ({})", r.key, r.allowed))
                        .size(12)
                        .color(iced::Color::from_rgb(0.5, 0.5, 0.5)),
                ]
                .spacing(2)
                .into(),
            );
        }
        sections.push(column(items).spacing(5).into());
    }
    let error: Element<Message> = match app.settings_error() {
        Some(e) => text(e.to_string())
            .color(iced::Color::from_rgb(0.9, 0.2, 0.2))
            .into(),
        None => space::vertical().height(0).into(),
    };

    // About section
    let about_title = text("About").size(20);

    let version_info = column![
        row![
            text("Version"),
            text("").width(Length::Fill),
            text(env!("CARGO_PKG_VERSION")).color(iced::Color::from_rgb(0.5, 0.5, 0.5)),
        ],
        row![
            text("Protocol"),
            text("").width(Length::Fill),
            text("v1.0").color(iced::Color::from_rgb(0.5, 0.5, 0.5)),
        ],
    ]
    .spacing(5);

    let about_section =
        column![about_title, space::vertical().height(10), version_info,].spacing(5);

    let mut content_items: Vec<Element<Message>> = vec![title.into(), error];
    for sec in sections {
        content_items.push(space::vertical().height(20).into());
        content_items.push(sec);
    }
    content_items.push(space::vertical().height(30).into());
    content_items.push(about_section.into());
    let content = scrollable(column(content_items).spacing(10).padding(10));

    container(content)
        .width(Length::Fill)
        .height(Length::Fill)
        .into()
}
