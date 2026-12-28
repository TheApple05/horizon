//! The Mods page: its tabs are the kinds (mods, modpacks, resource packs, shader packs, data
//! packs). Search Horizon's own registry for what was made for Horizon, or Modrinth (CurseForge:
//! coming soon) for Java mods, modpacks, resource packs and data packs (a Java instance's files
//! always come from Modrinth, for its version), see where each comes
//! from and how well it runs (a Java mod's jar is checked first; a Horizon mod says whether it is
//! signed and what it may do), install it with its checksum checked, turn Horizon mods on and
//! off, and update or remove what was installed (`horizon_launcher::browser`). Imported modpacks
//! are listed on its Modpacks tab.
use super::line_edit::{self, Key, LineEdit};
use super::*;
use horizon_launcher::browser::{
    self, horizon, installed, java, java_instance, Kind as PackKind, Project, Query, SourceId,
    Support,
};
use horizon_launcher::modpacks;
use horizon_launcher::native_status;
use horizon_port_pack::check::Check;
use java_instance::Target;
use std::collections::HashMap;
use std::path::PathBuf;

/// The kinds, as the Mods page's tabs: name and icon.
const KINDS: [(PackKind, &str, &str); 5] = [
    (PackKind::Mod, "Mods", "box"),
    (PackKind::Modpack, "Modpacks", "archive"),
    (PackKind::ResourcePack, "Resource packs", "image"),
    (PackKind::Shader, "Shader packs", "zap"),
    (PackKind::DataPack, "Data packs", "notes"),
];
/// Java mods checked at once.
const CHECKING: usize = 2;
/// The sources to pick from on the tabs that have both ([`switches`]); CurseForge is shown
/// beside them as coming soon.
pub(super) const SOURCES: [(SourceId, &str); 2] = [
    (SourceId::Horizon, "Horizon"),
    (SourceId::Modrinth, "Modrinth"),
];
const PAGE: usize = 20;
const DEFAULT_BACKUP_MIB: u64 = 256;

#[path = "glass_mods.rs"]
mod glass_mods;

pub(super) enum Event {
    /// A search's answer, for the search it was (stale answers are dropped) at that offset.
    Found(u64, usize, Result<Vec<Project>, String>),
    Progress(String, f32),
    Done(Result<String, String>, bool),
    Recovered(u64, Result<(), String>),
    BackupLimit(Result<u64, String>),
    Updates(u64, Result<installed::updates::Updates, String>),
    /// A Java mod's check: its jar read, or why it couldn't be.
    Checked((SourceId, String), Result<Box<Check>, String>),
    /// What a Horizon registry project says before install: signed or not, what it may do.
    About(HashMap<String, Vec<String>>),
    /// Registry files taken down that the launcher turned off.
    TakenDown(u64, Vec<String>),
    /// A project page's part, an image or a filter's values (`mods_project`).
    Loaded(super::mods_project::Loaded),
    /// The palette's registry mods for its search of that number.
    Palette(u64, Vec<Project>),
}

/// Where a Java mod's check is.
pub(super) enum Checking {
    Running,
    Done(Box<Check>),
    Failed(String),
}

#[derive(Default)]
struct Inventory {
    entries: Vec<installed::Entry>,
    check: u64,
    awaiting_recovery: bool,
    undo: Option<installed::UndoOffer>,
    backup_limit: u64,
}

impl Inventory {
    /// Use the same disk read for first load and Check again. The previous attempt
    /// may have found the instance locked and deliberately cleared all entries.
    fn begin_check(&mut self, home: PathBuf, tx: &Sender<Event>) -> Vec<installed::Entry> {
        self.check += 1;
        self.awaiting_recovery = installed::needs_recovery(&home);
        if self.awaiting_recovery {
            self.entries.clear();
            self.undo = None;
            self.backup_limit = 0;
            let check = self.check;
            let tx = tx.clone();
            std::thread::spawn(move || {
                let result = installed::ensure_ready(&home);
                let _ = tx.send(Event::Recovered(check, result));
            });
        } else {
            self.entries = installed::Installed::load(&home).entries;
            // Independent of the registry check. The worker rechecks the exact
            // offer under lock, including all file bytes, before restoring.
            self.undo = installed::undo_offer(&home);
            self.backup_limit = installed::undo_limit(&home).unwrap_or_default();
        }
        self.entries.clone()
    }
}

pub(super) struct Mods {
    pub(super) kind: PackKind,
    pub(super) source: SourceId,
    text: LineEdit,
    focus: FocusHandle,
    pub(super) focused: bool,
    everything: bool,
    /// Which search is the current one; answers for older ones are dropped.
    search: u64,
    searching: bool,
    searched: bool,
    results: Vec<Project>,
    results_list: cull::Cull,
    installed_list: cull::Cull,
    pub(super) report_list: cull::Cull,
    more: bool,
    error: Option<String>,
    inventory: Inventory,
    loaded: bool,
    /// Whether the page searched for the instance as it is (its version and loader).
    asked: bool,
    /// The game folder the browser installs into and lists: the selected instance's.
    home: Option<PathBuf>,
    /// The selected Java instance's version and loader: its mods and resource packs are the
    /// source's own files for them, put in as they are.
    pub(super) java: Option<Target>,
    /// Its worlds (folder, name), the last played first, and the one data packs go into.
    worlds: Vec<(PathBuf, String)>,
    world: Option<PathBuf>,
    /// The project being installed, and the line and fraction of its download.
    pub(super) busy: Option<(String, String, f32)>,
    /// Only one installation runs at a time, including across instance switches.
    busy_home: Option<PathBuf>,
    pub(super) message: Option<Result<String, String>>,
    pub(super) updates: installed::updates::Updates,
    confirm_remove: Option<String>,
    /// The project the glass look's detail card shows; the first result when none is.
    pub(super) picked: Option<String>,
    /// The project the glass detail card showed last.
    pub(super) shown: Option<Project>,
    /// A native mod's Install waiting for the one-time trust notice (`native_status::NOTICE`).
    native_notice: Option<(SourceId, String, Option<Project>)>,
    /// The selected instance's native build state, and the `native_status::fingerprint` it was
    /// read for: read again only when that changes.
    /// With it, the mods turned on that pin the commit an older build compiled
    /// (`native_status::pinning`, for builds that didn't record it).
    native_state: std::cell::RefCell<Option<(String, native_status::State, Vec<String>)>>,
    native_files: std::cell::RefCell<Option<(String, Vec<native_status::Installed>)>>,
    /// Java mods' checks, by source and project.
    pub(super) checks: HashMap<(SourceId, String), Checking>,
    /// Horizon registry projects' trust and capabilities, by id ([`horizon::trust_and_capabilities`]).
    pub(super) about: HashMap<String, Vec<String>>,
    /// The project page, filters and images.
    pub(super) browse: super::mods_project::Browse,
    pub(super) tx: Sender<Event>,
    rx: Receiver<Event>,
}

impl Mods {
    pub(super) fn awaiting_recovery(&self) -> bool {
        self.inventory.awaiting_recovery
    }

    pub(super) fn reset_lists(&self) {
        self.results_list.reset();
        self.installed_list.reset();
        self.report_list.reset();
    }

    /// The game folder installs go into: the selected instance's, once the page has read it.
    pub(super) fn home(&self) -> PathBuf {
        self.home.clone().unwrap_or_else(backend::game_home)
    }

    /// Reads the instance's worlds again; the world picked for data packs stays when it is
    /// still there, else the last played.
    fn read_worlds(&mut self) {
        self.worlds = horizon_launcher::worlds::list(&self.home())
            .into_iter()
            .map(|w| (w.path, w.name))
            .collect();
        if !self
            .worlds
            .iter()
            .any(|(p, _)| Some(p) == self.world.as_ref())
        {
            self.world = self.worlds.first().map(|(p, _)| p.clone());
        }
    }

    /// Whether the Modpacks tab is open (the sidebar marks the pack shown there).
    pub(super) fn on_modpacks(&self) -> bool {
        self.kind == PackKind::Modpack
    }

    pub(super) fn new(cx: &mut App) -> Self {
        let (tx, rx) = channel();
        let page = std::env::var("HORIZON_LAUNCHER_PAGE");
        let kind = match page.as_deref() {
            Ok("modpacks") => PackKind::Modpack,
            Ok("resourcepacks") => PackKind::ResourcePack,
            Ok("shaders") => PackKind::Shader,
            Ok("datapacks") => PackKind::DataPack,
            _ => PackKind::Mod,
        };
        Self {
            kind,
            source: source_for(kind),
            text: LineEdit::new(String::new(), 100, 40),
            focus: cx.focus_handle().tab_index(0).tab_stop(true),
            focused: false,
            everything: false,
            search: 0,
            searching: false,
            searched: false,
            results: Vec::new(),
            results_list: cull::Cull::default(),
            installed_list: cull::Cull::default(),
            report_list: cull::Cull::default(),
            more: false,
            error: None,
            inventory: Inventory::default(),
            loaded: false,
            asked: false,
            home: None,
            java: None,
            worlds: Vec::new(),
            world: None,
            busy: None,
            busy_home: None,
            message: None,
            native_notice: None,
            native_state: Default::default(),
            native_files: Default::default(),
            updates: HashMap::new(),
            confirm_remove: None,
            picked: None,
            shown: None,
            checks: HashMap::new(),
            about: HashMap::new(),
            browse: Default::default(),
            tx,
            rx,
        }
    }

    pub(super) fn note_focus(&mut self, window: &Window) {
        self.focused = self.focus.is_focused(window);
    }

