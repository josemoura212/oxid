use leptos::prelude::{document, mount_to_body};
use oxid_web::app::App;

fn main() {
    console_error_panic_hook::set_once();
    mount_to_body(App);

    // After the mount: if that panics, this line is the only thing left to read.
    if let Some(boot) = document().get_element_by_id("boot") {
        boot.remove();
    }
}
