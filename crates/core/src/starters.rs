//! Who started each program, remembered after the starter has closed.
//!
//! Windows keeps only the starter's process id, and forgets the rest the
//! moment the starter ends. Build tools (Gradle), scripts and command lines
//! often do just that: a short-lived command starts a long-lived background
//! program and closes. So the app notes every process on each reading, and
//! keeps a closed one as long as something it started still runs.
//!
//! One that lives only a few milliseconds is never in a reading. What it
//! started is `lost`; `inherited` then finds the app it came from by the
//! settings it got from it, and `join` keeps that.
//!
//! Everything here is pure: the Windows layer reads the processes. All of it
//! stays in memory; names are shown on screen only, never logged or sent.

use std::collections::{HashMap, HashSet};

use crate::origin::never_an_apps;
use crate::tasks::Proc;

/// One process for good: its pid, and when it started (pids are reused).
pub type Id = (u32, u64);

/// A process in one reading.
#[derive(Debug, Clone, PartialEq)]
pub struct Seen {
    pub pid: u32,
    /// Its starter's pid, which may belong to another program by now.
    pub ppid: u32,
    /// Windows FILETIME.
    pub created: u64,
    pub name: String,
}

#[derive(Debug)]
struct Known {
    name: String,
    starter: Option<Id>,
    /// Its starter closed before any reading had it.
    lost: bool,
    /// It has, or once had, a window of its own.
    windowed: bool,
    /// The time of the first reading without it.
    gone: Option<u64>,
    /// The last reading that had it.
    reading: u64,
}

/// Every running process and the closed ones that something running comes
/// from. Never more than that, so it can't grow without end.
#[derive(Debug, Default)]
pub struct Starters {
    known: HashMap<Id, Known>,
    /// Counts the readings.
    reading: u64,
    /// A reading had something new in it.
    new: bool,
}

impl Starters {
    /// Takes in one reading of every process, made at `at` (FILETIME).
    pub fn note(&mut self, at: u64, now: &[Seen]) {
        if now.is_empty() {
            return; // Windows gave nothing: that says nothing about them.
        }
        self.reading += 1;
        let reading = self.reading;
        // Nearly all are known already: one look-up each, nothing copied.
        let mut new: Vec<&Seen> = Vec::new();
        for s in now {
            match self.known.get_mut(&(s.pid, s.created)) {
                Some(k) => (k.gone, k.reading) = (None, reading),
                None => new.push(s),
            }
        }
        let mut ended = false;
        for k in self.known.values_mut().filter(|k| k.reading != reading && k.gone.is_none()) {
            k.gone = Some(at);
            ended = true;
        }
        if !new.is_empty() {
            self.new = true;
            let mut by_pid: HashMap<u32, Vec<Id>> = new.iter().map(|s| (s.ppid, Vec::new())).collect();
            for s in &new {
                self.known.insert((s.pid, s.created), Known { name: s.name.clone(), starter: None, lost: false, windowed: false, gone: None, reading });
            }
            for id in self.known.keys() {
                if let Some(ids) = by_pid.get_mut(&id.0) {
                    ids.push(*id);
                }
            }
            for s in new {
                let id = (s.pid, s.created);
                // The one that had that pid when this process started: the
                // latest from before it, not closed by then.
                let starter = by_pid.get(&s.ppid).into_iter().flatten().filter(|p| {
                    **p != id && p.0 != 0 && p.1 <= s.created && self.known[*p].gone.is_none_or(|g| s.created <= g)
                });
                let starter = starter.max_by_key(|p| p.1).copied();
                if let Some(k) = self.known.get_mut(&id) {
                    k.starter = starter;
                    k.lost = starter.is_none() && s.ppid != 0;
                }
            }
        }
        if ended {
            self.forget();
        }
    }

    /// Lets go of closed processes nothing running comes from.
    fn forget(&mut self) {
        let mut keep: HashSet<Id> = HashSet::new();
        for (id, _) in self.known.iter().filter(|(_, k)| k.gone.is_none()) {
            let mut at = Some(*id);
            while let Some(i) = at.filter(|i| keep.insert(*i)) {
                at = self.known.get(&i).and_then(|k| k.starter);
            }
        }
        self.known.retain(|id, _| keep.contains(id));
    }

