use loomward_catalog::*;
use rusqlite::{params, Connection};

// Synthetic catalogue rows only; no store paths are ever opened.
struct Lab {
    catalog: Catalog,
    db: Connection,
    grant: i64,
    root: i64,
    dir: i64,
    /// Last, so the folder goes after what holds files open in it.
    _temp: tempfile::TempDir,
}
impl Lab {
    fn new() -> Self {
        let temp = tempfile::tempdir().unwrap();
        let catalog = Catalog::open(temp.path(), "synthetic").unwrap();
        let WriteReply::Root {
            grant_id,
            root_id,
            dir_id,
        } = catalog
            .writer()
            .call(WriteCommand::RegisterRoot(RootObservation {
                volume_guid: None,
                volume_key: "synthetic-machine-stores".into(),
                display_name: "Lab".into(),
                display_path: "Synthetic machine store lab".into(),
                root_file_id: Some(vec![0; 16]),
                filesystem: Some("NTFS".into()),
                origin: "fixture".into(),
                granted_via: "fixture".into(),
                observed_at_ns: 0,
            }))
            .unwrap()
        else {
            panic!()
        };
        let db = Connection::open(temp.path().join("catalog.db")).unwrap();
        db.execute(
            "UPDATE dir SET listing_state='complete',sub_complete=1 WHERE id=?1",
            [dir_id],
        )
        .unwrap();
        Self {
            _temp: temp,
            catalog,
            db,
            grant: grant_id,
            root: root_id,
            dir: dir_id,
        }
    }
    fn directory(&self, parent: i64, name: &str, bytes: i64) -> i64 {
        self.db.execute("INSERT INTO dir(root_id,parent_id,name,id_quality,id_basis,depth,attrs,flags,listing_state,born_run,seen_run,sub_complete,sub_logical,sub_allocated) VALUES(?1,?2,?3,'path_observation','none',1,16,0,'complete',1,1,1,?4,?4)", params![self.root,parent,name,bytes]).unwrap();
        self.db.last_insert_rowid()
    }
    fn file(&self, parent: i64, name: &str, bytes: i64, allocated: Option<i64>) -> i64 {
        self.db.execute("INSERT INTO file(dir_id,name,logical,allocated,attrs,flags,born_run,seen_run) VALUES(?1,?2,?3,?4,32,0,1,1)", params![parent,name,bytes,allocated]).unwrap();
        self.db.last_insert_rowid()
    }
    fn report(&self, cap: usize) -> MachineStores {
        self.catalog
            .reader()
            .unwrap()
            .machine_stores(self.root, cap)
            .unwrap()
    }
}

#[test]
fn machine_store_signature_produces_catalogue_advice() {
    let lab = Lab::new();
    let cache = lab.directory(lab.dir, "_cacache", 123);
    lab.directory(cache, "content-v2", 100);
    lab.directory(cache, "index-v5", 23);
    let report = lab.report(200);
    assert_eq!(report.rules_version, 7);
    assert!(!report.partial);
    assert!(!report.truncated);
    assert!(!report.budget_hit);
    assert_eq!(report.candidates.len(), 1);
    let candidate = &report.candidates[0];
    assert_eq!(candidate.node, NodeKey::Dir(cache));
    assert_eq!(candidate.name, "_cacache");
    assert_eq!(candidate.class, "package_cache");
    assert_eq!(candidate.provider, "npm");
    assert_eq!(candidate.logical_bytes, Some(123));
    assert_eq!(candidate.allocated_bytes, Some(123));
    assert_eq!(candidate.coverage, "complete");
    assert!(candidate.owner_step.contains("npm cache verify"));
    assert_eq!(candidate.relocation, Some("npm_config_cache"));
}

impl Lab {
    fn store(&self, parent: i64, provider: &str, bytes: i64) -> i64 {
        let name = match provider {
            "npm" => "_cacache",
            "pip" => "pip",
            "nuget" => "packages",
            "gradle" => "caches",
            "cargo-registry" => "registry",
            "cargo-git" => "git",
            "lmstudio" | "ollama" => "models",
            _ => "store",
        };
        let store = self.directory(parent, name, bytes);
        let children: &[&str] = match provider {
            "shared-cargo" => {
                self.file(store, "CACHEDIR.TAG", 1, Some(1));
                self.file(store, ".rustc_info.json", 1, Some(1));
                &["debug"]
            }
            "npm" => &["content-v2", "index-v5"],
            "pnpm" => {
                let version = self.directory(store, "v10", 0);
                self.directory(version, "files", 0);
                &[]
            }
            "pip" => &["http-v2"],
            "uv" => {
                self.file(store, "CACHEDIR.TAG", 1, Some(1));
                &["archive-v0"]
            }
            "gradle" => &["modules-2"],
            "cargo-registry" => &["cache"],
            "cargo-git" => &["db"],
            "huggingface" => {
                let model = self.directory(store, "models--synthetic", 0);
                self.directory(model, "blobs", 0);
                self.directory(model, "snapshots", 0);
                &[]
            }
            "ollama" => &["blobs", "manifests"],
            "git" => {
                self.file(store, ".git", 1, Some(1));
                &[]
            }
            "nuget" | "lmstudio" => &[],
            _ => panic!("unknown fixture provider"),
        };
        for child in children {
            self.directory(store, child, 0);
        }
        store
    }
}

#[test]
fn every_directory_rule_has_the_expected_class_provider_and_bounded_advice() {
    let lab = Lab::new();
    let rules = [
        ("shared-cargo", "shared_build_output", "cargo", "home"),
        ("npm", "package_cache", "npm", "home"),
        ("pnpm", "package_cache", "pnpm", "home"),
        ("nuget", "package_cache", "nuget", ".nuget"),
        ("pip", "package_cache", "pip", "home"),
        ("uv", "package_cache", "uv", "home"),
        ("gradle", "package_cache", "gradle", ".gradle"),
        ("cargo-registry", "package_cache", "cargo", ".cargo"),
        ("cargo-git", "package_cache", "cargo", ".cargo"),
        ("huggingface", "model_store", "huggingface", "home"),
        ("lmstudio", "model_store", "lmstudio", ".lmstudio"),
        ("ollama", "model_store", "ollama", "home"),
        ("git", "agent_worktree", "git", "home"),
    ];
    let mut expected = vec![];
    for (i, (fixture, class, provider, parent)) in rules.into_iter().enumerate() {
        let wrapper = lab.directory(lab.dir, &format!("fixture-{i}"), 0);
        let parent = lab.directory(wrapper, parent, 0);
        expected.push((
            NodeKey::Dir(lab.store(parent, fixture, 100)),
            class,
            provider,
        ));
    }
    expected.push((
        NodeKey::Dir(lab.directory(lab.dir, "$Recycle.Bin", 100)),
        "recycle_bin",
        "windows",
    ));
    let windows = lab.directory(lab.dir, "Windows", 0);
    for name in ["WinSxS", "SoftwareDistribution"] {
        expected.push((
            NodeKey::Dir(lab.directory(windows, name, 100)),
            "system_managed",
            "windows",
        ));
    }
    let report = lab.report(200);
    assert_eq!(report.candidates.len(), expected.len());
    assert!(!report.partial);
    for (node, class, provider) in expected {
        let candidate = report.candidates.iter().find(|c| c.node == node).unwrap();
        assert_eq!((candidate.class, candidate.provider), (class, provider));
        for text in [
            candidate.owner_step,
            candidate.reason,
            candidate.relocation.unwrap_or(""),
        ] {
            assert!(text.len() <= 256, "{text}");
        }
        assert!(!candidate.owner_step.is_empty());
        assert!(!candidate.reason.is_empty());
        assert!(candidate.uncertainty.len() <= 512);
        assert!(candidate
            .uncertainty
            .ends_with("This is advice, never a disposability claim."));
        if class == "agent_worktree" {
            for text in [
                "branch",
                "HEAD",
                "uncommitted",
                "git worktree list",
                "git submodule status",
                "owning repository",
                "before removing anything",
            ] {
                assert!(candidate.owner_step.contains(text));
            }
            for text in [
                ".git file",
                "linked worktree",
                "submodule",
                "separate-git-dir",
                "names alone",
            ] {
                assert!(candidate.reason.contains(text), "{}", candidate.reason);
            }
        } else if class == "recycle_bin" {
            assert!(candidate.owner_step.contains("owner"));
            assert!(candidate
                .uncertainty
                .contains("frees nothing here until the bin is emptied"));
        } else if class == "system_managed" {
            assert_eq!(candidate.owner_step, "Informational: managed by Windows (Disk Cleanup or DISM); never counted as reclaimable.");
        }
    }
}

#[test]
fn virtual_disks_and_root_system_files_use_their_own_sizes() {
    let lab = Lab::new();
    let distro = lab.directory(lab.dir, "distro", 9999);
    let rules = [
        (distro, "ext4.vhdx", "virtual_disk", "wsl"),
        (distro, "docker_data.vhdx", "virtual_disk", "docker"),
        (distro, "DOCKER_DATA.VHDX", "virtual_disk", "docker"),
        (distro, "Docker.vhdx", "virtual_disk", "docker"),
        (distro, "dOcKeR.VhDx", "virtual_disk", "docker"),
        (lab.dir, "hiberfil.sys", "system_managed", "windows"),
        (lab.dir, "pagefile.sys", "system_managed", "windows"),
        (lab.dir, "swapfile.sys", "system_managed", "windows"),
    ];
    let mut expected = vec![];
    for (parent, name, class, provider) in rules {
        expected.push((lab.file(parent, name, 51, Some(64)), name, class, provider));
    }
    let report = lab.report(200);
    assert_eq!(report.candidates.len(), expected.len());
    assert!(!report.partial);
    for (id, name, class, provider) in expected {
        let c = report
            .candidates
            .iter()
            .find(|c| c.node == NodeKey::File(id))
            .unwrap();
        assert_eq!(
            (c.name.as_str(), c.class, c.provider),
            (name, class, provider)
        );
        assert_eq!((c.logical_bytes, c.allocated_bytes), (Some(51), Some(64)));
        if class == "virtual_disk" {
            assert!(c.uncertainty.contains("guest free space is unknown"));
            assert!(c.uncertainty.contains("reclaimable bytes are unknown"));
        }
        assert!(c
            .uncertainty
            .ends_with("This is advice, never a disposability claim."));
    }
    let id = lab.file(distro, "ext4.vhdx", 77, None);
    let report = lab.report(200);
    let c = report
        .candidates
        .iter()
        .find(|c| c.node == NodeKey::File(id))
        .unwrap();
    assert!(report.partial);
    assert_eq!((c.logical_bytes, c.allocated_bytes), (Some(77), None));
}

#[test]
fn decoy_names_incomplete_signatures_and_v1_project_outputs_are_not_candidates() {
    let lab = Lab::new();
    let cache = lab.directory(lab.dir, "_cacache", 1);
    lab.directory(cache, "content-v2", 0);
    lab.directory(lab.dir, "models", 1);
    let repo = lab.directory(lab.dir, "ordinary-repository", 1);
    lab.directory(repo, ".git", 0);
    lab.directory(lab.dir, "packages", 1);
    lab.directory(lab.dir, "pip", 1);
    let caches = lab.directory(lab.dir, "caches", 1);
    lab.directory(caches, "modules-2", 0);
    let cargo = lab.directory(lab.dir, ".cargo", 0);
    lab.directory(cargo, "registry", 1);
    let tag_only = lab.directory(lab.dir, "tag-only", 0);
    lab.file(tag_only, "CACHEDIR.TAG", 1, Some(1));
    let rustc_only = lab.directory(lab.dir, "rustc-only", 0);
    lab.file(rustc_only, ".rustc_info.json", 1, Some(1));
    let archive_only = lab.directory(lab.dir, "archive-only", 0);
    lab.directory(archive_only, "archive-v0", 0);
    let uploads = lab.directory(lab.dir, "uploads", 0);
    let version = lab.directory(uploads, "v1", 0);
    lab.directory(version, "files", 0);
    lab.file(lab.dir, "CACHEDIR.TAG", 1, Some(1));
    lab.file(lab.dir, "ext4.vhdx.bak", 1, Some(1));
    lab.file(lab.dir, "EXT4.VHDX", 1, Some(1));
    lab.file(repo, "pagefile.sys", 1, Some(1));
    lab.directory(repo, "$Recycle.Bin", 1);
    let windows = lab.directory(repo, "Windows", 0);
    lab.directory(windows, "WinSxS", 1);
    lab.directory(windows, "SoftwareDistribution", 1);
    let project = lab.directory(lab.dir, "rust-project", 0);
    lab.file(project, "Cargo.toml", 1, Some(1));
    let target = lab.directory(project, "target", 1);
    lab.file(target, "CACHEDIR.TAG", 1, Some(1));
    lab.file(target, ".rustc_info.json", 1, Some(1));
    lab.directory(target, "debug", 0);
    for (i, version) in ["v", "v3x", "v3.0", "V3", "v-3", "v٣"]
        .into_iter()
        .enumerate()
    {
        let wrapper = lab.directory(lab.dir, &format!("pnpm-decoy-{i}"), 0);
        let parent = lab.directory(wrapper, "store", 0);
        let version = lab.directory(parent, version, 0);
        lab.directory(version, "files", 0);
    }
    let hub = lab.directory(lab.dir, "hub", 0);
    let model = lab.directory(hub, "models--decoy", 0);
    lab.directory(model, "blobs", 0);
    let wrong_case = lab.directory(lab.dir, "_CACACHE", 0);
    lab.directory(wrong_case, "content-v2", 0);
    lab.directory(wrong_case, "index-v5", 0);
    assert!(lab.report(200).candidates.is_empty());
}