    pub(super) fn entry(&self, p: &Project) -> Option<&installed::Entry> {
        self.inventory
            .entries
            .iter()
            .find(|e| e.source == p.source && e.project == p.id)
    }

    /// The Java instance `kind` goes into as files, when one is selected.
    pub(super) fn java_for(&self, kind: PackKind) -> Option<&Target> {
        self.java.as_ref().filter(|t| t.takes(kind))
    }

    /// Whether a Java mod's check is still to come before it can be installed.
    pub(super) fn checking(&self, p: &Project) -> bool {
        self.java_for(p.kind).is_none()
            && p.kind == PackKind::Mod
            && p.source != SourceId::Horizon
            && matches!(
                self.checks.get(&(p.source, p.id.clone())),
                None | Some(Checking::Running)
            )
            && p.support().installable()
    }

    /// How well a result runs: a Java mod's from its check once it has one. In a Java
    /// instance, a result was searched for its version and loader: installing checks the file.
    pub(super) fn support(&self, p: &Project) -> Support {
        if self.java_for(p.kind).is_some() {
            return Support::Works;
        }
        let metadata = p.support();
        if p.kind != PackKind::Mod || p.source == SourceId::Horizon || !metadata.installable() {
            return metadata;
        }
        match self.checks.get(&(p.source, p.id.clone())) {
            Some(Checking::Done(c)) => java::support_of(c),
            Some(Checking::Failed(e)) => {
                Support::Partial(trf("Not checked: {error}", &[("error", e)]))
            }
            _ => Support::Partial(tr("Checking its jar…").into()),
        }
    }
}

/// Both the status card and toast use this line. Bound registry text before copying it.
fn update_summary(done: &[installed::Entry]) -> String {
    const MAX_DETAILS_BYTES: usize = 96;
    let updated = tr("Updated");
    let total = || format!("{updated} ({})", done.len());
    if !(1..=3).contains(&done.len()) {
        return total();
    }
    let mut details = String::new();
    for entry in done {
        if !details.is_empty() {
            details.push_str(", ");
        }
        if details.len() + entry.title.len() + 1 + entry.number.len() > MAX_DETAILS_BYTES {
            return total();
        }
        details.push_str(&entry.title);
        details.push(' ');
        details.push_str(&entry.number);
    }
    if details
        .chars()
        .any(|c| c.is_control() || matches!(c, '\u{2028}' | '\u{2029}'))
    {
        return total();
    }
    format!("{updated} · {details}")
}

/// `51404735` → `51.4M`.
fn count(n: u64) -> String {
    match n {
        0..1_000 => n.to_string(),
        1_000..1_000_000 => format!("{:.1}k", n as f64 / 1e3),
        _ => format!("{:.1}M", n as f64 / 1e6),
    }
}

/// A registry project's rating: five pixel stars, the mean's nearest whole number of them lit, the
/// mean and how many; None while the ratings aren't known.
pub(super) fn stars(id: &str, t: &theme::Theme) -> Option<Div> {
    let row = div().flex().items_center().gap(px(2.));
    Some(match horizon::rating(id)? {
        None => row.text_color(t.muted).child(tr("No ratings yet")),
        Some(r) => {
            let lit = r.average.round() as usize;
            row.children((0..5).map(|i| {
                blocks::icon(
                    "star",
                    12.,
                    if i < lit {
                        t.warn
                    } else {
                        t.muted.opacity(0.6)
                    },
                )
            }))
            .child(div().ml(px(4.)).child(format!(
                "{:.1} ({})",
                r.average,
                count(r.count)
            )))
        }
    })
}

/// A checksum as the page shows it: the algorithm and the first and last hex digits.
fn short_sum(checksum: &str) -> String {
    let (algo, hex) = checksum.split_once(':').unwrap_or(("", checksum));
    if hex.len() <= 20 {
        return checksum.to_string();
    }
    format!("{algo} {}…{}", &hex[..12], &hex[hex.len() - 8..])
}

impl Launcher {
    /// Opens the Mods page on its Modpacks tab, with the pack `slug` open when given (the
    /// sidebar's packs and its + button).
    pub(super) fn show_modpack(&mut self, slug: Option<String>) {
        self.go(Page::Mods);
        if slug.is_some() {
            self.pack_open = slug;
            self.mods.report_list.reset();
        }
        if self.mods.kind != PackKind::Modpack {
            self.mods.kind = PackKind::Modpack;
            self.mods.source = source_for(PackKind::Modpack);
            self.mods.browse.filters = Default::default();
            self.mods.browse.open = None;
            if self.mods.loaded {
                self.mods_search(0);
            }
        }
    }

    /// Called with the launcher's other work: what the background sent.
    pub(super) fn mods_tick(&mut self) -> bool {
        let mut changed = false;
        let mut to_check = Vec::new();
        let mut loaded = Vec::new();
        let mut done = false;
        let mut restored = false;
        while let Ok(event) = self.mods.rx.try_recv() {
            changed = true;
            let m = &mut self.mods;
            match event {
                Event::Palette(search, found) => {
                    if let Some(p) = self.palette.as_mut().filter(|p| p.search == search) {
                        p.mods = found;
                    }
                }
                Event::Found(search, offset, result) if search == m.search => {
                    m.searching = false;
                    m.searched = true;
                    match result {
                        Ok(found) => {
                            m.more = found.len() == PAGE;
                            m.results.truncate(offset);
                            if offset == 0 {
                                m.results_list.reset();
                            }
                            m.results.extend(found.iter().cloned());
                            m.error = None;
                            to_check.extend(found);
                        }
                        Err(e) => {
                            if offset == 0 {
                                m.results.clear();
                                m.more = false;
                                m.results_list.reset();
                            }
                            m.error = Some(e);
                        }
                    }
                }
                Event::Found(..) => {}
                Event::Progress(line, f) => {
                    if let Some(busy) = &mut m.busy {
                        busy.1 = line;
                        busy.2 = f;
                    }
                }
                Event::Recovered(check, result) if check == m.inventory.check => match result {
                    Ok(()) => m.loaded = false,
                    Err(error) => m.message = Some(Err(error)),
                },
                Event::Recovered(..) => {}
                Event::BackupLimit(result) => {
                    m.busy = None;
                    if m.busy_home.take().as_ref() == Some(&m.home()) {
                        match result {
                            Ok(limit) => m.inventory.backup_limit = limit,
                            Err(error) => m.message = Some(Err(error)),
                        }
                    }
                }
                Event::Done(result, modpack) => {
                    let undo = m.busy.take().is_some_and(|(op, _, _)| op == "@undo");
                    if modpack {
                        // The Modpacks page reads its list again.
                        self.packs_loaded = None;
                    }
                    if m.busy_home.take().as_ref() != Some(&m.home()) {
                        continue;
                    }
                    done = true;
                    restored = undo;
                    if let Ok(said) = &result {
                        crate::glass_toast::say(said.clone());
                    }
                    m.message = Some(result);
                }
                Event::Updates(check, result) if check == m.inventory.check => match result {
                    Ok(found) => m.updates = found,
                    Err(error) => {
                        m.updates.clear();
                        let message = trf("Not checked: {error}", &[("error", &error)]);
                        if !matches!(m.message, Some(Err(_))) {
                            m.message = Some(Err(message));
                        }
                    }
                },
                Event::Updates(..) => {}
                Event::Checked(key, result) => {
                    let state = match result {
                        Ok(c) => Checking::Done(c),
                        Err(e) => Checking::Failed(e),
                    };
                    m.checks.insert(key, state);
                }
                Event::Loaded(l) => loaded.push(l),
                Event::About(about) => {
                    // Rows grow by a line: measure them again (`cull`).
                    m.about.extend(about);
                    m.results_list.reset();
                }
                Event::TakenDown(check, lines) if check == m.inventory.check => {
                    if !matches!(m.message, Some(Err(_))) {
                        m.message = Some(Ok(lines.join("\n")));
                    }
                    self.instance_mods_changed();
                }
                Event::TakenDown(..) => {}
            }
        }
        // `HORIZON_LAUNCHER_PROJECT=<slug>` (with `HORIZON_LAUNCHER_PAGE=mods`): opens that
        // project's page once a search finds it, for screenshots.
        if self.mods.browse.open.is_none() {
            if let Ok(want) = std::env::var("HORIZON_LAUNCHER_PROJECT") {
                if let Some(p) = self
                    .mods
                    .results
                    .iter()
                    .find(|p| p.id == want || p.slug == want)
                    .cloned()
                {
                    std::env::remove_var("HORIZON_LAUNCHER_PROJECT");
                    self.mods_open(p);
                }
            }
        }
        self.mods_check(to_check);
        if done {
            // A data pack put into a world shows in its list on Home.
            self.world_packs.reread();
            self.mods_refresh(!restored);
        }
        for l in loaded {
            self.mods_loaded(l);
        }
        changed
    }

    pub(super) fn mods_search(&mut self, offset: usize) {
        self.mods_search_keeping(offset, false);
    }

