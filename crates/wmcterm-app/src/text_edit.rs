//! Committed field value. egui owns selection, caret, undo and in-progress IME input.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub(crate) struct TextEditor(String);

impl TextEditor {
    pub(crate) fn new(text: String) -> Self {
        Self(text)
    }

    pub(crate) fn text(&self) -> &str {
        &self.0
    }

    pub(crate) fn clear(&mut self) {
        self.0.clear();
    }
}
