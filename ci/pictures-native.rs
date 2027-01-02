// Compiled only in the disposable native CI checkout. Use the production
// startup, view and theme. Capture just the Iced surface, never the desktop.
mod app;
mod components;
mod filter;
mod message;
mod profile_save;
mod style;
mod views;

use app::EtPhoneHomeApp;
use iced::{window, Task};
use message::{Message, View};
use std::time::Duration;

#[derive(Debug, Clone)]
enum Event {
    App(Message),
    Position,
    Capture,
    Image(window::Screenshot),
}

fn delay(event: Event) -> Task<Event> {
    Task::perform(
        async { tokio::time::sleep(Duration::from_millis(450)).await },
        move |_| event.clone(),
    )
}

fn view(app: &EtPhoneHomeApp) -> iced::Element<'_, Event> {
    app.view().map(Event::App)
}

fn main() -> iced::Result {
    let output = std::env::args().nth(1).expect("output path");
    let width: u32 = std::env::args().nth(2).unwrap().parse().unwrap();
    let height = if width == 800 { 600 } else { 800 };
    let page = std::env::args().nth(3).unwrap();
    let update = move |app: &mut EtPhoneHomeApp, event| match event {
        Event::App(msg) => app.update(msg).map(Event::App),
        Event::Position => {
            assert_eq!(app.profiles().len(), 1);
            let view = match page.as_str() {
                "main" => View::Connection,
                "logs" => View::Logs,
                "settings" | "about" => View::Settings,
                _ => View::Profiles,
            };
            let _ = app.update(Message::NavigateTo(view));
            if page == "editor" || page.starts_with("filter-") {
                let _ = app.update(Message::EditProfile("Demo phone".into()));
                assert!(app.editing_profile().is_some());
            }
            delay(Event::Capture)
        }
        Event::Capture => {
            let snap = if page == "about" || page.starts_with("filter-") {
                iced::widget::operation::snap_to_end("page")
            } else {
                Task::none()
            };
            snap.chain(
                Task::perform(
                    async { tokio::time::sleep(Duration::from_millis(350)).await },
                    |_| (),
                )
                .then(|_| {
                    window::oldest().then(|id| window::screenshot(id.unwrap()).map(Event::Image))
                }),
            )
        }
        Event::Image(image) => {
            let size = image.size;
            assert_eq!(
                (size.width as f32 / image.scale_factor).round() as u32,
                width
            );
            assert_eq!(
                (size.height as f32 / image.scale_factor).round() as u32,
                height
            );
            let file = std::fs::File::create(&output).unwrap();
            let mut encoder = png::Encoder::new(file, size.width, size.height);
            encoder.set_color(png::ColorType::Rgba);
            encoder.set_depth(png::BitDepth::Eight);
            let mut writer = encoder.write_header().unwrap();
            writer.write_image_data(&image.rgba).unwrap();
            writer.finish().unwrap();
            iced::exit()
        }
    };
    iced::application(
        || {
            let (app, load) = EtPhoneHomeApp::new();
            (app, load.map(Event::App).chain(delay(Event::Position)))
        },
        update,
        view,
    )
    .title("ET Phone Home")
    .theme(EtPhoneHomeApp::theme)
    .window_size((width as f32, height as f32))
    .run()
}