    /// Searches; with `keep`, the rows already listed stay on screen until the new ones arrive,
    /// so the page doesn't shrink (and the scroll doesn't jump to the top) while it waits.
    pub(super) fn mods_search_keeping(&mut self, offset: usize, keep: bool) {
        let m = &mut self.mods;
        m.search += 1;
        m.searching = true;
        if offset == 0 {
            if !keep {
                m.results.clear();
                m.more = false;
                m.results_list.reset();
            }
            m.installed_list.reset();
        }
        let query = match m.java_for(m.kind) {
            Some(target) => Query {
                offset,
                limit: PAGE,
                ..target.search(m.text.text(), m.kind, &m.browse.filters)
            },
            None => Query {
                everything: m.everything,
                offset,
                limit: PAGE,
                filters: m.browse.filters.clone(),
                ..Query::new(m.text.text(), m.kind)
            },
        };
        // A Java instance's files are Modrinth's; Horizon's registry is for Horizon.
        let source = match m.java_for(m.kind) {
            Some(_) => SourceId::Modrinth,
            None => m.source,
        };
        let (tx, search) = (m.tx.clone(), m.search);
        std::thread::spawn(move || {
            let result = browser::source(source)
                .ok_or_else(|| format!("{} isn't set up.", source.label()))
                .and_then(|s| s.search(&query));
            let about: HashMap<String, Vec<String>> = match (&result, source) {
                (Ok(found), SourceId::Horizon) => found
                    .iter()
                    .map(|p| (p.id.clone(), horizon::trust_and_capabilities(&p.id)))
                    .collect(),
                _ => HashMap::new(),
            };
            let _ = tx.send(Event::Found(search, offset, result));
            if !about.is_empty() {
                let _ = tx.send(Event::About(about));
            }
        });
    }

    /// Reads the registry's index again when something installed came from it, and turns off
    /// what it took down since (`horizon::turn_off_revoked`).
    fn mods_taken_down(&mut self) {
        if !self
            .mods
            .inventory
            .entries
            .iter()
            .any(|e| e.source == SourceId::Horizon)
        {
            return;
        }
        let tx = self.mods.tx.clone();
        let home = self.mods.home();
        let check = self.mods.inventory.check;
        std::thread::spawn(move || {
            let Ok(index) = horizon::index() else {
                return;
            };
            let lines = horizon::turn_off_revoked(&index, &home);
            if !lines.is_empty() {
                let _ = tx.send(Event::TakenDown(check, lines));
            }
        });
    }

    /// Turns a Horizon mod the browser installed on or off, as the game's Options > Mods does;
    /// in a Java instance, renames its file.
    pub(super) fn mods_switch(&mut self, e: &installed::Entry) {
        let home = self.mods.home();
        let _guard = match installed::lock_instance(&home) {
            Ok(guard) => guard,
            Err(error) => {
                self.mods.message = Some(Err(error));
                return;
            }
        };
        if self.mods.java.is_some() {
            let on = !java_instance::is_on(&home, e);
            self.mods.message = Some(java_instance::set_on(&home, e, on).map(|()| {
                format!(
                    "{} is {}. The game reads this when it starts.",
                    e.title,
                    if on { "on" } else { "off" }
                )
            }));
            return;
        }
        let Some(id) = horizon::mod_id(e) else {
            return;
        };
        let on = !java::is_enabled(&home, id);
        let revoked = horizon::known_index().and_then(|index| {
            let hash = e.checksum.trim_start_matches("SHA-256:");
            index.revoked(&e.project, hash).map(|r| r.reason.clone())
        });
        self.mods.message = Some(match revoked.filter(|_| on) {
            Some(reason) => Err(format!("{} was taken down: {reason}", e.title)),
            None => java::set_enabled(&home, id, on).map(|()| {
                format!(
                    "{} is {}. The game reads this when it starts.",
                    e.title,
                    if on { "on" } else { "off" }
                )
            }),
        });
    }

    /// Checks the Java mods among `found` that aren't checked yet, a few at a time, on threads:
    /// a cached check answers at once, else the jar is downloaded and read.
    fn mods_check(&mut self, found: Vec<Project>) {
        let m = &mut self.mods;
        if m.java.is_some() {
            return;
        }
        let todo: Vec<Project> = found
            .into_iter()
            .filter(|p| p.kind == PackKind::Mod && p.source != SourceId::Horizon)
            .filter(|p| p.support().installable())
            .filter(|p| !m.checks.contains_key(&(p.source, p.id.clone())))
            .collect();
        if todo.is_empty() {
            return;
        }
        for p in &todo {
            m.checks.insert((p.source, p.id.clone()), Checking::Running);
        }
        // A version other than 26.3 asked for: check the newest file for 1.21 and later.
        let everything = m.everything || m.browse.filters.other_version();
        let tx = m.tx.clone();
        let queue = std::sync::Mutex::new(todo.into_iter());
        std::thread::spawn(move || {
            // Checks are kept in the default game folder, shared by every instance.
            let home = backend::game_home();
            std::thread::scope(|s| {
                for _ in 0..CHECKING {
                    s.spawn(|| {
                        while let Some(p) = queue.lock().ok().and_then(|mut q| q.next()) {
                            let result = browser::source(p.source)
                                .ok_or_else(|| format!("{} isn't set up.", p.source.label()))
                                .and_then(|source| {
                                    java::check_project(&home, &*source, &p, everything, &|_| {})
                                });
                            // The project's page, if open, shows the verdict beside its version.
                            if let Ok((version, check)) = &result {
                                let key = (p.source, p.id.clone());
                                let _ =
                                    tx.send(Event::Loaded(super::mods_project::Loaded::Checked(
                                        key,
                                        version.id.clone(),
                                        check.verdict,
                                    )));
                            }
                            let result = result.map(|(_, check)| Box::new(check));
                            let _ = tx.send(Event::Checked((p.source, p.id), result));
                        }
                    });
                }
            });
        });
    }

    /// Looks for newer versions of what the browser installed.
    fn mods_check_updates(&mut self) {
        self.mods_refresh(true);
    }

    // A successful offline restore must not start a network request or have
    // its result immediately replaced by a failed registry lookup.
    fn mods_refresh(&mut self, check_online: bool) {
        self.instance_mods_changed();
        self.mods.installed_list.reset();
        self.mods.confirm_remove = None;
        self.mods.updates.clear();
        let home = self.mods.home();
        let entries = self.mods.inventory.begin_check(home, &self.mods.tx);
        let check = self.mods.inventory.check;
        if !check_online || entries.is_empty() {
            return;
        }
        let tx = self.mods.tx.clone();
        let java = self.mods.java.clone();
        std::thread::spawn(move || {
            let result = installed::updates::check(&entries, java.as_ref());
            let _ = tx.send(Event::Updates(check, result));
        });
    }

    // A click on an old screen must never operate on a newly selected instance.
    fn mods_backup(&mut self, check: u64, undo: bool) {
        let home = self.mods.home();
        if self.mods.busy.is_some()
            || self.mods.inventory.check != check
            || self.mods.awaiting_recovery()
            || self.selected_instance().map(|i| &i.home) != self.mods.home.as_ref()
        {
            return;
        }
        let offer = if undo {
            let Some(offer) = self.mods.inventory.undo.take() else {
                return;
            };
            Some(offer)
        } else {
            None
        };
        let limit = if self.mods.inventory.backup_limit == 0 {
            DEFAULT_BACKUP_MIB
        } else {
            0
        };
        self.mods.message = None;
        self.mods.busy_home = Some(home.clone());
        self.mods.busy = Some((
            if undo { "@undo" } else { "@backup-limit" }.into(),
            tr("Backups").into(),
            0.,
        ));
        let tx = self.mods.tx.clone();
        std::thread::spawn(move || {
            let event = match offer {
                Some(offer) => Event::Done(
                    installed::undo_last(&home, &offer).map(|()| {
                        format!(
                            "{} · {} ({})",
                            tr("Undo last update"),
                            tr("Done"),
                            offer.count()
                        )
                    }),
                    false,
                ),
                None => Event::BackupLimit(installed::set_undo_limit(&home, limit).map(|()| limit)),
            };
            let _ = tx.send(event);
        });
    }

    pub(super) fn mods_update_all(&mut self) {
        self.mods_update(None);
    }

    fn mods_update(&mut self, only: Option<(SourceId, String)>) {
        if self.mods.busy.is_some() || self.mods.updates.is_empty() {
            return;
        }
        let mut selected = self.mods.updates.clone();
        selected.retain(|key, _| only.as_ref().is_none_or(|want| want == key));
        if selected.is_empty() {
            return;
        }
        self.mods.message = None;
        self.mods.busy = Some(("all".into(), tr("Updating").into(), 0.));
        let tx = self.mods.tx.clone();
        let home = self.mods.home();
        self.mods.busy_home = Some(home.clone());
        let entries = self.mods.inventory.entries.clone();
        let java = self.mods.java.clone();
        std::thread::spawn(move || {
            let progress = |line: &str, f| {
                let _ = tx.send(Event::Progress(line.into(), f));
            };
            let result =
                installed::updates::apply(&home, &entries, java.as_ref(), &selected, &progress)
                    .map(|done| update_summary(&done))
                    .map_err(|error| trf("the update failed: {error}", &[("error", &error)]));
            let _ = tx.send(Event::Done(result, false));
        });
    }

