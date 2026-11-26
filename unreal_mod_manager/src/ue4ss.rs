//! UE4SS mods shipped inside .pak mods (`enable_ue4ss` metadata field).
//!
//! A .pak mod whose `metadata.json` sets `enable_ue4ss` carries a UE4SS mod in
//! a `UE4SS/` directory at the root of the pak. This module installs those
//! files the same way AstroModLoader Classic (AMLC) does, so a mod behaves
//! identically under both mod managers:
//!
//! - every `UE4SS/<path>` entry is extracted to `<paks>/UE4SS/<mod_id>/<path>`;
//! - `<paks>/UE4SS/mods.txt` enables every extracted mod;
//! - game-provided shared Lua libraries are written to `<paks>/UE4SS/shared/`
//!   (and to the game's own `ue4ss/Mods/shared/`);
//! - UE4SS is installed in the game folder if it is missing (the same build
//!   as AMLC), and pointed at `<paks>/UE4SS` with a `+ModsFolderPaths`
//!   override in `UE4SS-settings.ini`.
//!
//! The paks directory is wiped before every integration, so a disabled mod
//! loses its UE4SS files along with its .pak: there is no separate cleanup.
//!
//! `enable_ue4ss` is read from the pak's own `metadata.json` rather than from
//! `unreal_mod_metadata`, which stays the unmodified upstream crate (it ignores
//! unknown fields).
//!
//! Unlike AMLC, entry names and mod ids are validated before anything touches
//! the disk: a pak is untrusted input, and `UE4SS/../../x` must never escape
//! the mod's own directory.

use std::fs::{self, File};
use std::io::{self, Cursor, Read};
use std::path::{Path, PathBuf};
use std::time::Duration;

use log::{debug, info};
use unreal_pak::PakReader;

use crate::error::ModLoaderWarning;

/// Directory, inside the paks directory, that holds the extracted UE4SS mods.
pub const UE4SS_DIR_NAME: &str = "UE4SS";

/// The UE4SS build installed by AstroModLoader Classic (configured for
/// Astroneer's engine version).
pub const UE4SS_DOWNLOAD_URL: &str = "https://github.com/atenfyr/RE-UE4SS/releases/download/latest/latest.zip";

/// Prefix of the entries extracted from a pak.
const PAK_PREFIX: &str = "UE4SS/";

/// Marker written above the settings line this module adds.
const SETTINGS_MARKER: &str = "; astro_modloader (enable_ue4ss)";

/// A .pak mod installed for this integration.
#[derive(Debug, Clone)]
pub struct InstalledPak {
    pub mod_id: String,
    pub pak_path: PathBuf,
}

/// A shared Lua library provided by the game configuration, written to
/// `UE4SS/shared/<relative_path>`.
#[derive(Debug, Clone, Copy)]
pub struct Ue4ssSharedFile {
    /// Path relative to the `shared` directory, with `/` separators
    /// (e.g. `UEHelpers/UEHelpers.lua`).
    pub relative_path: &'static str,
    pub data: &'static [u8],
    /// `false` keeps a file that already exists (AMLC never overwrites a stock
    /// `UEHelpers.lua` shipped with UE4SS).
    pub overwrite: bool,
}

/// Splits a relative path into safe components, or `None` if it could escape
/// its directory (`..`, `.`, empty segment, drive letter, backslash).
fn safe_components(path: &str) -> Option<Vec<&str>> {
    let parts: Vec<&str> = path.split('/').collect();
    let safe = !parts.is_empty()
        && parts.iter().all(|p| {
            !p.is_empty() && *p != "." && *p != ".." && !p.contains(['\\', ':', '\0'])
        });
    safe.then_some(parts)
}

/// A mod id is used as a directory name: it must be a single safe component.
fn is_safe_mod_id(mod_id: &str) -> bool {
    safe_components(mod_id)
        .map(|parts| parts.len() == 1)
        .unwrap_or(false)
}

fn join_safe(base: &Path, parts: &[&str]) -> PathBuf {
    parts.iter().fold(base.to_path_buf(), |path, part| path.join(part))
}

fn write_file(path: &Path, data: &[u8]) -> io::Result<()> {
    if let Some(parent) = path.parent() {
        fs::create_dir_all(parent)?;
    }
    fs::write(path, data)
}

