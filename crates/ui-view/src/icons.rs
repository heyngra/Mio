use std::cell::RefCell;
use std::collections::HashMap;

use slint::Image;

use crate::icons_data::ICONS;

thread_local! {
    static CACHE: RefCell<HashMap<&'static str, Image>> = RefCell::new(HashMap::new());
}

fn find(name: &str) -> Option<usize> {
    ICONS.binary_search_by_key(&name, |entry| entry.0).ok()
}

pub fn spins(name: &str) -> bool {
    find(name).is_some_and(|i| ICONS[i].2)
}

pub fn icon(name: &str) -> Image {
    if name.is_empty() {
        return Image::default();
    }
    CACHE.with(|cache| {
        if let Some(image) = cache.borrow().get(name) {
            return image.clone();
        }
        let Some(i) = find(name) else {
            return Image::default();
        };
        let (key, svg, _) = ICONS[i];
        let image = Image::load_from_svg_data(svg).unwrap_or_default();
        cache.borrow_mut().insert(key, image.clone());
        image
    })
}