    /// Installs (or updates) a project on a thread: a pack into its folder, a modpack into
    /// Modpacks. An update button passes no project and uses its cached offer.
    pub(super) fn mods_install(&mut self, source: SourceId, id: String, known: Option<Project>) {
        if self.mods.busy.is_some() {
            return;
        }
        // The first native mod: the trust notice, before anything is installed.
        let first_native = source == SourceId::Horizon
            && !self.settings.native_mods_noticed
            && horizon::is_native_mod(&id);
        if first_native {
            self.mods.native_notice = Some((source, id, known));
            self.content_scroll
                .handle
                .set_offset(gpui::point(px(0.), px(0.)));
            return;
        }
        self.mods.native_notice = None;
        if known.is_none() || self.mods.updates.contains_key(&(source, id.clone())) {
            self.mods_update(Some((source, id)));
            return;
        }
        self.mods.message = None;
        self.mods.busy = Some((id.clone(), format!("Asking {}…", source.label()), 0.));
        self.mods.updates.remove(&(source, id.clone()));
        let everything = self.mods.everything || self.mods.browse.filters.other_version();
        // A modpack is ported for the selected version as soon as it is imported.
        let resources = self
            .selected()
            .filter(|tag| backend::is_prepared(tag))
            .map(|tag| backend::resources(tag));
        let tx = self.mods.tx.clone();
        let home = self.mods.home();
        self.mods.busy_home = Some(home.clone());
        let java = self.mods.java.clone();
        let instance = self
            .selected_instance()
            .map_or_else(|| "Horizon".to_string(), |i| i.name.clone());
        let world = self.mods.world.clone().and_then(|path| {
            let (_, name) = self.mods.worlds.iter().find(|(p, _)| *p == path)?;
            Some((path, name.clone()))
        });
        std::thread::spawn(move || {
            let last = std::cell::Cell::new(-1);
            let progress = |line: &str, f: f32| {
                let pct = (f * 100.) as i32;
                if last.replace(pct) != pct {
                    let _ = tx.send(Event::Progress(line.to_string(), f));
                }
            };
            let mut modpack = false;
            let result = browser::source(source)
                .ok_or_else(|| format!("{} isn't set up.", source.label()))
                .and_then(|source| {
                    let p = match known {
                        Some(p) => p,
                        None => source.project(&id)?,
                    };
                    if let Some(target) = java.as_ref().filter(|t| t.takes(p.kind)) {
                        let done = java_instance::install(&*source, target, &p, &home, &progress)?;
                        let names: Vec<String> = done
                            .iter()
                            .map(|e| format!("{} {}", e.title, e.number))
                            .collect();
                        return Ok(format!(
                            "Installed {}, checksums checked.",
                            names.join(", ")
                        ));
                    }
                    if p.kind == PackKind::DataPack {
                        let (world, name) =
                            world.ok_or("Pick the world the data pack goes into first.")?;
                        let done =
                            installed::install_datapack(&*source, &p, everything, &world, &|f| {
                                progress(&p.title, f)
                            })?;
                        return Ok(format!(
                            "Put {} {} in {name}'s data packs, checksum checked: the game turns \
                             it on when the world opens. {}",
                            p.title,
                            done.number,
                            done.coverage.summary()
                        ));
                    }
                    modpack = p.kind == PackKind::Modpack;
                    if modpack && p.source == SourceId::Horizon {
                        let pack = horizon::pack::install(&p.id, &progress)?;
                        if let Some(url) = &p.icon {
                            horizon_launcher::instances::adopt_icon(
                                &horizon::pack::home(&pack.work),
                                url,
                            );
                        }
                        return Ok(format!(
                            "Installed {} {} as its own profile with {}, each checked. Play it \
                             from the list above.",
                            pack.name,
                            pack.version,
                            pack.mods.join(", ")
                        ));
                    }
                    if modpack {
                        let folder = modpacks::ports_dir().join("downloads");
                        let file = installed::fetch_modpack(&*source, &p, &folder, &|f| {
                            progress(&p.title, f)
                        })?;
                        let log = |line: String| progress(&line, 1.);
                        let pack = modpacks::import_and_port(&file, resources.as_deref(), &log)?;
                        if let Some(url) = &p.icon {
                            horizon_launcher::instances::adopt_icon(
                                &modpacks::profile_home(&pack.work),
                                url,
                            );
                        }
                        return Ok(format!(
                            "{} Play it from the list above.",
                            modpacks::outcome(&pack)
                        ));
                    }
                    let done = installed::install(&*source, &p, everything, &home, &progress)?;
                    let names: Vec<String> = done
                        .iter()
                        .map(|e| format!("{} {}", e.title, e.number))
                        .collect();
                    if done.iter().any(|e| native_status::is_native_file(&e.file)) {
                        return Ok(format!(
                            "Installed {} into {instance}. Build to play with it.",
                            names.join(", ")
                        ));
                    }
                    if p.source == SourceId::Horizon && p.kind == PackKind::Mod {
                        return Ok(format!(
                            "Installed {} into horizon-mods and turned it on, checksum checked \
                             (Options > Mods in the game).",
                            names.join(", ")
                        ));
                    }
                    if p.kind == PackKind::Mod {
                        let skipped = done.last().map_or(0, |e| e.skipped.len());
                        return Ok(format!(
                            "Ported {} into horizon-mods and turned on (Options > Mods in the \
                             game).{}",
                            names.join(", "),
                            if skipped > 0 {
                                " What didn't port is listed under Installed."
                            } else {
                                ""
                            }
                        ));
                    }
                    Ok(format!(
                        "Installed {}, checksums checked. Turn it on in the game: Options > \
                         Resource Packs.",
                        names.join(", ")
                    ))
                });
            let _ = tx.send(Event::Done(result, modpack));
        });
    }

    pub(super) fn mods_field(&mut self, cx: &mut Context<Self>) -> Stateful<Div> {
        let t = self.theme;
        let m = &self.mods;
        let focused = m.focused;
        let placeholder = if t.glass {
            self.mods_placeholder()
        } else {
            tr("Search, then Enter").into()
        };
        let field = div()
            .id("mods-search")
            .track_focus(&m.focus)
            .flex()
            .items_center()
            .gap(px(10.))
            .w(px(320.))
            .h(px(theme::FIELD + 4.))
            .px(px(12.))
            .overflow_hidden()
            .border_2()
            .border_color(if focused { t.accent } else { t.outline })
            .bg(t.well)
            .text_size(px(theme::UI.px))
            .cursor_text()
            .child(if t.glass {
                crate::glass_ui::icon("search-01", 17., crate::glass_ui::white(0.55))
                    .into_any_element()
            } else {
                blocks::icon("search", 18., t.muted).into_any_element()
            })
            .child(line_edit::content_with(
                &m.text,
                &t,
                focused,
                false,
                false,
                placeholder,
            ))
            .on_click(cx.listener(|this, _: &ClickEvent, window, cx| {
                window.focus(&this.mods.focus, cx);
                cx.notify();
            }))
            .on_key_down(cx.listener(|this, ev: &KeyDownEvent, window, cx| {
                match line_edit::handle(&mut this.mods.text, ev, cx) {
                    Key::Enter => this.mods_search(0),
                    Key::Escape => window.blur(cx),
                    Key::Pass => return,
                    _ => {}
                }
                cx.stop_propagation();
                cx.notify();
            }));
        // The glass look's: `rounded-[12px] h-11 bg-white/[0.07] px-3.5`, a 17 px search icon.
        let field = if t.glass {
            field
                .w_full()
                .h(px(44.))
                .px(px(14.))
                .border_0()
                .rounded(px(12.))
                .bg(crate::glass_ui::white(if focused { 0.11 } else { 0.07 }))
                .font_family(horizon_theme::glass::FONT)
                .text_size(px(14.))
        } else {
            field
        };
        line_edit::mouse(field, cx, |this| &mut this.mods.text)
    }

    /// Reads what the browser installed in the selected instance (once per instance) and looks
    /// for updates: the Mods page and Home's Mods tab (`instance_mods.rs`) show it. Packs and mods
    /// go into the selected instance: picking another reads its list.
    pub(super) fn mods_load(&mut self) {
        let home = self.selected_instance().map(|i| i.home.clone());
        let java = self
            .selected_instance()
            .and_then(|i| i.java.as_ref())
            .map(|j| j.target());
        // Another version or loader: other results, on the page's next draw.
        if java != self.mods.java {
            self.mods.loaded = false;
            self.mods.asked = false;
        }
        self.mods.java = java;
        if !self.mods.loaded || self.mods.home != home {
            self.mods.home = home;
            self.mods.message = None;
            self.mods_check_updates();
            if !self.mods.awaiting_recovery() {
                self.mods.read_worlds();
                self.mods_taken_down();
            } else {
                self.mods.worlds.clear();
                self.mods.world = None;
            }
            self.mods.loaded = true;
        }
    }

    /// Opens a kind's tab: its first source, its own filters, a new search.
    pub(super) fn mods_set_kind(&mut self, kind: PackKind) {
        if self.mods.kind != kind {
            self.mods.kind = kind;
            self.mods.source = source_for(kind);
            // A data pack goes into a world: one may have been made since.
            if kind == PackKind::DataPack {
                self.mods.read_worlds();
            }
            // Categories and loaders differ by kind.
            self.mods.browse.filters = Default::default();
            self.mods.browse.open = None;
            self.mods.picked = None;
            self.mods_search(0);
        }
    }

    /// Remove, then Remove for good: an installed project leaves the instance on the second
    /// click.
    pub(super) fn mods_remove_click(&mut self, id: String) {
        if self.mods.confirm_remove.as_ref() == Some(&id) {
            let _ = self.mods_remove(&id);
        } else {
            self.mods.confirm_remove = Some(id);
        }
    }

    /// The project `id` leaves the selected instance now; what happened, for the page's notice.
    pub(super) fn mods_remove(&mut self, id: &str) -> Result<String, String> {
        let home = self.mods.home();
        let removed = match self.mods.java {
            Some(_) => java_instance::remove(&home, id),
            None => installed::remove(&home, id),
        }
        .map(|e| trf("Removed {name}.", &[("name", &e.title)]));
        if let Ok(said) = &removed {
            crate::glass_toast::say(said.clone());
        }
        self.mods.message = Some(removed.clone());
        self.mods_check_updates();
        removed
    }

