use std::cell::RefCell;
use std::collections::HashMap;

use slint::Image;

#[path = "icons_data.rs"]
mod data;

thread_local! {
    static CACHE: RefCell<HashMap<String, Image>> = RefCell::new(HashMap::new());
}

pub fn spins(name: &str) -> bool {
    matches!(name, "loader" | "loader-circle")
}

pub fn icon(name: &str) -> Image {
    if name.is_empty() {
        return Image::default();
    }
    CACHE.with(|cache| {
        cache
            .borrow_mut()
            .entry(name.to_owned())
            .or_insert_with(|| {
                data::svg(name)
                    .and_then(|bytes| Image::load_from_svg_data(bytes).ok())
                    .unwrap_or_default()
            })
            .clone()
    })
}
