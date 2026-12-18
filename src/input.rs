//! Single-line text editing model for the search field (drawn by ui.rs).
//! Own control instead of a Win32 EDIT, so the field can sit on the blurred backdrop.

#[derive(Default)]
pub struct Input {
    pub text: Vec<char>,
    pub caret: usize,
    pub anchor: usize,
}

impl Input {
    pub fn string(&self) -> String {
        self.text.iter().collect()
    }

    pub fn selection(&self) -> (usize, usize) {
        (self.caret.min(self.anchor), self.caret.max(self.anchor))
    }

    pub fn selected(&self) -> String {
        let (lo, hi) = self.selection();
        self.text[lo..hi].iter().collect()
    }

    pub fn select_all(&mut self) {
        self.anchor = 0;
        self.caret = self.text.len();
    }

    pub fn insert(&mut self, s: &str) {
        self.delete_selection();
        let chars: Vec<char> = s.chars().map(|c| if c.is_control() { ' ' } else { c }).collect();
        self.text.splice(self.caret..self.caret, chars.iter().copied());
        self.caret += chars.len();
        self.anchor = self.caret;
    }

    fn delete_selection(&mut self) -> bool {
        let (lo, hi) = self.selection();
        self.text.drain(lo..hi);
        self.caret = lo;
        self.anchor = lo;
        lo < hi
    }

    pub fn backspace(&mut self, word: bool) {
        if !self.delete_selection() {
            let to = if word { self.word_left(self.caret) } else { self.caret.saturating_sub(1) };
            self.text.drain(to..self.caret);
            self.caret = to;
            self.anchor = to;
        }
    }

    pub fn delete(&mut self, word: bool) {
        if !self.delete_selection() {
            let to = if word { self.word_right(self.caret) } else { (self.caret + 1).min(self.text.len()) };
            self.text.drain(self.caret..to);
        }
    }

    pub fn left(&mut self, word: bool, extend: bool) {
        let (lo, hi) = self.selection();
        let to = if !extend && lo < hi { lo } else if word { self.word_left(self.caret) } else { self.caret.saturating_sub(1) };
        self.move_to(to, extend);
    }

    pub fn right(&mut self, word: bool, extend: bool) {
        let (lo, hi) = self.selection();
        let to = if !extend && lo < hi { hi } else if word { self.word_right(self.caret) } else { (self.caret + 1).min(self.text.len()) };
        self.move_to(to, extend);
    }

    pub fn move_to(&mut self, pos: usize, extend: bool) {
        self.caret = pos.min(self.text.len());
        if !extend {
            self.anchor = self.caret;
        }
    }

    fn word_left(&self, mut i: usize) -> usize {
        while i > 0 && !self.text[i - 1].is_alphanumeric() {
            i -= 1;
        }
        while i > 0 && self.text[i - 1].is_alphanumeric() {
            i -= 1;
        }
        i
    }

    fn word_right(&self, mut i: usize) -> usize {
        let n = self.text.len();
        while i < n && self.text[i].is_alphanumeric() {
            i += 1;
        }
        while i < n && !self.text[i].is_alphanumeric() {
            i += 1;
        }
        i
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn input(s: &str) -> Input {
        let mut i = Input::default();
        i.insert(s);
        i
    }

    #[test]
    fn typing_replaces_selection() {
        let mut i = input("hello");
        i.select_all();
        i.insert("wörld");
        assert_eq!(i.string(), "wörld");
        assert_eq!(i.caret, 5);
    }

    #[test]
    fn word_editing() {
        let mut i = input("open my file.txt");
        i.backspace(true);
        assert_eq!(i.string(), "open my file.");
        i.backspace(true);
        assert_eq!(i.string(), "open my ");
        i.move_to(0, false);
        i.delete(true);
        assert_eq!(i.string(), "my ");
    }

    #[test]
    fn arrows_collapse_and_extend() {
        let mut i = input("abc");
        i.left(false, true);
        i.left(false, true);
        assert_eq!(i.selected(), "bc");
        i.left(false, false);
        assert_eq!((i.caret, i.anchor), (1, 1), "left collapses to selection start");
        i.right(true, true);
        assert_eq!(i.selected(), "bc");
        i.backspace(false);
        assert_eq!(i.string(), "a");
    }

    #[test]
    fn control_chars_become_spaces() {
        assert_eq!(input("a\r\nb").string(), "a  b");
    }
}