    /// The palette's search (`glass_palette`): up to four of Horizon's registry mods for `text`,
    /// answered as [`Event::Palette`]. None for a Java instance, which takes Modrinth's files.
    pub(super) fn palette_mods(&mut self, text: &str, search: u64) {
        self.mods_load();
        if self.mods.java.is_some() {
            return;
        }
        let tx = self.mods.tx.clone();
        let query = Query {
            limit: 4,
            ..Query::new(text, PackKind::Mod)
        };
        std::thread::spawn(move || {
            let found = browser::source(SourceId::Horizon)
                .ok_or_else(|| "not set up".to_string())
                .and_then(|s| s.search(&query))
                .unwrap_or_default();
            let _ = tx.send(Event::Palette(search, found));
        });
    }

    /// Whether the selected instance has `p` (the palette's Install or Remove).
    pub(super) fn mods_has(&self, p: &Project) -> bool {
        self.mods.entry(p).is_some()
    }

    pub(super) fn mods_page(&mut self, cx: &mut Context<Self>) -> Div {
        let t = self.theme;
        self.mods_load();
        if !self.mods.asked {
            self.mods.asked = true;
            self.mods_search(0);
        }
        if t.glass {
            return self.glass_mods_page(cx);
        }
        let header = page_header(
            "Mods",
            "Mods and shader packs made for Horizon from its own reviewed registry, and \
             resource packs from Modrinth. Each file is checked against its source's checksum \
             before it reaches your game folder.",
            &t,
        );
        let this = cx.entity().downgrade();
        let open = self.mods.kind;
        let kinds = blocks::tabs("mods-kind", &KINDS, open, &t, {
            let this = this.clone();
            move |kind, _, cx| {
                let _ = this.update(cx, |this, cx| {
                    this.mods_set_kind(kind);
                    cx.notify();
                });
            }
        });
        let everything = self.mods.everything;
        let toggle = div()
            .id("mods-everything")
            .flex()
            .items_center()
            .gap(px(8.))
            .cursor_pointer()
            .child(switch("mods-everything-switch", everything, &t))
            .child(
                text(theme::LABEL)
                    .text_color(t.ink_soft)
                    .child(tr("Show everything")),
            )
            .on_click(cx.listener(|this, _: &ClickEvent, _, cx| {
                this.mods.everything = !this.mods.everything;
                this.mods_search(0);
                cx.notify();
            }));
        // The kinds both sources serve pick theirs: CurseForge is coming soon there, shown,
        // inert, never searched (like the Microsoft account's "Coming soon").
        // A Java instance's files come from Modrinth, for its version.
        let java = self.mods.java_for(self.mods.kind).is_some();
        let source_note = (switches(self.mods.kind) && !java)
            .then(|| div().flex().child(self.mods_source_switch(cx)));
        // The registry lists only what was made for Horizon: no "everything", no Modrinth filters,
        // only its sort.
        let registry = self.mods.source == SourceId::Horizon && !java;
        let filters = (!registry).then(|| self.mods_filters(cx));
        // The registry's sort sits below the GitHub row, above the list it orders.
        let registry_sort = registry.then(|| self.mods_sort_bar(cx));
        let controls = div()
            .flex()
            .flex_col()
            .gap(px(12.))
            .child(
                div()
                    .flex()
                    .flex_wrap()
                    .items_center()
                    .gap(px(12.))
                    .child(self.mods_field(cx))
                    .when(!registry && !java, |d| d.child(toggle)),
            )
            .children(source_note)
            .children(filters)
            .children(self.mods_target_line(cx));
        // The kinds are inventory tabs on the panel that holds the open one.
        let body = blocks::panel(&t).flex().flex_col().gap(px(24.)).p(px(20.));
        let page = |body: Div| {
            div()
                .flex()
                .flex_col()
                .gap(px(32.))
                .child(header)
                .child(div().flex().flex_col().child(kinds).child(body))
        };
        let body = body.children(self.native_notice(cx));
        if let Some(project) = self.mods_project_page(cx) {
            return page(body.children(self.mods_busy_plate(cx)).child(project));
        }
        let mut body = body.children(self.mods_busy_plate(cx));
        if self.mods.kind == PackKind::Modpack {
            body = body
                .child(self.imported_packs(cx))
                .child(div().h(px(2.)).bg(t.rule))
                .child(section_title("Browse modpacks", "search", &t));
        }
        body = body.child(controls);
        // Native mods from a GitHub link: Horizon instances, on the Mods tab.
        if self.mods.kind == PackKind::Mod && self.mods.java.is_none() {
            body = body.child(self.github_panel(cx));
        }
        body = body.children(registry_sort);
        if let Some(list) = self.mods_installed_list(cx) {
            body = body.child(list);
        }
        page(body.child(self.mods_results(cx)))
    }

    /// Which instance installs go into, even when it is the only one: native mods build into it.
    /// A modpack becomes an instance of its own.
    fn mods_target_line(&self, cx: &mut Context<Self>) -> Option<Div> {
        let instance = self.selected_instance()?;
        if self.mods.kind == PackKind::DataPack {
            return Some(self.mods_world_picker(&instance.name.clone(), cx));
        }
        if self.mods.kind == PackKind::Modpack {
            return None;
        }
        let name = [("instance", instance.name.as_str())];
        Some(text(theme::CAPTION).text_color(self.theme.muted).child(
            if self.instances.list.len() < 2 {
                trf("Installs into {instance}.", &name)
            } else {
                trf(
                    "Installs into {instance}: pick another instance on the left.",
                    &name,
                )
            },
        ))
    }

    /// The world data packs go into: one of the instance's, picked here.
    fn mods_world_picker(&self, instance: &str, cx: &mut Context<Self>) -> Div {
        let t = self.theme;
        let caption = |s: String| text(theme::CAPTION).text_color(t.muted).child(s);
        if self.mods.worlds.is_empty() {
            return div().child(caption(trf(
                "A data pack goes into a world, and {instance} has none yet: create one in the game, then come back.",
                &[("instance", instance)],
            )));
        }
        let mut chips = div().flex().flex_wrap().items_center().gap(px(6.));
        for (i, (path, name)) in self.mods.worlds.iter().enumerate() {
            let on = self.mods.world.as_ref() == Some(path);
            let path = path.clone();
            chips = chips.child(
                button(
                    SharedString::from(format!("mods-world-{i}")),
                    name.clone(),
                    if on { Kind::Secondary } else { Kind::Ghost },
                    &t,
                )
                .when(on, |b| b.border_color(t.accent))
                .on_click(cx.listener(move |this, _: &ClickEvent, _, cx| {
                    this.mods.world = Some(path.clone());
                    cx.notify();
                })),
            );
        }
        div()
            .flex()
            .flex_col()
            .gap(px(8.))
            .child(caption(trf(
                "Installs into a world of {instance}; the game turns the pack on when the world opens.",
                &[("instance", instance)],
            )))
            .child(chips)
    }

    /// The install under way and the last install's answer.
    /// The one-time notice before the first native mod is installed: native mods aren't
    /// sandboxed, and what the build takes. Its button installs the mod.
    fn native_notice(&self, cx: &mut Context<Self>) -> Option<Div> {
        self.mods.native_notice.as_ref()?;
        let t = self.theme;
        Some(
            plate(&t)
                .flex()
                .flex_col()
                .gap(px(10.))
                .p(px(16.))
                .text_size(px(theme::UI.px))
                .text_color(t.ink)
                .child(tr(native_status::NOTICE).to_string())
                .child(
                    div()
                        .flex()
                        .gap(px(8.))
                        .child(
                            button("native-notice-install", "Install", Kind::Primary, &t).on_click(
                                cx.listener(|this, _: &ClickEvent, _, cx| {
                                    this.settings.native_mods_noticed = true;
                                    this.save_settings();
                                    if let Some((source, id, known)) =
                                        this.mods.native_notice.take()
                                    {
                                        this.mods_install(source, id, known);
                                    }
                                    cx.notify();
                                }),
                            ),
                        )
                        .child(
                            button("native-notice-cancel", "Cancel", Kind::Secondary, &t).on_click(
                                cx.listener(|this, _: &ClickEvent, _, cx| {
                                    this.mods.native_notice = None;
                                    cx.notify();
                                }),
                            ),
                        ),
                ),
        )
    }

    pub(super) fn mods_busy_plate(&self, cx: &mut Context<Self>) -> Vec<Div> {
        let t = self.theme;
        let mut out = Vec::new();
        if let Some((what, line, f)) = self.mods.busy.as_ref().filter(|(what, _, _)| {
            what != "@backup-limit" && self.mods.busy_home.as_ref() == Some(&self.mods.home())
        }) {
            let caption = match what.as_str() {
                "@undo" => tr("Undo last update"),
                "all" => tr("Updating"),
                _ => tr("Installing"),
            };
            out.push(
                plate(&t)
                    .flex()
                    .flex_col()
                    .gap(px(8.))
                    .p(px(16.))
                    .child(caps(caption).text_color(t.accent))
                    .child(
                        text(theme::CAPTION)
                            .font_family(theme::MONO)
                            .text_color(t.ink_soft)
                            .truncate()
                            .child(format!("{line}  {:.0}%", f * 100.)),
                    ),
            );
        }
        let check = self.mods.inventory.check;
        let undo = self
            .mods
            .inventory
            .undo
            .as_ref()
            .filter(|_| self.mods.busy.is_none());
        let status = self
            .mods
            .message
            .as_ref()
            .and_then(|r| r.as_ref().ok())
            .cloned()
            .or_else(|| undo.map(|offer| format!("{} ({})", tr("Updated"), offer.count())));
        if let Some(status) = status {
            out.push(
                plate(&t)
                    .p(px(16.))
                    .flex()
                    .items_center()
                    .gap(px(12.))
                    .text_size(px(theme::UI.px))
                    .text_color(t.ink)
                    .child(div().flex_1().min_w_0().child(status))
                    .children(undo.map(|_| {
                        button("mods-undo", tr("Undo last update"), Kind::Secondary, &t).on_click(
                            cx.listener(move |this, _: &ClickEvent, _, cx| {
                                this.mods_backup(check, true);
                                cx.notify();
                            }),
                        )
                    })),
            );
        }
        if let Some(Err(e)) = &self.mods.message {
            // Recovery failures leave no installed list. Keep the action with
            // the error, including in Home's Mods tab and the glass theme.
            let mut error = notice(e.clone(), &t);
            if self.mods.updates.is_empty() && self.mods.busy.is_none() {
                error = error.child(
                    button("mods-check-again", tr("Check again"), Kind::Secondary, &t).on_click(
                        cx.listener(|this, _: &ClickEvent, _, cx| {
                            this.mods.loaded = false;
                            this.mods_load();
                            cx.notify();
                        }),
                    ),
                );
            }
            out.push(error);
        }
        out
    }

