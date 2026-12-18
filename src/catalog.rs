use std::cmp::Reverse;
use std::collections::{BinaryHeap, HashMap};
use std::io::{BufWriter, Write};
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
    // Lowercase file names can use the original spelling for searches.
    lower: Option<Box<str>>,
    /// App: AppsFolder parsing name. File/folder: full path.
    pub target: String,
    pub kind: Kind,
}

impl Item {
    pub fn new(name: String, target: String, kind: Kind) -> Self {
        let lower = if name.is_ascii() && !name.bytes().any(|b| b.is_ascii_uppercase()) {
            None
        } else {
            let folded = name.to_lowercase();
            (folded != name).then(|| folded.into_boxed_str())
        };
        Self { lower, name, target, kind }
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
    /// Set by the folder watcher when a file or folder was added, removed or renamed.
    dirty: Arc<AtomicBool>,
    watcher: Mutex<Option<(Vec<PathBuf>, crate::win::Watcher)>>,
}

impl Catalog {
    pub fn new() -> Arc<Self> {
        Arc::new(Self {
            items: Mutex::new(Arc::new(Vec::new())),
            building: AtomicBool::new(false),
            built_at: Mutex::new(None),
            dirty: Arc::new(AtomicBool::new(true)),
            watcher: Mutex::new(None),
        })
    }

    /// Last index from disk, so results are there right after start (a rebuild follows anyway).
    pub fn load_cache(&self) {
        if let Some(items) = read_cache() {
            *self.items.lock().unwrap() = Arc::new(items);
        }
    }

    /// Rebuild only if something changed in the watched folders (or an hour passed, for Store apps
    /// that are not in a watched folder), and not more often than every `min_age`.
    pub fn needs_rebuild(&self, min_age: Duration) -> bool {
        self.built_at.lock().unwrap().is_none_or(|t| t.elapsed() > min_age && (self.dirty.load(SeqCst) || t.elapsed() > Duration::from_secs(3600)))
    }

    pub fn is_building(&self) -> bool {
        self.building.load(std::sync::atomic::Ordering::SeqCst)
    }

    pub fn snapshot(&self) -> Arc<Vec<Item>> {
        self.items.lock().unwrap().clone()
    }

