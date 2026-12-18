use std::cmp::Reverse;
use std::collections::{BinaryHeap, HashMap};
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering::SeqCst};
use std::sync::{Arc, Mutex, mpsc};
use std::time::{Duration, Instant};

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Kind {
    App,
    Folder,
    File,
}

pub struct Item {
    pub name: String,
    pub lower: String,
    /// App: AppsFolder parsing name. File/folder: full path.
    pub target: String,
    pub kind: Kind,
}

impl Item {
    pub fn new(name: String, target: String, kind: Kind) -> Self {
        Self { lower: name.to_lowercase(), name, target, kind }
    }
    pub fn shell_path(&self) -> String {
        match self.kind {
            Kind::App => format!("shell:AppsFolder\\{}", self.target),
            _ => self.target.clone(),
        }
    }
}

const MAX_ENTRIES: usize = 300_000;

/// What gets indexed (settings.ini, section "Index").
#[derive(Clone, PartialEq, Debug)]
pub struct IndexOptions {
    pub extra_folders: Vec<PathBuf>,
    /// Folder names to skip. With `respect_gitignore`, build output inside repos is skipped anyway.
    pub exclude: Vec<String>,
    pub include_hidden: bool,
    pub respect_gitignore: bool,
    pub max_depth: usize,
}

impl Default for IndexOptions {
    fn default() -> Self {
        Self {
            extra_folders: Vec::new(),
            exclude: ["node_modules", "__pycache__", "site-packages", "venv", ".venv"].map(String::from).into(),
            include_hidden: false,
            respect_gitignore: true,
            max_depth: 12,
        }
    }
}

pub struct Catalog {
    items: Mutex<Arc<Vec<Item>>>,
    building: AtomicBool,
    built_at: Mutex<Option<Instant>>,
}

impl Catalog {
    pub fn new() -> Arc<Self> {
        Arc::new(Self { items: Mutex::new(Arc::new(Vec::new())), building: AtomicBool::new(false), built_at: Mutex::new(None) })
    }

    pub fn is_building(&self) -> bool {
        self.building.load(std::sync::atomic::Ordering::SeqCst)
    }

    pub fn snapshot(&self) -> Arc<Vec<Item>> {
        self.items.lock().unwrap().clone()
    }

    pub fn is_stale(&self, max_age: Duration) -> bool {
        self.built_at.lock().unwrap().is_none_or(|t| t.elapsed() > max_age)
    }

    pub fn rebuild_async(self: &Arc<Self>, opts: IndexOptions, done: impl FnOnce() + Send + 'static) {
        if self.building.swap(true, SeqCst) {
            return;
        }
        let me = self.clone();
        std::thread::spawn(move || {
            let items = build(&opts);
            *me.items.lock().unwrap() = Arc::new(items);
            *me.built_at.lock().unwrap() = Some(Instant::now());
            me.building.store(false, SeqCst);
            done();
        });
    }
}

fn user_roots(opts: &IndexOptions) -> Vec<PathBuf> {
    let home = PathBuf::from(std::env::var_os("USERPROFILE").unwrap_or_default());
    let mut roots: Vec<PathBuf> = ["Desktop", "Documents", "Downloads", "Pictures", "Music", "Videos"]
        .iter()
        .map(|d| home.join(d))
        .chain(std::env::var_os("OneDrive").map(PathBuf::from))
        .chain(opts.extra_folders.iter().cloned())
        .filter(|p| p.is_dir())
        .collect();
    // Drop roots nested in another root (Documents inside OneDrive) so nothing is walked twice.
    roots.sort();
    roots.dedup();
    let all = roots.clone();
    roots.retain(|r| !all.iter().any(|o| o != r && r.starts_with(o)));
    roots
}

pub fn build(opts: &IndexOptions) -> Vec<Item> {
    let mut items: Vec<Item> = crate::win::apps().into_iter().map(|(n, id)| Item::new(n, id, Kind::App)).collect();

    let roots = user_roots(opts);
    let Some((first, rest)) = roots.split_first() else { return items };
    let mut wb = ignore::WalkBuilder::new(first);
    for r in rest {
        wb.add(r);
    }
    let (git, exclude) = (opts.respect_gitignore, opts.exclude.clone());
    wb.hidden(!opts.include_hidden)
        .git_ignore(git)
        .git_global(git)
        .git_exclude(git)
        .ignore(git)
        .parents(git)
        .max_depth(Some(opts.max_depth))
        .follow_links(false)
        .filter_entry(move |e| !exclude.iter().any(|s| e.file_name().eq_ignore_ascii_case(s)));

    let count = AtomicUsize::new(0);
    let (tx, rx) = mpsc::channel();
    wb.build_parallel().run(|| {
        let (tx, count) = (tx.clone(), &count);
        Box::new(move |r| {
            let Ok(e) = r else { return ignore::WalkState::Continue };
            if count.fetch_add(1, SeqCst) >= MAX_ENTRIES {
                return ignore::WalkState::Quit;
            }
            let kind = if e.file_type().is_some_and(|t| t.is_dir()) { Kind::Folder } else { Kind::File };
            let name = e.file_name().to_string_lossy().into_owned();
            let _ = tx.send(Item::new(name, e.path().to_string_lossy().into_owned(), kind));
            ignore::WalkState::Continue
        })
    });
    drop(tx);
    items.extend(rx);
    items
}