/// `enable_ue4ss` of a `metadata.json`.
fn metadata_enables_ue4ss(metadata: &[u8]) -> bool {
    serde_json::from_slice::<serde_json::Value>(metadata)
        .ok()
        .and_then(|value| value.get("enable_ue4ss").and_then(|v| v.as_bool()))
        .unwrap_or(false)
}

/// Extracts the `UE4SS/` directory of one pak into `ue4ss_dir/<mod_id>/`.
/// `Ok(None)`: the pak does not set `enable_ue4ss`. `Ok(Some(n))`: n files.
fn extract_pak(
    pak_mod: &InstalledPak,
    ue4ss_dir: &Path,
    warnings: &mut Vec<ModLoaderWarning>,
) -> Result<Option<usize>, ModLoaderWarning> {
    let file = File::open(&pak_mod.pak_path)?;
    let mut pak = PakReader::new(&file);
    pak.load_index()?;

    let metadata_name = String::from("metadata.json");
    if !pak.contains_entry(&metadata_name) || !metadata_enables_ue4ss(&pak.read_entry(&metadata_name)?) {
        return Ok(None);
    }
    if !is_safe_mod_id(&pak_mod.mod_id) {
        return Err(ModLoaderWarning::other(format!(
            "Mod id {:?} cannot be used as a UE4SS mod folder name",
            pak_mod.mod_id
        )));
    }

    let entries: Vec<String> = pak
        .get_entry_names()
        .into_iter()
        .filter(|name| name.starts_with(PAK_PREFIX))
        .cloned()
        .collect();

    let mod_dir = ue4ss_dir.join(&pak_mod.mod_id);
    let mut written = 0;
    for entry in entries {
        let Some(parts) = safe_components(&entry[PAK_PREFIX.len()..]) else {
            warnings.push(
                ModLoaderWarning::other(format!("Skipped unsafe UE4SS file path in pak: {entry:?}"))
                    .with_mod_id(pak_mod.mod_id.clone()),
            );
            continue;
        };
        let data = pak.read_entry(&entry)?;
        write_file(&join_safe(&mod_dir, &parts), &data)?;
        written += 1;
    }
    Ok(Some(written))
}

/// Installs the UE4SS part of every pak that sets `enable_ue4ss` into
/// `<paks_path>/UE4SS`, with its `mods.txt` and the shared libraries.
///
/// Returns the ids of the mods installed (sorted) and the warnings to show.
/// Never fails as a whole: a broken pak only loses its own UE4SS files,
/// exactly like a broken pak in the integrator.
pub fn install_ue4ss_mods(
    paks_path: &Path,
    paks: &[InstalledPak],
    shared_files: &[Ue4ssSharedFile],
) -> (Vec<String>, Vec<ModLoaderWarning>) {
    let mut warnings = Vec::new();
    let mut installed = Vec::new();
    let ue4ss_dir = paks_path.join(UE4SS_DIR_NAME);

    for pak_mod in paks {
        match extract_pak(pak_mod, &ue4ss_dir, &mut warnings) {
            Ok(None) => {}
            Ok(Some(0)) => warnings.push(
                ModLoaderWarning::other("enable_ue4ss is set but the pak has no UE4SS/ directory".to_owned())
                    .with_mod_id(pak_mod.mod_id.clone()),
            ),
            Ok(Some(count)) => {
                debug!("Extracted {count} UE4SS files for {}", pak_mod.mod_id);
                installed.push(pak_mod.mod_id.clone());
            }
            Err(warning) => {
                // Do not leave half a mod behind: UE4SS would load it broken.
                if is_safe_mod_id(&pak_mod.mod_id) {
                    let _ = fs::remove_dir_all(ue4ss_dir.join(&pak_mod.mod_id));
                }
                warnings.push(warning.with_mod_id(pak_mod.mod_id.clone()));
            }
        }
    }

    if installed.is_empty() {
        return (installed, warnings);
    }
    installed.sort();
    installed.dedup();

    // mods.txt : the same "<ModID> : 1" lines as AMLC.
    let mods_txt: String = installed.iter().map(|id| format!("{id} : 1\n")).collect();
    if let Err(err) = write_file(&ue4ss_dir.join("mods.txt"), mods_txt.as_bytes()) {
        warnings.push(ModLoaderWarning::io_error_with_message(
            "Writing UE4SS mods.txt failed".to_owned(),
            err,
        ));
    }
    warnings.extend(write_shared_files(&ue4ss_dir.join("shared"), shared_files));

    (installed, warnings)
}