    /// These processes have a window now. Remembered, so an app that closes
    /// its window and goes on in the tray stays an app of its own.
    pub fn windows(&mut self, pids: &HashSet<u32>) {
        for (_, k) in self.known.iter_mut().filter(|(id, k)| k.gone.is_none() && pids.contains(&id.0)) {
            k.windowed = true;
        }
    }

    /// The first program on the way up from `id` whose starter was never
    /// seen, when everything before `id` has closed.
    fn break_of(&self, id: Id) -> Option<Id> {
        let (mut at, mut seen) = (id, HashSet::new());
        while seen.insert(at) {
            let k = self.known.get(&at)?;
            // Windows' own programs start what the user opens.
            if never_an_apps(&k.name) || (at != id && k.gone.is_none()) {
                return None;
            }
            match k.starter {
                Some(s) => at = s,
                None => return k.lost.then_some(at),
            }
        }
        None
    }

    /// The running programs nobody running is known to have started.
    pub fn lost(&self) -> Vec<Id> {
        self.known.iter().filter(|(_, k)| k.gone.is_none()).filter_map(|(id, _)| self.break_of(*id).map(|_| *id)).collect()
    }

    /// Every running app: the program Windows started (or one that is lost),
    /// with everything running that came from it.
    pub fn trees(&self) -> Vec<(Id, Vec<Id>)> {
        let mut out: HashMap<Id, Vec<Id>> = HashMap::new();
        for (id, k) in &self.known {
            if k.gone.is_some() || never_an_apps(&k.name) {
                continue;
            }
            // The highest one still running.
            let (mut root, mut at, mut seen) = (*id, k.starter, HashSet::from([*id]));
            while let Some(i) = at.filter(|i| seen.insert(*i)) {
                let Some(s) = self.known.get(&i).filter(|s| !never_an_apps(&s.name)) else { break };
                if s.gone.is_none() {
                    root = i;
                }
                at = s.starter;
            }
            out.entry(root).or_default().push(*id);
        }
        out.into_iter().collect()
    }

    /// `lost` comes from `app`, which was running before it. False, and
    /// nothing changes, when that can't be.
    pub fn join(&mut self, lost: Id, app: Id) -> bool {
        let Some(at) = self.break_of(lost) else { return false };
        if app.1 > at.1 || !self.known.get(&app).is_some_and(|k| k.gone.is_none()) {
            return false;
        }
        // Never in a circle.
        let (mut up, mut seen) = (Some(app), HashSet::new());
        while let Some(i) = up.filter(|i| seen.insert(*i)) {
            if i == at {
                return false;
            }
            up = self.known.get(&i).and_then(|k| k.starter);
        }
        if let Some(k) = self.known.get_mut(&at) {
            (k.starter, k.lost) = (Some(app), false);
        }
        true
    }

    /// Whether anything started since this was last asked.
    pub fn take_new(&mut self) -> bool {
        std::mem::take(&mut self.new)
    }

    /// The first running program with this exe name.
    pub fn running(&self, name: &str) -> Option<Id> {
        self.known.iter().filter(|(_, k)| k.gone.is_none() && k.name.eq_ignore_ascii_case(name)).map(|(id, _)| *id).min_by_key(|id| id.1)
    }

    pub fn name(&self, id: Id) -> Option<&str> {
        self.known.get(&id).map(|k| k.name.as_str())
    }

    /// Tells each process who started it.
    pub fn fill(&self, procs: &mut [Proc]) {
        for p in procs {
            let id = (p.pid, p.created.unwrap_or(0));
            let Some(k) = self.known.get(&id) else { continue };
            p.windowed = k.windowed;
            p.closed_starter = None;
            p.starter = None;
            p.starter_unknown = p.ppid != 0 && k.starter.is_none();
            let mut seen = HashSet::from([id]);
            let mut at = k.starter;
            while let Some(i) = at.filter(|i| seen.insert(*i)) {
                let Some(s) = self.known.get(&i) else { break };
                if s.gone.is_none() {
                    p.starter = Some(i);
                    break;
                }
                p.closed_starter.get_or_insert_with(|| s.name.clone());
                at = s.starter;
            }
        }
    }

    pub fn len(&self) -> usize {
        self.known.len()
    }