/// A ComfyUI-shaped tree: `models` beside `comfy` and `custom_nodes`.
fn comfy_install(lab: &Lab, parent: i64, name: &str) -> (i64, i64) {
    let install = lab.directory(parent, name, 0);
    lab.directory(install, "comfy", 0);
    lab.directory(install, "custom_nodes", 0);
    (install, lab.directory(install, "models", 0))
}

fn assert_bounded(c: &MachineStoreCandidate) {
    for text in [c.owner_step, c.reason, c.relocation.unwrap_or("")] {
        assert!(!text.is_empty() && text.len() <= 256, "{text}");
    }
    assert!(c.uncertainty.len() <= 512);
    assert!(c
        .uncertainty
        .ends_with("This is advice, never a disposability claim."));
}

#[test]
fn comfyui_model_folders_are_candidates_with_the_uniqueness_caution() {
    let lab = Lab::new();
    let (_, models) = comfy_install(&lab, lab.dir, "ComfyUI");
    let checkpoints = lab.directory(models, "checkpoints", 300);
    let loras = lab.directory(models, "loras", 200);
    // Nested folders sit under a candidate and are shielded by it.
    lab.directory(checkpoints, "loras", 50);
    let report = lab.report(200);
    assert!(!report.partial);
    let nodes: Vec<_> = report.candidates.iter().map(|c| c.node).collect();
    assert_eq!(nodes, [NodeKey::Dir(checkpoints), NodeKey::Dir(loras)]);
    let c = &report.candidates[0];
    assert_eq!((c.class, c.provider), ("model_store", "comfyui"));
    assert_eq!((c.logical_bytes, c.allocated_bytes), (Some(300), Some(300)));
    assert_eq!(c.relocation, Some("extra_model_paths.yaml"));
    assert!(c.owner_step.contains("may be unique"));
    assert!(c.uncertainty.contains("not re-downloadable"));
    assert_bounded(c);
}

#[test]
fn a1111_models_directory_needs_stable_diffusion_beside_webui_py() {
    let lab = Lab::new();
    let install = lab.directory(lab.dir, "webui", 0);
    lab.file(install, "webui.py", 1, Some(1));
    let models = lab.directory(install, "models", 400);
    lab.directory(models, "Stable-diffusion", 300);
    let report = lab.report(200);
    assert_eq!(report.candidates.len(), 1);
    let c = &report.candidates[0];
    assert_eq!(c.node, NodeKey::Dir(models));
    assert_eq!((c.class, c.provider), ("model_store", "a1111"));
    assert_eq!(
        c.relocation,
        Some("--ckpt-dir / --lora-dir launch arguments")
    );
    assert!(c.owner_step.contains("may be unique"));
    assert_bounded(c);
}

#[test]
fn steam_games_under_a_manifested_steamapps_are_candidates_with_the_reinstall_caution() {
    let lab = Lab::new();
    let library = lab.directory(lab.dir, "SteamLibrary", 0);
    let steamapps = lab.directory(library, "steamapps", 0);
    lab.file(steamapps, "appmanifest_480.acf", 1, Some(1));
    let common = lab.directory(steamapps, "common", 0);
    let game = lab.directory(common, "Synthetic Game", 500);
    // The walk stops at the game folder: its interior is never a candidate.
    lab.directory(game, "models", 5);
    lab.directory(steamapps, "shadercache", 70);
    let report = lab.report(200);
    assert!(!report.partial);
    assert_eq!(report.candidates.len(), 1);
    let c = &report.candidates[0];
    assert_eq!(c.node, NodeKey::Dir(game));
    assert_eq!((c.class, c.provider), ("game_library", "steam"));
    assert_eq!((c.logical_bytes, c.allocated_bytes), (Some(500), Some(500)));
    assert!(c.owner_step.contains("Move install folder"));
    assert!(c.uncertainty.contains("re-downloadable"));
    assert!(c.uncertainty.contains("mods and local saves"));
    assert_eq!(
        c.relocation,
        Some("another Steam library folder (Steam Settings, Storage)")
    );
    assert_bounded(c);
}

#[test]
fn creative_ai_and_game_library_decoys_are_not_candidates() {
    let lab = Lab::new();
    // models without comfy and custom_nodes, or with only one of them.
    let plain = lab.directory(lab.dir, "plain-app", 0);
    let models = lab.directory(plain, "models", 1);
    lab.directory(models, "checkpoints", 1);
    let half = lab.directory(lab.dir, "half-comfy", 0);
    lab.directory(half, "comfy", 0);
    let half_models = lab.directory(half, "models", 1);
    lab.directory(half_models, "loras", 1);
    let half_nodes = lab.directory(lab.dir, "half-nodes", 0);
    lab.directory(half_nodes, "custom_nodes", 0);
    let half_nodes_models = lab.directory(half_nodes, "models", 1);
    lab.directory(half_nodes_models, "vae", 1);
    // A models directory not directly beside comfy and custom_nodes.
    let (outer, _) = comfy_install(&lab, lab.dir, "outer");
    let deep = lab.directory(outer, "deeper", 0);
    let deep_models = lab.directory(deep, "models", 1);
    lab.directory(deep_models, "checkpoints", 1);
    // Stable-diffusion without webui.py, and webui.py without Stable-diffusion.
    let no_webui = lab.directory(lab.dir, "no-webui", 0);
    let no_webui_models = lab.directory(no_webui, "models", 1);
    lab.directory(no_webui_models, "Stable-diffusion", 1);
    let no_sd = lab.directory(lab.dir, "no-sd", 0);
    lab.file(no_sd, "webui.py", 1, Some(1));
    let no_sd_models = lab.directory(no_sd, "models", 1);
    lab.directory(no_sd_models, "Lora", 1);
    // A wrong-case Stable-diffusion child is not the A1111 layout.
    let wrong_case = lab.directory(lab.dir, "wrong-case", 0);
    lab.file(wrong_case, "webui.py", 1, Some(1));
    let wrong_case_models = lab.directory(wrong_case, "models", 1);
    lab.directory(wrong_case_models, "stable-diffusion", 1);
    // steamapps/common without an app manifest (and with a near-miss file name).
    let library = lab.directory(lab.dir, "BareLibrary", 0);
    let bare = lab.directory(library, "steamapps", 0);
    lab.file(bare, "appmanifest_480.txt", 1, Some(1));
    lab.file(bare, "libraryfolder.vdf", 1, Some(1));
    let bare_common = lab.directory(bare, "common", 0);
    lab.directory(bare_common, "Synthetic Game", 1);
    // A manifested library whose games folder is not named common, or is not under steamapps.
    let other_library = lab.directory(lab.dir, "OtherLibrary", 0);
    let other = lab.directory(other_library, "steamapps", 0);
    lab.file(other, "appmanifest_480.acf", 1, Some(1));
    let other_games = lab.directory(other, "games", 0);
    lab.directory(other_games, "Synthetic Game", 1);
    let loose = lab.directory(lab.dir, "loose", 0);
    lab.file(loose, "appmanifest_480.acf", 1, Some(1));
    let loose_common = lab.directory(loose, "common", 0);
    lab.directory(loose_common, "Synthetic Game", 1);
    // A game-like folder outside steamapps.
    let games = lab.directory(lab.dir, "Games", 0);
    lab.directory(games, "Synthetic Game", 1);
    let report = lab.report(200);
    let names: Vec<_> = report.candidates.iter().map(|c| c.name.as_str()).collect();
    assert!(names.is_empty(), "{names:?}");
}

// Rules v3 follow-ups (#1026): the signature rows of the ComfyUI, A1111 and Steam rules follow the
// same shields as every other rule, so a shielded or stale row cannot make a candidate.
impl Lab {
    /// Turns each shield on for one row in turn, calls `check` while it is on, then restores the row.
    fn shielding(&self, table: &str, id: i64, mut check: impl FnMut(&str)) {
        let (attrs, restore) = if table == "dir" {
            (16, "flags=0,attrs=16,listing_state='complete'")
        } else {
            (32, "flags=0,attrs=32")
        };
        let mut sets = vec![
            format!("flags={EXCLUDED_FLAGS}"),
            "flags=1".to_string(),
            "flags=2".to_string(),
            "flags=64".to_string(),
            "flags=128".to_string(),
            "flags=512".to_string(),
            format!("attrs={}", attrs | 1024),
        ];
        if table == "dir" {
            for state in ["excluded", "denied", "absent_pending"] {
                sets.push(format!("listing_state='{state}'"));
            }
        }
        for set in sets {
            self.db
                .execute(&format!("UPDATE {table} SET {set} WHERE id=?1"), [id])
                .unwrap();
            check(&set);
            self.db
                .execute(&format!("UPDATE {table} SET {restore} WHERE id=?1"), [id])
                .unwrap();
        }
    }
    fn child(&self, parent: i64, name: &str) -> i64 {
        self.db
            .query_row(
                "SELECT id FROM dir WHERE parent_id=?1 AND name=?2",
                params![parent, name],
                |r| r.get(0),
            )
            .unwrap()
    }
}

#[test]
fn comfyui_signature_directories_must_not_be_shielded() {
    let lab = Lab::new();
    let (install, models) = comfy_install(&lab, lab.dir, "ComfyUI");
    let checkpoints = lab.directory(models, "checkpoints", 5);
    let expected = [NodeKey::Dir(checkpoints)];
    assert_eq!(lab.nodes(), expected);
    // A reparse point, flagged row or excluded, denied or pending-removal listing is not evidence.
    for name in ["comfy", "custom_nodes"] {
        lab.shielding("dir", lab.child(install, name), |set| {
            assert!(lab.nodes().is_empty(), "{name}: {set}");
        });
    }
    assert_eq!(lab.nodes(), expected);
}

#[test]
fn a1111_signature_rows_must_not_be_shielded_or_stale() {
    let lab = Lab::new();
    let install = lab.directory(lab.dir, "webui", 0);
    let webui = lab.file(install, "webui.py", 1, Some(1));
    let models = lab.directory(install, "models", 400);
    let stable = lab.directory(models, "Stable-diffusion", 300);
    let expected = [NodeKey::Dir(models)];
    assert_eq!(lab.nodes(), expected);
    lab.shielding("file", webui, |set| {
        assert!(lab.nodes().is_empty(), "webui.py: {set}");
    });
    lab.shielding("dir", stable, |set| {
        assert!(lab.nodes().is_empty(), "Stable-diffusion: {set}");
    });
    // In an incomplete listing, a file seen in an earlier run is not evidence; a same-run one is.
    lab.db
        .execute(
            "UPDATE dir SET listing_state='incomplete',seen_run=2 WHERE id=?1",
            [install],
        )
        .unwrap();
    assert!(lab.nodes().is_empty());
    lab.db
        .execute("UPDATE file SET seen_run=2 WHERE id=?1", [webui])
        .unwrap();
    assert_eq!(lab.nodes(), expected);
    // A stale listing of the folder holding webui.py cannot supply it.
    lab.db
        .execute(
            "UPDATE dir SET listing_outcome='stale' WHERE id=?1",
            [install],
        )
        .unwrap();
    assert!(lab.nodes().is_empty());
}