/// Writes the shared Lua libraries into `shared_dir`.
pub fn write_shared_files(shared_dir: &Path, shared_files: &[Ue4ssSharedFile]) -> Vec<ModLoaderWarning> {
    let mut warnings = Vec::new();
    for shared in shared_files {
        let Some(parts) = safe_components(shared.relative_path) else {
            continue;
        };
        let target = join_safe(shared_dir, &parts);
        if !shared.overwrite && target.exists() {
            continue;
        }
        if let Err(err) = write_file(&target, shared.data) {
            warnings.push(ModLoaderWarning::io_error_with_message(
                format!("Writing UE4SS shared file {} failed", shared.relative_path),
                err,
            ));
        }
    }
    warnings
}

/// A UE4SS mod installed by hand under the same name would be loaded twice
/// (UE4SS keeps the last one it finds).
pub fn manual_duplicates(game_mods_dir: &Path, installed: &[String]) -> Vec<ModLoaderWarning> {
    installed
        .iter()
        .filter(|id| game_mods_dir.join(id).is_dir())
        .map(|id| {
            ModLoaderWarning::other(format!(
                "A UE4SS mod named {id} is also installed manually in {}; \
                 remove that copy to avoid loading it twice",
                game_mods_dir.display()
            ))
            .with_mod_id(id.clone())
        })
        .collect()
}

/// Where UE4SS lives in a game install.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Ue4ssInstall {
    /// `UE4SS-settings.ini`.
    pub settings_path: PathBuf,
    /// The `Mods` directory next to the settings file.
    pub mods_dir: PathBuf,
}

fn platform_dirs(install_path: &Path, game_name: &str) -> Vec<PathBuf> {
    let binaries = install_path.join(game_name).join("Binaries");
    let mut platforms: Vec<PathBuf> = fs::read_dir(binaries)
        .map(|dir| dir.filter_map(|e| e.ok()).map(|e| e.path()).filter(|p| p.is_dir()).collect())
        .unwrap_or_default();
    platforms.sort();
    platforms
}

fn ue4ss_in(platform: &Path) -> Option<Ue4ssInstall> {
    [platform.join("ue4ss"), platform.to_path_buf()].into_iter().find_map(|base| {
        let settings_path = base.join("UE4SS-settings.ini");
        settings_path.is_file().then(|| Ue4ssInstall { mods_dir: base.join("Mods"), settings_path })
    })
}

/// Finds UE4SS in `<install_path>/<game_name>/Binaries/<platform>/`: the
/// current layout (`ue4ss/UE4SS-settings.ini`) first, then the older one
/// (settings next to the game executable).
pub fn find_ue4ss(install_path: &Path, game_name: &str) -> Option<Ue4ssInstall> {
    platform_dirs(install_path, game_name).iter().find_map(|p| ue4ss_in(p))
}

/// The directory UE4SS is installed into: `Win64` (Steam), otherwise the only
/// platform directory of the game (`WinGDK` for the Microsoft Store).
pub fn game_binaries_dir(install_path: &Path, game_name: &str) -> Option<PathBuf> {
    let platforms = platform_dirs(install_path, game_name);
    platforms
        .iter()
        .find(|p| p.file_name().map(|n| n == "Win64").unwrap_or(false))
        .or(platforms.first())
        .cloned()
}

/// Extracts a UE4SS release archive into the game's binaries directory.
/// Archive paths are checked the same way as pak entries.
pub fn extract_ue4ss_archive(archive: &[u8], binaries_dir: &Path) -> io::Result<usize> {
    let mut zip = zip::ZipArchive::new(Cursor::new(archive))
        .map_err(|e| io::Error::new(io::ErrorKind::InvalidData, e))?;
    let mut written = 0;
    for index in 0..zip.len() {
        let mut entry = zip
            .by_index(index)
            .map_err(|e| io::Error::new(io::ErrorKind::InvalidData, e))?;
        if entry.is_dir() {
            continue;
        }
        let name = entry.name().replace('\\', "/");
        let Some(parts) = safe_components(&name) else {
            return Err(io::Error::new(
                io::ErrorKind::InvalidData,
                format!("unsafe path in the UE4SS archive: {name:?}"),
            ));
        };
        let mut data = Vec::with_capacity(entry.size() as usize);
        entry.read_to_end(&mut data)?;
        write_file(&join_safe(binaries_dir, &parts), &data)?;
        written += 1;
    }
    Ok(written)
}