/// Below this a score is a loose subsequence match, only kept for apps (files get too noisy).
pub const LOOSE: i32 = 300;

/// -1 = no match. Prefix > initials ("vsc") > word start > substring > subsequence; shorter names win ties.
pub fn score(name: &str, q: &str) -> i32 {
    let len = name.len().min(100) as i32;
    if let Some(i) = name.find(q) {
        if i == 0 {
            return 1000 - len;
        }
        let word_start = !name[..i].chars().next_back().is_some_and(char::is_alphanumeric);
        if word_start {
            return 800 - len;
        }
    }
    if q.len() > 1 {
        let mut initials = name.split(|c: char| !c.is_alphanumeric()).filter_map(|w| w.chars().next());
        if q.chars().all(|c| initials.next() == Some(c)) {
            return 850 - len;
        }
    }
    if name.contains(q) {
        return 500 - len;
    }
    let mut qc = q.chars().peekable();
    for c in name.chars() {
        if qc.peek() == Some(&c) {
            qc.next();
        }
    }
    if qc.peek().is_none() { 200 - len } else { -1 }
}

/// Indices into `items` of the best `max` matches, best first.
pub fn search(items: &[Item], query: &str, max: usize, usage: &HashMap<String, u32>) -> Vec<usize> {
    let q = query.trim().to_lowercase();
    if q.is_empty() {
        return Vec::new();
    }
    let mut heap = BinaryHeap::with_capacity(max + 1); // min-heap of the best `max`
    for (i, it) in items.iter().enumerate() {
        let mut s = score(&it.lower, &q);
        if s < 0 || (s < LOOSE && it.kind != Kind::App) {
            continue;
        }
        s += match it.kind {
            Kind::App => 300,
            Kind::Folder => 50,
            Kind::File => 0,
        };
        if let Some(&n) = usage.get(&it.target) {
            s += (n as i32 * 60).min(600);
        }
        heap.push(Reverse((s, Reverse(i))));
        if heap.len() > max {
            heap.pop();
        }
    }
    let mut v = heap.into_vec();
    v.sort();
    v.into_iter().map(|Reverse((_, Reverse(i)))| i).collect()
}

/// Inline calculator: + - * / % and parentheses. None unless the query is clearly math.
pub fn calc(q: &str) -> Option<String> {
    let q = q.trim();
    let mathy = q.chars().all(|c| c.is_ascii_digit() || " .+-*/%()".contains(c));
    if !mathy || !q.chars().any(|c| c.is_ascii_digit()) || !q.chars().skip(1).any(|c| "+-*/%".contains(c)) {
        return None;
    }
    let mut p = Parser { s: q.as_bytes(), i: 0 };
    let v = p.expr()?;
    p.ws();
    if p.i != p.s.len() || !v.is_finite() {
        return None;
    }
    let v = if v.abs() < 1e6 { (v * 1e9).round() / 1e9 } else { v }; // hide 0.1+0.2 noise
    Some(if v.fract() == 0.0 && v.abs() < 1e15 { format!("{}", v as i64) } else { format!("{v}") })
}

struct Parser<'a> {
    s: &'a [u8],
    i: usize,
}