#[test]
fn steam_manifest_rows_must_not_be_shielded_or_stale() {
    let lab = Lab::new();
    let library = lab.directory(lab.dir, "SteamLibrary", 0);
    let steamapps = lab.directory(library, "steamapps", 0);
    let manifest = lab.file(steamapps, "appmanifest_480.acf", 1, Some(1));
    let common = lab.directory(steamapps, "common", 0);
    let game = lab.directory(common, "Synthetic Game", 500);
    let expected = [NodeKey::Dir(game)];
    assert_eq!(lab.nodes(), expected);
    lab.shielding("file", manifest, |set| {
        assert!(lab.nodes().is_empty(), "manifest: {set}");
    });
    lab.shielding("dir", steamapps, |set| {
        assert!(lab.nodes().is_empty(), "steamapps: {set}");
    });
    lab.db
        .execute(
            "UPDATE dir SET listing_state='incomplete',seen_run=2 WHERE id=?1",
            [steamapps],
        )
        .unwrap();
    assert!(lab.nodes().is_empty());
    lab.db
        .execute("UPDATE file SET seen_run=2 WHERE id=?1", [manifest])
        .unwrap();
    assert_eq!(lab.nodes(), expected);
    for outcome in ["stale", "excluded", "denied", "unscanned"] {
        lab.db
            .execute(
                "UPDATE dir SET listing_outcome=?2 WHERE id=?1",
                params![steamapps, outcome],
            )
            .unwrap();
        assert!(lab.nodes().is_empty(), "{outcome}");
    }
}

#[test]
fn comfyui_skips_stock_folders_known_empty_after_a_complete_listing() {
    let lab = Lab::new();
    let (_, models) = comfy_install(&lab, lab.dir, "ComfyUI");
    let used = lab.directory(models, "checkpoints", 300);
    let empty = lab.directory(models, "vae", 0);
    // Each of these is not known empty, so each stays a candidate with its unknowns visible.
    let kept = [
        (lab.directory(models, "loras", 0), "sub_complete=0"),
        (
            lab.directory(models, "clip", 0),
            "listing_state='incomplete',listing_outcome='partial'",
        ),
        (lab.directory(models, "unet", 0), "listing_outcome='stale'"),
        (
            lab.directory(models, "upscale_models", 0),
            "dirty_rev=1,agg_valid_rev=0",
        ),
        (lab.directory(models, "gligen", 0), "sub_files=1"),
        (lab.directory(models, "photomaker", 0), "sub_dirs=1"),
        (lab.directory(models, "style_models", 0), "sub_logical=7"),
    ];
    for (id, set) in kept {
        lab.db
            .execute(&format!("UPDATE dir SET {set} WHERE id=?1"), [id])
            .unwrap();
    }
    // Catalogue rows beneath the folder count even when its aggregates say empty.
    let with_file = lab.directory(models, "embeddings", 0);
    lab.file(with_file, "a.pt", 0, Some(0));
    let with_dir = lab.directory(models, "hypernetworks", 0);
    lab.directory(with_dir, "nested", 0);
    let mut expected: Vec<_> = kept
        .iter()
        .map(|(id, _)| NodeKey::Dir(*id))
        .chain([
            NodeKey::Dir(used),
            NodeKey::Dir(with_file),
            NodeKey::Dir(with_dir),
        ])
        .collect();
    expected = sorted(expected);
    assert_eq!(lab.nodes(), expected);
    assert!(!lab.nodes().contains(&NodeKey::Dir(empty)));
    // Mid-scan, emptiness is not established: the folder stays listed with unknown sizes.
    let WriteReply::Run(_) = lab
        .catalog
        .writer()
        .call(WriteCommand::BeginRun {
            grant_id: lab.grant,
            mode: "full".into(),
            strategy: "fixture".into(),
            started_at_ns: 1,
        })
        .unwrap()
    else {
        panic!()
    };
    assert!(lab.nodes().contains(&NodeKey::Dir(empty)));
}

#[test]
fn hugging_face_caches_under_a_comfyui_models_folder_report_huggingface() {
    let lab = Lab::new();
    let (_, models) = comfy_install(&lab, lab.dir, "ComfyUI");
    let diffusers = lab.directory(models, "diffusers", 40);
    let model = lab.directory(diffusers, "models--synthetic", 40);
    lab.directory(model, "blobs", 0);
    let snapshots = lab.directory(model, "snapshots", 0);
    let checkpoints = lab.directory(models, "checkpoints", 5);
    // A diffusers folder without a Hugging Face signature stays a ComfyUI folder.
    let plain = lab.directory(models, "diffusion_models", 5);
    let half = lab.directory(plain, "models--synthetic", 5);
    lab.directory(half, "blobs", 0);
    let provider = |lab: &Lab, node: i64| {
        lab.report(200)
            .candidates
            .iter()
            .find(|c| c.node == NodeKey::Dir(node))
            .map(|c| (c.provider, c.class))
    };
    // Without its snapshots child the cache signature is incomplete, so ComfyUI still owns the folder.
    lab.db
        .execute("UPDATE dir SET name='snapshots2' WHERE id=?1", [snapshots])
        .unwrap();
    assert_eq!(provider(&lab, diffusers), Some(("comfyui", "model_store")));
    lab.db
        .execute("UPDATE dir SET name='snapshots' WHERE id=?1", [snapshots])
        .unwrap();
    let hf = provider(&lab, diffusers).unwrap();
    assert_eq!(hf, ("huggingface", "model_store"));
    let c = lab
        .report(200)
        .candidates
        .into_iter()
        .find(|c| c.node == NodeKey::Dir(diffusers))
        .unwrap();
    assert!(c.owner_step.contains("hf cache ls --cache-dir"));
    assert!(c.owner_step.contains("this detected folder"));
    assert!(c.uncertainty.contains("unique"));
    assert_eq!(c.relocation, Some("extra_model_paths.yaml (ComfyUI)"));
    assert_eq!(
        provider(&lab, checkpoints),
        Some(("comfyui", "model_store"))
    );
    assert_eq!(provider(&lab, plain), Some(("comfyui", "model_store")));
    // Without a usable listing the Hugging Face rule cannot apply, so the ComfyUI rule still does.
    lab.db
        .execute(
            "UPDATE dir SET listing_state='unlisted',sub_complete=0 WHERE id=?1",
            [diffusers],
        )
        .unwrap();
    assert_eq!(provider(&lab, diffusers), Some(("comfyui", "model_store")));
}

#[test]
fn root_staleness_keeps_previously_empty_model_folders_with_unknown_sizes() {
    let lab = Lab::new();
    let (_, models) = comfy_install(&lab, lab.dir, "ComfyUI");
    let empty = lab.directory(models, "loras", 0);
    assert!(lab.report(200).candidates.is_empty());
    let report = lab
        .catalog
        .reader()
        .unwrap()
        .machine_stores_with_root_staleness(lab.root, 200, true)
        .unwrap();
    assert!(report.partial);
    assert_eq!(report.candidates.len(), 1);
    assert_eq!(report.candidates[0].node, NodeKey::Dir(empty));
    assert_eq!(report.candidates[0].logical_bytes, None);
    assert_eq!(report.candidates[0].allocated_bytes, None);
    assert!(lab.report(200).candidates.is_empty());
}

#[test]
fn mixed_cache_signatures_keep_the_existing_provider_precedence() {
    let lab = Lab::new();
    let (_, models) = comfy_install(&lab, lab.dir, "ComfyUI");
    let cache = lab.directory(models, "_cacache", 40);
    lab.directory(cache, "content-v2", 0);
    lab.directory(cache, "index-v5", 0);
    let model = lab.directory(cache, "models--synthetic", 40);
    lab.directory(model, "blobs", 0);
    lab.directory(model, "snapshots", 0);
    let report = lab.report(200);
    let candidate = report
        .candidates
        .iter()
        .find(|c| c.node == NodeKey::Dir(cache))
        .unwrap();
    assert_eq!(candidate.provider, "npm");
}

#[test]
fn a_comfyui_cache_always_has_one_provider_when_its_hf_signature_is_unusable() {
    for damaged in [
        "none",
        "model_stale",
        "model_shielded",
        "blobs_excluded",
        "snapshots_flagged",
    ] {
        let lab = Lab::new();
        let (_, models) = comfy_install(&lab, lab.dir, "ComfyUI");
        let cache = lab.directory(models, "diffusers", 40);
        let model = lab.directory(cache, "models--synthetic", 40);
        let blobs = lab.directory(model, "blobs", 0);
        let snapshots = lab.directory(model, "snapshots", 0);
        match damaged {
            "model_stale" => {
                lab.db
                    .execute(
                        "UPDATE dir SET listing_outcome='stale' WHERE id=?1",
                        [model],
                    )
                    .unwrap();
            }
            "model_shielded" => {
                lab.db
                    .execute(
                        "UPDATE dir SET flags=?2 WHERE id=?1",
                        params![model, EXCLUDED_FLAGS],
                    )
                    .unwrap();
            }
            "blobs_excluded" => {
                lab.db
                    .execute(
                        "UPDATE dir SET listing_state='excluded' WHERE id=?1",
                        [blobs],
                    )
                    .unwrap();
            }
            "snapshots_flagged" => {
                lab.db
                    .execute(
                        "UPDATE dir SET flags=?2 WHERE id=?1",
                        params![snapshots, EXCLUDED_FLAGS],
                    )
                    .unwrap();
            }
            _ => {}
        }
        let report = lab.report(200);
        let matches: Vec<_> = report
            .candidates
            .iter()
            .filter(|c| c.node == NodeKey::Dir(cache))
            .collect();
        assert_eq!(matches.len(), 1, "{damaged}");
        assert_eq!(
            matches[0].provider,
            if damaged == "none" {
                "huggingface"
            } else {
                "comfyui"
            }
        );
    }
}

#[test]
fn model_and_game_children_need_context_inside_the_grant() {
    for root_name in ["models", "common"] {
        let lab = Lab::new();
        lab.db
            .execute(
                "UPDATE dir SET name=?2 WHERE id=?1",
                params![lab.dir, root_name],
            )
            .unwrap();
        let child = lab.directory(lab.dir, "synthetic-content", 7);
        lab.file(child, "unique.bin", 7, Some(7));
        assert!(lab.report(200).candidates.is_empty(), "{root_name}");
    }
}

#[test]
fn recognized_stores_shield_all_nested_directory_and_file_candidates() {
    let lab = Lab::new();
    let outer = lab.store(lab.dir, "npm", 500);
    lab.store(outer, "ollama", 250);
    lab.store(outer, "git", 150);
    lab.file(outer, "ext4.vhdx", 100, Some(100));
    let report = lab.report(200);
    assert_eq!(report.candidates.len(), 1);
    assert_eq!(report.candidates[0].node, NodeKey::Dir(outer));
    // The granted root itself can be a store, and also shields its contents.
    lab.db
        .execute("UPDATE dir SET name='_cacache' WHERE id=?1", [lab.dir])
        .unwrap();
    lab.directory(lab.dir, "content-v2", 0);
    lab.directory(lab.dir, "index-v5", 0);
    let report = lab.report(200);
    assert_eq!(report.candidates.len(), 1);
    assert_eq!(report.candidates[0].node, NodeKey::Dir(lab.dir));
}

