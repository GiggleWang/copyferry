use std::cell::RefCell;
use std::rc::Rc;

use adw::prelude::*;
use gtk::{gio, glib};

use crate::history::HistoryWindow;
use crate::{send, settings, welcome};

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
    let sending: Rc<RefCell<Option<adw::ApplicationWindow>>> = Rc::default();
    app.connect_command_line(move |app, line| {
        let arguments = line.arguments();
        let asked = |window: &str| arguments.iter().any(|a| a == window);
        let window: gtk::Window = if asked("settings") {
            one(&settings, || settings::window(app))
        } else if asked("send") {
            one(&sending, || send::window(app))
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

/// The window that is open, or a new one.
fn one(
    open: &Rc<RefCell<Option<adw::ApplicationWindow>>>,
    new: impl FnOnce() -> adw::ApplicationWindow,
) -> gtk::Window {
    let window = open.borrow().clone().unwrap_or_else(|| {
        let window = new();
        let place = open.clone();
        window.connect_destroy(move |_| drop(place.take()));
        window
    });
    open.replace(Some(window.clone()));
    window.upcast()
}
