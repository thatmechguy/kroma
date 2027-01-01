pub mod styles;
pub mod window;

use crate::config::APP_ID;
use adw::prelude::*;
use libadwaita as adw;

pub fn run_gui() -> i32 {
    let app = adw::Application::builder().application_id(APP_ID).build();

    app.connect_activate(|app| {
        if let Some(win) = app.active_window() {
            win.present();
            return;
        }
        window::build_main_window(app);
    });

    let empty: &[&str] = &[];
    app.run_with_args(empty).into()
}