    /// Re-read local/GitHub files when the folder changes, not on every frame.
    fn native_files(&self) -> Vec<native_status::Installed> {
        let home = self.mods.home();
        let key = native_status::fingerprint(&home, None);
        let mut memo = self.mods.native_files.borrow_mut();
        if memo.as_ref().is_none_or(|(k, _)| *k != key) {
            *memo = Some((key, native_status::untracked(&home)));
            self.mods.installed_list.reset();
        }
        memo.as_ref().unwrap().1.clone()
    }

    fn mods_installed_list(&mut self, cx: &mut Context<Self>) -> Option<Div> {
        let t = self.theme;
        let kind = self.mods.kind;
        // Each project's own icon (Modrinth's, asked for once), at the row's size.
        let ids = self
            .mods
            .inventory
            .entries
            .iter()
            .filter(|e| e.kind == kind && e.source == SourceId::Modrinth)
            .map(|e| e.project.clone())
            .collect();
        self.ask_project_icons(ids, cx);
        let icons: Vec<Option<PathBuf>> = self
            .mods
            .inventory
            .entries
            .clone()
            .iter()
            .filter(|e| e.kind == kind)
            .map(|e| self.project_icon(e))
            .collect();
        let entries: Vec<&installed::Entry> = self
            .mods
            .inventory
            .entries
            .iter()
            .filter(|e| e.kind == kind)
            .collect();
        let native_entries = if kind == PackKind::Mod && self.mods.java.is_none() {
            self.native_files()
        } else {
            Vec::new()
        };
        if entries.is_empty() && native_entries.is_empty() {
            return None;
        }
        let busy = self.mods.busy.is_some();
        let native = !native_entries.is_empty()
            || self.mods.java.is_none()
                && entries
                    .iter()
                    .any(|e| native_status::is_native_file(&e.file));
        let instance = self.selected_instance().map(|i| i.name.clone());
        let row = |i: usize| {
            if i >= entries.len() {
                return self.native_mod_row(&native_entries[i - entries.len()], busy, cx);
            }
            let e = entries[i];
            let key = (e.source, e.project.clone());
            let is_native = self.mods.java.is_none() && native_status::is_native_file(&e.file);
            let mut right = div().flex().items_center().gap(px(8.));
            if let Some(update) = self.mods.updates.get(&key) {
                let mut update = button(
                    SharedString::from(format!("mods-update-{}", e.project)),
                    trf("Update to {version}", &[("version", &update.number)]),
                    Kind::Secondary,
                    &t,
                );
                if busy {
                    update = disabled(update);
                } else {
                    let (source, id) = key.clone();
                    update = update.on_click(cx.listener(move |this, _: &ClickEvent, _, cx| {
                        this.mods_install(source, id.clone(), None);
                        cx.notify();
                    }));
                }
                right = right.child(update);
            }
            let confirming = self.mods.confirm_remove.as_deref() == Some(e.project.as_str());
            let id = e.project.clone();
            let remove = button(
                SharedString::from(format!("mods-remove-{}", e.project)),
                if confirming {
                    "Remove for good"
                } else {
                    "Remove"
                },
                if confirming {
                    Kind::Secondary
                } else {
                    Kind::Ghost
                },
                &t,
            )
            .when(confirming, |b| b.text_color(t.danger))
            .on_click(cx.listener(move |this, _: &ClickEvent, _, cx| {
                this.mods_remove_click(id.clone());
                cx.notify();
            }));
            let on = match &self.mods.java {
                _ if e.kind != PackKind::Mod => None,
                Some(_) => Some(java_instance::is_on(&self.mods.home(), e)),
                None if e.source == SourceId::Horizon => Some(
                    horizon::mod_id(e).is_some_and(|id| java::is_enabled(&self.mods.home(), id)),
                ),
                None => None,
            };
            if let Some(on) = on {
                let entry = e.clone();
                right = right.child(
                    div()
                        .id(SharedString::from(format!("mods-switch-{}", e.project)))
                        .flex()
                        .items_center()
                        .gap(px(8.))
                        .cursor_pointer()
                        // Its id sits under the row's own, so one name serves every row.
                        .child(switch("mods-switch-knob", on, &t))
                        .child(text(theme::LABEL).text_color(t.ink_soft).child(if on {
                            tr("On")
                        } else {
                            tr("Off")
                        }))
                        .on_click(cx.listener(move |this, _: &ClickEvent, _, cx| {
                            this.mods_switch(&entry);
                            cx.notify();
                        })),
                );
            }
            if is_native {
                let folder = self.mods.home().join(native_mods::INSTALLED);
                right = right.child(
                    button(
                        SharedString::from(format!("mods-folder-{}", e.project)),
                        "Open folder",
                        Kind::Ghost,
                        &t,
                    )
                    .on_click(move |_, _, cx| {
                        let _ = std::fs::create_dir_all(&folder);
                        crate::glass_toast::open(cx, &folder);
                    }),
                );
            }
            right = right.child(remove);
            let detail = div()
                .flex()
                .flex_col()
                .child(format!(
                    "{}{} · {}{} · {}",
                    e.verdict
                        .as_ref()
                        .map(|v| format!("{} · ", tr(v)))
                        .unwrap_or_default(),
                    e.number,
                    trf("from {source}", &[("source", e.source.label())]),
                    if e.dependency {
                        format!(", {}", tr("needed by another pack"))
                    } else {
                        String::new()
                    },
                    e.file
                ))
                .children(instance.as_ref().filter(|_| is_native).map(|name| {
                    div()
                        .text_color(t.ink)
                        .child(trf("Installed in {instance}", &[("instance", name)]))
                }))
                .children(e.skipped.iter().map(|s| {
                    div()
                        .text_color(t.ink_soft)
                        .child(trf("Not ported: {item}", &[("item", s)]))
                }))
                .child(div().font_family(theme::MONO).child(trf(
                    "checked: {checksum}",
                    &[("checksum", &short_sum(&e.checksum))],
                )));
            slot_row(
                Some(blocks::slot(
                    icons[i].clone().map(gpui::ImageSource::from),
                    &e.title,
                    40.,
                    &t,
                )),
                e.title.clone(),
                Some(detail.into_any_element()),
                Some(right.into_any_element()),
                &t,
            )
        };
        // Every kind's updates at once, whichever tab is open.
        let update_all = (!self.mods.updates.is_empty()).then(|| {
            let b = button(
                "mods-update-all",
                trf(
                    "Update all ({count})",
                    &[("count", &self.mods.updates.len().to_string())],
                ),
                Kind::Secondary,
                &t,
            );
            if busy {
                disabled(b)
            } else {
                b.on_click(cx.listener(|this, _: &ClickEvent, _, cx| {
                    this.mods_update_all();
                    cx.notify();
                }))
            }
        });
        let check = self.mods.inventory.check;
        let limit = self.mods.inventory.backup_limit;
        let size = if limit == 0 {
            DEFAULT_BACKUP_MIB
        } else {
            limit
        };
        let backup = div()
            .id("mods-backup")
            .flex()
            .items_center()
            .gap(px(8.))
            .min_w_0()
            .child(switch("mods-backup-switch", limit != 0, &t))
            .child(
                div()
                    .flex()
                    .flex_col()
                    .min_w_0()
                    .child(
                        text(theme::LABEL)
                            .text_color(t.ink)
                            .child(format!("{} ({size} MiB)", tr("Back up automatically"))),
                    )
                    .child(
                        text(theme::CAPTION)
                            .text_color(t.ink_soft)
                            .child(tr("Independent data mods and resource packs only")),
                    ),
            )
            .when(!busy, |d| {
                d.cursor_pointer()
                    .on_click(cx.listener(move |this, _: &ClickEvent, _, cx| {
                        this.mods_backup(check, false);
                        cx.notify();
                    }))
            });
        let list = self.mods.installed_list.column(
            &self.content_scroll.handle,
            entries.len() + native_entries.len(),
            8.,
            |index| {
                entries
                    .get(index)
                    .is_some_and(|e| self.mods.confirm_remove.as_ref() == Some(&e.project))
            },
            row,
        );
        Some(
            div()
                .flex()
                .flex_col()
                .gap(px(12.))
                .child(
                    div()
                        .flex()
                        .items_center()
                        .gap(px(16.))
                        .child(caps(tr("Installed")).text_color(t.muted))
                        .child(backup)
                        .child(div().flex_1())
                        .children(update_all),
                )
                .children(native.then(|| self.native_build(cx)).flatten())
                .child(list),
        )
    }