#[test]
fn node_modules_interiors_do_not_exhaust_the_default_budget() {
    let lab = Lab::new();
    let project = lab.directory(lab.dir, "project", 0);
    lab.file(project, "package.json", 1, Some(1));
    let modules = lab.directory(project, "node_modules", 0);
    lab.db.execute("WITH RECURSIVE n(i) AS (VALUES(1) UNION ALL SELECT i+1 FROM n WHERE i<20000)
        INSERT INTO dir(root_id,parent_id,name,id_quality,id_basis,depth,attrs,flags,listing_state,born_run,seen_run,sub_complete)
        SELECT ?1,?2,'synthetic-'||i,'path_observation','none',1,16,0,'complete',1,1,1 FROM n", params![lab.root, modules]).unwrap();
    let npm = lab.store(project, "npm", 42);
    let pip = lab.store(lab.dir, "pip", 10);
    assert_eq!(
        lab.report(200)
            .candidates
            .iter()
            .map(|c| c.node)
            .collect::<Vec<_>>(),
        [NodeKey::Dir(npm), NodeKey::Dir(pip)]
    );
}

#[test]
fn stores_inside_node_modules_or_git_directories_are_not_reported() {
    let lab = Lab::new();
    for name in ["node_modules", ".git"] {
        // Neither pruning rule needs a project manifest.
        let hidden = lab.directory(lab.dir, name, 0);
        lab.store(hidden, "npm", 42);
        lab.file(hidden, "ext4.vhdx", 1, Some(1));
        lab.file(hidden, ".git", 1, Some(1));
    }
    assert!(lab.report(200).candidates.is_empty());
}

#[test]
fn v1_manifest_output_pairs_prune_nested_stores() {
    let lab = Lab::new();
    for (i, (manifest, outputs)) in [
        ("Cargo.toml", &["target"][..]),
        ("pyproject.toml", &[".venv", "venv", "__pycache__"][..]),
        ("requirements.txt", &[".venv", "venv", "__pycache__"][..]),
        ("synthetic.csproj", &["bin", "obj"][..]),
        ("synthetic.sln", &["bin", "obj"][..]),
        ("build.gradle", &["build", ".gradle"][..]),
        ("build.gradle.kts", &["build", ".gradle"][..]),
    ]
    .into_iter()
    .enumerate()
    {
        let project = lab.directory(lab.dir, &format!("project-{i}"), 0);
        lab.file(project, manifest, 1, Some(1));
        for output in outputs {
            let output = lab.directory(project, output, 0);
            // Give the output its own signature too: pruning must happen first.
            lab.file(output, ".git", 1, Some(1));
            lab.store(output, "npm", 42);
            lab.file(output, "ext4.vhdx", 1, Some(1));
        }
    }
    assert!(lab.report(200).candidates.is_empty());
}

#[test]
fn unpaired_outputs_and_stale_v1_manifests_do_not_prune_stores() {
    let lab = Lab::new();
    let project = lab.directory(lab.dir, "project", 0);
    let manifest = lab.file(project, "pyproject.toml", 1, Some(1));
    let venv = lab.directory(project, ".venv", 0);
    let npm = lab.store(venv, "npm", 42);
    let source = lab.directory(project, "bin", 0);
    let pip = lab.store(source, "pip", 10);
    lab.db
        .execute(
            "UPDATE dir SET listing_state='incomplete',seen_run=2 WHERE id=?1",
            [project],
        )
        .unwrap();
    assert_eq!(lab.report(200).candidates.len(), 2);
    lab.db
        .execute("UPDATE file SET seen_run=2 WHERE id=?1", [manifest])
        .unwrap();
    let report = lab.report(200);
    assert_eq!(report.candidates.len(), 1);
    assert_eq!(report.candidates[0].node, NodeKey::Dir(pip));
    lab.db
        .execute(
            "UPDATE dir SET listing_state='complete' WHERE id=?1",
            [project],
        )
        .unwrap();
    lab.db
        .execute("UPDATE file SET seen_run=1 WHERE id=?1", [manifest])
        .unwrap();
    assert!(!lab
        .report(200)
        .candidates
        .iter()
        .any(|c| c.node == NodeKey::Dir(npm)));
}

#[test]
fn granted_root_with_shared_cargo_signature_has_no_observed_parent() {
    let lab = Lab::new();
    lab.file(lab.dir, "CACHEDIR.TAG", 1, Some(1));
    lab.file(lab.dir, ".rustc_info.json", 1, Some(1));
    lab.directory(lab.dir, "debug", 0);
    assert!(lab.report(200).candidates.is_empty());
}

#[test]
fn shared_cargo_requires_a_complete_parent_listing() {
    let lab = Lab::new();
    let parent = lab.directory(lab.dir, "parent", 0);
    lab.store(parent, "shared-cargo", 42);
    assert_eq!(lab.report(200).candidates.len(), 1);
    for update in [
        "listing_state='incomplete'",
        "listing_state='complete',listing_outcome='partial'",
        "listing_state='complete',listing_outcome='stale'",
    ] {
        lab.db
            .execute(&format!("UPDATE dir SET {update} WHERE id=?1"), [parent])
            .unwrap();
        assert!(lab.report(200).candidates.is_empty(), "{update}");
    }
}

#[test]
fn stale_cargo_manifest_in_an_incomplete_parent_still_vetoes_shared_target() {
    let lab = Lab::new();
    let parent = lab.directory(lab.dir, "parent", 0);
    lab.store(parent, "shared-cargo", 42);
    let manifest = lab.file(parent, "Cargo.toml", 1, Some(1));
    lab.db
        .execute(
            "UPDATE dir SET listing_state='incomplete',seen_run=2 WHERE id=?1",
            [parent],
        )
        .unwrap();
    assert!(lab.report(200).candidates.is_empty());
    // A complete relisting must retain the recorded-manifest veto too.
    lab.db
        .execute(
            "UPDATE dir SET listing_state='complete' WHERE id=?1",
            [parent],
        )
        .unwrap();
    assert!(lab.report(200).candidates.is_empty());
    lab.db
        .execute(
            "UPDATE file SET flags=?2 WHERE id=?1",
            params![manifest, EXCLUDED_FLAGS],
        )
        .unwrap();
    assert!(lab.report(200).candidates.is_empty());
}

#[test]
fn alternate_signature_children_are_recognized() {
    let lab = Lab::new();
    for (i, child) in ["http", "http-v2", "wheels"].into_iter().enumerate() {
        let wrapper = lab.directory(lab.dir, &format!("pip-{i}"), 0);
        let pip = lab.directory(wrapper, "pip", 1);
        lab.directory(pip, child, 0);
    }
    for (name, version) in [("store", "v0"), (".pnpm-store", "v3"), ("custom", "v10")] {
        let parent = lab.directory(lab.dir, if name == "custom" { "pnpm" } else { "home" }, 0);
        let store = lab.directory(parent, name, 1);
        let version = lab.directory(store, version, 0);
        lab.directory(version, "files", 0);
    }
    let shared = lab.store(lab.dir, "shared-cargo", 1);
    lab.db
        .execute(
            "UPDATE dir SET name='release' WHERE parent_id=?1 AND name='debug'",
            [shared],
        )
        .unwrap();
    let hub = lab.store(lab.dir, "huggingface", 1);
    lab.db
        .execute(
            "UPDATE dir SET name='datasets--synthetic' WHERE parent_id=?1",
            [hub],
        )
        .unwrap();
    let report = lab.report(200);
    assert_eq!(report.candidates.len(), 8);
    assert_eq!(
        report
            .candidates
            .iter()
            .filter(|c| c.provider == "pip")
            .count(),
        3
    );
    assert_eq!(
        report
            .candidates
            .iter()
            .filter(|c| c.provider == "pnpm")
            .count(),
        3
    );
    assert_eq!(
        report
            .candidates
            .iter()
            .filter(|c| c.provider == "cargo")
            .count(),
        1
    );
    assert_eq!(
        report
            .candidates
            .iter()
            .filter(|c| c.provider == "huggingface")
            .count(),
        1
    );
}

#[test]
fn partial_invalid_and_unknown_allocation_sizes_stay_null() {
    let lab = Lab::new();
    let cache = lab.store(lab.dir, "npm", 42);
    lab.db
        .execute("UPDATE dir SET sub_alloc_unknown=1 WHERE id=?1", [cache])
        .unwrap();
    let report = lab.report(200);
    assert!(report.partial);
    assert_eq!(
        (
            report.candidates[0].logical_bytes,
            report.candidates[0].allocated_bytes
        ),
        (Some(42), None)
    );
    for update in [
        "sub_complete=0,listing_state='incomplete'",
        "sub_complete=1,listing_state='complete',listing_outcome='stale'",
        "listing_outcome='complete',dirty_rev=1,agg_valid_rev=0",
    ] {
        lab.db
            .execute(&format!("UPDATE dir SET {update} WHERE id=?1"), [cache])
            .unwrap();
        let report = lab.report(200);
        // A stale listing cannot supply a structural signature; other partial evidence can.
        if update.contains("'stale'") {
            assert!(report.candidates.is_empty());
        } else {
            assert!(report.partial);
            assert_eq!(report.candidates[0].logical_bytes, None);
            assert_eq!(report.candidates[0].allocated_bytes, None);
        }
    }
    lab.db
        .execute(
            "UPDATE dir SET dirty_rev=0,sub_alloc_unknown=0 WHERE id=?1",
            [cache],
        )
        .unwrap();
    for update in ["sub_complete=0", "sub_complete=1,dirty_rev=1"] {
        lab.db
            .execute(&format!("UPDATE dir SET {update} WHERE id=?1"), [lab.dir])
            .unwrap();
        let report = lab.report(200);
        assert!(report.partial);
        assert_eq!(report.candidates[0].logical_bytes, Some(42));
    }
}

#[test]
fn mid_scan_sizes_are_unknown_and_revoked_roots_are_refused() {
    let lab = Lab::new();
    lab.store(lab.dir, "npm", 42);
    lab.file(lab.dir, "ext4.vhdx", 100, Some(128));
    let WriteReply::Run(_) = lab
        .catalog
        .writer()
        .call(WriteCommand::BeginRun {
            grant_id: lab.grant,
            mode: "full".into(),
            strategy: "fixture".into(),
            started_at_ns: 1,
        })
        .unwrap()
    else {
        panic!()
    };
    let report = lab.report(200);
    assert!(report.partial);
    assert_eq!(report.candidates.len(), 2);
    assert!(report
        .candidates
        .iter()
        .all(|c| c.logical_bytes.is_none() && c.allocated_bytes.is_none()));
    lab.catalog
        .writer()
        .call(WriteCommand::RevokeGrant {
            grant_id: lab.grant,
            revoked_at_ns: 2,
        })
        .unwrap();
    assert!(matches!(
        lab.catalog.reader().unwrap().machine_stores(lab.root, 200),
        Err(Error::NotFound)
    ));
}

#[test]
fn caps_truncation_and_ordering_distinguish_known_zero_from_unknown() {
    let lab = Lab::new();
    let mut reader = lab.catalog.reader().unwrap();
    for cap in [0, 201] {
        assert!(matches!(
            reader.machine_stores(lab.root, cap),
            Err(Error::Invalid(_))
        ));
    }
    let small = lab.file(lab.dir, "pagefile.sys", 10, Some(10));
    let large = lab.store(lab.dir, "npm", 100);
    let empty = lab.store(lab.dir, "ollama", 0);
    let unknown = lab.store(lab.dir, "pnpm", 9999);
    lab.db
        .execute("UPDATE dir SET sub_complete=0 WHERE id=?1", [unknown])
        .unwrap();
    let expected = vec![
        NodeKey::Dir(large),
        NodeKey::File(small),
        NodeKey::Dir(empty),
        NodeKey::Dir(unknown),
    ];
    let report = lab.report(200);
    assert_eq!(
        report.candidates.iter().map(|c| c.node).collect::<Vec<_>>(),
        expected
    );
    assert_eq!(report.candidates[2].logical_bytes, Some(0));
    assert_eq!(report.candidates[3].logical_bytes, None);
    assert!(!report.truncated);
    for cap in [1, 2, 3] {
        let report = lab.report(cap);
        assert!(report.truncated);
        assert!(
            report.partial,
            "even candidates beyond the cap have unknown sizes"
        );
        assert_eq!(
            report.candidates.iter().map(|c| c.node).collect::<Vec<_>>(),
            expected[..cap]
        );
    }
    reader.set_deadline(std::time::Instant::now());
    assert!(matches!(
        reader.machine_stores(lab.root, 200),
        Err(Error::Cancelled)
    ));
}

#[test]
fn equal_sizes_sort_by_node_id_with_directory_before_file_on_id_ties() {
    let lab = Lab::new();
    let store = lab.store(lab.dir, "git", 10);
    // Tie a root-query file with a walk-query directory, in separate key spaces.
    lab.db.execute("INSERT INTO file(id,dir_id,name,logical,allocated,attrs,flags,born_run,seen_run) VALUES(?1,?2,'pagefile.sys',10,10,32,0,1,1)", params![store, lab.dir]).unwrap();
    let other = lab.file(lab.dir, "Docker.vhdx", 10, Some(10));
    assert_eq!(
        lab.report(200)
            .candidates
            .iter()
            .map(|c| c.node)
            .collect::<Vec<_>>(),
        [
            NodeKey::Dir(store),
            NodeKey::File(store),
            NodeKey::File(other)
        ]
    );
}

#[test]
fn shields_apply_to_candidates_ancestors_and_signature_rows() {
    let lab = Lab::new();
    let outer = lab.directory(lab.dir, "outer", 0);
    let cache = lab.store(outer, "npm", 42);
    let content: i64 = lab
        .db
        .query_row(
            "SELECT id FROM dir WHERE parent_id=?1 AND name='content-v2'",
            [cache],
            |r| r.get(0),
        )
        .unwrap();
    let disk = lab.file(outer, "ext4.vhdx", 42, Some(42));
    let shields = [
        (EXCLUDED_FLAGS, 16, "complete"),
        (1, 16, "complete"),
        (1 << 1, 16, "complete"),
        (1 << 6, 16, "complete"),
        (1 << 7, 16, "complete"),
        (1 << 9, 16, "complete"),
        (0, 16 | 1024, "complete"),
        (0, 16, "excluded"),
        (0, 16, "denied"),
        (0, 16, "absent_pending"),
    ];
    for id in [cache, content, outer] {
        for (flags, attrs, state) in shields {
            lab.db
                .execute(
                    "UPDATE dir SET flags=?2,attrs=?3,listing_state=?4 WHERE id=?1",
                    params![id, flags, attrs, state],
                )
                .unwrap();
            let report = lab.report(200);
            assert!(
                !report
                    .candidates
                    .iter()
                    .any(|c| c.node == NodeKey::Dir(cache)),
                "shield {id}: {flags}/{attrs}/{state}"
            );
            assert_eq!(report.candidates.len(), usize::from(id != outer));
            lab.db
                .execute(
                    "UPDATE dir SET flags=0,attrs=16,listing_state='complete' WHERE id=?1",
                    [id],
                )
                .unwrap();
        }
    }
    let worktree = lab.store(lab.dir, "git", 10);
    let marker: i64 = lab
        .db
        .query_row("SELECT id FROM file WHERE dir_id=?1", [worktree], |r| {
            r.get(0)
        })
        .unwrap();
    for id in [disk, marker] {
        for (flags, attrs) in [
            (EXCLUDED_FLAGS, 32),
            (1, 32),
            (1 << 1, 32),
            (1 << 6, 32),
            (1 << 7, 32),
            (1 << 9, 32),
            (0, 32 | 1024),
        ] {
            lab.db
                .execute(
                    "UPDATE file SET flags=?2,attrs=?3 WHERE id=?1",
                    params![id, flags, attrs],
                )
                .unwrap();
            let report = lab.report(200);
            let blocked = if id == disk {
                NodeKey::File(disk)
            } else {
                NodeKey::Dir(worktree)
            };
            assert!(!report.candidates.iter().any(|c| c.node == blocked));
            lab.db
                .execute("UPDATE file SET flags=0,attrs=32 WHERE id=?1", [id])
                .unwrap();
        }
    }
    lab.db
        .execute(
            "UPDATE dir SET listing_state='incomplete',seen_run=2 WHERE id IN (?1,?2)",
            params![outer, worktree],
        )
        .unwrap();
    let report = lab.report(200);
    assert!(!report
        .candidates
        .iter()
        .any(|c| c.node == NodeKey::File(disk) || c.node == NodeKey::Dir(worktree)));
    lab.db
        .execute(
            "UPDATE file SET seen_run=2 WHERE id IN (?1,?2)",
            params![disk, marker],
        )
        .unwrap();
    assert_eq!(lab.report(200).candidates.len(), 3);
}

fn row_checksums(db: &Connection) -> Vec<(usize, u64)> {
    use std::hash::{DefaultHasher, Hash, Hasher};
    ["dir", "file"]
        .into_iter()
        .map(|table| {
            let mut checksum = DefaultHasher::new();
            let mut stmt = db
                .prepare(&format!("SELECT * FROM {table} ORDER BY id"))
                .unwrap();
            let columns = stmt.column_count();
            let mut rows = stmt.query([]).unwrap();
            let mut count = 0;
            while let Some(row) = rows.next().unwrap() {
                count += 1;
                for col in 0..columns {
                    format!("{:?}", row.get_ref(col).unwrap()).hash(&mut checksum);
                }
            }
            (count, checksum.finish())
        })
        .collect()
}

#[test]
fn reading_never_changes_dir_or_file_rows_even_when_the_root_needs_repair() {
    let lab = Lab::new();
    lab.store(lab.dir, "npm", 42);
    lab.file(lab.dir, "ext4.vhdx", 51, Some(64));
    for dirty in [false, true] {
        if dirty {
            lab.db
                .execute(
                    "UPDATE dir SET dirty_rev=agg_valid_rev+1 WHERE id=?1",
                    [lab.dir],
                )
                .unwrap();
        }
        let before = row_checksums(&lab.db);
        let report = lab.report(200);
        assert_eq!(report.candidates.len(), 2);
        assert_eq!(report.partial, dirty);
        assert_eq!(
            row_checksums(&lab.db),
            before,
            "the read must not repair or change any observation"
        );
    }
}

#[test]
fn exhausted_walk_budget_returns_partial_advice_and_does_not_poison_the_reader() {
    let lab = Lab::new();
    lab.db.execute("WITH RECURSIVE n(i) AS (VALUES(1) UNION ALL SELECT i+1 FROM n WHERE i<20000)
        INSERT INTO dir(root_id,parent_id,name,id_quality,id_basis,depth,attrs,flags,listing_state,born_run,seen_run,sub_complete)
        SELECT ?1,?2,'synthetic-'||i,'path_observation','none',1,16,0,'complete',1,1,1 FROM n", params![lab.root, lab.dir]).unwrap();
    let mut reader = lab.catalog.reader().unwrap();
    reader.detector_steps = 2_000_000;
    let report = reader.machine_stores(lab.root, 200).unwrap();
    assert!(report.partial);
    assert!(report.budget_hit);
    assert!(report.candidates.is_empty());
    lab.db
        .execute("DELETE FROM dir WHERE parent_id=?1", [lab.dir])
        .unwrap();
    lab.store(lab.dir, "npm", 42);
    assert_eq!(
        reader
            .machine_stores(lab.root, 200)
            .unwrap()
            .candidates
            .len(),
        1
    );
}

#[test]
fn root_candidates_survive_an_exhausted_walk_budget() {
    let lab = Lab::new();
    lab.db.execute("WITH RECURSIVE n(i) AS (VALUES(1) UNION ALL SELECT i+1 FROM n WHERE i<30000)
        INSERT INTO dir(root_id,parent_id,name,id_quality,id_basis,depth,attrs,flags,listing_state,born_run,seen_run,sub_complete)
        SELECT ?1,?2,'synthetic-'||i,'path_observation','none',1,16,0,'complete',1,1,1 FROM n", params![lab.root, lab.dir]).unwrap();
    let bin = lab.directory(lab.dir, "$Recycle.Bin", 100);
    let pagefile = lab.file(lab.dir, "pagefile.sys", 200, Some(200));
    let mut reader = lab.catalog.reader().unwrap();
    reader.detector_steps = 2_000_000;
    let report = reader.machine_stores(lab.root, 200).unwrap();
    assert!(report.partial);
    assert!(report.budget_hit);
    assert!(!report.truncated);
    assert_eq!(
        report
            .candidates
            .iter()
            .map(|c| (c.node, c.class, c.logical_bytes))
            .collect::<Vec<_>>(),
        [
            (NodeKey::File(pagefile), "system_managed", Some(200)),
            (NodeKey::Dir(bin), "recycle_bin", Some(100))
        ]
    );
}

#[test]
fn a_cut_walk_keeps_what_it_had_found_and_opens_the_largest_folders_first() {
    let lab = Lab::new();
    let near = lab.store(lab.dir, "npm", 42);
    let wide = lab.directory(lab.dir, "wide", 0);
    lab.db.execute("WITH RECURSIVE n(i) AS (VALUES(1) UNION ALL SELECT i+1 FROM n WHERE i<30000)
        INSERT INTO dir(root_id,parent_id,name,id_quality,id_basis,depth,attrs,flags,listing_state,born_run,seen_run,sub_complete)
        SELECT ?1,?2,'synthetic-'||i,'path_observation','none',2,16,0,'complete',1,1,1 FROM n", params![lab.root, wide]).unwrap();
    let last: i64 = lab
        .db
        .query_row("SELECT max(id) FROM dir WHERE parent_id=?1", [wide], |r| {
            r.get(0)
        })
        .unwrap();
    let far = lab.store(last, "npm", 4200);
    let large = lab.directory(lab.dir, "large", 900);
    let inside = lab.store(large, "npm", 900);
    let bin = lab.directory(lab.dir, "$Recycle.Bin", 100);
    let mut reader = lab.catalog.reader().unwrap();
    let found = |r: &MachineStores| r.candidates.iter().map(|c| c.node).collect::<Vec<_>>();
    let full = reader.machine_stores(lab.root, 200).unwrap();
    assert!(!full.budget_hit);
    assert_eq!(found(&full), [far, inside, bin, near].map(NodeKey::Dir));
    reader.detector_steps = 2_000_000;
    let cut = reader.machine_stores(lab.root, 200).unwrap();
    assert!(cut.budget_hit && cut.partial && !cut.truncated);
    assert_eq!(found(&cut), [inside, bin, near].map(NodeKey::Dir));
}

#[test]
fn a_walk_kept_to_places_finds_them_and_what_is_around_them_by_the_same_rules() {
    let lab = Lab::new();
    let steamapps = lab.path(lab.dir, &["steamapps"]);
    let manifest = lab.file(steamapps, "appmanifest_480.acf", 1, Some(1));
    let common = lab.directory(steamapps, "common", 0);
    let game = lab.directory(common, "Synthetic Game", 500);
    let modules = lab.directory(game, "node_modules", 5);
    let disks = lab.directory(lab.dir, "disks", 0);
    let disk = lab.file(disks, "ext4.vhdx", 40, Some(40));
    let near = lab.store(lab.dir, "npm", 42);
    let elsewhere = lab.store(disks, "npm", 41);
    lab.db.execute("WITH RECURSIVE n(i) AS (VALUES(1) UNION ALL SELECT i+1 FROM n WHERE i<100000)
        INSERT INTO dir(root_id,parent_id,name,id_quality,id_basis,depth,attrs,flags,listing_state,born_run,seen_run,sub_complete)
        SELECT ?1,?2,'synthetic-'||i,'path_observation','none',2,16,0,'complete',1,1,1 FROM n", params![lab.root, common]).unwrap();
    let mut reader = lab.catalog.reader().unwrap();
    // The walk's own work budget is spent when it looks again.
    reader.detector_steps = 1;
    let mut among = |places: &[NodeKey]| {
        let report = reader
            .machine_stores_among(lab.root, places, 200, false)
            .unwrap();
        assert!(!report.budget_hit);
        let nodes = report.candidates.iter().map(|c| c.node);
        nodes.collect::<Vec<_>>()
    };
    let (game, disk) = (NodeKey::Dir(game), NodeKey::File(disk));
    // The game around a dependency folder is found; the stores beside it are not asked for.
    assert_eq!(among(&[NodeKey::Dir(modules)]), [game]);
    assert_eq!(among(&[disk]), [disk]);
    assert_eq!(
        among(&[NodeKey::Dir(near), disk]),
        [near]
            .map(NodeKey::Dir)
            .into_iter()
            .chain([disk])
            .collect::<Vec<_>>()
    );
    assert_eq!(
        among(&[NodeKey::Dir(elsewhere)]),
        [NodeKey::Dir(elsewhere), disk]
    );
    assert_eq!(among(&[]), []);
    lab.db
        .execute("DELETE FROM file WHERE id=?1", [manifest])
        .unwrap();
    assert_eq!(among(&[NodeKey::Dir(modules), game]), []);
}

#[test]
fn the_files_of_a_folder_the_walk_stops_at_are_not_read() {
    let lab = Lab::new();
    let temp = lab.path(lab.dir, &["AppData", "Local", "Temp"]);
    lab.db
        .execute(
            "WITH RECURSIVE n(i) AS (VALUES(1) UNION ALL SELECT i+1 FROM n WHERE i<100000)
        INSERT INTO file(dir_id,name,logical,allocated,attrs,flags,born_run,seen_run)
        SELECT ?1,'synthetic-'||i,1,1,32,0,1,1 FROM n",
            [temp],
        )
        .unwrap();
    let mut reader = lab.catalog.reader().unwrap();
    reader.detector_steps = 100_000;
    let report = reader.machine_stores(lab.root, 200).unwrap();
    assert!(!report.budget_hit);
    assert_eq!(report.candidates.len(), 1);
}

#[test]
fn root_query_respects_shields_and_same_run_file_observations() {
    let lab = Lab::new();
    let bin = lab.directory(lab.dir, "$Recycle.Bin", 100);
    let windows = lab.directory(lab.dir, "Windows", 0);
    let system = lab.directory(windows, "WinSxS", 200);
    let pagefile = lab.file(lab.dir, "pagefile.sys", 300, Some(300));
    for id in [bin, windows, system, lab.dir] {
        lab.db
            .execute(
                "UPDATE dir SET flags=?2 WHERE id=?1",
                params![id, EXCLUDED_FLAGS],
            )
            .unwrap();
        let report = lab.report(200);
        assert!(!report
            .candidates
            .iter()
            .any(|c| { c.node == NodeKey::Dir(if id == windows { system } else { id }) }));
        if id == lab.dir {
            assert!(report.candidates.is_empty());
        }
        lab.db
            .execute("UPDATE dir SET flags=0 WHERE id=?1", [id])
            .unwrap();
    }
    lab.db
        .execute("UPDATE file SET attrs=attrs|1024 WHERE id=?1", [pagefile])
        .unwrap();
    assert_eq!(lab.report(200).candidates.len(), 2);
    lab.db
        .execute("UPDATE file SET attrs=32 WHERE id=?1", [pagefile])
        .unwrap();
    lab.db
        .execute(
            "UPDATE dir SET listing_state='incomplete',seen_run=2 WHERE id=?1",
            [lab.dir],
        )
        .unwrap();
    assert_eq!(lab.report(200).candidates.len(), 2);
    lab.db
        .execute("UPDATE file SET seen_run=2 WHERE id=?1", [pagefile])
        .unwrap();
    assert_eq!(lab.report(200).candidates.len(), 3);
    lab.db
        .execute(
            "UPDATE dir SET listing_outcome='stale' WHERE id=?1",
            [windows],
        )
        .unwrap();
    assert!(!lab
        .report(200)
        .candidates
        .iter()
        .any(|c| c.node == NodeKey::Dir(system)));
}

#[test]
fn exhausted_root_query_budget_is_still_an_error() {
    let lab = Lab::new();
    // Many synthetic observations of a root-level candidate exhaust the first query itself.
    lab.db
        .execute(
            "WITH RECURSIVE n(i) AS (VALUES(1) UNION ALL SELECT i+1 FROM n WHERE i<100000)
        INSERT INTO file(dir_id,name,logical,allocated,attrs,flags,born_run,seen_run)
        SELECT ?1,'pagefile.sys',1,1,32,0,1,1 FROM n",
            [lab.dir],
        )
        .unwrap();
    let mut reader = lab.catalog.reader().unwrap();
    reader.detector_steps = 2_000_000;
    assert!(matches!(
        reader.machine_stores(lab.root, 200),
        Err(Error::ResourceBudget)
    ));
}

// Rules v4: Windows leftovers. Synthetic names only; nothing is opened or executed.
impl Lab {
    fn path(&self, parent: i64, names: &[&str]) -> i64 {
        names.iter().fold(parent, |p, n| self.directory(p, n, 0))
    }
    fn nodes(&self) -> Vec<NodeKey> {
        sorted(self.report(200).candidates.iter().map(|c| c.node).collect())
    }
}

fn sorted(mut nodes: Vec<NodeKey>) -> Vec<NodeKey> {
    nodes.sort_by_key(|n| format!("{n:?}"));
    nodes
}

#[test]
fn windows_leftover_rules_are_recognised_with_their_own_owner_steps() {
    let lab = Lab::new();
    let windows = lab.directory(lab.dir, "Windows", 0);
    let programdata = lab.directory(lab.dir, "ProgramData", 0);
    let local = lab.path(lab.dir, &["Users", "synthetic-user", "AppData", "Local"]);
    let nvidia = lab.directory(local, "NVIDIA", 0);
    let amd = lab.directory(local, "AMD", 0);
    let wer = lab.path(programdata, &["Microsoft", "Windows", "WER"]);
    let distribution = lab.directory(windows, "SoftwareDistribution", 50);
    let delivery = lab.path(
        windows,
        &[
            "ServiceProfiles",
            "NetworkService",
            "AppData",
            "Local",
            "Microsoft",
            "Windows",
            "DeliveryOptimization",
        ],
    );
    let amd_root = lab.directory(lab.dir, "AMD", 410);
    lab.file(amd_root, "Setup.exe", 1, Some(1));
    let nvidia_root = lab.directory(lab.dir, "NVIDIA", 411);
    lab.directory(nvidia_root, "DisplayDriver", 0);
    let dump = lab.file(windows, "MEMORY.DMP", 800, Some(800));

    let leftover = "windows_leftover";
    let manual = "windows_manual_leftover";
    let previous = "Previous Windows installation(s)";
    let dumps = "System error memory dump files";
    let reports = "Windows Error Reports and Feedback Diagnostics";
    let shader = "DirectX Shader Cache";
    let extract = "Delete by hand after the driver is installed";
    let delivery_step = "Delivery Optimization Files";
    let never = "never remove by hand";
    let dir = |parent, name, bytes| NodeKey::Dir(lab.directory(parent, name, bytes));
    let expected = [
        (dir(lab.dir, "Windows.old", 101), leftover, previous),
        (dir(lab.dir, "$WINDOWS.~BT", 102), leftover, previous),
        (dir(lab.dir, "$WINDOWS.~WS", 103), leftover, previous),
        (NodeKey::File(dump), leftover, dumps),
        // Windows 11 lists minidumps as their own Disk Cleanup category (#1076).
        (
            dir(windows, "Minidump", 201),
            leftover,
            "System error minidump files",
        ),
        (dir(windows, "LiveKernelReports", 202), leftover, dumps),
        (dir(windows, "Temp", 203), leftover, "Storage Sense"),
        (dir(local, "Temp", 204), leftover, "Storage Sense"),
        (dir(wer, "ReportArchive", 301), leftover, reports),
        (dir(wer, "ReportQueue", 302), leftover, reports),
        (
            dir(local, "CrashDumps", 205),
            manual,
            "Review the dump files by hand",
        ),
        (dir(local, "D3DSCache", 206), leftover, shader),
        (dir(nvidia, "DXCache", 207), leftover, shader),
        (dir(nvidia, "GLCache", 208), leftover, shader),
        (dir(amd, "DxCache", 209), leftover, shader),
        (NodeKey::Dir(amd_root), manual, extract),
        (NodeKey::Dir(nvidia_root), manual, extract),
        (
            dir(distribution, "DeliveryOptimization", 51),
            leftover,
            delivery_step,
        ),
        (dir(delivery, "Cache", 52), leftover, delivery_step),
        (
            dir(programdata, "Package Cache", 303),
            "system_managed",
            never,
        ),
        (dir(windows, "Installer", 304), "system_managed", never),
        (
            NodeKey::Dir(distribution),
            "system_managed",
            "managed by Windows",
        ),
    ];
    let report = lab.report(200);
    assert_eq!(report.rules_version, 7);
    assert!(!report.partial && !report.truncated && !report.budget_hit);
    assert_eq!(report.candidates.len(), expected.len());
    for (node, class, step) in expected {
        let c = report.candidates.iter().find(|c| c.node == node).unwrap();
        assert_eq!((c.class, c.provider), (class, "windows"), "{node:?}");
        assert!(c.owner_step.contains(step), "{node:?}: {}", c.owner_step);
        assert_eq!(c.relocation, None);
        assert!(c.logical_bytes.is_some() && c.allocated_bytes.is_some());
        assert!(c.owner_step.len() <= 256 && c.reason.len() <= 256 && c.uncertainty.len() <= 512);
        assert!(!c.reason.is_empty());
        assert!(c
            .uncertainty
            .ends_with("This is advice, never a disposability claim."));
    }
    // Sizes are the recorded aggregates, and a file uses its own.
    let size = |name: &str| {
        let c = report.candidates.iter().find(|c| c.name == name).unwrap();
        (c.logical_bytes, c.allocated_bytes)
    };
    assert_eq!(size("MEMORY.DMP"), (Some(800), Some(800)));
    assert_eq!(size("Windows.old"), (Some(101), Some(101)));
}

#[test]
fn windows_leftover_names_compare_ascii_case_insensitively() {
    let lab = Lab::new();
    let windows = lab.directory(lab.dir, "WINDOWS", 0);
    let programdata = lab.directory(lab.dir, "programdata", 0);
    let local = lab.path(lab.dir, &["users", "u", "APPDATA", "local"]);
    let nvidia = lab.directory(local, "nvidia", 0);
    let wer = lab.path(programdata, &["MICROSOFT", "windows", "wer"]);
    let expected = vec![
        NodeKey::Dir(lab.directory(lab.dir, "WINDOWS.OLD", 1)),
        NodeKey::Dir(lab.directory(lab.dir, "$windows.~bt", 1)),
        NodeKey::File(lab.file(windows, "memory.dmp", 1, Some(1))),
        NodeKey::Dir(lab.directory(windows, "MINIDUMP", 1)),
        NodeKey::Dir(lab.directory(windows, "temp", 1)),
        NodeKey::Dir(lab.directory(local, "TEMP", 1)),
        NodeKey::Dir(lab.directory(local, "crashdumps", 1)),
        NodeKey::Dir(lab.directory(local, "d3dscache", 1)),
        NodeKey::Dir(lab.directory(nvidia, "dxcache", 1)),
        NodeKey::Dir(lab.directory(wer, "reportqueue", 1)),
        NodeKey::Dir(lab.directory(programdata, "PACKAGE CACHE", 1)),
    ];
    assert_eq!(lab.nodes(), sorted(expected));
}

#[test]
fn noncanonical_case_delivery_optimization_shields_its_nested_stores() {
    let lab = Lab::new();
    let windows = lab.directory(lab.dir, "WINDOWS", 0);
    let distribution = lab.directory(windows, "SoftwareDistribution", 0);
    let delivery = lab.directory(distribution, "DeliveryOptimization", 50);
    lab.store(delivery, "npm", 10);
    assert_eq!(lab.nodes(), [NodeKey::Dir(delivery)]);
}

#[test]
fn windows_leftover_names_in_the_wrong_place_are_not_candidates() {
    let lab = Lab::new();
    // Everything under `users` is below the root, so no root-relative rule can match it.
    let users = lab.path(lab.dir, &["Users", "u"]);
    for chain in [
        &["Windows.old"][..],
        &["$WINDOWS.~BT"],
        &["Temp"],
        &["Local", "Temp"],
        &["AppData", "Temp"],
        &["AppData", "Roaming", "Temp"],
        &["AppData", "LocalLow", "Temp"],
        &["Windows", "Temp"],
        &["Windows", "Minidump"],
        &["Windows", "LiveKernelReports"],
        &["Windows", "Installer"],
        &["Windows", "SoftwareDistribution", "DeliveryOptimization"],
        &["AppData", "CrashDumps"],
        &["Local", "CrashDumps"],
        &["AppData", "Roaming", "D3DSCache"],
        &["Local", "D3DSCache"],
        &["AppData", "Local", "AMD", "GLCache"],
        &["AppData", "Local", "NVIDIA", "Cache"],
        &["AppData", "Roaming", "NVIDIA", "DXCache"],
        &["Local", "NVIDIA", "GLCache"],
        &["AppData", "Local", "Other", "DXCache"],
        &["ProgramData", "Package Cache"],
        &["ProgramData", "Microsoft", "Package Cache"],
        &[
            "ProgramData",
            "Microsoft",
            "Windows",
            "WER",
            "ReportArchive",
        ],
        &[
            "AppData",
            "Local",
            "Microsoft",
            "Windows",
            "DeliveryOptimization",
            "Cache",
        ],
        &[
            "ServiceProfiles",
            "LocalService",
            "AppData",
            "Local",
            "Microsoft",
            "Windows",
            "DeliveryOptimization",
            "Cache",
        ],
    ] {
        lab.path(users, chain);
    }
    lab.file(users, "MEMORY.DMP", 1, Some(1));
    lab.directory(lab.path(users, &["AMD"]), "Setup.exe", 0);
    lab.file(lab.path(users, &["NVIDIA"]), "Setup.exe", 1, Some(1));
    // Directly under the root, but a file, a wrong parent or a missing link in the chain.
    lab.file(lab.dir, "Windows.old", 1, Some(1));
    lab.file(lab.dir, "$WINDOWS.~WS", 1, Some(1));
    lab.file(lab.dir, "MEMORY.DMP", 1, Some(1));
    for name in [
        "Temp",
        "Minidump",
        "LiveKernelReports",
        "Installer",
        "Package Cache",
    ] {
        lab.directory(lab.dir, name, 1);
    }
    let windows = lab.directory(lab.dir, "Windows", 0);
    lab.directory(windows, "MEMORY.DMP", 1);
    lab.file(windows, "Temp", 1, Some(1));
    lab.path(windows, &["System32", "Temp"]);
    lab.path(windows, &["System32", "Minidump"]);
    lab.path(windows, &["System32", "Installer"]);
    lab.file(lab.path(windows, &["System32"]), "MEMORY.DMP", 1, Some(1));
    let programdata = lab.directory(lab.dir, "ProgramData", 0);
    lab.path(programdata, &["Other", "Package Cache"]);
    lab.path(programdata, &["Microsoft", "WER", "ReportArchive"]);
    lab.path(programdata, &["Microsoft", "Windows", "WER", "Other"]);
    lab.path(
        programdata,
        &["Microsoft", "Windows", "Other", "ReportArchive"],
    );
    let names: Vec<_> = lab
        .report(200)
        .candidates
        .iter()
        .map(|c| c.name.clone())
        .collect();
    assert!(names.is_empty(), "{names:?}");
}

type Payload = dyn Fn(&Lab, i64) -> i64;

#[test]
fn driver_extracts_need_an_installer_payload_directly_under_the_root() {
    let positives: [&Payload; 5] = [
        &|lab, v| lab.file(v, "SETUP.EXE", 1, Some(1)),
        &|lab, v| lab.directory(v, "Packages", 0),
        &|lab, v| lab.directory(v, "Display.Driver", 0),
        &|lab, v| lab.directory(v, "DisplayDriver", 0),
        &|lab, v| lab.file(lab.directory(v, "package", 0), "Setup.exe", 1, Some(1)),
    ];
    for vendor in ["AMD", "NVIDIA", "nvidia"] {
        for payload in positives {
            let lab = Lab::new();
            let v = lab.directory(lab.dir, vendor, 7);
            payload(&lab, v);
            let report = lab.report(200);
            assert_eq!(report.candidates.len(), 1, "{vendor}");
            assert_eq!(report.candidates[0].node, NodeKey::Dir(v));
            assert_eq!(report.candidates[0].class, "windows_manual_leftover");
        }
    }
    // Pick one rule: no payload, a payload two levels down, an unlisted vendor, the wrong vendor
    // or a vendor below the root are all advice-free.
    let negatives: [&dyn Fn(&Lab); 6] = [
        &|lab| {
            lab.directory(lab.dir, "AMD", 1);
        },
        &|lab| {
            let v = lab.directory(lab.dir, "NVIDIA", 1);
            lab.file(lab.directory(v, "Docs", 0), "readme.txt", 1, Some(1));
        },
        &|lab| {
            let v = lab.directory(lab.dir, "AMD", 1);
            lab.file(lab.path(v, &["package", "deeper"]), "Setup.exe", 1, Some(1));
        },
        &|lab| {
            let v = lab.directory(lab.dir, "Intel", 1);
            lab.file(v, "Setup.exe", 1, Some(1));
        },
        &|lab| {
            let v = lab.directory(lab.dir, "NVIDIA Corporation", 1);
            lab.file(v, "Setup.exe", 1, Some(1));
        },
        &|lab| {
            let v = lab.path(lab.dir, &["Program Files", "NVIDIA"]);
            lab.file(v, "Setup.exe", 1, Some(1));
        },
    ];
    for decoy in negatives {
        let lab = Lab::new();
        decoy(&lab);
        assert!(lab.report(200).candidates.is_empty());
    }
    // A vendor directory whose listing is stale proves nothing about its payload.
    let lab = Lab::new();
    let v = lab.directory(lab.dir, "AMD", 1);
    lab.file(v, "Setup.exe", 1, Some(1));
    lab.db
        .execute("UPDATE dir SET listing_outcome='stale' WHERE id=?1", [v])
        .unwrap();
    assert!(lab.report(200).candidates.is_empty());
}

#[test]
fn windows_leftover_stores_shield_their_subtrees() {
    let lab = Lab::new();
    let windows = lab.directory(lab.dir, "Windows", 0);
    let programdata = lab.directory(lab.dir, "ProgramData", 0);
    let local = lab.path(lab.dir, &["Users", "u", "AppData", "Local"]);
    let wer = lab.path(programdata, &["Microsoft", "Windows", "WER"]);
    let amd = lab.directory(lab.dir, "AMD", 0);
    lab.file(amd, "Setup.exe", 1, Some(1));
    let mut shells = vec![
        lab.directory(lab.dir, "Windows.old", 50),
        lab.directory(lab.dir, "$WINDOWS.~WS", 50),
        lab.directory(windows, "Temp", 50),
        lab.directory(windows, "Minidump", 50),
        lab.directory(windows, "Installer", 50),
        lab.directory(programdata, "Package Cache", 50),
        lab.directory(wer, "ReportArchive", 50),
        lab.directory(local, "Temp", 50),
        lab.directory(local, "D3DSCache", 50),
        amd,
    ];
    for shell in &shells {
        lab.store(*shell, "npm", 10);
        lab.store(*shell, "git", 10);
        lab.file(*shell, "ext4.vhdx", 10, Some(10));
    }
    assert_eq!(
        lab.nodes(),
        sorted(shells.iter().map(|d| NodeKey::Dir(*d)).collect())
    );
    // A vendor directory without a payload is not a store, so what it holds is still found.
    let bare = lab.directory(lab.dir, "NVIDIA", 5);
    let inner = lab.store(bare, "npm", 10);
    shells.push(inner);
    assert_eq!(
        lab.nodes(),
        sorted(shells.iter().map(|d| NodeKey::Dir(*d)).collect())
    );
}

#[test]
fn windows_leftover_chain_rules_hide_descendants_of_unusable_intermediates() {
    let lab = Lab::new();
    let windows = lab.directory(lab.dir, "Windows", 0);
    let local = lab.path(lab.dir, &["Users", "synthetic-user", "AppData", "Local"]);
    let nvidia = lab.directory(local, "NVIDIA", 0);
    let dx = lab.directory(nvidia, "DXCache", 11);
    let gl = lab.directory(nvidia, "GLCache", 12);
    let network = lab.path(windows, &["ServiceProfiles", "NetworkService"]);
    let delivery_parent = lab.path(
        network,
        &[
            "AppData",
            "Local",
            "Microsoft",
            "Windows",
            "DeliveryOptimization",
        ],
    );
    let cache = lab.directory(delivery_parent, "Cache", 13);
    let distribution = lab.directory(windows, "SoftwareDistribution", 14);
    let delivery = lab.directory(distribution, "DeliveryOptimization", 15);
    let wer = lab.path(lab.dir, &["ProgramData", "Microsoft", "Windows", "WER"]);
    let archive = lab.directory(wer, "ReportArchive", 16);
    let queue = lab.directory(wer, "ReportQueue", 17);
    let unrelated = lab.store(lab.dir, "npm", 18);
    let all = sorted(
        [
            dx,
            gl,
            cache,
            distribution,
            delivery,
            archive,
            queue,
            unrelated,
        ]
        .into_iter()
        .map(NodeKey::Dir)
        .collect(),
    );
    assert_eq!(lab.nodes(), all);

    // Local and NetworkService exercise the recursive walk; SoftwareDistribution and WER
    // exercise the root query's listed intermediate joins. The leaves themselves stay current.
    for (label, ancestor, descendants) in [
        ("Local", local, vec![dx, gl]),
        ("NetworkService", network, vec![cache]),
        ("SoftwareDistribution", distribution, vec![delivery]),
        ("WER", wer, vec![archive, queue]),
    ] {
        for (set, hides_ancestor) in [
            (format!("flags={EXCLUDED_FLAGS}"), true),
            ("listing_state='excluded'".into(), true),
            ("listing_outcome='stale'".into(), false),
        ] {
            lab.db
                .execute(&format!("UPDATE dir SET {set} WHERE id=?1"), [ancestor])
                .unwrap();
            let report = lab.report(200);
            let nodes = sorted(report.candidates.iter().map(|c| c.node).collect());
            let expected: Vec<_> = all
                .iter()
                .copied()
                .filter(|node| {
                    !descendants.iter().any(|id| *node == NodeKey::Dir(*id))
                        && !(hides_ancestor && *node == NodeKey::Dir(ancestor))
                })
                .collect();
            assert_eq!(nodes, expected, "{label}: {set}");
            let control = report
                .candidates
                .iter()
                .find(|c| c.node == NodeKey::Dir(unrelated))
                .expect("an unusable chain must not hide an unrelated current store");
            assert_eq!(control.coverage, "complete");
            assert_eq!(
                (control.logical_bytes, control.allocated_bytes),
                (Some(18), Some(18))
            );
            // Staleness invalidates knowledge of the directory's contents, not its own name.
            // Its informational candidate stays unknown while DeliveryOptimization is hidden.
            if ancestor == distribution && !hides_ancestor {
                let system = report
                    .candidates
                    .iter()
                    .find(|c| c.node == NodeKey::Dir(distribution))
                    .unwrap();
                assert_eq!(system.class, "system_managed");
                assert_eq!((system.logical_bytes, system.allocated_bytes), (None, None));
                assert!(report.partial);
            }
            lab.db
                .execute(
                    "UPDATE dir SET flags=0,listing_state='complete',listing_outcome=NULL WHERE id=?1",
                    [ancestor],
                )
                .unwrap();
            assert_eq!(lab.nodes(), all, "restored {label}: {set}");
        }
    }
}

#[test]
fn windows_leftover_rules_respect_the_shared_safety_filters() {
    let lab = Lab::new();
    let windows = lab.directory(lab.dir, "Windows", 0);
    let programdata = lab.directory(lab.dir, "ProgramData", 0);
    let local = lab.path(lab.dir, &["Users", "u", "AppData", "Local"]);
    let dump = lab.file(windows, "MEMORY.DMP", 9, Some(9));
    let dirs = [
        lab.directory(lab.dir, "Windows.old", 1),
        lab.directory(windows, "Temp", 1),
        lab.directory(programdata, "Package Cache", 1),
        lab.directory(local, "Temp", 1),
    ];
    let all = {
        let mut all: Vec<_> = dirs.iter().map(|d| NodeKey::Dir(*d)).collect();
        all.push(NodeKey::File(dump));
        sorted(all)
    };
    assert_eq!(lab.nodes(), all);
    for id in dirs {
        for set in [
            format!("attrs=attrs|1024 WHERE id={id}"),
            format!("flags={EXCLUDED_FLAGS} WHERE id={id}"),
            format!("listing_state='denied' WHERE id={id}"),
            format!("listing_state='absent_pending' WHERE id={id}"),
        ] {
            lab.db
                .execute(&format!("UPDATE dir SET {set}"), [])
                .unwrap();
            assert!(!lab.nodes().contains(&NodeKey::Dir(id)), "{set}");
            lab.db
                .execute(
                    "UPDATE dir SET attrs=16,flags=0,listing_state='complete' WHERE id=?1",
                    [id],
                )
                .unwrap();
        }
    }
    assert_eq!(lab.nodes(), all);
    // The dump file follows the shared file filters and the same-run rule.
    lab.db
        .execute("UPDATE file SET attrs=attrs|1024 WHERE id=?1", [dump])
        .unwrap();
    assert!(!lab.nodes().contains(&NodeKey::File(dump)));
    lab.db
        .execute("UPDATE file SET attrs=32 WHERE id=?1", [dump])
        .unwrap();
    lab.db
        .execute(
            "UPDATE dir SET listing_state='incomplete',seen_run=2 WHERE id=?1",
            [windows],
        )
        .unwrap();
    assert!(!lab.nodes().contains(&NodeKey::File(dump)));
    lab.db
        .execute("UPDATE file SET seen_run=2 WHERE id=?1", [dump])
        .unwrap();
    assert!(lab.nodes().contains(&NodeKey::File(dump)));
    // A stale parent listing hides what it holds.
    lab.db
        .execute(
            "UPDATE dir SET listing_outcome='stale' WHERE id IN (?1,?2)",
            [windows, programdata],
        )
        .unwrap();
    let nodes = lab.nodes();
    for hidden in [
        NodeKey::File(dump),
        NodeKey::Dir(dirs[1]),
        NodeKey::Dir(dirs[2]),
    ] {
        assert!(!nodes.contains(&hidden), "{hidden:?}");
    }
    // Unknown sizes stay null on a leftover directory whose aggregate is not complete.
    lab.db
        .execute("UPDATE dir SET sub_complete=0 WHERE id=?1", [dirs[0]])
        .unwrap();
    let report = lab.report(200);
    let old = report
        .candidates
        .iter()
        .find(|c| c.node == NodeKey::Dir(dirs[0]))
        .unwrap();
    assert_eq!((old.logical_bytes, old.allocated_bytes), (None, None));
    assert!(report.partial);
}

/// A root's walk must not cost more because other roots share the catalogue: the final joins once
/// scanned every directory and file row, so an empty root beside a large one ran out of budget.
#[test]
fn other_roots_in_the_catalogue_do_not_add_work_to_a_walk() {
    const SQL: &str = include_str!("../src/machine-stores.sql");
    let lab = Lab::new();
    lab.store(lab.dir, "npm", 42);
    let mut stmt = lab
        .db
        .prepare(&format!("EXPLAIN QUERY PLAN {SQL}"))
        .unwrap();
    let plan: Vec<String> = stmt
        .query_map(params![lab.dir, 763, false], |r| r.get(3))
        .unwrap()
        .collect::<rusqlite::Result<_>>()
        .unwrap();
    for bad in ["SCAN d", "SCAN f", "AUTOMATIC"] {
        assert!(!plan.iter().any(|l| l.contains(bad)), "{bad} in {plan:#?}");
    }
    // Rows must arrive while the walk goes on: a cut walk keeps only what it has handed over.
    assert!(plan.iter().any(|l| l == "CO-ROUTINE tree"), "{plan:#?}");
    assert!(!plan.iter().any(|l| l.contains("TEMP B-TREE")), "{plan:#?}");
    drop(stmt);
    // A second root whose rows alone would cost more than the budget below if they were read.
    lab.db.execute("INSERT INTO root(grant_id,volume_id,state) SELECT grant_id+1000,volume_id,state FROM root WHERE id=?1", [lab.root]).unwrap();
    let other = lab.db.last_insert_rowid();
    lab.db.execute("INSERT INTO dir(root_id,name,id_quality,id_basis,depth,attrs,listing_state,born_run,seen_run) VALUES(?1,'Other','path_observation','none',0,16,'complete',1,1)", [other]).unwrap();
    let other_dir = lab.db.last_insert_rowid();
    lab.db.execute("WITH RECURSIVE n(i) AS (VALUES(1) UNION ALL SELECT i+1 FROM n WHERE i<50000)
        INSERT INTO dir(root_id,parent_id,name,id_quality,id_basis,depth,attrs,flags,listing_state,born_run,seen_run,sub_complete)
        SELECT ?1,?2,'synthetic-'||i,'path_observation','none',1,16,0,'complete',1,1,1 FROM n", params![other, other_dir]).unwrap();
    let mut reader = lab.catalog.reader().unwrap();
    reader.detector_steps = 100_000;
    let report = reader.machine_stores(lab.root, 200).unwrap();
    assert!(!report.budget_hit);
    assert_eq!(report.candidates.len(), 1);
}

// Rules v6 (LW-156): Unreal Engine and the Epic Games Launcher.
#[test]
fn unreal_and_epic_stores_are_candidates_with_their_rebuild_cost() {
    let lab = Lab::new();
    let project = lab.directory(lab.dir, "Harbour", 0);
    lab.file(project, "Harbour.uproject", 1, Some(1));
    let intermediate = lab.directory(project, "Intermediate", 90);
    // The walk stops at the store: what is inside is never a candidate of its own.
    let nested = lab.directory(intermediate, "models", 5);
    lab.directory(nested, "blobs", 0);
    lab.directory(nested, "manifests", 0);
    let project_cache = lab.directory(project, "DerivedDataCache", 80);
    let saved = lab.directory(project, "Saved", 75);
    let cooked = lab.directory(saved, "Cooked", 70);
    // The caches all projects share, up to Unreal 5.3 and since, for a user and for the machine.
    let engine = lab.directory(lab.dir, "UnrealEngine", 0);
    let common = lab.directory(engine, "Common", 0);
    let shared = lab.directory(common, "DerivedDataCache", 50);
    let zen = lab.directory(common, "Zen", 0);
    let zen_user = lab.directory(zen, "Data", 40);
    let program_data = lab.directory(lab.dir, "ProgramData", 0);
    let epic = lab.directory(program_data, "Epic", 0);
    let zen = lab.directory(epic, "Zen", 0);
    let zen_machine = lab.directory(zen, "Data", 30);
    let launcher = lab.directory(epic, "EpicGamesLauncher", 0);
    let vault = lab.directory(launcher, "VaultCache", 20);
    let games = lab.directory(lab.dir, "Epic Games", 0);
    let launcher = lab.directory(games, "Launcher", 0);
    let old_vault = lab.directory(launcher, "VaultCache", 10);

    let report = lab.report(200);
    assert!(!report.partial);
    let cache = ("engine_cache", "unreal");
    let cooked_output = ("project_build_output", "unreal");
    let epic_vault = ("launcher_vault", "epic");
    let (ddc, setting) = (
        Some("UE-LocalDataCachePath"),
        Some("Edit Vault Cache Location"),
    );
    // Node, class and provider, bytes, and words of the caution, the owner step and the relocation.
    let expected = [
        (
            intermediate,
            cache,
            90,
            "at the next start",
            "Close the Unreal Editor",
            None,
        ),
        (
            project_cache,
            cache,
            80,
            "at the next start",
            "Close the Unreal Editor",
            None,
        ),
        (
            cooked,
            cooked_output,
            70,
            "The rest of Saved is not part",
            "the next cook",
            None,
        ),
        (shared, cache, 50, "every project", "by age", ddc),
        (zen_user, cache, 40, "can hold cooked output", "by age", ddc),
        (
            zen_machine,
            cache,
            30,
            "can hold cooked output",
            "by age",
            ddc,
        ),
        (
            vault,
            epic_vault,
            20,
            "can still be downloaded",
            "Epic Games Launcher",
            setting,
        ),
        (
            old_vault,
            epic_vault,
            10,
            "can still be downloaded",
            "Epic Games Launcher",
            setting,
        ),
    ];
    let found: Vec<_> = report.candidates.iter().map(|c| c.node).collect();
    assert_eq!(found, expected.map(|e| NodeKey::Dir(e.0)));
    for (c, (_, class, bytes, caution, step, relocation)) in report.candidates.iter().zip(expected)
    {
        assert_eq!((c.class, c.provider), class, "{}", c.name);
        assert_eq!(c.logical_bytes, Some(bytes));
        assert!(c.uncertainty.contains(caution), "{}", c.uncertainty);
        assert!(c.owner_step.contains(step), "{}", c.owner_step);
        match (c.relocation, relocation) {
            (None, None) => {}
            (Some(found), Some(words)) => assert!(found.starts_with(words), "{found}"),
            other => panic!("{}: {other:?}", c.name),
        }
        assert_bounded(&MachineStoreCandidate {
            relocation: c.relocation.or(Some("none")),
            ..c.clone()
        });
    }
}

#[test]
fn unreal_and_epic_names_without_their_marker_are_not_candidates() {
    let lab = Lab::new();
    // No project file, a near miss, and a project file that is a folder.
    for (name, file) in [
        ("bare", None),
        ("near", Some("Near.uproject.bak")),
        ("nameless", Some(".uproject")),
    ] {
        let dir = lab.directory(lab.dir, name, 0);
        if let Some(file) = file {
            lab.file(dir, file, 1, Some(1));
        }
        lab.directory(dir, "Intermediate", 1);
        lab.directory(dir, "DerivedDataCache", 1);
        let saved = lab.directory(dir, "Saved", 1);
        lab.directory(saved, "Cooked", 1);
    }
    let folder = lab.directory(lab.dir, "folder", 0);
    lab.directory(folder, "Folder.uproject", 0);
    lab.directory(folder, "Intermediate", 1);
    // Of a real project: everything in Saved but Cooked, its content, and what is not beside the file.
    let project = lab.directory(lab.dir, "Harbour", 0);
    lab.file(project, "Harbour.uproject", 1, Some(1));
    let saved = lab.directory(project, "Saved", 9);
    for name in ["Autosaves", "Backup", "Config", "SaveGames", "StagedBuilds"] {
        lab.directory(saved, name, 1);
    }
    let content = lab.directory(project, "Content", 5);
    lab.directory(content, "Intermediate", 1);
    lab.directory(content, "Cooked", 1);
    lab.directory(project, "Binaries", 1);
    // An installed engine ships its own derived data.
    let engine = lab.directory(lab.dir, "UE_5.7", 0);
    let engine = lab.directory(engine, "Engine", 0);
    lab.directory(engine, "DerivedDataCache", 1);
    // Nor do plugins, whose own folders a plugin without its source cannot make again.
    for parent in [engine, project] {
        let plugins = lab.directory(parent, "Plugins", 0);
        let plugin = lab.directory(plugins, "Tides", 0);
        lab.file(plugin, "Tides.uplugin", 1, Some(1));
        lab.directory(plugin, "Intermediate", 1);
        let saved = lab.directory(plugin, "Saved", 0);
        lab.directory(saved, "Cooked", 1);
    }
    // Zen, Common and VaultCache are ordinary words elsewhere.
    let other = lab.directory(lab.dir, "Other", 0);
    let zen = lab.directory(other, "Zen", 0);
    lab.directory(zen, "Data", 1);
    lab.directory(other, "VaultCache", 1);
    let common = lab.directory(other, "Common", 0);
    lab.directory(common, "DerivedDataCache", 1);
    let zen = lab.directory(common, "Zen", 0);
    lab.directory(zen, "Data", 1);
    let epic = lab.directory(other, "Epic", 0);
    let zen = lab.directory(epic, "Zen", 0);
    lab.directory(zen, "Data", 1);
    let launcher = lab.directory(other, "Launcher", 0);
    lab.directory(launcher, "VaultCache", 1);

    let report = lab.report(200);
    let names: Vec<_> = report.candidates.iter().map(|c| c.name.as_str()).collect();
    assert!(names.is_empty(), "{names:?}");
}

#[test]
fn unreal_project_files_must_not_be_shielded_or_stale() {
    let lab = Lab::new();
    let project = lab.directory(lab.dir, "Harbour", 0);
    let marker = lab.file(project, "Harbour.uproject", 1, Some(1));
    let intermediate = lab.directory(project, "Intermediate", 90);
    let saved = lab.directory(project, "Saved", 0);
    let cooked = lab.directory(saved, "Cooked", 70);
    let found = || -> Vec<_> { lab.report(200).candidates.iter().map(|c| c.node).collect() };
    let both = [NodeKey::Dir(intermediate), NodeKey::Dir(cooked)];
    assert_eq!(found(), both);
    lab.shielding("file", marker, |set| assert!(found().is_empty(), "{set}"));
    assert_eq!(found(), both);
    // A listing that was cut short counts the file only if that same run saw it.
    lab.db
        .execute(
            "UPDATE dir SET listing_state='incomplete',seen_run=2 WHERE id=?1",
            [project],
        )
        .unwrap();
    assert!(found().is_empty());
    lab.db
        .execute("UPDATE file SET seen_run=2 WHERE id=?1", [marker])
        .unwrap();
    assert_eq!(found(), both);
}

/// `pip cache dir` on Windows says `%LOCALAPPDATA%\pip\cache`: `http-v2` stands in `cache`, not in `pip`.
#[test]
fn the_pip_cache_is_found_where_windows_has_it() {
    for (above, name, child, there) in [
        ("pip", "cache", "http-v2", true),
        ("pip", "Cache", "http", true),
        ("pip", "cache", "wheels", true),
        ("pip", "cache", "selfcheck", false),
        ("somebody", "cache", "http-v2", false),
        ("pip", "kept", "http-v2", false),
    ] {
        let lab = Lab::new();
        let mut at = lab.dir;
        for name in ["AppData", "Local", above, name] {
            at = lab.directory(at, name, 5_000);
        }
        lab.directory(at, child, 1);
        let found: Vec<_> = lab
            .report(200)
            .candidates
            .iter()
            .map(|c| (c.provider, c.name.clone()))
            .collect();
        let want: &[_] = if there {
            &[("pip", name.to_owned())]
        } else {
            &[]
        };
        assert_eq!(found, want, "{above} {name} {child}");
    }
}

/// The app names these folders as the ones to grant (docs/52, section 6). Their names alone say nothing.
#[test]
fn a_cache_granted_by_itself_is_known_by_what_is_in_it() {
    let found = |root: &str, children: &[&str]| {
        let lab = Lab::new();
        lab.db
            .execute("UPDATE dir SET name=?2 WHERE id=?1", params![lab.dir, root])
            .unwrap();
        for child in children {
            let mut at = lab.dir;
            for name in child.split('/') {
                at = lab.directory(at, name, 5_000);
            }
        }
        let report = lab.report(200);
        report.candidates.first().map(|c| c.provider)
    };
    assert_eq!(found("cache", &["http-v2", "wheels"]), Some("pip"));
    assert_eq!(found("Cache", &["http-v2"]), Some("pip"));
    assert_eq!(found("cache", &["http", "wheels"]), None);
    // Another tool's store in the same folder is not to be told as pip's.
    assert_eq!(found("cache", &["http-v2", "somebody"]), None);
    let index = "index/index.crates.io-6f17d22bba15001f";
    assert_eq!(found("registry", &["cache", index, "src"]), Some("cargo"));
    assert_eq!(found("registry", &["cache", "index"]), None);
    assert_eq!(found("registry", &["cache", "index/customers"]), None);
    assert_eq!(found("registry", &[index]), None);
    assert_eq!(found("git", &["checkouts", "db"]), Some("cargo"));
    assert_eq!(found("git", &["db"]), None);
    assert_eq!(found("caches", &["8.10", "modules-2"]), Some("gradle"));
    assert_eq!(found("caches", &["8.10"]), None);
    // One level down the folder above is known, and it is asked.
    let lab = Lab::new();
    let registry = lab.directory(lab.dir, "registry", 1);
    lab.directory(registry, "cache", 1);
    lab.directory(registry, "index", 1);
    assert_eq!(lab.report(200).candidates.len(), 0);
}
