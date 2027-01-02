//! Profiles view - profile management

use iced::widget::{button, column, container, row, scrollable, space, text, text_input};
use iced::{Element, Length};

use etphonehome_common::{ConnectionType, Profile};

use crate::app::{EtPhoneHomeApp, ProfileForm};
use crate::message::Message;

/// Render the profiles view
pub fn view(app: &EtPhoneHomeApp) -> Element<'_, Message> {
    let title = text("Profiles").size(28);

    if let Some(form) = app.editing_profile() {
        // Show edit form
        view_profile_form(form)
    } else {
        // Show profile list
        let create_btn = button(text("New Profile"))
            .padding(10)
            .style(button::primary)
            .on_press(Message::CreateProfile);

        // Same as `etphonehome discover-wifi`: no need to type the phone's address.
        let find_btn = button(text(if app.discovering() {
            "Looking..."
        } else {
            "Find phones on WiFi"
        }))
        .padding(10)
        .style(button::secondary)
        .on_press_maybe((!app.discovering()).then_some(Message::FindPhones));

        let mut found_items: Vec<Element<Message>> = Vec::new();
        if let Some(note) = app.discover_note() {
            found_items.push(text(note.to_string()).size(14).into());
        }
        for (i, f) in app.found().iter().enumerate() {
            found_items.push(
                row![
                    text(format!("{}  ({}:{})", f.name, f.host, f.port)).width(Length::Fill),
                    button(text("Add as profile"))
                        .padding(5)
                        .style(button::secondary)
                        .on_press(Message::UsePhone(i)),
                ]
                .spacing(10)
                .align_y(iced::Alignment::Center)
                .into(),
            );
        }
        let found_list = column(found_items).spacing(5);

        let profile_list: Element<Message> = if app.profiles().is_empty() {
            text("No profiles configured. Create one to get started.").into()
        } else {
            let items: Vec<Element<Message>> = app
                .profiles()
                .iter()
                .map(|profile| {
                    let is_selected = app.selected_profile() == Some(&profile.name);

                    let name = text(&profile.name).size(16);
                    let details = text(format!(
                        "{} - {:?}",
                        profile
                            .host
                            .as_deref()
                            .or(profile.address.as_deref())
                            .unwrap_or("N/A"),
                        profile.connection_type
                    ))
                    .size(12);

                    let edit_btn = button(text("Edit"))
                        .padding(5)
                        .style(button::secondary)
                        .on_press(Message::EditProfile(profile.name.clone()));

                    let delete_btn = button(text("Delete"))
                        .padding(5)
                        .style(button::danger)
                        .on_press(Message::DeleteProfile(profile.name.clone()));

                    let select_btn = button(text(if is_selected { "Selected" } else { "Select" }))
                        .padding(5)
                        .style(if is_selected {
                            button::primary
                        } else {
                            button::secondary
                        })
                        .on_press(Message::SelectProfile(profile.name.clone()));

                    let item_content = row![
                        column![name, details].width(Length::Fill),
                        select_btn,
                        edit_btn,
                        delete_btn,
                    ]
                    .spacing(10)
                    .align_y(iced::Alignment::Center);

                    container(item_content)
                        .padding(10)
                        .style(if is_selected {
                            container::rounded_box
                        } else {
                            container::transparent
                        })
                        .width(Length::Fill)
                        .into()
                })
                .collect();

            scrollable(column(items).spacing(5))
                .height(Length::Fill)
                .into()
        };

        let content = column![
            row![title, space::horizontal(), find_btn, create_btn].spacing(10),
            found_list,
            space::vertical().height(20),
            profile_list,
        ]
        .spacing(10)
        .padding(10);

        container(content)
            .width(Length::Fill)
            .height(Length::Fill)
            .into()
    }
}

