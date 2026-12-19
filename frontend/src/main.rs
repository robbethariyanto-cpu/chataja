mod app;
mod components;
mod config;
mod state;
mod tab_leader;
mod worker_client;

use leptos::mount::mount_to_body;

fn main() {
    console_error_panic_hook::set_once();
    mount_to_body(app::App);
}