    pub fn is_empty(&self) -> bool {
        self.known.is_empty()
    }
}

/// Programs that only run other programs: their own name says little.
pub fn is_runtime(exe: &str) -> bool {
    let n = stem(exe).to_lowercase();
    ["java", "javaw", "node", "deno", "bun", "py", "ruby", "perl", "php", "dotnet"].contains(&n.as_str()) || n.starts_with("python")
}

/// What a runtime runs, from its command line: "Gradle" for Gradle's
/// background java, "server.mjs" for node. Only that one name is taken; the
/// rest of the command line can hold secrets and is never kept.
pub fn program_of(exe: &str, command: &str) -> Option<String> {
    if !is_runtime(exe) {
        return None;
    }
    let kind = stem(exe).to_lowercase();
    let java = kind.starts_with("java");
    let args = split(command);
    let mut rest = args.iter().skip(1).map(String::as_str);
    // Options whose value is the next word.
    let takes: &[&str] = if java {
        &["-cp", "-classpath", "--class-path", "-p", "--module-path", "--add-opens", "--add-exports", "--add-modules", "--add-reads"]
    } else {
        &["-r", "--require", "--import", "--loader", "-W", "-X", "-I"]
    };
    let name = loop {
        let a = rest.next()?;
        if java && a == "-jar" {
            break stem(file(rest.next()?)).to_string();
        }
        if java && (a == "-m" || a == "--module") {
            break class(rest.next()?.rsplit('/').next()?);
        }
        if !java && a == "-m" {
            break rest.next()?.to_string();
        }
        // Code typed right on the command line.
        if !java && ["-c", "-e", "-p", "--eval", "--print", "-"].contains(&a) {
            return None;
        }
        if takes.contains(&a) {
            rest.next()?;
        } else if !a.starts_with('-') && !a.starts_with('@') {
            break if java { class(a) } else { file(a).to_string() };
        }
    };
    let name: String = name.chars().filter(|c| !c.is_control()).take(40).collect();
    let name = name.trim();
    (!name.is_empty()).then(|| name.to_string())
}

/// "org.gradle.launcher.daemon.bootstrap.GradleDaemon" -> "Gradle".
fn class(name: &str) -> String {
    let parts: Vec<&str> = name.split('.').filter(|p| !p.is_empty()).collect();
    let last = parts.last().copied().unwrap_or("");
    let mut short = last;
    for end in ["Daemon", "Main", "Launcher", "Bootstrap"] {
        short = short.strip_suffix(end).unwrap_or(short);
    }
    if !short.is_empty() {
        return short.to_string();
    }
    // Only "Main": the company or project says more.
    let project = parts.get(if parts.len() > 2 { 1 } else { 0 });
    let mut c = project.unwrap_or(&"").chars();
    c.next().map(|f| f.to_uppercase().chain(c).collect()).unwrap_or_default()
}

fn file(path: &str) -> &str {
    path.rsplit(['\\', '/']).next().unwrap_or(path)
}

fn stem(name: &str) -> &str {
    name.rsplit_once('.').map_or(name, |(s, _)| s)
}

