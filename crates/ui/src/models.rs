use slint::{Model, ModelRc, VecModel};

use crate::{SeriesData, ShelfData};

fn update<T: Clone + PartialEq + 'static>(model: &ModelRc<T>, items: &[T]) -> Option<()> {
    let vec = model.as_any().downcast_ref::<VecModel<T>>()?;
    let old = vec.row_count();
    for (i, item) in items.iter().enumerate() {
        if i < old {
            if vec.row_data(i).as_ref() != Some(item) {
                vec.set_row_data(i, item.clone());
            }
        } else {
            vec.push(item.clone());
        }
    }
    for i in (items.len()..old).rev() {
        vec.remove(i);
    }
    Some(())
}

pub fn sync<T: Clone + PartialEq + 'static>(
    current: ModelRc<T>,
    items: Vec<T>,
    set: impl FnOnce(ModelRc<T>),
) {
    if update(&current, &items).is_none() {
        set(ModelRc::new(VecModel::from(items)));
    }
}

fn reuse<T: Clone + PartialEq + 'static>(old: &ModelRc<T>, new: &mut ModelRc<T>) {
    let items: Vec<T> = new.iter().collect();
    if update(old, &items).is_some() {
        *new = old.clone();
    }
}

pub fn series(old: &SeriesData, mut new: SeriesData) -> SeriesData {
    reuse(&old.facts, &mut new.facts);
    reuse(&old.genres, &mut new.genres);
    reuse(&old.sources, &mut new.sources);
    reuse(&old.tabs, &mut new.tabs);
    reuse(&old.ranges, &mut new.ranges);
    reuse(&old.episodes, &mut new.episodes);
    reuse(&old.related, &mut new.related);
    reuse(&old.recommended, &mut new.recommended);
    reuse(&old.characters, &mut new.characters);
    new
}

pub fn sync_shelves(
    current: ModelRc<ShelfData>,
    mut shelves: Vec<ShelfData>,
    set: impl FnOnce(ModelRc<ShelfData>),
) {
    for (i, shelf) in shelves.iter_mut().enumerate() {
        let Some(old) = current.row_data(i) else {
            break;
        };
        if old.title != shelf.title || old.wide != shelf.wide {
            continue;
        }
        let cards: Vec<_> = shelf.cards.iter().collect();
        if update(&old.cards, &cards).is_some() {
            shelf.cards = old.cards.clone();
        }
    }
    sync(current, shelves, set);
}
