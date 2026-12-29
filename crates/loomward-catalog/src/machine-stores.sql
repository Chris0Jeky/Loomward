-- Rules v7 (v6 plus pip's `cache` folder, and Cargo's and Gradle's caches granted by themselves; v6 is v5 plus Unreal Engine caches, cooked output and Epic's vault; v5 is v4 plus ComfyUI children that skip known-empty folders and defer to Hugging Face caches; v4 is v3 plus Windows leftovers; v3 is v2 plus ComfyUI, A1111 and Steam): safe rows are inlined into indexed lookups, never materialised across the catalogue.
-- The top-down walk stops at stores, dependency/git directories and v1 project outputs.
WITH RECURSIVE
safe AS NOT MATERIALIZED (
  SELECT * FROM dir WHERE flags & ?2=0 AND attrs & 1024=0
    AND listing_state NOT IN ('excluded','denied','absent_pending')
),
files AS NOT MATERIALIZED (
  SELECT f.* FROM file f JOIN safe d ON d.id=f.dir_id
  WHERE f.flags & ?2=0 AND f.attrs & 1024=0
    AND d.listing_state IN ('complete','incomplete')
    AND coalesce(d.listing_outcome,'complete') NOT IN ('stale','excluded','denied','unscanned')
    AND (d.listing_state='complete' OR f.seen_run=d.seen_run)
),
-- One indexed predicate serves generic caches and caches inside ComfyUI model folders.
huggingface_cache AS NOT MATERIALIZED (
  SELECT h.id FROM safe h
  WHERE h.listing_state IN ('complete','incomplete')
    AND coalesce(h.listing_outcome,'complete') NOT IN ('stale','excluded','denied','unscanned')
    AND EXISTS(SELECT 1 FROM safe c WHERE c.parent_id=h.id
      AND (c.name GLOB 'models--*' OR c.name GLOB 'datasets--*')
      AND c.listing_state IN ('complete','incomplete')
      AND coalesce(c.listing_outcome,'complete') NOT IN ('stale','excluded','denied','unscanned')
      AND EXISTS(SELECT 1 FROM safe g WHERE g.parent_id=c.id AND g.name='blobs')
      AND EXISTS(SELECT 1 FROM safe g WHERE g.parent_id=c.id AND g.name='snapshots'))
),
-- A Cargo output folder with no manifest beside it. Its cache tag is asked for where this is used.
shared_target AS NOT MATERIALIZED (
  SELECT d.id FROM dir d JOIN dir p ON p.id=d.parent_id
  WHERE p.listing_state='complete' AND coalesce(p.listing_outcome,'complete')='complete'
    AND EXISTS(SELECT 1 FROM files f WHERE f.dir_id=d.id AND f.name='.rustc_info.json')
    AND EXISTS(SELECT 1 FROM safe c WHERE c.parent_id=d.id AND c.name IN ('debug','release'))
    AND NOT EXISTS(SELECT 1 FROM file f WHERE f.dir_id=p.id AND f.name='Cargo.toml')
),
comfyui_child AS NOT MATERIALIZED (
  SELECT d.id FROM safe d JOIN dir p ON p.id=d.parent_id
  WHERE p.name='models'
    AND EXISTS(SELECT 1 FROM safe c WHERE c.parent_id=p.parent_id AND c.name='comfy')
    AND EXISTS(SELECT 1 FROM safe c WHERE c.parent_id=p.parent_id AND c.name='custom_nodes')
),
rules AS NOT MATERIALIZED (
  SELECT d.id,
    CASE
      WHEN d.name IN ('node_modules','.git') THEN 'pruned'
      -- A recorded Cargo manifest vetoes shared targets even if it is shielded or stale.
      WHEN d.name='target'
        AND EXISTS(SELECT 1 FROM file f WHERE f.dir_id=d.parent_id AND f.name='Cargo.toml') THEN 'pruned'
      -- Exact v1 output/manifest pairs, with its safe-file and same-run observation rules.
      WHEN d.name IN ('.venv','venv','__pycache__')
        AND EXISTS(SELECT 1 FROM files f WHERE f.dir_id=d.parent_id
          AND f.name IN ('pyproject.toml','requirements.txt')) THEN 'pruned'
      WHEN d.name IN ('bin','obj')
        AND EXISTS(SELECT 1 FROM files f WHERE f.dir_id=d.parent_id
          AND (f.name GLOB '?*.csproj' OR f.name GLOB '?*.sln')) THEN 'pruned'
      WHEN d.name IN ('build','.gradle')
        AND EXISTS(SELECT 1 FROM files f WHERE f.dir_id=d.parent_id
          AND f.name IN ('build.gradle','build.gradle.kts')) THEN 'pruned'
      WHEN d.name='packages' AND p.name='.nuget' THEN 'nuget'
      WHEN d.name='models' AND p.name='.lmstudio' THEN 'lmstudio'
      -- ComfyUI: keep cache advice tied to this model folder. Only current, completely observed
      -- empty folders are omitted; a stale root or running scan cannot establish emptiness.
      WHEN EXISTS(SELECT 1 FROM comfyui_child c WHERE c.id=d.id)
        AND NOT EXISTS(SELECT 1 FROM huggingface_cache h WHERE h.id=d.id)
        AND NOT (NOT ?3 AND d.listing_state='complete' AND coalesce(d.listing_outcome,'complete')='complete'
          AND d.sub_complete=1 AND d.agg_valid_rev>=d.dirty_rev
          AND d.sub_files=0 AND d.sub_dirs=0 AND d.sub_logical=0
          AND NOT EXISTS(SELECT 1 FROM file f WHERE f.dir_id=d.id)
          AND NOT EXISTS(SELECT 1 FROM dir c WHERE c.parent_id=d.id)) THEN 'comfyui'
      -- Steam: each game folder under steamapps/common, where steamapps records an app manifest.
      WHEN p.name='common' AND g.name='steamapps'
        AND EXISTS(SELECT 1 FROM files f WHERE f.dir_id=g.id AND f.name GLOB 'appmanifest_*.acf') THEN 'steam'
      -- Unreal Engine (rules v6): generated folders beside a project file. A plugin's own are left out:
      -- one that came without its source, as an engine's do, cannot make them again. The rest of `Saved` holds
      -- autosaves, settings and staged builds, so it is walked and never advised as a whole.
      WHEN d.name IN ('Intermediate','DerivedDataCache')
        AND EXISTS(SELECT 1 FROM files f WHERE f.dir_id=d.parent_id
          AND f.name GLOB '?*.uproject') THEN 'unreal-project'
      WHEN d.name='Cooked' AND p.name='Saved'
        AND EXISTS(SELECT 1 FROM files f WHERE f.dir_id=p.parent_id AND f.name GLOB '?*.uproject') THEN 'unreal-cooked'
      WHEN (d.name='DerivedDataCache' AND p.name='Common' AND g.name='UnrealEngine')
        OR (d.name='Data' AND p.name='Zen' AND EXISTS(SELECT 1 FROM dir h WHERE h.id=g.parent_id
          AND ((g.name='Common' AND h.name='UnrealEngine') OR (g.name='Epic' AND h.name='ProgramData')))) THEN 'unreal-shared'
      WHEN d.name='VaultCache' AND (p.name='EpicGamesLauncher'
        OR (p.name='Launcher' AND g.name='Epic Games')) THEN 'epic-vault'
      -- Windows leftovers (rules v4): parent-chain names only, wherever AppData sits under the grant.
      WHEN d.name COLLATE NOCASE IN ('Temp','CrashDumps','D3DSCache')
        AND p.name COLLATE NOCASE='Local' AND g.name COLLATE NOCASE='AppData' THEN
        CASE lower(d.name) WHEN 'temp' THEN 'temp' WHEN 'crashdumps' THEN 'crash-dumps'
          ELSE 'shader-cache' END
      WHEN ((d.name COLLATE NOCASE IN ('DXCache','GLCache') AND p.name COLLATE NOCASE='NVIDIA')
          OR (d.name COLLATE NOCASE='DxCache' AND p.name COLLATE NOCASE='AMD'))
        AND g.name COLLATE NOCASE='Local'
        AND EXISTS(SELECT 1 FROM dir h WHERE h.id=g.parent_id AND h.name COLLATE NOCASE='AppData')
        THEN 'shader-cache'
      WHEN d.name COLLATE NOCASE='Cache' AND p.name COLLATE NOCASE='DeliveryOptimization'
        AND g.name COLLATE NOCASE='Windows'
        AND EXISTS(SELECT 1 FROM dir h JOIN dir i ON i.id=h.parent_id JOIN dir j ON j.id=i.parent_id
          JOIN dir k ON k.id=j.parent_id
          WHERE h.id=g.parent_id AND h.name COLLATE NOCASE='Microsoft' AND i.name COLLATE NOCASE='Local'
            AND j.name COLLATE NOCASE='AppData' AND k.name COLLATE NOCASE='NetworkService')
        THEN 'delivery-optimization'
      -- Root-level advice is queried first; keep shielding its subtrees here, v4 stores included.
      WHEN p.id=?1 AND (d.name COLLATE NOCASE IN ('Windows.old','$WINDOWS.~BT','$WINDOWS.~WS')
        OR (d.name COLLATE NOCASE IN ('AMD','NVIDIA')
          AND d.listing_state IN ('complete','incomplete')
          AND coalesce(d.listing_outcome,'complete') NOT IN ('stale','excluded','denied','unscanned')
          -- Same driver-payload predicate as machine-stores-root.sql.
          AND (EXISTS(SELECT 1 FROM files f WHERE f.dir_id=d.id AND f.name COLLATE NOCASE='Setup.exe')
            OR EXISTS(SELECT 1 FROM safe c WHERE c.parent_id=d.id
              AND (c.name COLLATE NOCASE IN ('Packages','Display.Driver','DisplayDriver')
                OR EXISTS(SELECT 1 FROM files f WHERE f.dir_id=c.id AND f.name COLLATE NOCASE='Setup.exe'))))))
        THEN 'pruned'
      WHEN p.parent_id=?1 AND (
        (p.name COLLATE NOCASE='Windows'
          AND d.name COLLATE NOCASE IN ('Temp','Minidump','LiveKernelReports','Installer'))
        OR (p.name COLLATE NOCASE='ProgramData' AND d.name COLLATE NOCASE='Package Cache')) THEN 'pruned'
      -- The root query matches SoftwareDistribution case-insensitively for Delivery Optimization.
      WHEN d.name COLLATE NOCASE='DeliveryOptimization' AND p.name COLLATE NOCASE='SoftwareDistribution'
        AND g.name COLLATE NOCASE='Windows' AND g.parent_id=?1 THEN 'pruned'
      WHEN d.name COLLATE NOCASE IN ('ReportArchive','ReportQueue') AND p.name COLLATE NOCASE='WER'
        AND g.name COLLATE NOCASE='Windows'
        AND EXISTS(SELECT 1 FROM dir h JOIN dir i ON i.id=h.parent_id
          WHERE h.id=g.parent_id AND h.name COLLATE NOCASE='Microsoft'
            AND i.name COLLATE NOCASE='ProgramData' AND i.parent_id=?1) THEN 'pruned'
      WHEN d.name='$Recycle.Bin' AND p.id=?1 THEN 'pruned'
      WHEN d.name IN ('WinSxS','SoftwareDistribution') AND p.name='Windows'
        AND p.parent_id=?1 THEN 'pruned'
      WHEN d.listing_state IN ('complete','incomplete')
        AND coalesce(d.listing_outcome,'complete') NOT IN ('stale','excluded','denied','unscanned')
      THEN CASE
        WHEN d.name='_cacache'
          AND EXISTS(SELECT 1 FROM safe c WHERE c.parent_id=d.id AND c.name='content-v2')
          AND EXISTS(SELECT 1 FROM safe c WHERE c.parent_id=d.id AND c.name='index-v5') THEN 'npm'
        WHEN d.name='pip'
          AND EXISTS(SELECT 1 FROM safe c WHERE c.parent_id=d.id AND c.name IN ('http-v2','http','wheels')) THEN 'pip'
        -- On Windows pip keeps the same folders one level down, in `pip\cache` (`Cache` in older versions). A root has no
        -- folder above it to ask, so there it must hold pip's folders and no others: other tools may share it.
        WHEN d.name COLLATE NOCASE='cache' AND p.name COLLATE NOCASE='pip'
          AND EXISTS(SELECT 1 FROM safe c WHERE c.parent_id=d.id AND c.name IN ('http-v2','http','wheels')) THEN 'pip'
        WHEN d.id=?1 AND d.name COLLATE NOCASE='cache'
          AND EXISTS(SELECT 1 FROM safe c WHERE c.parent_id=d.id AND c.name='http-v2')
          AND NOT EXISTS(SELECT 1 FROM dir c WHERE c.parent_id=d.id
            AND c.name NOT IN ('http-v2','http','wheels','selfcheck')) THEN 'pip'
        WHEN d.name='caches' AND (p.name='.gradle' OR d.id=?1)
          AND EXISTS(SELECT 1 FROM safe c WHERE c.parent_id=d.id AND c.name='modules-2') THEN 'gradle'
        WHEN p.name='.cargo' AND (
          (d.name='registry' AND EXISTS(SELECT 1 FROM safe c WHERE c.parent_id=d.id AND c.name='cache')) OR
          (d.name='git' AND EXISTS(SELECT 1 FROM safe c WHERE c.parent_id=d.id AND c.name='db'))
        ) THEN 'cargo-cache'
        -- Granted by itself, as the app proposes: with no folder above, both of Cargo's own folders are asked for, and in
        -- the index the name that Cargo gives a registry: its host and 16 hexadecimal digits.
        WHEN d.id=?1 AND (
          (d.name='registry' AND EXISTS(SELECT 1 FROM safe c WHERE c.parent_id=d.id AND c.name='cache')
            AND EXISTS(SELECT 1 FROM safe c JOIN safe r ON r.parent_id=c.id WHERE c.parent_id=d.id AND c.name='index'
              AND r.name GLOB '?*-[0-9a-f][0-9a-f][0-9a-f][0-9a-f][0-9a-f][0-9a-f][0-9a-f][0-9a-f][0-9a-f][0-9a-f][0-9a-f][0-9a-f][0-9a-f][0-9a-f][0-9a-f][0-9a-f]')) OR
          (d.name='git' AND EXISTS(SELECT 1 FROM safe c WHERE c.parent_id=d.id AND c.name='db')
            AND EXISTS(SELECT 1 FROM safe c WHERE c.parent_id=d.id AND c.name='checkouts'))
        ) THEN 'cargo-cache'
        WHEN d.name='models'
          AND EXISTS(SELECT 1 FROM safe c WHERE c.parent_id=d.id AND c.name='blobs')
          AND EXISTS(SELECT 1 FROM safe c WHERE c.parent_id=d.id AND c.name='manifests') THEN 'ollama'
        WHEN d.name='models'
          AND EXISTS(SELECT 1 FROM safe c WHERE c.parent_id=d.id AND c.name='Stable-diffusion')
          AND EXISTS(SELECT 1 FROM files f WHERE f.dir_id=d.parent_id AND f.name='webui.py') THEN 'a1111'
        WHEN (d.name IN ('store','.pnpm-store') OR p.name='pnpm')
          AND EXISTS(SELECT 1 FROM safe c WHERE c.parent_id=d.id
          AND c.name GLOB 'v[0-9]*' AND substr(c.name,2) NOT GLOB '*[^0-9]*'
          AND c.listing_state IN ('complete','incomplete')
          AND coalesce(c.listing_outcome,'complete') NOT IN ('stale','excluded','denied','unscanned')
          AND EXISTS(SELECT 1 FROM safe g WHERE g.parent_id=c.id AND g.name='files')) THEN 'pnpm'
        -- The cache tag is asked for first, and once: few folders have one.
        WHEN EXISTS(SELECT 1 FROM files f WHERE f.dir_id=d.id AND f.name='CACHEDIR.TAG')
          AND (EXISTS(SELECT 1 FROM shared_target s WHERE s.id=d.id)
            OR EXISTS(SELECT 1 FROM safe c WHERE c.parent_id=d.id AND c.name GLOB 'archive-v*')) THEN CASE
          WHEN EXISTS(SELECT 1 FROM shared_target s WHERE s.id=d.id) THEN 'cargo-target' ELSE 'uv' END
        WHEN EXISTS(SELECT 1 FROM huggingface_cache h WHERE h.id=d.id) THEN CASE
          WHEN EXISTS(SELECT 1 FROM comfyui_child c WHERE c.id=d.id) THEN 'huggingface-comfyui'
          ELSE 'huggingface' END
        WHEN EXISTS(SELECT 1 FROM files f WHERE f.dir_id=d.id AND f.name='.git') THEN 'worktree'
      END
    END rule
  FROM safe d LEFT JOIN dir p ON p.id=d.parent_id LEFT JOIN dir g ON g.id=p.parent_id
),
-- The queue hands over what matches first and then opens the folder with the most recorded bytes, so a cut walk has
-- found the large stores rather than the shallow ones.
tree(id,rule,bytes) AS (
  SELECT r.id,r.rule,0 FROM rules r WHERE r.id=?1
  UNION ALL
  SELECT d.id,r.rule,d.sub_logical FROM tree t JOIN dir p ON p.id=t.id
    JOIN safe d ON d.parent_id=t.id JOIN rules r ON r.id=d.id
  WHERE t.rule IS NULL /*among*/ AND p.listing_state IN ('complete','incomplete')
    AND coalesce(p.listing_outcome,'complete') NOT IN ('stale','excluded','denied','unscanned')
  ORDER BY 2 DESC,3 DESC
)
-- One reference to `tree` and no sort here, so rows arrive as the walk meets them, and a walk
-- that is cut keeps what it had found. The caller sorts, caps and assesses. CROSS JOIN pins the order: without
-- statistics SQLite scans all of dir and file, then probes tree.
SELECT coalesce(f.id,d.id),f.id IS NOT NULL,
  CASE WHEN f.id IS NULL THEN t.rule WHEN f.name='ext4.vhdx' THEN 'wsl' ELSE 'docker' END,
  CASE WHEN f.id IS NOT NULL THEN CASE WHEN NOT ?3 THEN f.logical END
    WHEN d.sub_complete=1 AND d.listing_state='complete'
      AND coalesce(d.listing_outcome,'complete')='complete'
      AND d.agg_valid_rev>=d.dirty_rev AND NOT ?3 THEN d.sub_logical END,
  CASE WHEN f.id IS NULL THEN d.sub_alloc_unknown!=0 ELSE f.allocated IS NULL END
FROM tree t CROSS JOIN dir d ON d.id=t.id
  -- A virtual disk in a folder the walk goes on through, under the rules of `files` above. The rule is part of the key:
  -- as a condition of its own it would be asked for each file of a folder the walk stops at.
  LEFT JOIN file f ON f.dir_id=CASE WHEN t.rule IS NULL THEN t.id END
    AND (f.name='ext4.vhdx' OR f.name COLLATE NOCASE IN ('docker_data.vhdx','Docker.vhdx'))
    AND f.flags & ?2=0 AND f.attrs & 1024=0
    AND d.listing_state IN ('complete','incomplete')
    AND coalesce(d.listing_outcome,'complete') NOT IN ('stale','excluded','denied','unscanned')
    AND (d.listing_state='complete' OR f.seen_run=d.seen_run)
WHERE t.rule!='pruned' OR f.id IS NOT NULL