/// The words of a command line; quotes keep one together.
fn split(line: &str) -> Vec<String> {
    let (mut out, mut word, mut quoted, mut any) = (Vec::new(), String::new(), false, false);
    // What we look for is near the start; a line can be 32,767 long.
    for c in line.chars().take(32_768) {
        if c == '"' {
            quoted = !quoted;
            any = true;
        } else if c.is_whitespace() && !quoted {
            if any {
                out.push(std::mem::take(&mut word));
                any = false;
            }
        } else {
            word.push(c);
            any = true;
        }
    }
    if any {
        out.push(word);
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    fn s(pid: u32, ppid: u32, created: u64, name: &str) -> Seen {
        Seen { pid, ppid, created, name: name.into() }
    }

    fn proc(x: &Seen) -> Proc {
        Proc { pid: x.pid, ppid: x.ppid, name: x.name.clone(), created: Some(x.created), ..Default::default() }
    }

    fn told(st: &Starters, x: &Seen) -> Proc {
        let mut v = [proc(x)];
        st.fill(&mut v);
        v[0].clone()
    }

    /// Claude runs a command, the command starts Gradle and closes.
    #[test]
    fn a_closed_starter_is_remembered() {
        let (claude, cmd, java) = (s(10, 1, 5, "claude.exe"), s(20, 10, 50, "cmd.exe"), s(30, 20, 60, "java.exe"));
        let mut st = Starters::default();
        st.note(55, &[claude.clone(), cmd]);
        // Between two readings java started and cmd closed.
        st.note(70, &[claude.clone(), java.clone()]);
        for at in 80..90 {
            st.note(at, &[claude.clone(), java.clone()]);
        }
        let p = told(&st, &java);
        assert_eq!(p.starter, Some((10, 5)));
        assert_eq!(p.closed_starter.as_deref(), Some("cmd.exe"));
        assert!(!p.starter_unknown);
        assert_eq!(st.len(), 3);
        // Claude closes too: nobody left, but the command is still known.
        st.note(100, std::slice::from_ref(&java));
        let p = told(&st, &java);
        assert_eq!((p.starter, p.closed_starter.as_deref()), (None, Some("cmd.exe")));
        // Java ends: nothing is kept for it.
        st.note(110, &[s(99, 1, 105, "x.exe")]);
        assert_eq!(st.len(), 1);
    }

    #[test]
    fn a_starter_never_seen_is_unknown() {
        let java = s(30, 20, 60, "java.exe");
        let mut st = Starters::default();
        st.note(70, &[java.clone(), s(20, 1, 65, "later.exe")]);
        let p = told(&st, &java);
        assert!(p.starter_unknown, "pid 20 is a later program");
        assert_eq!((p.starter, p.closed_starter), (None, None));
        // One this memory doesn't know at all says nothing.
        assert!(!told(&st, &s(77, 20, 1, "new.exe")).starter_unknown);
    }

    /// Pid 20 closed, was used again by something never seen, and that
    /// started java: the old one mustn't be blamed.
    #[test]
    fn a_reused_pid_isnt_the_old_starter() {
        let (old, kid) = (s(20, 1, 10, "old.exe"), s(21, 20, 11, "kid.exe"));
        let java = s(30, 20, 500, "java.exe");
        let mut st = Starters::default();
        st.note(20, &[old, kid.clone()]);
        st.note(30, std::slice::from_ref(&kid));
        st.note(510, &[kid.clone(), java.clone()]);
        assert!(told(&st, &java).starter_unknown);
        assert_eq!(told(&st, &kid).closed_starter.as_deref(), Some("old.exe"));
    }

    #[test]
    fn a_window_is_remembered_for_that_process_only() {
        let app = s(10, 1, 5, "app.exe");
        let mut st = Starters::default();
        st.note(6, std::slice::from_ref(&app));
        st.windows(&HashSet::from([10, 999]));
        st.windows(&HashSet::new());
        assert!(told(&st, &app).windowed);
        let next = s(10, 1, 50, "other.exe");
        st.note(60, std::slice::from_ref(&next));
        assert!(!told(&st, &next).windowed);
        // A failed reading loses nothing.
        st.note(70, &[]);
        assert_eq!(st.len(), 1);
    }

    #[test]
    fn loops_and_odd_ids_end() {
        // The same start time, each the other's starter; its own starter; pid 0.
        let v = [s(1, 2, 5, "a"), s(2, 1, 5, "b"), s(3, 3, 5, "c"), s(4, 0, 0, "System"), s(0, 0, 0, "Idle")];
        let mut st = Starters::default();
        st.note(6, &v);
        st.note(7, &v[..1]);
        let p = told(&st, &v[0]);
        assert_eq!(p.starter, None);
        assert!(!told(&st, &v[3]).starter_unknown);
    }

    /// Git Bash's helper lives 30 ms: java's client is seen, its starter not.
    #[test]
    fn a_lost_one_joins_its_app_for_good() {
        let (shell, claude, bash) = (s(5, 4, 1, "explorer.exe"), s(10, 5, 5, "claude.exe"), s(11, 10, 6, "bash.exe"));
        let (client, java, kid) = (s(20, 19, 50, "java.exe"), s(30, 20, 60, "java.exe"), s(31, 30, 61, "conhost.exe"));
        let mut st = Starters::default();
        st.note(55, &[shell.clone(), claude.clone(), bash.clone(), client.clone()]);
        assert_eq!(st.lost(), [(20, 50)]);
        assert!(st.take_new() && !st.take_new());
        assert_eq!((st.running("CLAUDE.exe"), st.running("x.exe")), (Some((10, 5)), None));
        let all = [shell.clone(), claude.clone(), bash.clone(), java.clone(), kid.clone()];
        st.note(70, &all);
        assert_eq!(st.lost(), [(30, 60)], "its child has a starter that runs, Explorer is Windows");
        let mut trees = st.trees();
        trees.iter_mut().for_each(|t| t.1.sort());
        trees.sort();
        assert_eq!(trees, [((10, 5), vec![(10, 5), (11, 6)]), ((30, 60), vec![(30, 60), (31, 61)])]);
        // Not from what started later, isn't there, or came from it.
        for no in [(99, 1), (31, 61), (30, 60)] {
            assert!(!st.join((30, 60), no), "{no:?}");
        }
        assert!(st.join((30, 60), (10, 5)));
        assert!(!st.join((30, 60), (10, 5)), "known now");
        st.note(80, &all);
        let p = told(&st, &java);
        assert_eq!((p.starter, p.closed_starter.as_deref(), p.starter_unknown), (Some((10, 5)), Some("java.exe"), false));
        assert_eq!(st.trees().len(), 1);
        assert!(st.lost().is_empty());
        // The app closes: that is told, and it isn't lost again.
        st.note(90, &[shell, java.clone(), kid]);
        assert_eq!(told(&st, &java).starter, Some((5, 1)), "Explorer, which opened the app");
        assert!(st.lost().is_empty());
        st.note(100, &[s(99, 0, 95, "x.exe")]);
        assert_eq!(st.len(), 1);
    }

    /// Days of short commands: memory stays with what runs.
    #[test]
    fn it_stays_small_and_quick() {
        let mut st = Starters::default();
        let mut now: Vec<Seen> = (1..=1000).map(|i| s(i * 4, 4, i as u64, "svc.exe")).collect();
        let t = std::time::Instant::now();
        for i in 0..300u64 {
            now.truncate(1000);
            now.push(s(9000 + (i % 50) as u32, 400, 10_000 + i * 10, "short.exe"));
            st.note(10_005 + i * 10, &now);
        }
        assert!(st.len() <= 1001, "{}", st.len());
        assert!(t.elapsed().as_secs() < 20, "{:?}", t.elapsed());
    }

    #[test]
    fn runtimes_say_what_they_run() {
        let gradle = r#""C:\Program Files\Microsoft\jdk-17\bin\java.exe" --add-opens=java.base/java.lang=ALL-UNNAMED -Xmx4g -Dkey=secret -cp C:\g\lib\gradle.jar org.gradle.launcher.daemon.bootstrap.GradleDaemon 9.6.0"#;
        assert_eq!(program_of("java.exe", gradle).as_deref(), Some("Gradle"));
        assert_eq!(program_of("java.exe", r#"java -jar "C:\My Apps\server one.jar" --token abc"#).as_deref(), Some("server one"));
        assert_eq!(program_of("javaw.exe", "javaw com.acme.Main").as_deref(), Some("Acme"));
        assert_eq!(program_of("java.exe", "java -m mod/org.x.Tool").as_deref(), Some("Tool"));
        assert_eq!(program_of("node.exe", r#""C:\Program Files\nodejs\node.exe" --max-old-space-size=4 C:\x\server.mjs"#).as_deref(), Some("server.mjs"));
        assert_eq!(program_of("python3.12.exe", "python -X utf8 -m http.server 80").as_deref(), Some("http.server"));
        assert_eq!(program_of("dotnet.exe", "dotnet app.dll").as_deref(), Some("app.dll"));
        for (exe, line) in [("node.exe", "node -e \"steal('password')\""), ("python.exe", "python -c print(1)"), ("java.exe", "java"), ("java.exe", ""), ("java.exe", "java -jar"), ("chrome.exe", "chrome x"), ("java.exe", "java @args"), ("java.exe", "java ...")] {
            assert_eq!(program_of(exe, line), None, "{line}");
        }
        assert!(program_of("node.exe", &format!("node {}", "\u{e9}".repeat(50_000))).unwrap().chars().count() <= 40);
    }
}