    /// The selected instance's native build (docs/native-mods.md): which build it plays, the
    /// Horizon it was built on, and whether it holds the native mods turned on (Up to date,
    /// Needs rebuild, Not built), with Build, and Update when a newer Horizon is installed. Both
    /// open the trust warning first (`native_warning`). A build under way, or its error, shows
    /// only on the instance it is for.
    pub(super) fn native_build(&self, cx: &mut Context<Self>) -> Option<Div> {
        use native_status::State;
        let t = self.theme;
        let instance = self.selected_instance()?;
        let version = self.version_of(instance).cloned();
        let home = self.mods.home();
        let key = native_status::fingerprint(&home, version.as_deref());
        let build = version.as_deref().and_then(|v| self.native_build_of(v));
        let mut memo = self.mods.native_state.borrow_mut();
        let (state, pinned) = match memo.as_ref() {
            Some((k, state, pinned)) if *k == key => (*state, pinned.clone()),
            _ => {
                let built = version.as_deref().and_then(native_status::built);
                let state = native_status::state(&native_status::enabled(&home), built.as_deref());
                let pinned = match &build {
                    Some(b) if b.pinned_unknown => native_status::pinning(&home, &b.horizon),
                    _ => Vec::new(),
                };
                *memo = Some((key, state, pinned.clone()));
                (state, pinned)
            }
        };
        let pinned = match &build {
            Some(b) if !b.pinned_by.is_empty() => b.pinned_by.clone(),
            _ => pinned,
        };
        // Rebuilding on a newer Horizon, or on the build's own one when mods pinned another
        // commit, builds every mod on that Horizon's commit (`on_base`).
        let update = build
            .as_ref()
            .filter(|_| state != State::NoMods)
            .and_then(|b| {
                native_mods::newer_than(&b.base, &self.installed).or_else(|| {
                    (!pinned.is_empty() && self.installed.contains(&b.base)).then(|| b.base.clone())
                })
            });
        let mine = self.native_for.as_deref() == Some(instance.id.as_str());
        let step = self.native_step.as_ref().filter(|_| mine);
        let error = self.native_error.as_ref().filter(|_| mine);
        let name = [("instance", instance.name.as_str())];
        let line = |s: String| div().child(s);
        let (status, badge) = match (step, error, state) {
            (Some(step), _, _) => (
                line(format!(
                    "{step} - {}",
                    native_mods::duration_label(
                        self.native_started.map_or(0, |(s, _)| s.elapsed().as_secs())
                    )
                ))
                .text_color(t.accent),
                Some((tr("Building"), t.accent)),
            ),
            (None, Some(e), _) => (line(e.clone()).text_color(t.danger), None),
            (None, None, State::NoMods) => (line(tr("No native mod is turned on.").into()), None),
            (None, None, State::NotBuilt) => (
                line(trf(
                    "{instance} doesn't play its native mods yet: build the game with them.",
                    &name,
                )),
                Some((tr("Not built"), t.warn)),
            ),
            (None, None, State::Outdated) => (
                line(trf(
                    "The native mods turned on changed since {instance} was built: build again to play them.",
                    &name,
                )),
                Some((tr("Needs rebuild"), t.warn)),
            ),
            (None, None, State::UpToDate) => (
                line(trf("Up to date: {instance} plays these mods.", &name)),
                Some((tr("Up to date"), t.success)),
            ),
        };
        let mut detail = div().flex().flex_col().gap(px(4.)).child(status);
        if let Some(done) = self.native_done.as_ref().filter(|_| mine && step.is_none()) {
            detail = detail.child(div().text_color(t.muted).child(done.clone()));
        }
        if let (Some(tag), Some(build)) = (&version, &build) {
            let said = match pinned.is_empty() {
                true => trf(
                    "Plays {build}, built on Horizon {version}.",
                    &[("build", tag), ("version", &build.horizon())],
                ),
                false => trf(
                    "Plays {build}, built on Horizon {commit}, the commit pinned by {mods}, not on {version}.",
                    &[
                        ("build", tag),
                        ("commit", &build.horizon[..build.horizon.len().min(7)]),
                        ("mods", &pinned.join(", ")),
                        ("version", &build.horizon()),
                    ],
                ),
            };
            detail = detail.child(div().text_color(t.muted).child(said));
        }
        if self.native_step.is_some() && !mine {
            let other = self
                .native_for
                .as_deref()
                .and_then(|id| self.instances.list.iter().find(|i| i.id == id));
            detail = detail.child(div().text_color(t.muted).child(trf(
                "{instance} is building: one build at a time.",
                &[("instance", other.map_or("", |i| i.name.as_str()))],
            )));
        }
        let mismatch = self
            .native_step
            .is_none()
            .then_some(self.native_mismatch.as_ref())
            .flatten();
        let idle =
            self.native_step.is_none() && self.native_confirm.is_none() && mismatch.is_none();
        let can_build =
            idle && (error.is_some() || matches!(state, State::NotBuilt | State::Outdated));
        let mut right = div()
            .flex()
            .items_center()
            .gap(px(8.))
            .children(badge.map(|(label, color)| blocks::badge(label.to_string(), color, &t)));
        if let Some(newer) = update.filter(|_| idle) {
            right = right.child(
                button(
                    "native-update",
                    trf(
                        "Rebuild on Horizon {version}",
                        &[("version", &native_status::horizon_label(&newer))],
                    ),
                    Kind::Secondary,
                    &t,
                )
                .on_click(cx.listener(move |this, _: &ClickEvent, _, cx| {
                    this.native_update = Some(newer.clone());
                    this.native_on_base = true;
                    this.native_confirm = Some(this.native_mods_to_build().map(|(_, b)| b));
                    cx.notify();
                })),
            );
        }
        if can_build {
            right = right.child(button("native-build", "Build", Kind::Primary, &t).on_click(
                cx.listener(|this, _: &ClickEvent, _, cx| {
                    this.native_update = None;
                    this.native_on_base = false;
                    this.native_confirm = Some(this.native_mods_to_build().map(|(_, b)| b));
                    cx.notify();
                }),
            ));
        }
        let profile = native_mods::Profile::chosen(&self.settings);
        let picker = segments(
            "native-profile",
            &[
                (native_mods::Profile::Performance, "Performance build"),
                (native_mods::Profile::Dev, "Dev build"),
                (native_mods::Profile::Release, "Release build"),
            ],
            profile,
            &t,
            {
                let this = cx.entity().downgrade();
                move |choice, _, cx| {
                    let _ = this.update(cx, |this, cx| {
                        this.settings.native_profile = Some(choice);
                        this.settings.native_release = false;
                        this.native_done = None;
                        this.save_settings();
                        cx.notify();
                    });
                }
            },
        );
        let said = match profile {
            native_mods::Profile::Performance => tr("The everyday build for playing with mods"),
            native_mods::Profile::Dev => {
                tr("For developing a mod: about 6× faster to rebuild a mod edit, game logic up to about twice as slow")
            }
            native_mods::Profile::Release => {
                tr("Release build: slower to build, slightly faster game")
            }
        };
        detail = detail.child(
            div()
                .flex()
                .items_center()
                .gap(px(8.))
                .child(picker)
                .child(said),
        );
        if let Some(list) = mismatch {
            detail = detail.child(self.native_mismatch_panel(list, cx));
        }
        if let Some(mods) = &self.native_confirm {
            detail = detail.child(self.native_warning(mods, cx));
        }
        Some(index_row(
            0,
            trf("Native build of {instance}", &name),
            Some(detail.into_any_element()),
            Some(right.into_any_element()),
            &t,
        ))
    }