/// Downloads UE4SS (`UE4SS_DOWNLOAD_URL`) and installs it in the game.
pub fn download_and_install_ue4ss(install_path: &Path, game_name: &str) -> Result<Ue4ssInstall, String> {
    let binaries_dir = game_binaries_dir(install_path, game_name)
        .ok_or_else(|| format!("no Binaries directory in {}", install_path.display()))?;
    info!("Installing UE4SS from {UE4SS_DOWNLOAD_URL} into {}", binaries_dir.display());

    let client = reqwest::blocking::Client::builder()
        .user_agent(concat!("astro_modloader/", env!("CARGO_PKG_VERSION")))
        .timeout(Duration::from_secs(120))
        .build()
        .map_err(|e| e.to_string())?;
    let archive = client
        .get(UE4SS_DOWNLOAD_URL)
        .send()
        .and_then(|r| r.error_for_status())
        .and_then(|r| r.bytes())
        .map_err(|e| format!("download failed: {e}"))?;

    let count = extract_ue4ss_archive(&archive, &binaries_dir).map_err(|e| e.to_string())?;
    debug!("Extracted {count} UE4SS files");
    ue4ss_in(&binaries_dir).ok_or_else(|| "the UE4SS archive has no UE4SS-settings.ini".to_owned())
}

/// Normalizes a path for comparison: separators, case, trailing separator.
fn normalize(path: &str) -> String {
    path.trim().replace('\\', "/").trim_end_matches('/').to_lowercase()
}

/// Outcome of [`ensure_mods_folder_path`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SettingsChange {
    AlreadyConfigured,
    Added,
}

/// Adds `+ModsFolderPaths = <ue4ss_dir>` to the `[Overrides]` section of the
/// settings text (just before `[General]`, where AMLC puts it), unless an
/// active line already points there. Commented lines are left untouched.
pub fn add_mods_folder_path(settings: &str, ue4ss_dir: &str) -> Option<String> {
    let wanted = normalize(ue4ss_dir);
    let already = settings.lines().any(|line| {
        line.trim()
            .strip_prefix("+ModsFolderPaths")
            .and_then(|rest| rest.trim_start().strip_prefix('='))
            .map(|value| normalize(value) == wanted)
            .unwrap_or(false)
    });
    if already {
        return None;
    }

    let newline = if settings.contains("\r\n") { "\r\n" } else { "\n" };
    let block = format!("{SETTINGS_MARKER}{newline}+ModsFolderPaths = {ue4ss_dir}{newline}{newline}");
    let general = settings
        .match_indices("[General]")
        .find(|(index, _)| *index == 0 || settings[..*index].ends_with('\n'))
        .map(|(index, _)| index);
    Some(match general {
        Some(index) => format!("{}{block}{}", &settings[..index], &settings[index..]),
        // No [General] section: the override goes at the end of [Overrides],
        // which is then the last section, or in a new one.
        None if settings.contains("[Overrides]") => format!("{settings}{newline}{block}"),
        None => format!("[Overrides]{newline}{block}{settings}"),
    })
}

