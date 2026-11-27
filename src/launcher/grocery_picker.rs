use crate::paprika::{AisleGroup, GroceryCommand};

#[derive(Debug, Clone, PartialEq)]
pub enum GroceryRow {
    Heading(String),
    Item(String),
    Add(String),
}

impl GroceryRow {
    pub fn is_selectable(&self) -> bool {
        !matches!(self, GroceryRow::Heading(_))
    }
}

#[derive(Debug, Clone, Default)]
pub struct GroceryPicker {
    aisles: Vec<AisleGroup>,
    pub loading: bool,
}

impl GroceryPicker {
    pub fn loading() -> Self {
        Self {
            aisles: Vec::new(),
            loading: true,
        }
    }

    pub fn title(&self) -> String {
        "Grocery list: Enter removes, type a new item to add it".to_string()
    }

    pub fn set_items(&mut self, aisles: Vec<AisleGroup>) {
        self.aisles = aisles;
        self.loading = false;
    }

    pub fn rows(&self, filter: &str) -> Vec<GroceryRow> {
        let filter = filter.trim();
        let needle = filter.to_lowercase();
        let mut rows = Vec::new();
        for group in &self.aisles {
            let mut items = group
                .items
                .iter()
                .filter(|item| item.name.to_lowercase().contains(&needle))
                .map(|item| GroceryRow::Item(item.name.clone()))
                .peekable();
            if items.peek().is_some() {
                rows.push(GroceryRow::Heading(group.aisle.clone()));
                rows.extend(items);
            }
        }
        if rows.is_empty() && !filter.is_empty() {
            return vec![GroceryRow::Add(filter.to_string())];
        }
        rows
    }

    pub fn selectable_count(&self, filter: &str) -> usize {
        self.rows(filter)
            .iter()
            .filter(|row| row.is_selectable())
            .count()
    }

    pub fn command(&self, filter: &str, selected: usize) -> Option<GroceryCommand> {
        if self.loading {
            return None;
        }
        let row = self
            .rows(filter)
            .into_iter()
            .filter(GroceryRow::is_selectable)
            .nth(selected)?;
        match row {
            GroceryRow::Item(item) => Some(GroceryCommand::Remove { item, list: None }),
            GroceryRow::Add(item) => Some(GroceryCommand::Add { item, list: None }),
            GroceryRow::Heading(_) => None,
        }
    }
}

#[cfg(test)]
pub mod tests {
    use super::*;
    use crate::paprika::GroceryItem;

    pub fn aisle(name: &str, items: &[&str]) -> AisleGroup {
        AisleGroup {
            aisle: name.to_string(),
            items: items
                .iter()
                .map(|item| GroceryItem {
                    uid: item.to_string(),
                    name: item.to_string(),
                    ingredient: item.to_string(),
                    quantity: String::new(),
                    aisle: name.to_string(),
                    order: 0,
                })
                .collect(),
        }
    }

    pub fn sample_aisles() -> Vec<AisleGroup> {
        vec![
            aisle("Dairy", &["Milk", "Oat milk"]),
            aisle("Other", &["Eggs"]),
        ]
    }

    fn picker() -> GroceryPicker {
        let mut picker = GroceryPicker::loading();
        picker.set_items(sample_aisles());
        picker
    }

    fn heading(name: &str) -> GroceryRow {
        GroceryRow::Heading(name.to_string())
    }

    fn item(name: &str) -> GroceryRow {
        GroceryRow::Item(name.to_string())
    }

    #[test]
    fn items_sit_under_their_aisle_headings() {
        assert_eq!(
            picker().rows(""),
            [
                heading("Dairy"),
                item("Milk"),
                item("Oat milk"),
                heading("Other"),
                item("Eggs")
            ]
        );
        assert_eq!(picker().selectable_count(""), 3);
    }

    #[test]
    fn filter_narrows_items_ignoring_case_and_drops_empty_headings() {
        assert_eq!(
            picker().rows("MILK"),
            [heading("Dairy"), item("Milk"), item("Oat milk")]
        );
        assert_eq!(picker().rows("egg"), [heading("Other"), item("Eggs")]);
    }

    #[test]
    fn unmatched_filter_offers_to_add() {
        assert_eq!(
            picker().rows(" bread "),
            [GroceryRow::Add("bread".to_string())]
        );
        assert!(GroceryPicker::default().rows("").is_empty());
    }

    #[test]
    fn selection_skips_headings() {
        let remove = |item: &str| {
            Some(GroceryCommand::Remove {
                item: item.to_string(),
                list: None,
            })
        };
        assert_eq!(picker().command("", 0), remove("Milk"));
        assert_eq!(picker().command("", 2), remove("Eggs"));
        assert_eq!(picker().command("milk", 1), remove("Oat milk"));
        assert_eq!(picker().command("", 3), None);
    }

    #[test]
    fn unmatched_filter_is_added() {
        assert_eq!(
            picker().command("bread", 0),
            Some(GroceryCommand::Add {
                item: "bread".to_string(),
                list: None
            })
        );
    }

    #[test]
    fn nothing_to_do_while_loading_or_empty() {
        assert_eq!(GroceryPicker::loading().command("bread", 0), None);
        assert_eq!(GroceryPicker::default().command("", 0), None);
    }
}
