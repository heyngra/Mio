#[derive(Debug, Clone, Default, PartialEq)]
pub struct Row {
    pub title: String,
    pub subtitle: String,
    pub trailing: String,
    pub progress: Option<f32>,
    pub marker: Marker,
    pub item: Option<usize>,
    pub icon: String,
    pub kind: i32,
    pub kicker: String,
    pub still: String,
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub enum Marker {
    #[default]
    None,
    Accent,
    Done,
    Dim,
}

impl Row {
    pub fn new(item: usize, title: impl Into<String>) -> Self {
        Self {
            title: title.into(),
            item: Some(item),
            ..Self::default()
        }
    }

    pub fn subtitle(mut self, text: impl Into<String>) -> Self {
        self.subtitle = text.into();
        self
    }

    pub fn trailing(mut self, text: impl Into<String>) -> Self {
        self.trailing = text.into();
        self
    }

    pub fn marker(mut self, marker: Marker) -> Self {
        self.marker = marker;
        self
    }

    pub fn kicker(mut self, text: impl Into<String>) -> Self {
        self.kicker = text.into();
        self
    }

    pub fn still(mut self, url: impl Into<String>) -> Self {
        self.still = url.into();
        self
    }

    pub fn icon(mut self, name: &str) -> Self {
        self.icon = name.into();
        self
    }
}

pub fn model_index(rows: &[Row], item: usize) -> usize {
    rows.iter().position(|r| r.item == Some(item)).unwrap_or(0)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn headings_shift_the_model_index() {
        let heading = Row {
            title: "H".into(),
            ..Row::default()
        };
        let rows = vec![Row::new(0, "a"), heading, Row::new(1, "b")];
        assert_eq!(model_index(&rows, 0), 0);
        assert_eq!(model_index(&rows, 1), 2);
        assert_eq!(model_index(&rows, 9), 0);
    }
}