/// Makes sure UE4SS loads mods from `ue4ss_dir`.
pub fn ensure_mods_folder_path(install: &Ue4ssInstall, ue4ss_dir: &Path) -> io::Result<SettingsChange> {
    let settings = fs::read_to_string(&install.settings_path)?;
    match add_mods_folder_path(&settings, &ue4ss_dir.to_string_lossy()) {
        None => Ok(SettingsChange::AlreadyConfigured),
        Some(updated) => {
            fs::write(&install.settings_path, updated)?;
            info!(
                "Added {} to UE4SS ModsFolderPaths in {}",
                ue4ss_dir.display(),
                install.settings_path.display()
            );
            Ok(SettingsChange::Added)
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::Write;
    use unreal_pak::{pakversion::PakVersion, PakWriter};

    const ENABLED: &[u8] = br#"{"schema_version": 2, "mod_id": "X", "enable_ue4ss": true}"#;

    fn temp_dir(name: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!("ue4ss_test_{name}_{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();
        dir
    }

    fn make_pak(path: &Path, entries: &[(&str, &[u8])]) {
        let file = File::create(path).unwrap();
        let mut pak = PakWriter::new(&file, PakVersion::FnameBasedCompressionMethod);
        let mut sorted = entries.to_vec();
        sorted.sort_by_key(|(name, _)| *name);
        for (name, data) in sorted {
            pak.write_entry(&name.to_string(), &data.to_vec(), false).unwrap();
        }
        pak.finish_write().unwrap();
    }

    fn pak_mod(id: &str, path: &Path) -> InstalledPak {
        InstalledPak { mod_id: id.into(), pak_path: path.to_path_buf() }
    }

    const HELPERS: &[Ue4ssSharedFile] = &[
        Ue4ssSharedFile { relative_path: "UEHelpers/UEHelpers.lua", data: b"-- ue", overwrite: false },
        Ue4ssSharedFile { relative_path: "AstroHelpers/AstroHelpers.lua", data: b"-- astro", overwrite: true },
    ];

    #[test]
    fn extracts_like_amlc() {
        let dir = temp_dir("extract");
        let pak = dir.join("000-Orbit-1.0.0_P.pak");
        make_pak(
            &pak,
            &[
                ("metadata.json", ENABLED),
                ("UE4SS/Scripts/main.lua", b"print('orbit')"),
                ("UE4SS/enabled.txt", b""),
                ("Astro/Content/Thing.uasset", b"asset"),
            ],
        );

        let (installed, warnings) = install_ue4ss_mods(&dir, &[pak_mod("Orbit", &pak)], HELPERS);

        assert!(warnings.is_empty(), "{warnings:?}");
        assert_eq!(installed, vec!["Orbit".to_string()]);
        let ue4ss = dir.join("UE4SS");
        assert_eq!(fs::read(ue4ss.join("Orbit/Scripts/main.lua")).unwrap(), b"print('orbit')");
        assert!(ue4ss.join("Orbit/enabled.txt").is_file());
        assert!(!ue4ss.join("Orbit/Astro").exists(), "only UE4SS/ is extracted");
        assert_eq!(fs::read_to_string(ue4ss.join("mods.txt")).unwrap(), "Orbit : 1\n");
        assert_eq!(fs::read(ue4ss.join("shared/AstroHelpers/AstroHelpers.lua")).unwrap(), b"-- astro");
        assert_eq!(fs::read(ue4ss.join("shared/UEHelpers/UEHelpers.lua")).unwrap(), b"-- ue");
        let _ = fs::remove_dir_all(dir);
    }

    #[test]
    fn ignores_paks_without_the_flag() {
        let dir = temp_dir("noflag");
        let plain = dir.join("plain.pak");
        make_pak(&plain, &[("metadata.json", br#"{"mod_id": "P"}"#), ("UE4SS/main.lua", b"x")]);
        let none = dir.join("none.pak");
        make_pak(&none, &[("Astro/Content/A.uasset", b"x")]);

        let (installed, warnings) =
            install_ue4ss_mods(&dir, &[pak_mod("Plain", &plain), pak_mod("None", &none)], HELPERS);
        assert!(installed.is_empty());
        assert!(warnings.is_empty(), "{warnings:?}");
        assert!(!dir.join("UE4SS").exists(), "nothing written without enable_ue4ss");
        let _ = fs::remove_dir_all(dir);
    }

    #[test]
    fn refuses_paths_that_escape() {
        let dir = temp_dir("escape");
        let pak = dir.join("evil.pak");
        make_pak(
            &pak,
            &[("metadata.json", ENABLED), ("UE4SS/../../outside.txt", b"x"), ("UE4SS/ok.lua", b"ok")],
        );
        let (installed, warnings) = install_ue4ss_mods(&dir, &[pak_mod("Evil", &pak)], &[]);
        assert_eq!(installed, vec!["Evil".to_string()]);
        assert_eq!(warnings.len(), 1);
        assert!(!dir.join("outside.txt").exists());
        assert!(dir.join("UE4SS/Evil/ok.lua").is_file());

        let (installed, warnings) = install_ue4ss_mods(&dir, &[pak_mod("../Evil", &pak)], &[]);
        assert!(installed.is_empty());
        assert_eq!(warnings.len(), 1);
        let _ = fs::remove_dir_all(dir);
    }

    #[test]
    fn warns_without_ue4ss_folder_and_on_manual_duplicate() {
        let dir = temp_dir("warn");
        let empty = dir.join("empty.pak");
        make_pak(&empty, &[("metadata.json", ENABLED)]);
        let full = dir.join("full.pak");
        make_pak(&full, &[("metadata.json", ENABLED), ("UE4SS/Scripts/main.lua", b"x")]);

        let (installed, warnings) =
            install_ue4ss_mods(&dir, &[pak_mod("Empty", &empty), pak_mod("Orbit", &full)], HELPERS);
        assert_eq!(installed, vec!["Orbit".to_string()]);
        assert_eq!(warnings.len(), 1, "{warnings:?}");

        let game_mods = dir.join("GameMods");
        fs::create_dir_all(game_mods.join("Orbit")).unwrap();
        fs::create_dir_all(game_mods.join("shared/UEHelpers")).unwrap();
        fs::write(game_mods.join("shared/UEHelpers/UEHelpers.lua"), b"stock").unwrap();
        assert_eq!(manual_duplicates(&game_mods, &installed).len(), 1);
        assert!(write_shared_files(&game_mods.join("shared"), HELPERS).is_empty());
        // The stock UEHelpers is kept, AstroHelpers is written.
        assert_eq!(fs::read(game_mods.join("shared/UEHelpers/UEHelpers.lua")).unwrap(), b"stock");
        assert!(game_mods.join("shared/AstroHelpers/AstroHelpers.lua").is_file());
        let _ = fs::remove_dir_all(dir);
    }

    #[test]
    fn settings_line_is_added_once_before_general() {
        let settings = "[Overrides]\nModsFolderPath =\n\n; AMLC\n; +ModsFolderPaths = C:\\X\\UE4SS\n\n[General]\nA = 1\n";
        let updated = add_mods_folder_path(settings, "C:\\X\\UE4SS").unwrap();
        let general = updated.find("[General]").unwrap();
        let line = updated.find("+ModsFolderPaths = C:\\X\\UE4SS\n").unwrap();
        assert!(line < general);
        assert!(updated.contains("; +ModsFolderPaths = C:\\X\\UE4SS"), "commented line kept");
        assert_eq!(add_mods_folder_path(&updated, "c:/x/ue4ss/"), None, "idempotent");
    }

    #[test]
    fn settings_keeps_crlf() {
        let settings = "[Overrides]\r\nModsFolderPath =\r\n\r\n[General]\r\nA = 1\r\n";
        let updated = add_mods_folder_path(settings, "D:\\M").unwrap();
        assert!(updated.contains("+ModsFolderPaths = D:\\M\r\n"));
        assert!(!updated.replace("\r\n", "").contains('\n'));
    }

    #[test]
    fn finds_both_ue4ss_layouts_and_the_binaries_dir() {
        let dir = temp_dir("find");
        let win64 = dir.join("Astro/Binaries/Win64");
        fs::create_dir_all(win64.join("ue4ss")).unwrap();
        File::create(win64.join("ue4ss/UE4SS-settings.ini")).unwrap().write_all(b"").unwrap();
        let found = find_ue4ss(&dir, "Astro").unwrap();
        assert_eq!(found.mods_dir, win64.join("ue4ss").join("Mods"));

        fs::remove_dir_all(win64.join("ue4ss")).unwrap();
        File::create(win64.join("UE4SS-settings.ini")).unwrap();
        assert_eq!(find_ue4ss(&dir, "Astro").unwrap().mods_dir, win64.join("Mods"));

        fs::remove_file(win64.join("UE4SS-settings.ini")).unwrap();
        assert_eq!(find_ue4ss(&dir, "Astro"), None);

        fs::create_dir_all(dir.join("Astro/Binaries/Linux")).unwrap();
        assert_eq!(game_binaries_dir(&dir, "Astro"), Some(win64));
        let _ = fs::remove_dir_all(dir);
    }

    fn make_zip(entries: &[(&str, &[u8])]) -> Vec<u8> {
        let mut out = Cursor::new(Vec::new());
        {
            let mut zip = zip::ZipWriter::new(&mut out);
            for (name, data) in entries {
                zip.start_file(*name, zip::write::SimpleFileOptions::default()).unwrap();
                zip.write_all(data).unwrap();
            }
            zip.finish().unwrap();
        }
        out.into_inner()
    }

    #[test]
    fn installs_a_ue4ss_archive() {
        let dir = temp_dir("archive");
        let win64 = dir.join("Astro/Binaries/Win64");
        fs::create_dir_all(&win64).unwrap();
        let archive = make_zip(&[
            ("dwmapi.dll", b"dll"),
            ("ue4ss/UE4SS.dll", b"ue4ss"),
            ("ue4ss/UE4SS-settings.ini", b"[Overrides]\n\n[General]\n"),
            ("ue4ss/Mods/mods.txt", b"Keybinds : 1\n"),
        ]);
        assert_eq!(extract_ue4ss_archive(&archive, &win64).unwrap(), 4);
        let found = find_ue4ss(&dir, "Astro").unwrap();
        assert_eq!(found.settings_path, win64.join("ue4ss").join("UE4SS-settings.ini"));
        assert!(win64.join("dwmapi.dll").is_file());

        let evil = make_zip(&[("../escape.dll", b"x")]);
        assert!(extract_ue4ss_archive(&evil, &win64).is_err());
        assert!(!dir.join("Astro/Binaries/escape.dll").exists());
        let _ = fs::remove_dir_all(dir);
    }

    /// Real files, never the game folder: `UE4SS_TEST_PAK=<.pak>` and/or
    /// `UE4SS_TEST_ZIP=<UE4SS release zip>` and/or `UE4SS_TEST_DOWNLOAD=1`, then
    /// `cargo test -p unreal_mod_manager --lib ue4ss -- --ignored --nocapture`.
    #[test]
    #[ignore]
    fn real_files() {
        let dir = temp_dir("real");
        if let Ok(source) = std::env::var("UE4SS_TEST_PAK") {
            let pak = dir.join(Path::new(&source).file_name().unwrap());
            fs::copy(&source, &pak).unwrap();
            let (installed, warnings) = install_ue4ss_mods(&dir, &[pak_mod("RealMod", &pak)], HELPERS);
            println!("pak: installed {installed:?}, warnings {warnings:?}");
            assert_eq!(installed, vec!["RealMod".to_string()]);
            assert!(warnings.is_empty());
            let files = walk(&dir.join(UE4SS_DIR_NAME));
            println!("pak: {} files, e.g. {:?}", files.len(), files.iter().take(4).collect::<Vec<_>>());
        }
        if let Ok(source) = std::env::var("UE4SS_TEST_ZIP") {
            let win64 = dir.join("Astro/Binaries/Win64");
            fs::create_dir_all(&win64).unwrap();
            let count = extract_ue4ss_archive(&fs::read(source).unwrap(), &win64).unwrap();
            let found = find_ue4ss(&dir, "Astro").expect("settings file after install");
            let changed = ensure_mods_folder_path(&found, &dir.join(UE4SS_DIR_NAME)).unwrap();
            println!("zip: {count} files, {found:?}, settings {changed:?}");
            assert!(win64.join("dwmapi.dll").is_file());
        }
        if std::env::var("UE4SS_TEST_DOWNLOAD").is_ok() {
            let game = dir.join("game");
            fs::create_dir_all(game.join("Astro/Binaries/Win64")).unwrap();
            let found = download_and_install_ue4ss(&game, "Astro").unwrap();
            println!("download: {found:?}");
            assert!(game.join("Astro/Binaries/Win64/dwmapi.dll").is_file());
        }
        let _ = fs::remove_dir_all(dir);
    }

    fn walk(dir: &Path) -> Vec<PathBuf> {
        let mut out = Vec::new();
        for entry in fs::read_dir(dir).unwrap().filter_map(|e| e.ok()) {
            let path = entry.path();
            if path.is_dir() {
                out.extend(walk(&path));
            } else {
                out.push(path);
            }
        }
        out.sort();
        out
    }
}
