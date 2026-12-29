use std::cell::RefCell;
use std::rc::Rc;

use adw::prelude::*;
use gtk::{gio, glib};

use crate::history::HistoryWindow;
use crate::{settings, welcome};

/// Also the name of the desktop file, which gives the windows their icon.
pub const ID: &str = "io.github.gigglewang.copyferry";

/// A second start reaches the first one, which shows its window again.
pub fn run() -> glib::ExitCode {
    glib::set_application_name("copyferry");
    let app = adw::Application::builder()
        .application_id(ID)
        .flags(gio::ApplicationFlags::HANDLES_COMMAND_LINE)
        .build();
    app.connect_startup(|app| {
        app.set_accels_for_action("window.close", &["<Control>w"]);
        gtk::Window::set_default_icon_name(ID);
        let css = gtk::CssProvider::new();
        css.load_from_string(include_str!("style.css"));
        if let Some(display) = gtk::gdk::Display::default() {
            let priority = gtk::STYLE_PROVIDER_PRIORITY_APPLICATION;
            gtk::style_context_add_provider_for_display(&display, &css, priority);
        }
    });
    let history: Rc<RefCell<Option<HistoryWindow>>> = Rc::default();
    let settings: Rc<RefCell<Option<adw::ApplicationWindow>>> = Rc::default();
    app.connect_command_line(move |app, line| {
        let arguments = line.arguments();
        let window: gtk::Window = if arguments.iter().any(|a| a == "settings") {
            let mut open = settings.borrow_mut();
            let window = open.get_or_insert_with(|| settings::window(app));
            window.connect_destroy({
                let settings = settings.clone();
                move |_| drop(settings.take())
            });
            window.clone().upcast()
        } else {
            let mut open = history.borrow_mut();
            match &*open {
                Some(window) => window.reset(),
                None => {
                    let window = HistoryWindow::new(app);
                    window.window().connect_destroy({
                        let history = history.clone();
                        move |_| drop(history.take())
                    });
                    *open = Some(window);
                }
            }
            open.as_ref().expect("just made").window().clone().upcast()
        };
        window.present();
        welcome::show_once(&window);
        glib::ExitCode::SUCCESS
    });
    app.run()
}
