use slint::{Model, ModelRc, VecModel};

use crate::{CardData, ShelfData};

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

pub fn reuse<T: Clone + PartialEq + 'static>(current: &ModelRc<T>, items: Vec<T>) -> ModelRc<T> {
    if update(current, &items).is_some() {
        current.clone()
    } else {
        ModelRc::new(VecModel::from(items))
    }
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

pub fn sync_shelves(
    current: ModelRc<ShelfData>,
    shelves: impl IntoIterator<Item = (ShelfData, Vec<CardData>)>,
    set: impl FnOnce(ModelRc<ShelfData>),
) {
    let shelves = shelves
        .into_iter()
        .enumerate()
        .map(|(i, (mut shelf, cards))| {
            let old = current
                .row_data(i)
                .filter(|old| old.title == shelf.title && old.wide == shelf.wide)
                .map_or_else(ModelRc::default, |old| old.cards);
            shelf.cards = reuse(&old, cards);
            shelf
        })
        .collect();
    sync(current, shelves, set);
}
