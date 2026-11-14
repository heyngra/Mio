mod cards;
pub(super) mod files;
mod home;
mod library;
mod search;
mod series;
pub(crate) use self::cards::series_facts;
pub(crate) use self::series::{SeriesParts, next_action, range_items};