    pub fn rebuild_async(self: &Arc<Self>, opts: IndexOptions, done: impl FnOnce() + Send + 'static) {
        if self.building.swap(true, SeqCst) {
            return;
        }
        self.dirty.store(false, SeqCst); // changes during the walk set it again
        let mut watched = user_roots(&opts);
        watched.extend(start_menus());
        let mut w = self.watcher.lock().unwrap();
        if w.as_ref().is_none_or(|(dirs, _)| *dirs != watched) {
            let dirty = self.dirty.clone();
            *w = crate::win::watch_dirs(&watched, move || dirty.store(true, SeqCst)).map(|wt| (watched, wt));
        }
        drop(w);
        let me = self.clone();
        std::thread::spawn(move || {
            crate::win::background_thread();
            let items = build(&opts);
            save_cache(&items);
            *me.items.lock().unwrap() = Arc::new(items);
            *me.built_at.lock().unwrap() = Some(Instant::now());
            me.building.store(false, SeqCst);
            done();
        });
    }
}

fn start_menus() -> Vec<PathBuf> {
    ["APPDATA", "ProgramData"]
        .iter()
        .filter_map(std::env::var_os)
        .map(|d| PathBuf::from(d).join(r"Microsoft\Windows\Start Menu\Programs"))
        .filter(|p| p.is_dir())
        .collect()
}

fn cache_path() -> PathBuf {
    PathBuf::from(std::env::var_os("LOCALAPPDATA").unwrap_or_default()).join("Spotlite").join("index.txt")
}

/// One `kind<TAB>target<TAB>name` line per item; names may not contain a newline, paths no tab.
fn encode(items: &[Item], mut out: impl Write) -> std::io::Result<()> {
    for it in items.iter().filter(|it| !it.name.contains('\n')) {
        let k = match it.kind {
            Kind::App => 'A',
            Kind::Folder => 'D',
            Kind::File => 'F',
        };
        writeln!(out, "{k}\t{}\t{}", it.target, it.name)?;
    }
    out.flush()
}

fn decode(text: &str) -> Vec<Item> {
    text.lines()
        .filter_map(|l| {
            let mut f = l.splitn(3, '\t');
            let kind = match f.next()? {
                "A" => Kind::App,
                "D" => Kind::Folder,
                "F" => Kind::File,
                _ => return None,
            };
            let (target, name) = (f.next()?, f.next()?);
            Some(Item::new(name.to_string(), target.to_string(), kind))
        })
        .collect()
}

pub fn save_cache(items: &[Item]) {
    let p = cache_path();
    if let Some(dir) = p.parent() {
        let _ = std::fs::create_dir_all(dir);
    }
    let tmp = p.with_extension("tmp");
    let result = std::fs::File::create(&tmp).and_then(|file| encode(items, BufWriter::new(file)));
    if result.is_ok() {
        let _ = std::fs::rename(&tmp, &p); // never leave a half-written cache behind
    }
}

pub fn read_cache() -> Option<Vec<Item>> {
    let items = decode(&std::fs::read_to_string(cache_path()).ok()?);
    (!items.is_empty()).then_some(items)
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
            crate::win::background_thread(); // walker threads: low CPU and I/O priority, games stay smooth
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
    items.reserve_exact(count.load(SeqCst).min(MAX_ENTRIES));
    items.extend(rx);
    items
}

/// -1 = no match. Prefix > initials ("vsc") > word start > substring > subsequence; shorter names win ties.
pub fn score(name: &str, q: &str) -> i32 {
    score_match(name, q, true)
}

fn score_match(name: &str, q: &str, allow_loose: bool) -> i32 {
    let len = name.len().min(100) as i32;
    let position = name.find(q);
    if let Some(i) = position {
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
    if position.is_some() {
        return 500 - len;
    }
    if !allow_loose {
        return -1;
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
    search_scored(items, query, max, usage).into_iter().map(|(i, _)| i).collect()
}

/// Like `search`, with the ranking score, so other result sources can be merged in.
pub fn search_scored(items: &[Item], query: &str, max: usize, usage: &HashMap<String, u32>) -> Vec<(usize, i32)> {
    let q = query.trim().to_lowercase();
    if q.is_empty() {
        return Vec::new();
    }
    let mut heap = BinaryHeap::with_capacity(max + 1); // min-heap of the best `max`
    for (i, it) in items.iter().enumerate() {
        let name = it.lower.as_deref().unwrap_or(&it.name);
        let mut s = score_match(name, &q, it.kind == Kind::App);
        if s < 0 {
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
    v.into_iter().map(|Reverse((s, Reverse(i)))| (i, s)).collect()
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
        assert!((0..300).contains(&score("secure_channel.rs", "rechner")), "subsequence is loose");
        assert_eq!(score_match("secure_channel.rs", "rechner", false), -1);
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
    fn cache_roundtrip() {
        let items = vec![
            Item::new("Rechner".into(), "Microsoft.WindowsCalculator_8wekyb3d8bbwe!App".into(), Kind::App),
            Item::new("a b.txt".into(), r"C:\x y\a b.txt".into(), Kind::File),
            Item::new("dev".into(), r"C:\dev".into(), Kind::Folder),
        ];
        let mut bytes = Vec::new();
        encode(&items, &mut bytes).unwrap();
        let back = decode(std::str::from_utf8(&bytes).unwrap());
        assert_eq!(back.len(), 3);
        for (a, b) in items.iter().zip(&back) {
            assert_eq!((&a.name, &a.lower, &a.target, a.kind), (&b.name, &b.lower, &b.target, b.kind));
        }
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