    fn mods_results(&mut self, cx: &mut Context<Self>) -> Div {
        let t = self.theme;
        let m = &self.mods;
        if let Some(e) = &m.error {
            return div().child(notice(e.clone(), &t));
        }
        if m.results.is_empty() {
            let line = if m.searching || !m.searched {
                tr("Searching…")
            } else if let Some(target) = m.java_for(m.kind) {
                return centered(
                    &trf(
                        "Nothing found for {target}.",
                        &[("target", &target.describe(m.kind))],
                    ),
                    &t,
                );
            } else if m.source == SourceId::Horizon {
                tr("Nothing in Horizon's registry matches yet.")
            } else if m.everything {
                tr("Nothing found.")
            } else {
                tr("Nothing found that runs in Horizon. Show everything lists the rest.")
            };
            return centered(line, &t);
        }
        let result_count = m.results.len();
        let rows = m.results_list.clone();
        let scroll = self.content_scroll.handle.clone();
        let row = |i: usize| {
            let project = self.mods.results[i].clone();
            let icon = self.mods_icon(&project, 56.);
            let p = &project;
            let m = &self.mods;
            let busy = m.busy.as_ref().map(|b| b.0.as_str());
            let support = m.support(p);
            let checking = m.checking(p);
            let color = match support {
                Support::Works => t.success,
                Support::Partial(_) => t.warn,
                Support::No(_) => t.muted,
            };
            let mut right = div().flex().items_center().gap(px(8.)).child(blocks::badge(
                support.label(),
                color,
                &t,
            ));
            let page_url = p.page.clone();
            if !page_url.is_empty() {
                right = right.child(
                    button(
                        SharedString::from(format!("mods-page-{}", p.id)),
                        "Page",
                        Kind::Ghost,
                        &t,
                    )
                    .on_click(move |_, _, cx| cx.open_url(&page_url)),
                );
            }
            if busy == Some(p.id.as_str()) {
                right = right.child(caps(tr("Installing")).text_color(t.accent));
            } else if m.entry(p).is_some() {
                right = right.child(caps(tr("Installed")).text_color(t.muted));
            } else if checking {
                right = right.child(caps(tr("Checking")).text_color(t.muted));
            } else if support.installable() {
                let label = if p.kind == PackKind::Modpack {
                    "Import"
                } else {
                    "Install"
                };
                let mut install = button(
                    SharedString::from(format!("mods-install-{}", p.id)),
                    label,
                    Kind::Secondary,
                    &t,
                );
                if busy.is_some() {
                    install = disabled(install);
                } else {
                    let p = p.clone();
                    install = install.on_click(cx.listener(move |this, _: &ClickEvent, _, cx| {
                        this.mods_install(p.source, p.id.clone(), Some(p.clone()));
                        cx.notify();
                    }));
                }
                right = right.child(install);
            }
            let mut by = Vec::new();
            if !p.author.is_empty() {
                by.push(trf("by {author}", &[("author", &p.author)]));
            }
            by.push(trf("{count} downloads", &[("count", &count(p.downloads))]));
            by.push(trf("from {source}", &[("source", p.source.label())]));
            if !p.license.is_empty() {
                by.push(p.license.clone());
            }
            let detail = div()
                .flex()
                .flex_col()
                .child(div().truncate().child(p.summary.clone()))
                .child(by.join(" · "))
                .children(
                    (p.source == SourceId::Horizon)
                        .then(|| stars(&p.id, &t))
                        .flatten(),
                )
                .children(
                    support
                        .reason()
                        .map(|r| div().text_color(t.ink_soft).child(r.to_string())),
                )
                .children(
                    m.about
                        .get(&p.id)
                        .filter(|_| p.source == SourceId::Horizon)
                        .map(|lines| div().text_color(t.ink_soft).child(lines.join(" · "))),
                );
            let open = p.clone();
            let name = div()
                .id(SharedString::from(format!("mods-open-{}", p.id)))
                .flex()
                .items_center()
                .gap(px(12.))
                .cursor_pointer()
                .child(icon)
                .child(div().hover(|s| s.underline()).child(p.title.clone()))
                .on_click(cx.listener(move |this, _: &ClickEvent, _, cx| {
                    this.mods_open(open.clone());
                    cx.notify();
                }));
            index_row(
                i + 1,
                name,
                Some(detail.into_any_element()),
                Some(right.into_any_element()),
                &t,
            )
        };
        let list = rows.column(&scroll, result_count, 8., |_| false, row);
        let mut out = div().flex().flex_col().child(list);
        let m = &self.mods;
        if m.more {
            let mut more = button("mods-more", "More", Kind::Ghost, &t);
            if m.searching {
                more = disabled(more);
            } else {
                let offset = m.results.len();
                more = more.on_click(cx.listener(move |this, _: &ClickEvent, _, cx| {
                    this.mods_search(offset);
                    cx.notify();
                }));
            }
            out = out.child(div().flex().pt(px(16.)).child(more));
        }
        out
    }
}

/// Where a kind's tab searches first: Horizon's registry for mods and shader packs, Modrinth for
/// the rest (data packs are only there).
fn source_for(kind: PackKind) -> SourceId {
    match kind {
        PackKind::Mod | PackKind::Shader => SourceId::Horizon,
        PackKind::ResourcePack | PackKind::Modpack | PackKind::DataPack => SourceId::Modrinth,
    }
}

/// Whether a kind's tab picks its source: mods, modpacks and resource packs are on both Horizon's
/// registry and Modrinth; Horizon's shader packs are on its registry only, data packs on Modrinth
/// only.
pub(super) fn switches(kind: PackKind) -> bool {
    matches!(
        kind,
        PackKind::Mod | PackKind::ResourcePack | PackKind::Modpack
    )
}

impl Launcher {
    /// The source switch: Modrinth or Horizon's registry, CurseForge shown as coming soon and not
    /// clickable, like the Microsoft account's "Coming soon".
    fn mods_source_switch(&self, cx: &mut Context<Self>) -> Stateful<Div> {
        let this = cx.entity().downgrade();
        source_switch(&self.theme, self.mods.source, move |source, _, cx| {
            let _ = this.update(cx, |this, cx| {
                if this.mods.source != source {
                    this.mods.source = source;
                    this.mods.browse.filters = Default::default();
                    this.mods.browse.open = None;
                    this.mods_search(0);
                }
                cx.notify();
            });
        })
    }
}

fn source_switch(
    t: &Theme,
    current: SourceId,
    on_pick: impl Fn(SourceId, &mut Window, &mut App) + Clone + 'static,
) -> Stateful<Div> {
    let soon = div()
        .flex()
        .items_center()
        .h(px(theme::SEGMENT))
        .px(px(14.))
        .pb(px(2.))
        .opacity(theme::DISABLED)
        .child(
            blocks::pixel(14., FontWeight::MEDIUM)
                .text_color(t.muted)
                .child(tr("CurseForge (coming soon)")),
        );
    segments("mods-source", &SOURCES, current, t, on_pick).child(soon)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn updated(title: &str, number: &str) -> installed::Entry {
        serde_json::from_value(serde_json::json!({
            "source": "modrinth", "project": "map", "slug": "map", "title": title,
            "kind": "mod", "version": "v1", "number": number, "file": "mods/map.jar",
            "checksum": "", "page": ""
        }))
        .unwrap()
    }

    #[test]
    fn update_summary_keeps_small_updates_readable() {
        assert_eq!(
            update_summary(&[updated("Map", "1")]),
            format!("{} · Map 1", tr("Updated"))
        );
        assert_eq!(
            update_summary(&[updated("地図", "1"), updated("Sky", "2.0")]),
            format!("{} · 地図 1, Sky 2.0", tr("Updated"))
        );
    }

    #[test]
    fn update_summary_shows_the_exact_batch_size() {
        let entry = updated("Map", "1");
        for n in [4, 60, 1_234] {
            let summary = update_summary(&vec![entry.clone(); n]);
            assert_eq!(summary, format!("{} ({n})", tr("Updated")));
        }
    }

    #[test]
    fn update_summary_limits_untrusted_titles_and_versions() {
        let long = updated(&"a".repeat(48), "1");
        assert_eq!(
            update_summary(&[long.clone(), long]),
            format!("{} (2)", tr("Updated"))
        );
        for text in ["名".repeat(4096), "Map\nMap".into(), "x\u{2028}y".into()] {
            for entry in [updated(&text, "1"), updated("Map", &text)] {
                let summary = update_summary(&[entry]);
                assert_eq!(summary, format!("{} (1)", tr("Updated")));
            }
        }
    }

    #[test]
    fn retry_after_a_busy_recovery_loads_the_released_instance_from_disk() {
        let dir = std::env::temp_dir().join(format!("retry-mods-{}", std::process::id()));
        std::fs::create_dir(&dir).unwrap();
        let guard = installed::lock_instance(&dir).unwrap();
        let mut inventory = Inventory::default();
        let (tx, rx) = channel();
        let pending = dir.join(".mod-browser-update");
        std::fs::create_dir(&pending).unwrap();
        assert!(inventory.begin_check(dir.clone(), &tx).is_empty());
        assert!(inventory.awaiting_recovery);
        let Event::Recovered(check, Err(_)) = rx.recv_timeout(Duration::from_secs(5)).unwrap()
        else {
            panic!("expected a locked updater");
        };
        assert_eq!(check, inventory.check);
        drop(guard);
        // A free lock alone is not enough. The incomplete journal must still
        // block the listing and surface an error on the next attempt.
        assert!(inventory.begin_check(dir.clone(), &tx).is_empty());
        let Event::Recovered(retry, Err(_)) = rx.recv_timeout(Duration::from_secs(5)).unwrap()
        else {
            panic!("expected a malformed journal");
        };
        assert_ne!(check, retry);
        assert_eq!(retry, inventory.check);
        assert!(pending.is_dir());
        std::fs::remove_dir(pending).unwrap();
        let restored = installed::Installed {
            entries: vec![updated("Map", "1")],
        };
        restored.save(&dir).unwrap();
        let checked = inventory.begin_check(dir.clone(), &tx);
        assert_eq!(checked, restored.entries);
        assert!(!inventory.awaiting_recovery);
        assert_ne!(check, inventory.check);
        // A later check must also discard a cached version the CLI removed.
        installed::Installed::default().save(&dir).unwrap();
        assert!(inventory.begin_check(dir.clone(), &tx).is_empty());
        std::fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn backup_opt_in_follows_the_instance_on_reload_without_a_registry() {
        let dir = std::env::temp_dir().join(format!("mod-backups-{}", std::process::id()));
        std::fs::create_dir(&dir).unwrap();
        let (tx, _rx) = channel();
        let mut inventory = Inventory::default();
        let other = dir.join("other");
        inventory.begin_check(dir.clone(), &tx);
        assert_eq!(inventory.backup_limit, 0);
        installed::set_undo_limit(&dir, 72).unwrap();
        inventory.begin_check(dir.clone(), &tx);
        assert_eq!(inventory.backup_limit, 72);
        let check = inventory.check;
        inventory.begin_check(other.clone(), &tx);
        assert_eq!(inventory.backup_limit, 0);
        assert!(!other.exists());
        assert_ne!(inventory.check, check);
        inventory.begin_check(dir.clone(), &tx);
        assert_eq!(inventory.backup_limit, 72);
        installed::set_undo_limit(&dir, 0).unwrap();
        inventory.begin_check(dir.clone(), &tx);
        assert_eq!(inventory.backup_limit, 0);
        std::fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn counts_and_checksums_read_short() {
        assert_eq!(count(999), "999");
        assert_eq!(count(1_500), "1.5k");
        assert_eq!(count(51_404_735), "51.4M");
        let sum = format!("SHA-512:{}", "ab".repeat(64));
        assert_eq!(short_sum(&sum), "SHA-512 abababababab…abababab");
        assert_eq!(short_sum("SHA-1:abcd"), "SHA-1:abcd");
    }
}