impl Parser<'_> {
    fn ws(&mut self) {
        while self.s.get(self.i) == Some(&b' ') {
            self.i += 1;
        }
    }
    fn eat(&mut self, c: u8) -> bool {
        self.ws();
        let hit = self.s.get(self.i) == Some(&c);
        if hit {
            self.i += 1;
        }
        hit
    }
    fn expr(&mut self) -> Option<f64> {
        let mut v = self.term()?;
        loop {
            if self.eat(b'+') {
                v += self.term()?;
            } else if self.eat(b'-') {
                v -= self.term()?;
            } else {
                return Some(v);
            }
        }
    }
    fn term(&mut self) -> Option<f64> {
        let mut v = self.unary()?;
        loop {
            if self.eat(b'*') {
                v *= self.unary()?;
            } else if self.eat(b'/') {
                v /= self.unary()?;
            } else if self.eat(b'%') {
                v %= self.unary()?;
            } else {
                return Some(v);
            }
        }
    }
    fn unary(&mut self) -> Option<f64> {
        if self.eat(b'-') {
            return Some(-self.unary()?);
        }
        if self.eat(b'(') {
            let v = self.expr()?;
            return self.eat(b')').then_some(v);
        }
        self.ws();
        let start = self.i;
        while self.s.get(self.i).is_some_and(|c| c.is_ascii_digit() || *c == b'.') {
            self.i += 1;
        }
        std::str::from_utf8(&self.s[start..self.i]).ok()?.parse().ok()
    }
}

/// Launch counts, so things you open often rank higher. File: `count<TAB>target` per line.
pub struct Usage {
    path: PathBuf,
    pub counts: HashMap<String, u32>,
}

impl Usage {
    pub fn load() -> Self {
        let path = PathBuf::from(std::env::var_os("LOCALAPPDATA").unwrap_or_default()).join("Spotlite").join("usage.txt");
        let counts = std::fs::read_to_string(&path)
            .unwrap_or_default()
            .lines()
            .filter_map(|l| l.split_once('\t'))
            .filter_map(|(n, k)| Some((k.to_string(), n.parse().ok()?)))
            .collect();
        Self { path, counts }
    }

    pub fn bump(&mut self, key: &str) {
        *self.counts.entry(key.to_string()).or_default() += 1;
        let body: String = self.counts.iter().map(|(k, n)| format!("{n}\t{k}\n")).collect();
        if let Some(dir) = self.path.parent() {
            let _ = std::fs::create_dir_all(dir);
        }
        let _ = std::fs::write(&self.path, body);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn ranking_order() {
        assert!(score("chrome", "chr") > score("google chrome", "chr"), "prefix beats word start");
        assert!(score("google chrome", "chr") > score("synchronize", "chr"), "word start beats substring");
        assert!(score("visual studio code", "vsc") > score("google chrome", "chr"), "initials rank high");
        assert!(score("synchronize", "chr") > score("secure_channel.rs", "rechner"), "substring beats subsequence");
        assert!((0..LOOSE).contains(&score("secure_channel.rs", "rechner")), "subsequence is loose");
        assert!(score("notepad", "xyz") < 0);
    }

    #[test]
    fn loose_matches_only_for_apps() {
        let items = vec![
            Item::new("secure_channel.rs".into(), "a".into(), Kind::File),
            Item::new("Rechner".into(), "b".into(), Kind::App),
            Item::new("Sticky Notes".into(), "c".into(), Kind::App),
        ];
        let names = |q| search(&items, q, 8, &HashMap::new()).iter().map(|&i| items[i].name.clone()).collect::<Vec<_>>();
        assert_eq!(names("rechner"), ["Rechner"]);
        assert_eq!(names("stkn"), ["Sticky Notes"], "loose match kept for apps");
    }

    #[test]
    fn search_top_k() {
        let items: Vec<Item> = ["notes.txt", "Notepad", "keynote", "nothing"]
            .iter()
            .enumerate()
            .map(|(i, n)| Item::new(n.to_string(), n.to_string(), if i == 1 { Kind::App } else { Kind::File }))
            .collect();
        let hits: Vec<&str> = search(&items, "note", 2, &HashMap::new()).iter().map(|&i| items[i].name.as_str()).collect();
        assert_eq!(hits, ["Notepad", "notes.txt"]);
        let usage = HashMap::from([("notes.txt".to_string(), 10)]);
        assert_eq!(items[search(&items, "note", 1, &usage)[0]].name, "notes.txt", "usage boost beats app bonus");
    }

    #[test]
    fn calculator() {
        assert_eq!(calc("2+3*4").as_deref(), Some("14"));
        assert_eq!(calc("7/2").as_deref(), Some("3.5"));
        assert_eq!(calc("(1.5+1)*2").as_deref(), Some("5"));
        assert_eq!(calc("0.1+0.2").as_deref(), Some("0.3"));
        assert_eq!(calc("-3*-2").as_deref(), Some("6"));
        assert_eq!(calc("10 % 4").as_deref(), Some("2"));
        for bad in ["hello", "42", "-5", "1/0", "2+", "(1+2", "1..2+3"] {
            assert_eq!(calc(bad), None, "{bad}");
        }
    }
}
