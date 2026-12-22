use std::collections::HashSet;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DockItemKind {
    Pinned,
    Running,
    Separator,
    FileGrid,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RunningApp {
    pub executable: String,
    pub name: String,
    pub front_window: isize,
    pub windows: Vec<isize>,
    pub is_background: bool,
    pub unread_count: u32,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DockItem {
    pub kind: DockItemKind,
    pub path: String,
    pub name: String,
    pub running: bool,
    /// Index into `DockConfig::pinned` when `kind == Pinned`.
    pub pinned_index: Option<usize>,
    /// Resolved executable path for `.lnk` pinned shortcuts.
    pub target: String,
    /// Actual running executable matched to a pinned launcher (e.g. subfolder UI exe).
    pub running_program: String,
    pub front_window: isize,
    pub windows: Vec<isize>,
    pub is_background: bool,
    pub unread_count: u32,
}

impl DockItem {
    pub fn motion_key(&self) -> String {
        match self.kind {
            DockItemKind::Pinned => format!("pin|{}", path_key(&self.path)),
            DockItemKind::Running => format!("run|{}", path_key(&self.path)),
            DockItemKind::Separator => format!("sep|{}", self.name),
            DockItemKind::FileGrid => "filegrid".to_string(),
        }
    }
}

/// Normalizes a local Windows path into a canonical lowercase comparison key.
pub fn path_key(path: &str) -> String {
    let trimmed = path.trim().trim_matches('"');
    if trimmed.is_empty() {
        return String::new();
    }
    let mut normalized = trimmed.replace('/', "\\");
    while normalized.len() > 3 && normalized.ends_with('\\') {
        normalized.pop();
    }
    normalized.to_ascii_lowercase()
}

pub fn normalize_local_path(path: &str) -> Option<String> {
    let trimmed = path.trim().trim_matches('"');
    if trimmed.is_empty() || trimmed.contains('\0') {
        return None;
    }
    let mut normalized = trimmed.replace('/', "\\");
    while normalized.len() > 3 && normalized.ends_with('\\') {
        normalized.pop();
    }
    Some(normalized)
}

pub fn entry_name(path: &str) -> String {
    let trimmed = path.trim_end_matches(['\\', '/']);
    let base = trimmed
        .rsplit(['\\', '/'])
        .next()
        .filter(|s| !s.is_empty())
        .unwrap_or(trimmed);
    let lower = base.to_ascii_lowercase();
    if (lower.ends_with(".lnk") || lower.ends_with(".url") || lower.ends_with(".exe"))
        && base.len() > 4
    {
        base[..base.len() - 4].to_string()
    } else {
        base.to_string()
    }
}

fn folder_key(key: &str) -> &str {
    match key.rfind('\\') {
        Some(pos) => &key[..pos],
        None => "",
    }
}

/// Matches a launcher executable against a running UI process in a dedicated
/// subfolder of its install directory (e.g. Electron / Squirrel apps like
/// Discord, VS Code, QQ, WeChat, Docker Desktop, or `D:\App\App.exe`).
/// Shared OS/user root folders (`C:\Windows`, `C:\Program Files`, `C:\Users\<me>`,
/// drive roots) are excluded to avoid false positives.
pub fn is_install_subfolder(target_key: &str, running_key: &str) -> bool {
    let folder = folder_key(target_key);
    if folder.is_empty() || running_key.len() <= folder.len() + 1 {
        return false;
    }
    if !running_key.starts_with(folder) {
        return false;
    }
    if running_key.as_bytes().get(folder.len()) != Some(&b'\\') {
        return false;
    }
    if folder_key(running_key) == folder {
        return false;
    }
    let slash_count = folder.bytes().filter(|&b| b == b'\\').count();
    if slash_count == 0 {
        return false;
    }
    let mut parts = folder.split('\\');
    let _drive = parts.next();
    let top = parts.next().unwrap_or("");
    if top == "windows" {
        return false;
    }
    if top == "program files" || top == "program files (x86)" || top == "programdata" {
        return slash_count >= 2;
    }
    if top == "users" {
        return slash_count >= 3;
    }
    true
}

/// Also handles launcher/runtime exe living in the same dedicated app directory
/// (depth >= 3, e.g. `c:\program files\app\launcher.exe` vs `c:\program files\app\app.exe`).
fn same_dedicated_install_folder(target_key: &str, running_key: &str) -> bool {
    let tf = folder_key(target_key);
    let rf = folder_key(running_key);
    if tf.is_empty() || tf != rf {
        return false;
    }
    let slash_count = tf.bytes().filter(|&b| b == b'\\').count();
    let mut parts = tf.split('\\');
    let _drive = parts.next();
    let top = parts.next().unwrap_or("");
    if top == "windows" {
        return false;
    }
    if top == "program files" || top == "program files (x86)" {
        slash_count >= 2
    } else {
        slash_count >= 2
    }
}

pub fn exe_filename_key(path: &str) -> String {
    path_key(path)
        .rsplit('\\')
        .next()
        .unwrap_or("")
        .to_string()
}

pub fn is_hidden_running(executable: &str, hidden_running: &[String]) -> bool {
    let full = path_key(executable);
    let fname = exe_filename_key(executable);
    hidden_running.iter().any(|entry| {
        let ek = path_key(entry);
        !ek.is_empty() && (ek == full || ek == fname || exe_filename_key(&ek) == fname)
    })
}

pub fn add_hidden_running(hidden_running: &mut Vec<String>, executable: &str) -> bool {
    let fname = exe_filename_key(executable);
    if fname.is_empty() || is_hidden_running(executable, hidden_running) {
        return false;
    }
    hidden_running.push(fname);
    true
}

fn is_helper_process_key(key: &str) -> bool {
    let fname = key.rsplit('\\').next().unwrap_or("");
    let stem = fname.strip_suffix(".exe").unwrap_or(fname);
    if stem.is_empty() {
        return true;
    }
    let helper_tokens = [
        "crashpad",
        "updater",
        "update",
        "helper",
        "webview",
        "broker",
        "service",
        "daemon",
        "renderer",
        "gpu-process",
        "utility",
        "elevation",
        "installer",
        "uninst",
        "setup",
        "conhost",
        "dllhost",
        "sihost",
        "taskhost",
        "msedgewebview",
    ];
    helper_tokens.iter().any(|tok| stem.contains(tok))
}

/// Builds the full Dock item list:
///   [Left: Pinned Shortcuts]  |  [Right: Non-duplicate Running Apps]  |  [File Grid]
///
/// Key requirement:
/// If an open application matches ANY pinned shortcut on the Left (by exact target path,
/// install subfolder launcher match, or live background process), it shows the white running
/// dot under that Left icon and is STRICTLY EXCLUDED from the Right running overview.
#[cfg(test)]
pub fn build_dock_items(
    pinned: &[String],
    resolved_targets: &[String],
    running: &[RunningApp],
    show_running: bool,
    hidden_running: &[String],
    show_file_grid: bool,
) -> Vec<DockItem> {
    build_dock_items_with_processes(
        pinned,
        resolved_targets,
        running,
        &[],
        show_running,
        hidden_running,
        show_file_grid,
    )
}

pub fn build_dock_items_with_processes(
    pinned: &[String],
    resolved_targets: &[String],
    running: &[RunningApp],
    live_processes: &[String],
    show_running: bool,
    hidden_running: &[String],
    show_file_grid: bool,
) -> Vec<DockItem> {
    let mut items = Vec::with_capacity(pinned.len() + running.len() + 3);
    let mut claimed_running_keys: HashSet<String> = HashSet::new();

    // 1. Left section: Pinned shortcuts (exact target match first)
    for (idx, pin_path) in pinned.iter().enumerate() {
        let target = resolved_targets
            .get(idx)
            .filter(|t| !t.is_empty())
            .cloned()
            .unwrap_or_else(|| pin_path.clone());
        let target_key = path_key(&target);

        let matched = running
            .iter()
            .find(|app| !target_key.is_empty() && path_key(&app.executable) == target_key);

        let (is_running, front_window, windows, running_program, is_bg, unread) = match matched {
            Some(app) => {
                claimed_running_keys.insert(path_key(&app.executable));
                (
                    true,
                    app.front_window,
                    app.windows.clone(),
                    app.executable.clone(),
                    app.is_background,
                    app.unread_count,
                )
            }
            None => (false, 0, Vec::new(), String::new(), false, 0),
        };

        items.push(DockItem {
            kind: DockItemKind::Pinned,
            path: pin_path.clone(),
            name: entry_name(pin_path),
            running: is_running,
            pinned_index: Some(idx),
            target,
            running_program,
            front_window,
            windows,
            is_background: is_bg,
            unread_count: unread,
        });
    }

    // 2. Second pass: match pinned launchers to running UI processes in their install subfolder
    for item in &mut items {
        if item.kind != DockItemKind::Pinned || item.running {
            continue;
        }
        let target_key = path_key(if item.target.is_empty() {
            &item.path
        } else {
            &item.target
        });
        if target_key.is_empty() {
            continue;
        }
        if let Some(app) = running.iter().find(|app| {
            let rk = path_key(&app.executable);
            !rk.is_empty()
                && !claimed_running_keys.contains(&rk)
                && (is_install_subfolder(&target_key, &rk)
                    || same_dedicated_install_folder(&target_key, &rk))
        }) {
            let rk = path_key(&app.executable);
            claimed_running_keys.insert(rk);
            item.running = true;
            item.running_program = app.executable.clone();
            item.front_window = app.front_window;
            item.windows = app.windows.clone();
            item.is_background = app.is_background;
            item.unread_count = app.unread_count;
        }
    }

    // 2.5 Universal background-process fallback for Left pinned apps:
    // Any pinned application whose executable (or non-helper subfolder executable) is currently
    // running in the user session gets the white running indicator even if it destroys its
    // window on close-to-tray or runs without any standard tray/main window.
    if !live_processes.is_empty() {
        let proc_keys: Vec<(String, &str)> = live_processes
            .iter()
            .filter_map(|p| {
                let k = path_key(p);
                if k.is_empty() {
                    None
                } else {
                    Some((k, p.as_str()))
                }
            })
            .collect();
        for item in &mut items {
            if item.kind != DockItemKind::Pinned || item.running {
                continue;
            }
            let target_key = path_key(if item.target.is_empty() {
                &item.path
            } else {
                &item.target
            });
            if target_key.is_empty() || !target_key.ends_with(".exe") {
                continue;
            }
            let matched_proc = proc_keys
                .iter()
                .find(|(pk, _)| pk == &target_key)
                .or_else(|| {
                    proc_keys.iter().find(|(pk, _)| {
                        !is_helper_process_key(pk) && is_install_subfolder(&target_key, pk)
                    })
                });
            if let Some((pk, raw_proc)) = matched_proc {
                claimed_running_keys.insert(pk.clone());
                item.running = true;
                item.running_program = (*raw_proc).to_string();
                item.is_background = true;
            }
        }
    }

    // Collect target keys of all running Left pinned apps so child subprocesses in their
    // install subfolders (e.g. embedded webviews / frontends) are never duplicated on Right.
    let running_pinned_targets: Vec<String> = items
        .iter()
        .filter(|it| it.kind == DockItemKind::Pinned && it.running)
        .map(|it| {
            path_key(if it.target.is_empty() {
                &it.path
            } else {
                &it.target
            })
        })
        .filter(|k| !k.is_empty())
        .collect();

    // 3. Right section: Running apps overview, STRICTLY excluding anything claimed by Left
    //    or explicitly hidden by the user in `hidden_running`.
    if show_running {
        let mut right_running = Vec::new();
        let mut seen_right = HashSet::new();
        for app in running {
            let rk = path_key(&app.executable);
            if rk.is_empty()
                || claimed_running_keys.contains(&rk)
                || running_pinned_targets
                    .iter()
                    .any(|tk| is_install_subfolder(tk, &rk))
                || is_hidden_running(&app.executable, hidden_running)
                || !seen_right.insert(rk)
            {
                continue;
            }
            right_running.push(DockItem {
                kind: DockItemKind::Running,
                path: app.executable.clone(),
                name: if app.name.is_empty() {
                    entry_name(&app.executable)
                } else {
                    app.name.clone()
                },
                running: true,
                pinned_index: None,
                target: app.executable.clone(),
                running_program: app.executable.clone(),
                front_window: app.front_window,
                windows: app.windows.clone(),
                is_background: app.is_background,
                unread_count: app.unread_count,
            });
        }

        if !right_running.is_empty() {
            if !items.is_empty() {
                items.push(DockItem {
                    kind: DockItemKind::Separator,
                    path: String::new(),
                    name: "run-sep".to_string(),
                    running: false,
                    pinned_index: None,
                    target: String::new(),
                    running_program: String::new(),
                    front_window: 0,
                    windows: Vec::new(),
                    is_background: false,
                    unread_count: 0,
                });
            }
            items.extend(right_running);
        }
    }

    // 4. Right-end File Grid ("文件格") replacing Lume Control Center (when enabled)
    if show_file_grid {
        if !items.is_empty() {
            items.push(DockItem {
                kind: DockItemKind::Separator,
                path: String::new(),
                name: "grid-sep".to_string(),
                running: false,
                pinned_index: None,
                target: String::new(),
                running_program: String::new(),
                front_window: 0,
                windows: Vec::new(),
                is_background: false,
                unread_count: 0,
            });
        }
        items.push(DockItem {
            kind: DockItemKind::FileGrid,
            path: String::new(),
            name: "文件格".to_string(),
            running: false,
            pinned_index: None,
            target: String::new(),
            running_program: String::new(),
            front_window: 0,
            windows: Vec::new(),
            is_background: false,
            unread_count: 0,
        });
    }

    items
}

#[cfg(test)]
pub fn pin_path(pinned: &mut Vec<String>, raw_path: &str, max_pinned: usize) -> bool {
    let Some(norm) = normalize_local_path(raw_path) else {
        return false;
    };
    let key = path_key(&norm);
    if pinned.iter().any(|p| path_key(p) == key) {
        return false;
    }
    if pinned.len() >= max_pinned {
        return false;
    }
    pinned.push(norm);
    true
}

#[cfg(test)]
pub fn unpin_path(pinned: &mut Vec<String>, raw_path: &str) -> bool {
    let key = path_key(raw_path);
    let before = pinned.len();
    pinned.retain(|p| path_key(p) != key);
    pinned.len() != before
}

pub fn move_pinned(pinned: &mut Vec<String>, from: usize, to: usize) -> bool {
    if from >= pinned.len() || to >= pinned.len() || from == to {
        return false;
    }
    let item = pinned.remove(from);
    pinned.insert(to, item);
    true
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn deduplicates_pinned_running_apps_exact_and_lnk() {
        let pinned = vec![
            r"C:\Users\Me\Desktop\Edge.lnk".to_string(),
            r"C:\Apps\QQ\QQ.exe".to_string(),
        ];
        let targets = vec![
            r"C:\Program Files (x86)\Microsoft\Edge\Application\msedge.exe".to_string(),
            r"C:\Apps\QQ\QQ.exe".to_string(),
        ];
        let running = vec![
            RunningApp {
                executable: r"c:\program files (x86)\microsoft\edge\application\msedge.exe"
                    .to_string(),
                name: "Microsoft Edge".to_string(),
                front_window: 101,
                windows: vec![101, 102],
                is_background: false,
                unread_count: 5,
            },
            RunningApp {
                executable: r"C:\Windows\System32\notepad.exe".to_string(),
                name: "Notepad".to_string(),
                front_window: 201,
                windows: vec![201],
                is_background: false,
                unread_count: 0,
            },
            RunningApp {
                executable: r"D:\Apps\Clash\clash-verge.exe".to_string(),
                name: "Clash Verge".to_string(),
                front_window: 0,
                windows: vec![],
                is_background: true,
                unread_count: 0,
            },
        ];

        let hidden = vec!["clash-verge.exe".to_string()];
        let items = build_dock_items(&pinned, &targets, &running, true, &hidden, true);
        // Left: Edge (running=true, unread=5), QQ (running=false)
        assert_eq!(items[0].kind, DockItemKind::Pinned);
        assert!(items[0].running);
        assert_eq!(items[0].front_window, 101);
        assert_eq!(items[0].unread_count, 5);
        assert_eq!(items[1].kind, DockItemKind::Pinned);
        assert!(!items[1].running);

        // Separator, then ONLY Notepad on right (Edge deduplicated, Clash hidden!)
        assert_eq!(items[2].kind, DockItemKind::Separator);
        assert_eq!(items[3].kind, DockItemKind::Running);
        assert_eq!(items[3].name, "Notepad");

        // Separator + FileGrid at the end
        assert_eq!(items[4].kind, DockItemKind::Separator);
        assert_eq!(items[5].kind, DockItemKind::FileGrid);
        assert_eq!(items.len(), 6);
    }

    #[test]
    fn deduplicates_install_subfolder_launcher() {
        let pinned = vec![r"C:\Users\Me\AppData\Local\Discord\Update.exe".to_string()];
        let targets = vec![r"C:\Users\Me\AppData\Local\Discord\Update.exe".to_string()];
        let running = vec![RunningApp {
            executable: r"C:\Users\Me\AppData\Local\Discord\app-1.0.9\Discord.exe".to_string(),
            name: "Discord".to_string(),
            front_window: 303,
            windows: vec![303],
            is_background: false,
            unread_count: 3,
        }];

        let items = build_dock_items(&pinned, &targets, &running, true, &[], true);
        assert_eq!(items[0].kind, DockItemKind::Pinned);
        assert!(items[0].running);
        assert_eq!(items[0].front_window, 303);
        assert_eq!(items[0].unread_count, 3);
        // No right running items at all, goes directly to FileGrid separator + FileGrid
        assert_eq!(items[1].kind, DockItemKind::Separator);
        assert_eq!(items[2].kind, DockItemKind::FileGrid);
        assert_eq!(items.len(), 3);
    }

    #[test]
    fn pin_unpin_and_reorder() {
        let mut pinned = vec![r"C:\a.exe".to_string(), r"C:\b.exe".to_string()];
        assert!(!pin_path(&mut pinned, r"c:/A.EXE", 32));
        assert!(pin_path(&mut pinned, r"C:\c.exe", 32));
        assert!(move_pinned(&mut pinned, 2, 0));
        assert_eq!(pinned[0], r"C:\c.exe");
        assert!(unpin_path(&mut pinned, r"C:\b.exe"));
        assert_eq!(pinned.len(), 2);
    }

    #[test]
    fn detects_universal_background_process_for_any_pinned_app() {
        let pinned = vec![
            r"C:\DockApps\FutureApp.lnk".to_string(),
            r"C:\DockApps\SplitLauncherApp.lnk".to_string(),
            r"C:\DockApps\IdleApp.lnk".to_string(),
        ];
        let targets = vec![
            r"C:\Users\Me\AppData\Local\Programs\FutureApp\FutureApp.exe".to_string(),
            r"C:\Users\Me\AppData\Local\Programs\SplitApp\SplitApp.exe".to_string(),
            r"C:\Program Files\IdleApp\IdleApp.exe".to_string(),
        ];
        // No visible or hidden windows at all, only background processes!
        let live_processes = vec![
            r"C:\Users\Me\AppData\Local\Programs\FutureApp\FutureApp.exe".to_string(),
            r"C:\Users\Me\AppData\Local\Programs\SplitApp\frontend\SplitApp.exe".to_string(),
            // Helper subprocess under IdleApp must NOT falsely mark IdleApp as running
            r"C:\Program Files\IdleApp\bin\crashpad_handler.exe".to_string(),
        ];

        let items = build_dock_items_with_processes(
            &pinned,
            &targets,
            &[],
            &live_processes,
            true,
            &[],
            false,
        );
        assert_eq!(items.len(), 3);
        assert!(items[0].running);
        assert!(items[0].is_background);
        assert_eq!(items[0].front_window, 0);
        assert!(items[1].running);
        assert!(items[1].is_background);
        assert_eq!(
            path_key(&items[1].running_program),
            r"c:\users\me\appdata\local\programs\splitapp\frontend\splitapp.exe"
        );
        assert!(!items[2].running);
    }

    #[test]
    fn deduplicates_child_running_app_under_pinned_parent() {
        let pinned = vec![r"C:\DockApps\Suite.lnk".to_string()];
        let targets = vec![r"D:\Suite\Suite.exe".to_string()];
        let running = vec![
            RunningApp {
                executable: r"D:\Suite\Suite.exe".to_string(),
                name: "Suite".to_string(),
                front_window: 500,
                windows: vec![500],
                is_background: true,
                unread_count: 0,
            },
            RunningApp {
                executable: r"D:\Suite\5.0\web\SuiteWeb.exe".to_string(),
                name: "SuiteWeb".to_string(),
                front_window: 0,
                windows: vec![],
                is_background: true,
                unread_count: 0,
            },
        ];

        let items = build_dock_items(&pinned, &targets, &running, true, &[], false);
        assert_eq!(items.len(), 1);
        assert_eq!(items[0].kind, DockItemKind::Pinned);
        assert!(items[0].running);
    }
}