/// Render the profile edit form
fn view_profile_form(form: &ProfileForm) -> Element<'static, Message> {
    let title = text(if form.is_new {
        "New Profile"
    } else {
        "Edit Profile"
    })
    .size(28);

    let name_input = column![
        text("Name"),
        text_input("Profile name", &form.name)
            .padding(10)
            .on_input(Message::ProfileNameChanged),
    ]
    .spacing(5);

    let conn_type_input = column![
        text("Connection Type"),
        row![
            button(text("USB"))
                .padding(8)
                .style(if form.connection_type == "usb" {
                    button::primary
                } else {
                    button::secondary
                })
                .on_press(Message::ProfileConnectionTypeChanged("usb".to_string())),
            button(text("WiFi"))
                .padding(8)
                .style(if form.connection_type == "wifi" {
                    button::primary
                } else {
                    button::secondary
                })
                .on_press(Message::ProfileConnectionTypeChanged("wifi".to_string())),
            button(text("Bluetooth"))
                .padding(8)
                .style(if form.connection_type == "bluetooth" {
                    button::primary
                } else {
                    button::secondary
                })
                .on_press(Message::ProfileConnectionTypeChanged(
                    "bluetooth".to_string()
                )),
        ]
        .spacing(10),
    ]
    .spacing(5);

    // Show host field for WiFi
    let host_input = if form.connection_type == "wifi" {
        Some(
            column![
                text("Host"),
                text_input("192.168.1.1", &form.host)
                    .padding(10)
                    .on_input(Message::ProfileHostChanged),
            ]
            .spacing(5),
        )
    } else {
        None
    };

    // Show address field for Bluetooth
    let address_input = if form.connection_type == "bluetooth" {
        Some(
            column![
                text("Bluetooth Address"),
                text_input("AA:BB:CC:DD:EE:FF", &form.address)
                    .padding(10)
                    .on_input(Message::ProfileAddressChanged),
            ]
            .spacing(5),
        )
    } else {
        None
    };

    // The pairing token (WiFi, Bluetooth): without it the phone refuses the connection.
    let token_input = if form.connection_type == "usb" {
        None
    } else {
        Some(
            column![
                text("Pairing token (leave blank to keep saved token)"),
                text_input("Token", &form.token)
                    .secure(true)
                    .padding(10)
                    .on_input(Message::ProfileTokenChanged),
            ]
            .spacing(5),
        )
    };

    let port_input = column![
        text("Port"),
        text_input("8888", &form.port)
            .padding(10)
            .on_input(Message::ProfilePortChanged),
    ]
    .spacing(5);

    let description_input = column![
        text("Description (optional)"),
        text_input("Profile description", &form.description)
            .padding(10)
            .on_input(Message::ProfileDescriptionChanged),
    ]
    .spacing(5);

    let (status, usable) = crate::filter::status(&form.filter);
    // An error is shown in the error colour; a full filter is said in words, not in bytes.
    let mut footer = column![if usable {
        text(status)
    } else {
        text(status).style(text::danger)
    }]
    .spacing(2);
    if let Some(note) = crate::filter::room_note(&form.filter) {
        footer = footer.push(text(note));
    }
    let save_btn = button(text("Save"))
        .padding(10)
        .style(button::primary)
        .on_press_maybe(
            usable.then(|| Message::SaveProfile(form.original_name.clone(), form_to_profile(form))),
        );

    let cancel_btn = button(text("Cancel"))
        .padding(10)
        .style(button::secondary)
        .on_press(Message::CancelProfileEdit);

    let mut content_items: Vec<Element<'static, Message>> = vec![
        title.into(),
        space::vertical().height(20).into(),
        name_input.into(),
        space::vertical().height(10).into(),
        conn_type_input.into(),
        space::vertical().height(10).into(),
    ];

    if let Some(host) = host_input {
        content_items.push(host.into());
        content_items.push(space::vertical().height(10).into());
    }

    if let Some(addr) = address_input {
        content_items.push(addr.into());
        content_items.push(space::vertical().height(10).into());
    }

    if let Some(token) = token_input {
        content_items.push(token.into());
        content_items.push(space::vertical().height(10).into());
    }

    content_items.push(port_input.into());
    content_items.push(space::vertical().height(10).into());
    content_items.push(description_input.into());
    content_items.push(space::vertical().height(20).into());
    content_items.push(crate::filter::view(&form.filter, form.filter_undo.as_ref()));

    let content = column(content_items)
        .spacing(5)
        .padding(iced::Padding::new(10.0).right(24));

    container(
        column![
            scrollable(content).id("page").height(Length::Fill),
            footer,
            row![save_btn, cancel_btn].spacing(10)
        ]
        .spacing(8),
    )
    .width(Length::Fill)
    .height(Length::Fill)
    .into()
}

/// Convert form to Profile
pub(crate) fn form_to_profile(form: &ProfileForm) -> Profile {
    let connection_type = match form.connection_type.as_str() {
        "wifi" => ConnectionType::Wifi,
        "bluetooth" => ConnectionType::Bluetooth,
        _ => ConnectionType::Usb,
    };

    Profile {
        name: form.name.clone(),
        connection_type,
        description: if form.description.is_empty() {
            None
        } else {
            Some(form.description.clone())
        },
        port: form.port.parse().ok(),
        host: if form.host.is_empty() || form.connection_type != "wifi" {
            None
        } else {
            Some(form.host.clone())
        },
        address: if form.address.is_empty() || form.connection_type != "bluetooth" {
            None
        } else {
            Some(form.address.clone())
        },
        token: Some(form.token.trim().to_string())
            .filter(|t| !t.is_empty() && form.connection_type != "usb"),
        filter: form.filter.clone(),
    }
}
