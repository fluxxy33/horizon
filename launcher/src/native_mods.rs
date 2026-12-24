//! Native mods compile against the pinned prebuilt game with the managed Rust toolchain.
//! Function-replacement mixins copy target functions from pinned source into a patch library.
//! Native code runs with the player's rights and is not sandboxed.
use crate::backend;
use crate::i18n::{tr, trf};
use crate::instances::Instance;
use crate::rust_toolchain::{self, Toolchain};
use sha2::{Digest, Sha256};
use std::fs;
use std::io::{BufReader, Read, Seek, SeekFrom, Write};
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;

use horizon_platform::mod_package::dependencies;
use horizon_platform::mod_package::mod_surface;

mod api;
mod api_route;
mod planning;
pub use planning::{routes, update_check, UpdateCheck};
mod crates;
mod culprit;
mod diagnostics;
mod internals;
mod internals_sync;
mod registry_compile;
mod registry_generate;
mod registry_inventory;
mod registry_lock;
mod registry_plan;
mod registry_runtime;
mod registry_rustc;
mod renames;
mod stopped;
pub use internals_sync::{pinned_catalog_with_modules, DiscoveryCatalog};
pub mod fit;
mod isolate;
mod mixins_patch;
mod package;
mod patch;
mod picker;
mod prebuilt;
pub mod prepare_first;
pub mod sdk_cache;

pub(crate) use isolate::needing;
pub use isolate::{LeftOut, Why};
pub use picker::{Route, Routes};
pub(crate) use prebuilt::RULES;
pub use prebuilt::{compiling as compiling_mod, Refusal};
pub use registry_inventory::Inventory as RegistryInventory;
use stopped::Stopped;

// Settings and logs are shared by native-build and diagnostics tests.
#[cfg(test)]
pub(crate) static TEST_STATE: std::sync::Mutex<()> = std::sync::Mutex::new(());

const PREFIX: &str = "native-";
// A staging change invalidates both installed builds and patched-source snapshots.
const STAGING: &str = "area-aware-mixins-input-v1";
pub const MIXINS_REV: &str = horizon_platform::mod_package::mixins_tool::REV;

/// `native-build --mixins-from-source`: this process builds the horizon-mixins tool from its
/// pinned source and never looks for the prebuilt one, so CI keeps that path proven.
pub fn mixins_from_source(on: bool) {
    mixins_patch::FROM_SOURCE.store(on, std::sync::atomic::Ordering::Relaxed);
}

/// Native mods use the SDK's optimized compilation settings.
#[derive(
    Clone,
    Copy,
    Debug,
    Default,
    PartialEq,
    Eq,
    serde::Serialize,
    serde::Deserialize,
    clap::ValueEnum,
)]
#[serde(rename_all = "kebab-case")]
pub enum Profile {
    #[default]
    Optimized,
}
impl Profile {
    pub fn name(self) -> &'static str {
        "optimized"
    }
    fn cargo(self) -> (&'static str, &'static [&'static str]) {
        ("release", &[])
    }
}

/// What a native build compiles: the game the player plays, or the headless engine a dedicated
/// server runs (`horizon-engine`, docs/server.md). Both build the same source with the same
/// mixins. The server uses `--no-default-features` (no audio or controllers), a separate cache,
/// and a standalone runtime folder outside the managed versions.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Target {
    /// The game: `horizon-client` as the release ships it.
    #[default]
    Client,
    /// The headless engine: the same binary without the default features, installed and
    /// exported as `horizon-engine`.
    Server,
}

impl Target {
    pub fn name(self) -> &'static str {
        match self {
            Self::Client => "client",
            Self::Server => "server",
        }
    }

    fn directory(self, version: &str) -> PathBuf {
        match self {
            Self::Client => backend::version_dir(version),
            Self::Server => root().join("server-builds").join(version),
        }
    }

    /// The name the built binary is installed under: the game's own, the engine's
    /// (`horizon-engine`, docs/server.md).
    fn binary(self) -> String {
        match self {
            Self::Client => backend::CLIENT.into(),
            Self::Server => format!("horizon-engine{}", std::env::consts::EXE_SUFFIX),
        }
    }
}

/// The platform the game's source will be compiled for. On Windows this follows the installed
/// game's executable, not the PC's native architecture; the launcher must have a matching managed
/// host toolchain before any compilation starts.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
struct BuildPlatform {
    target: Option<&'static str>,
    machine: Option<u16>,
}

impl BuildPlatform {
    fn cache_key(self) -> Option<&'static str> {
        match self.target {
            // Rebuild rather than reuse a build published without its GNU runtime libraries.
            Some(rust_toolchain::WINDOWS_X64_TARGET) => Some("windows-x64-gnu-runtime-v1"),
            target => target,
        }
    }
}

fn platform_for_game(base: &str) -> Result<BuildPlatform, String> {
    if std::env::consts::OS != "windows" {
        return Ok(BuildPlatform::default());
    }
    let executable = backend::version_dir(base).join(backend::CLIENT);
    let machine = pe_machine(&executable).map_err(|error| {
        trf(
            "Could not read {name}: {error}",
            &[
                ("name", &executable.display().to_string()),
                ("error", &error),
            ],
        )
    })?;
    let selected_target = rust_toolchain::windows_target_for_machine(machine).ok_or_else(|| {
        architecture_mismatch(&format!("PE machine 0x{machine:04x}"), "x64 or ARM64")
    })?;
    let Some(host) = rust_toolchain::host() else {
        return Err(architecture_mismatch(
            windows_architecture(selected_target),
            std::env::consts::ARCH,
        ));
    };
    windows_build_platform(machine, host.target)
}

fn windows_build_platform(machine: u16, host_target: &str) -> Result<BuildPlatform, String> {
    let target = rust_toolchain::windows_target_for_machine(machine).ok_or_else(|| {
        architecture_mismatch(&format!("PE machine 0x{machine:04x}"), "x64 or ARM64")
    })?;
    if rust_toolchain::windows_target_for_host(host_target, machine).is_none() {
        return Err(architecture_mismatch(
            windows_architecture(target),
            windows_architecture(host_target),
        ));
    }
    Ok(BuildPlatform {
        target: Some(target),
        machine: Some(machine),
    })
}

fn architecture_mismatch(game: &str, toolchain: &str) -> String {
    trf(
        "Native mods require supported Windows architectures that match. Game: {game_arch}; build toolchain: {toolchain_arch}.",
        &[("game_arch", game), ("toolchain_arch", toolchain)],
    )
}

fn windows_architecture(target: &str) -> &'static str {
    match target {
        rust_toolchain::WINDOWS_X64_TARGET => "x64",
        rust_toolchain::WINDOWS_ARM64_TARGET => "ARM64",
        _ => unreachable!(),
    }
}

/// Reads the COFF machine from a Windows PE executable after validating its two signatures.
pub(crate) fn pe_machine(path: &Path) -> Result<u16, String> {
    let mut file = fs::File::open(path).map_err(|error| error.to_string())?;
    let mut dos = [0; 64];
    file.read_exact(&mut dos)
        .map_err(|error| error.to_string())?;
    if &dos[..2] != b"MZ" {
        return Err("missing DOS MZ signature".into());
    }
    let pe_offset = u32::from_le_bytes(dos[0x3c..0x40].try_into().unwrap()) as u64;
    file.seek(SeekFrom::Start(pe_offset))
        .map_err(|error| error.to_string())?;
    let mut header = [0; 6];
    file.read_exact(&mut header)
        .map_err(|error| error.to_string())?;
    if &header[..4] != b"PE\0\0" {
        return Err("missing PE signature".into());
    }
    Ok(u16::from_le_bytes([header[4], header[5]]))
}

/// What a native build was made from, kept per profile in `native/built.json` after it compiled:
/// what the next build is compared with to say what changed.
/// What a build is going to do, said before it starts.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Plan {
    /// The build already exists: nothing compiles.
    UpToDate,
    /// The mods compile against the prebuilt game (arismoko/horizon#589); the game doesn't compile.
    Prebuilt,
}

impl Plan {
    pub fn label(&self) -> String {
        match self {
            Self::UpToDate => tr("Up to date (no build needed)").into(),
            Self::Prebuilt => tr("Prebuilt game: only the mods compile").into(),
        }
    }
}

/// What a cargo output line says about the compile.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Cargo {
    /// `Compiling name vX`: a crate started.
    Compiling(String),
    /// Cargo's progress bar, `Building [===>   ] 12/430: names`: units done, and in all.
    Progress(usize, usize),
}

/// `line` without terminal escape sequences (`ESC [ ... letter`).
fn without_escapes(line: &str) -> String {
    let mut plain = String::new();
    let mut chars = line.chars().peekable();
    while let Some(c) = chars.next() {
        if c == '\x1b' {
            if chars.peek() == Some(&'[') {
                for d in chars.by_ref() {
                    if d.is_ascii_alphabetic() {
                        break;
                    }
                }
            }
        } else {
            plain.push(c);
        }
    }
    plain
}

/// Cargo's events in one line of its standard error. With `CARGO_TERM_PROGRESS_WHEN=always` the
/// progress bar is redrawn with carriage returns, so a line holds several pieces.
pub fn parse_cargo(line: &str) -> Vec<Cargo> {
    let mut out = Vec::new();
    for piece in without_escapes(line).split('\r') {
        let piece = piece.trim();
        if let Some(name) = piece.strip_prefix("Compiling ") {
            out.push(Cargo::Compiling(
                name.split_whitespace().next().unwrap_or(name).to_owned(),
            ));
        } else if let Some(bar) = piece.strip_prefix("Building [") {
            let counts = bar.split_once("] ").map(|(_, rest)| rest).unwrap_or("");
            let counts = counts.split(':').next().unwrap_or("");
            if let Some((done, total)) = counts.split_once('/') {
                if let (Ok(done), Ok(total)) = (done.trim().parse(), total.trim().parse()) {
                    out.push(Cargo::Progress(done, total));
                }
            }
        }
    }
    out
}

/// What of `line` the build log keeps: all of it but cargo's progress bar, whose redraws are
/// separated by carriage returns and may be followed on the same line by a real message
/// (`Building [=>] 3/9: a\r\x1b[Kerror[E0425]: ...`). None when nothing else is left.
fn log_text(line: &str) -> Option<String> {
    let kept: Vec<String> = without_escapes(line)
        .split('\r')
        .filter(|piece| {
            let piece = piece.trim();
            !piece.is_empty() && !piece.starts_with("Building [")
        })
        .map(str::to_owned)
        .collect();
    (!kept.is_empty()).then(|| kept.join("\n"))
}

/// Whether an installed version is a native-mods build.
pub fn is_native(version: &str) -> bool {
    version.starts_with(PREFIX)
}

pub(crate) fn root() -> PathBuf {
    backend::build_dir().join("native")
}

/// The build's log, kept until the next build.
pub fn log_path() -> PathBuf {
    root().join("build.log")
}

/// Makes the build log fresh for a new attempt: its folder made, the last build's log
/// emptied. The error says why it couldn't, so the Build log page can show it instead of
/// the old file's contents.
pub fn clear_log() -> Result<(), String> {
    fs::create_dir_all(root()).map_err(|e| e.to_string())?;
    fs::write(log_path(), "").map_err(|e| format!("{}: {e}", log_path().display()))
}

/// Starts a build attempt's log from the window: [`clear_log`] under the build lease, so a
/// build or cleanup already holding it keeps its log, result included (#18469). `Ok(false)`
/// when one does: the attempt waits for it and starts its log once it has the lease.
pub fn begin_log() -> Result<bool, String> {
    match crate::native_cache::Cache::acquire(&backend::build_dir()) {
        Err(crate::native_cache::Error::Busy) => Ok(false),
        // Any other failure is the build's to report; the log is still this attempt's.
        _lease => clear_log().map(|()| true),
    }
}

/// Appends `message` (with a newline) to the build log, so a failure that happens before any
/// command runs is still recorded.
pub fn append_log(message: &str) -> Result<(), String> {
    fs::create_dir_all(root()).map_err(|e| format!("{}: {e}", root().display()))?;
    let mut log = fs::OpenOptions::new()
        .create(true)
        .append(true)
        .open(log_path())
        .map_err(|e| format!("{}: {e}", log_path().display()))?;
    writeln!(log, "{message}").map_err(|e| e.to_string())
}

/// Stable step IDs make the planning breakdown comparable between builds and languages.
fn timed(step: &str, since: std::time::Instant) -> Result<(), String> {
    append_log(&trf(
        "{step}: {ms} ms",
        &[
            ("step", step),
            (
                "ms",
                &format!("{:.3}", since.elapsed().as_secs_f64() * 1000.0),
            ),
        ],
    ))
}

/// Records the whole attempt, including selection or export after compilation, once it has the
/// build lease ([`lease`]).
fn logged<T, E: From<String>>(
    said: impl Fn(&E) -> String,
    progress: &dyn Fn(Step),
    build: impl FnOnce(Result<&crate::native_cache::Cache, &str>) -> Result<T, E>,
) -> Result<T, E> {
    match lease(progress) {
        Ok(cache) => logged_then(said, cache, build, |result| result, clean_up),
        Err(cancelled) => Err(cancelled.into()),
    }
}

/// The build lease, waited for while another build, a cache cleanup or Settings → Storage holds
/// it: the build says what it waits for, and Stop ends the wait with [`CANCELLED`] (#19294). Any
/// other failure only stops cleanup for explicit builds, and is theirs to tell: automatic
/// selection requires a held cache for its catalog and can refuse instead of accessing an
/// unsafe tree.
fn lease(progress: &dyn Fn(Step)) -> Result<Result<crate::native_cache::Cache, String>, String> {
    let mut waiting = false;
    loop {
        match crate::native_cache::Cache::acquire(&backend::build_dir()) {
            // Stop pressed as the holder let go still ends the build here, before anything.
            Ok(cache) => {
                check_cancelled()?;
                return holding_cargo_home(cache, progress);
            }
            Err(crate::native_cache::Error::Busy) => {}
            Err(error) => return Ok(Err(cache_error(error))),
        }
        if !waiting {
            waiting = true;
            progress(Step::Busy);
        }
        check_cancelled()?;
        std::thread::sleep(std::time::Duration::from_millis(100));
    }
}

/// The build lease `cache`, also holding the moved Cargo home when this build folder's builds run
/// Cargo there (#16702): every build folder of the account shares that home, so another one's
/// Storage clear or eviction must leave it while this build lasts. The build lets go of it before
/// its own cleanup ([`logged_then`]). A cleanup deleting it right now is waited for, as the lease
/// is; a home that can't be locked is told as a lease that can't be taken.
fn holding_cargo_home(
    cache: crate::native_cache::Cache,
    progress: &dyn Fn(Step),
) -> Result<Result<crate::native_cache::Cache, String>, String> {
    let mut waiting = false;
    loop {
        match crate::rust_toolchain::share_moved_cargo_home() {
            Ok(home) => return Ok(Ok(cache.holding(home))),
            Err(crate::native_cache::Error::Busy) => {}
            Err(error) => return Ok(Err(cache_error(error))),
        }
        if !waiting {
            waiting = true;
            progress(Step::Busy);
        }
        check_cancelled()?;
        std::thread::sleep(std::time::Duration::from_millis(100));
    }
}

/// Stamps shared build caches after an attempt, inside its lease, without evicting.
fn clean_up(cache: &crate::native_cache::Cache) {
    crate::storage::eviction::after_build_logged(cache, log_warning)
}

/// [`logged`] with the `cache` [`lease`] gave, handing the result to `deliver` as soon as it is
/// logged, before `cleanup` runs under the same build lease: the window shows it without waiting
/// for the cleanup (#18669). Returns what `deliver` returned, once the cleanup has ended.
fn logged_then<T, E: From<String>, R>(
    said: impl Fn(&E) -> String,
    cache: Result<crate::native_cache::Cache, String>,
    build: impl FnOnce(Result<&crate::native_cache::Cache, &str>) -> Result<T, E>,
    deliver: impl FnOnce(Result<T, E>) -> R,
    cleanup: impl FnOnce(&crate::native_cache::Cache),
) -> R {
    if let Err(error) = clear_log() {
        return deliver(Err(error.into()));
    }
    if let Err(warning) = &cache {
        log_warning(warning);
    }
    let result = build(cache.as_ref().map_err(String::as_str));
    // The result is written first: the cleanup below can take long on big caches.
    match &result {
        Ok(_) => {
            let _ = append_log("Build completed.");
        }
        Err(error) => {
            let _ = append_log(&format!("The build failed: {}", said(error)));
        }
    }
    let delivered = deliver(result);
    // Keep this build lease through installation/export, including failed builds. It does not
    // exclude independent game starts; automatic trimming can conservatively retain the cache.
    // The cleanup only touches the build caches, never `versions/` where a client build is
    // installed, so a game Build and play starts from the delivered result is out of its reach.
    // Cargo is done by now: the build lets go of the moved Cargo home first, or its own hold would
    // keep the cleanup from ever freeing that home (#16702).
    if let Ok(cache) = cache {
        cleanup(&cache.without_cargo_home());
    }
    delivered
}

/// Runs `run`, a build that hands its result to the given function ([`build_then`]), so that
/// `deliver` gets exactly one result: a panic before the result was handed on still delivers an
/// error, and its message goes to the build log. The window shows "Building" until a result
/// arrives (#18669).
pub fn deliver_once<T>(
    run: impl FnOnce(&dyn Fn(Result<T, Failed>)),
    deliver: impl FnOnce(Result<T, Failed>),
) {
    let deliver = std::cell::Cell::new(Some(deliver));
    let send = |result: Result<T, Failed>| {
        if let Some(deliver) = deliver.take() {
            deliver(result);
        }
    };
    let ran = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| run(&send)));
    if let Err(panic) = ran {
        let reason = panic
            .downcast_ref::<&str>()
            .copied()
            .or_else(|| panic.downcast_ref::<String>().map(String::as_str))
            .unwrap_or("no message");
        let _ = append_log(&format!("Internal error: {reason}"));
        send(Err(Failed::Other(
            tr("The build stopped on an internal error. The build log has the details.").into(),
        )));
    }
}

/// Dispatch Cargo's discovery-only rustc wrapper before normal launcher startup.
pub fn internals_rustc_wrapper() -> Option<i32> {
    registry_rustc::wrapper().or_else(internals_sync::rustc_wrapper)
}

pub fn sync_internals(
    folder: &Path,
) -> Result<Vec<horizon_platform::mod_package::internals::ListedInternal>, Failed> {
    require_consent()?;
    let _lists = Operation::start();
    internals_sync::check(folder).map_err(|error| Failed::Other(error.to_string()))
}

pub fn cache_error(error: crate::storage::Error) -> String {
    match error {
        crate::native_cache::Error::Busy => {
            tr("A native build or cache cleanup is running. Try again when it finishes.").into()
        }
        crate::native_cache::Error::IncompleteUnit => tr("Native compilation outputs were kept because their executable completeness cannot be proven.").into(),
        crate::native_cache::Error::UnprovenExclusion => tr(
            "An older game build can use this cache without runtime leases.",
        )
        .into(),
        crate::native_cache::Error::Dependent(build) => trf(
            "This version supplies resources to native build {build}. Remove that build first.",
            &[("build", &build)],
        ),
        crate::native_cache::Error::InstanceVersion(instance) => trf(
            "In use by {names}. Pick another version for it first.",
            &[("names", &instance)],
        ),
        crate::native_cache::Error::UnsupportedFilesystem(folder) => {
            crate::refusals::unsupported_filesystem(folder.as_deref(), &backend::data_dir())
        }
        crate::native_cache::Error::Unsafe(path) => {
            crate::refusals::unexpected_entry(&path, &backend::data_dir())
        }
        crate::native_cache::Error::Io(error) => trf(
            "Could not access the native build cache: {error}",
            &[("error", &error.to_string())],
        ),
    }
}

const MANIFEST: &str = "horizon-mixin.toml";
/// A registry download's `horizon-mod.toml` at the `.hmod` package root.
const NATIVE_MANIFEST: &str = horizon_platform::mod_package::manifest::MANIFEST;
/// Where an instance keeps the native mods installed from the registry, `<id>.hmod`, each on or
/// off in `horizon-mods.txt` like any mod.
pub const INSTALLED: &str = horizon_platform::mod_package::mod_list::NATIVE_DIR;

/// The native mods turned on in the game folder `home`, unpacked into a folder [`build`] takes.
/// Each flat `.hmod` passes the registry's shared package boundary; no code is run. Each one in
/// the format from before the SDK is left out ([`warn_legacy`] says so in the build's log).
pub fn installed_mods(home: &Path) -> Result<PathBuf, String> {
    installed_into(home, installed_incoming())
}

/// Only for the staging callback of `build_then`, while it has the build lease. Unpack
/// straight into the pipeline's snapshot, never the folder the window uses for preflight.
pub fn stage_for_build(home: &Path) -> Result<PathBuf, String> {
    installed_into(home, root().join("mods.incoming"))
}

fn installed_into(home: &Path, out: PathBuf) -> Result<PathBuf, String> {
    stage_installed(home, out)?.ok_or_else(|| {
        format!(
            "No native mod is turned on in {}: install one from the Mods page first.",
            home.join(INSTALLED).display()
        )
    })
}

fn installed_incoming() -> PathBuf {
    root().join("installed.incoming")
}

/// Warns in the build log of each native mod in `home` in the format from before the SDK, which
/// [`stage_installed`] left out of the build.
fn warn_legacy(home: &Path) -> Result<(), String> {
    for path in installed_files(home)? {
        if crate::native_status::legacy_format(&path) {
            log_warning(&crate::i18n::trf(
                "{file} is a native mod in the old format and is left out of this build: it needs a version made for the new SDK.",
                &[("file", &path.display().to_string())],
            ));
        }
    }
    Ok(())
}

/// The `.hmod` files installed in `home`. A missing installed-mods folder is the normal
/// no-mods case and reads as an empty list; any other failure to read it or an entry in it
/// is an error naming the folder, so a build never stages zero mods for a damaged folder.
fn installed_files(home: &Path) -> Result<Vec<PathBuf>, String> {
    let folder = home.join(INSTALLED);
    let entries = match fs::read_dir(&folder) {
        Ok(entries) => entries,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(Vec::new()),
        Err(e) => return Err(format!("{}: {e}", folder.display())),
    };
    let mut paths = Vec::new();
    for entry in entries {
        let entry = entry.map_err(|e| format!("{}: {e}", folder.display()))?;
        paths.push(entry.path());
    }
    paths.retain(|p| p.extension().is_some_and(|e| e == "hmod"));
    paths.sort();
    Ok(paths)
}

/// [`installed_mods`] into `out`, which it empties first. A `.hmod` in the format from before the
/// SDK is left out, untouched: no build can take it, and it must not stop the others. So is one
/// that can't be read and is turned off; one turned on, or with no id to tell, stops the build, by name.
pub(crate) fn stage_installed(home: &Path, out: PathBuf) -> Result<Option<PathBuf>, String> {
    clear_incoming(&out)?;
    let mut count = 0;
    for path in installed_files(home)? {
        let bundle = match horizon_platform::mod_package::index::native::Bundle::read(&path) {
            Ok(bundle) => bundle,
            Err(_) if crate::native_status::legacy_format(&path) => continue,
            Err(_)
                if crate::native_status::declared_id(&path)
                    .is_some_and(|id| !crate::browser::java::is_enabled(home, &id)) =>
            {
                continue
            }
            Err(e) => match crate::native_status::retired_inject(&path) {
                Some(id) => {
                    return Err(crate::i18n::trf(
                        "{id} ({file}) uses [[inject]], which was removed: turn it off, or install a version that listens through a typed hook.",
                        &[("id", &id), ("file", &path.display().to_string())],
                    ));
                }
                // Not left out: the build's left-out record and its world guard (`guard_worlds`)
                // are keyed by the manifest id, which this file can't give. The Mods page lists
                // the file, with this error, so it can be removed.
                None => {
                    return Err(crate::i18n::trf(
                        "{file}: {error}\nRemove it on the Mods page, or install a version of it that fixes this, then build again.",
                        &[("file", &path.display().to_string()), ("error", &e)],
                    ));
                }
            },
        };
        if !crate::browser::java::is_enabled(home, &bundle.manifest.id) {
            continue;
        }
        let dir = out.join(&bundle.manifest.id);
        for (name, bytes) in &bundle.files {
            let to = dir.join(name);
            fs::create_dir_all(to.parent().unwrap_or(&dir)).map_err(|e| e.to_string())?;
            fs::write(&to, bytes).map_err(|e| format!("{}: {e}", to.display()))?;
        }
        count += 1;
    }
    if count == 0 {
        return Err(format!(
            "No native mod is turned on in {}: install one from the Mods page first.",
            home.join(INSTALLED).display()
        ));
    }
    fs::create_dir_all(&out).map_err(|e| e.to_string())?;
    Ok(Some(out))
}

/// Don't build with files from an earlier attempt if its snapshot couldn't be removed.
fn clear_incoming(dir: &Path) -> Result<(), String> {
    match fs::remove_dir_all(dir) {
        Ok(()) => Ok(()),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(()),
        Err(e) => Err(format!("{}: {e}", dir.display())),
    }
}

/// A validated flat mod project. The package manifest owns identity and build pins.
#[derive(Clone, Debug, PartialEq)]
pub struct Bundle {
    pub manifest: horizon_platform::mod_package::manifest::Manifest,
    pub dir: PathBuf,
}

impl Bundle {
    fn native(&self) -> &horizon_platform::mod_package::manifest::Native {
        self.manifest
            .native
            .as_ref()
            .expect("validated code package")
    }

    /// Whether horizon-mixins reads source to transform the game.
    fn needs_mixins(&self) -> bool {
        !self.native().mixin.is_empty()
            || !self.native().module.is_empty()
            || !self.native().bridge.is_empty()
            || !self.native().state.is_empty()
    }
}

/// The flat native project in `folder`, or the native projects directly inside it.
pub fn bundles(folder: &Path) -> Result<Vec<Bundle>, String> {
    let found = package::checked_bundles(folder)?;
    if found.is_empty() {
        return Err(format!(
            "{} holds no native mod ({NATIVE_MANIFEST} and Cargo.toml).",
            folder.display()
        ));
    }
    Ok(found)
}

/// Generate only registry pins; never compiles source or modifies manifests.
pub fn registry_lock(folder: &Path, update: bool) -> Result<(), String> {
    let bundles = bundles(folder)?;
    if bundles.len() != 1 {
        return Err("native-lock requires one mod folder".into());
    }
    fs::create_dir_all(root()).map_err(|e| e.to_string())?;
    registry_generate::generate(&bundles[0], update)
}

fn scan_bundles(folder: &Path) -> Result<Vec<Bundle>, String> {
    scan_with(folder, bundle_in)
}

fn scan_with(
    folder: &Path,
    mut read: impl FnMut(&Path) -> Result<Option<Bundle>, String>,
) -> Result<Vec<Bundle>, String> {
    if !folder.exists() {
        return Ok(Vec::new());
    }
    if let Some(found) = read(folder)? {
        return Ok(vec![found]);
    }
    let mut dirs: Vec<PathBuf> = fs::read_dir(folder)
        .map_err(|e| format!("Could not read {}: {e}", folder.display()))?
        .flatten()
        .map(|e| e.path())
        .filter(|p| p.is_dir())
        .collect();
    dirs.sort();
    let mut found = Vec::new();
    for dir in dirs {
        found.extend(read(&dir)?);
    }
    Ok(found)
}

pub(crate) fn bundle_in(dir: &Path) -> Result<Option<Bundle>, String> {
    package::read(dir)
}

/// Whether a native mod's dependency `id` names a wasm mod (requested beside the native mods or
/// enabled in the instance) and no native one. Such a dependency crosses targets: the game reaches
/// it, so the build neither links nor stages its crate. The joint resolution of every applicable
/// manifest still checks that it is installed in a matching version.
fn across_targets(
    id: &str,
    requested: &[Bundle],
    enabled: &[horizon_platform::mod_package::selection::SelectedPackage],
) -> bool {
    let native = requested
        .iter()
        .any(|bundle| bundle.manifest.id == id && bundle.manifest.native.is_some());
    let wasm = requested
        .iter()
        .map(|bundle| &bundle.manifest)
        .chain(enabled.iter().map(|source| &source.package.manifest))
        .any(|manifest| manifest.id == id && manifest.wasm.is_some());
    wasm && !native
}

#[cfg(test)]
mod across_target_tests {
    use super::*;
    use horizon_platform::mod_package::{manifest::Manifest, selection::SelectedPackage, Package};

    fn manifest(id: &str, native: bool) -> Manifest {
        let header = format!(
            "id='{id}'\nname='{id}'\nversion='1'\napi='0.2'\ncapabilities=['registries']\n"
        );
        Manifest::parse(&if native {
            format!(
                "{header}[native]\ngame='26.3'\nhorizon='{}'\nmixins='{}'\n",
                "a".repeat(40),
                "b".repeat(40)
            )
        } else {
            format!(
                "{header}[wasm]\nsha512='{}'\ntoolchain='t'\nbuilt_with='t'\n",
                "a".repeat(128)
            )
        })
        .unwrap()
    }

    #[test]
    fn only_a_wasm_dependency_with_no_native_namesake_crosses_targets() {
        let bundle = |id, native| Bundle {
            manifest: manifest(id, native),
            dir: PathBuf::new(),
        };
        let requested = [bundle("mekanism", true), bundle("ae2", false)];
        let enabled = [SelectedPackage {
            path: PathBuf::new(),
            package: std::sync::Arc::new(Package {
                manifest: manifest("enabled_wasm", false),
                icon: None,
                layouts: Default::default(),
            }),
        }];
        assert!(across_targets("ae2", &requested, &enabled));
        assert!(across_targets("enabled_wasm", &requested, &enabled));
        assert!(!across_targets("mekanism", &requested, &enabled));
        // A missing mod is no wasm mod: it stays in the graph and the build names it missing.
        assert!(!across_targets("missing", &requested, &enabled));
    }
}

fn is_revision(text: &str) -> bool {
    text.len() == 40 && text.bytes().all(|b| matches!(b, b'0'..=b'9' | b'a'..=b'f'))
}

/// Appends `text` to the build log, the way a compiler warning reads.
fn log_warning(text: &str) {
    if let Ok(mut log) = fs::OpenOptions::new()
        .create(true)
        .append(true)
        .open(log_path())
    {
        let _ = writeln!(log, "warning: {text}");
    }
}

/// The one value the bundles pin for `which` (each mod's `get`), else `fallback`; mods that pin
/// different ones can't be built together, and the error says which.
fn agreed(
    bundles: &[Bundle],
    which: &str,
    get: impl Fn(&Bundle) -> Option<&String>,
    fallback: impl FnOnce() -> Result<String, String>,
) -> Result<String, String> {
    let mut pins: Vec<(&String, &str)> = bundles
        .iter()
        .filter_map(|b| get(b).map(|r| (r, b.manifest.id.as_str())))
        .collect();
    pins.sort();
    let revision = match pins.first() {
        None => fallback()?,
        Some((first, _)) if pins.iter().all(|(r, _)| r == first) => (*first).clone(),
        Some(_) => {
            let list: Vec<String> = pins
                .iter()
                .map(|(r, id)| format!("{id} → {}", &r[..r.len().min(7)]))
                .collect();
            return Err(format!(
                "These mods were made for different {which} revisions and can't be built together: {}. Install versions made for the same Nightly.",
                list.join(", ")
            ));
        }
    };
    if !is_revision(&revision) {
        return Err(format!(
            "{revision} is not a {which} commit (40 hex digits)."
        ));
    }
    Ok(revision)
}

/// The revision `bundles` build on for `which` when their pins differ: the newest of the pins and
/// `also` (the launcher's own horizon-mixins), by its commit's time (`date`), so no mod gets an
/// older one than it was made for. With one pin or none, it is [`agreed`]'s.
fn newest(
    bundles: &[Bundle],
    which: &str,
    get: impl Fn(&Bundle) -> Option<&String>,
    fallback: impl FnOnce() -> Result<String, String>,
    also: Option<&str>,
    date: impl Fn(&str) -> Result<String, String>,
) -> Result<String, String> {
    let mut pins: Vec<&str> = bundles
        .iter()
        .filter_map(|b| get(b).map(String::as_str))
        .collect();
    pins.sort();
    pins.dedup();
    if pins.len() < 2 {
        return agreed(bundles, which, get, fallback);
    }
    if let Some(bad) = pins.iter().find(|p| !is_revision(p)) {
        return Err(format!("{bad} is not a {which} commit (40 hex digits)."));
    }
    pins.extend(also.filter(|a| !pins.contains(a)));
    let mut dated = Vec::new();
    for pin in pins {
        let when = date(pin).map_err(|e| {
            format!("Can't tell which of the mods' {which} revisions is newest: {e}")
        })?;
        dated.push((when, pin));
    }
    Ok(dated
        .into_iter()
        .max()
        .map(|(_, p)| p.to_owned())
        .unwrap_or_default())
}

/// The first mod of `bundles` that no newest revision of horizon-mixins can be found with: it pins
/// one the releases list doesn't have (`listed`), and another mod a different one. Mods that all pin
/// the same one build with that, as a mod alone does.
fn unlisted_mixins(bundles: &[Bundle], listed: impl Fn(&str) -> bool) -> Option<&Bundle> {
    let pin = |bundle: &Bundle| bundle.native().mixins.clone();
    let others: std::collections::BTreeSet<String> = bundles.iter().map(pin).collect();
    if others.len() < 2 {
        return None;
    }
    // Without any listed one, the mods of one revision stay.
    let known = others.iter().any(|pin| listed(pin));
    let stays = others.first().filter(|_| !known);
    bundles
        .iter()
        .find(|bundle| !listed(&pin(bundle)) && Some(&pin(bundle)) != stays)
}

/// The signed lists one native operation (a build, a route or update check, an internals sync)
/// reads from start to end: taken once at its start through the refreshing path. A failed read
/// is kept as it is: a build whose every piece is kept needs no list.
type Lists = Result<crate::dist::Snapshot, String>;

thread_local! {
    static LISTS: std::cell::RefCell<Option<std::rc::Rc<Lists>>> =
        const { std::cell::RefCell::new(None) };
}

/// Holds the [`Lists`] of the operation running on this thread until it is dropped. An operation
/// inside another reads the outer one's.
pub struct Operation(bool);

impl Operation {
    /// Refreshes the lists, unless an outer operation on this thread already holds them: an
    /// operation started under the build lease or turn reads, never fetches.
    pub fn start() -> Self {
        Self::starting(crate::backend::release_list)
    }

    fn starting(read: impl FnOnce() -> Lists) -> Self {
        match LISTS.with(|held| held.borrow().is_some()) {
            true => Self(false),
            false => Self::with(read()),
        }
    }

    fn with(lists: Lists) -> Self {
        Self(LISTS.with(|held| {
            let mut held = held.borrow_mut();
            let outer = held.is_none();
            if outer {
                *held = Some(std::rc::Rc::new(lists));
            }
            outer
        }))
    }
}

impl Drop for Operation {
    fn drop(&mut self) {
        if self.0 {
            LISTS.with(|held| *held.borrow_mut() = None);
        }
    }
}

/// This thread's operation's lists; outside one, the records as they are now.
fn lists() -> std::rc::Rc<Lists> {
    LISTS
        .with(|held| held.borrow().clone())
        .unwrap_or_else(|| std::rc::Rc::new(crate::dist::snapshot()))
}

/// `read` on [`lists`]'s snapshot, or why there is none.
fn listed<T>(read: impl FnOnce(&crate::dist::Snapshot) -> Result<T, String>) -> Result<T, String> {
    read(lists().as_ref().as_ref().map_err(String::clone)?)
}

/// When the source `key` (`horizon-mixins@<rev>`) was committed (ISO 8601, so it sorts), as the
/// current releases list pins it: a source no list pins is refused.
fn committed(key: &str) -> Result<String, String> {
    listed(|snapshot| Ok(pinned_object(snapshot, key)?.date.clone()))
}

/// The source `key` the releases list pins (`horizon@<commit>`, `horizon-mixins@<rev>`).
fn pinned_object<'a>(
    snapshot: &'a crate::dist::Snapshot,
    key: &str,
) -> Result<&'a horizon_release_sign::dist::Object, String> {
    snapshot.releases()?.objects.get(key).ok_or_else(|| {
        trf(
            "{key} is a source Horizon's releases list doesn't pin, so it isn't used until a \
             list does.",
            &[("key", key)],
        )
    })
}

/// How [`build`] starts its error when mods pin another Horizon revision.
pub const MISMATCH: &str = "Made for other Horizon versions: ";

/// Each pinned mod whose Horizon revision isn't `revision`, as `id → pin`, and the build's.
fn mismatch(mods: &[Bundle], revision: &str) -> Option<String> {
    let list: Vec<String> = mods
        .iter()
        .map(|b| (b, &b.native().horizon))
        .filter(|(_, r)| *r != revision)
        .map(|(b, r)| format!("{} → {}", b.manifest.id, &r[..r.len().min(7)]))
        .collect();
    (!list.is_empty()).then(|| {
        format!(
            "{}; the build uses {}",
            list.join(", "),
            &revision[..revision.len().min(7)]
        )
    })
}

fn build_revision(base: &str, built_on: Option<&About>) -> Result<String, String> {
    built_on.map_or_else(|| revision_of(base), |about| Ok(about.horizon.clone()))
}

fn mismatch_error(list: &str) -> String {
    format!("{MISMATCH}{list}; rebuild against this game.")
}

/// The build id (the Horizon commit) `version` (an installed release or Nightly) was built from:
/// a developer install's checkout, else what the release's signed copy of its SDK's index names
/// ([`sdk_cache::build_of`]).
pub fn revision_of(version: &str) -> Result<String, String> {
    if crate::developer_install::is_developer(version) {
        return crate::developer_install::revision(version);
    }
    let base = sdk_cache::reader();
    sdk_cache::build_of(version, &base).map_err(|refusal| refusal.to_string())
}

/// What a native build was made from: its `native-mods.json`.
#[derive(Clone, Debug, PartialEq)]
pub struct About {
    /// The release or Nightly it started from.
    pub base: String,
    /// The Horizon commit it compiled.
    pub horizon: String,
    /// What it compiles: the game or the headless engine a server runs.
    pub target: Target,
    /// The mods turned on that it was built without, and why.
    pub left_out: Vec<LeftOut>,
    /// The mods in it made for an earlier build whose names this build's SDK gave them.
    pub renamed: Vec<String>,
}

/// What installed native build `version` was made from; None for any other version.
pub fn about(version: &str) -> Option<About> {
    checked_about(version).ok().flatten()
}

pub(crate) fn checked_about(version: &str) -> Result<Option<About>, String> {
    if !is_native(version) {
        return Ok(None);
    }
    about_in(&backend::version_dir(version)).map(Some).ok_or_else(|| trf(
        "Native build {version} has a missing or invalid native-mods.json record. Rebuild it from an installed Horizon version.",
        &[("version", version)],
    ))
}

/// The build record (`native-mods.json`) in version folder `dir`, if it parses.
pub(crate) fn about_in(dir: &Path) -> Option<About> {
    let json: serde_json::Value =
        serde_json::from_str(&fs::read_to_string(dir.join("native-mods.json")).ok()?).ok()?;
    let field = |name: &str| json[name].as_str().map(str::to_owned);
    Some(About {
        base: field("base")?,
        horizon: field("horizon").filter(|r| is_revision(r))?,
        target: match field("target").as_deref() {
            Some("server") => Target::Server,
            Some("client") => Target::Client,
            _ => return None,
        },
        left_out: json["left_out"]
            .as_array()
            .into_iter()
            .flatten()
            .filter_map(LeftOut::from_json)
            .collect(),
        renamed: json["mods"]
            .as_array()
            .into_iter()
            .flatten()
            .filter(|m| m["renamed"] == true)
            .filter_map(|m| m["id"].as_str().map(str::to_owned))
            .collect(),
    })
}

/// The newest installed release or Nightly in `installed` (newest first).
/// Installed native clients retain their base's prepared data even when not selected.
pub(crate) fn resource_dependent(tag: &str) -> Option<String> {
    backend::installed()
        .into_iter()
        .find(|version| about(version).is_some_and(|about| about.base == tag))
}

pub(crate) fn resource_dependents(tag: &str) -> bool {
    resource_dependent(tag).is_some()
}

pub(crate) fn newest_installed(installed: &[String]) -> Option<&String> {
    installed
        .iter()
        .find(|t| backend::is_game_tag(t) || t.starts_with("nightly-"))
}

/// The installed version a build for an instance that plays `current` starts from: `current`
/// itself, so a rebuild stays on the Horizon it plays (a native build's own revision, [`about`]).
/// With `update`, or when it plays nothing installed, the newest installed release or Nightly.
/// An imported build is no commit to build on: its game files' version is.
pub fn base_for(current: Option<&str>, installed: &[String], update: bool) -> Option<String> {
    let imported = current.and_then(crate::build_import::about).map(|a| a.base);
    match imported.as_deref().or(current) {
        Some(v) if !update && installed.iter().any(|t| t == v) => Some(v.to_owned()),
        _ => newest_installed(installed).cloned(),
    }
}

/// The newer Horizon a build with `update` would move native build `version` to: the newest
/// installed release or Nightly, when it is newer than the one the build started from.
pub fn update_for(version: &str, installed: &[String]) -> Option<String> {
    newer_than(&about(version)?.base, installed)
}

pub fn newer_than(base: &str, installed: &[String]) -> Option<String> {
    newest_installed(installed)
        .filter(|n| *n != base && backend::compare_versions(n, base).is_gt())
        .cloned()
}

/// Every file under `dir`, by its path relative to `dir` (with `/`), sorted. A symlink is refused:
/// horizon-mixins refuses them too.
fn files(dir: &Path) -> Result<Vec<(String, PathBuf)>, String> {
    fn walk(root: &Path, dir: &Path, out: &mut Vec<(String, PathBuf)>) -> Result<(), String> {
        for entry in fs::read_dir(dir).map_err(|e| e.to_string())? {
            let entry = entry.map_err(|e| e.to_string())?;
            let (path, kind) = (entry.path(), entry.file_type().map_err(|e| e.to_string())?);
            if kind.is_symlink() {
                return Err(format!(
                    "{} is a link: copy the file instead.",
                    path.display()
                ));
            }
            if kind.is_dir() {
                walk(root, &path, out)?;
            } else if kind.is_file() {
                out.push((
                    path.strip_prefix(root)
                        .map_err(|e| e.to_string())?
                        .to_string_lossy()
                        .replace('\\', "/"),
                    path,
                ));
            } else {
                return Err(format!("{}: unsupported file type", path.display()));
            }
        }
        Ok(())
    }
    let mut out = Vec::new();
    walk(dir, dir, &mut out)?;
    out.sort();
    Ok(out)
}

/// The installed version `bundles` built on Horizon `revision` with horizon-mixins `mixins`
/// become: `native-<7 digits of the revision>-<12 hex digits>`. The two targets' keys never mix:
/// a server build salts its hash, so it is another version than the client build of the same
/// mods.
pub fn version_for(
    revision: &str,
    mixins: &str,
    profile: Profile,
    target: Target,
    platform: Option<&str>,
    sdk_sha: Option<&str>,
    bundles: &[Bundle],
) -> Result<String, String> {
    version_by(
        RULES, revision, mixins, profile, target, platform, sdk_sha, false, bundles,
    )
}

/// [`version_for`] of a launcher that builds by `rules`.
#[expect(clippy::too_many_arguments, reason = "each is a part of the key")]
fn version_by(
    rules: u32,
    revision: &str,
    mixins: &str,
    profile: Profile,
    target: Target,
    platform: Option<&str>,
    sdk_sha: Option<&str>,
    external_source: bool,
    bundles: &[Bundle],
) -> Result<String, String> {
    let mut hash = Sha256::new();
    let (cargo_profile, configs) = profile.cargo();
    // The SDK index's SHA is in the key: a republished SDK for the same
    // revision (a surface/slice fix) must not reuse a build linked against
    // the old slices as up to date. Developer builds pass `None` and keep
    // their current key.
    let rules = rules.to_string();
    for part in [STAGING, &rules, mixins, cargo_profile]
        .into_iter()
        .chain(configs.iter().copied())
        .chain([rust_toolchain::VERSION, revision])
        .chain(platform)
        .chain(sdk_sha)
    {
        hash.update(part.as_bytes());
        hash.update([0]);
    }
    if target == Target::Server {
        hash.update(target.name().as_bytes());
        hash.update([0]);
    }
    if external_source {
        hash.update(b"external-folder\0");
    }
    // bundles() reads folders in path order, which with their manifests decides trait dispatch
    // order: hashed in that order, a different order is another build. The Cargo and mod manifests
    // contain the feature definitions and requests, so changing either also changes the build.
    for b in bundles {
        hash.update(b.manifest.id.as_bytes());
        hash.update([0]);
        for (name, bytes) in package::checked_files(b)? {
            hash.update(name.as_bytes());
            hash.update((bytes.len() as u64).to_le_bytes());
            hash.update(&bytes);
        }
    }
    let key: String = hash.finalize()[..6]
        .iter()
        .map(|b| format!("{b:02x}"))
        .collect();
    Ok(format!("{PREFIX}{}-{key}", &revision[..7]))
}

/// A digest of a mod's files (name, length, bytes, sorted by name), kept in `native-mods.json` so
/// the Mods page sees a mod edited or reinstalled without a version bump.
pub fn digest<'a>(files: impl Iterator<Item = (&'a str, &'a [u8])>) -> String {
    let mut hash = Sha256::new();
    for (name, bytes) in files {
        hash.update(name.as_bytes());
        hash.update((bytes.len() as u64).to_le_bytes());
        hash.update(bytes);
    }
    hash.finalize().iter().map(|b| format!("{b:02x}")).collect()
}

/// The selected flat files, without compatibility metadata, in the same order as
/// `native_status::enabled` hashes an archive. Compiler caches and the Mods page use this digest;
/// installed-build identity separately includes the uses table that decides inclusion.
fn source_digest(bundle: &Bundle) -> Option<String> {
    Some(package::source_digest(
        &package::checked_files(bundle).ok()?,
    ))
}

/// Where a build is.
#[derive(Clone, Debug, PartialEq)]
pub enum Step {
    Rust(f32),
    Tool,
    Source(String),
    Mixins,
    /// A previously patched source snapshot was reused.
    CachedMixins,
    /// Which case the build is, before anything runs.
    Plan(Plan, Profile),
    /// Crates done, the total once cargo says it, and the one just started.
    Compile {
        done: usize,
        total: Option<usize>,
        name: String,
        profile: Profile,
    },
    /// The mods' own crates checked against Horizon's `Cargo.lock`.
    Crates,
    /// The mod tools (the SDK's slices) of a build are fetched: bytes done of the whole.
    Tools {
        build: String,
        done: u64,
        total: u64,
    },
    /// The mod tools of a build were all kept from an earlier build: nothing is downloaded.
    ToolsKept {
        build: String,
    },
    /// Each mod is checked against the build: how many.
    Checking(usize),
    /// A world was backed up before the mods saved in it were switched off: where.
    BackedUp(String),
    /// The mods compile against the prebuilt game.
    PrebuiltMods,
    /// One mod's own library starts compiling: which, and how far through the mods.
    Mod {
        id: String,
        done: usize,
        total: usize,
    },
    Install,
    /// Another program, usually an antivirus scanning the new files, holds a file of the build
    /// being installed: the install waits for it (#27069).
    Held,
    /// This launcher's last build still cleans up its old files: this one waits for it.
    Waiting,
    /// Another build, a cache cleanup or Settings → Storage holds the build cache: this build
    /// waits for it (#19294).
    Busy,
    /// This mod was left out of the build.
    LeftOut(LeftOut),
    /// Cargo's timing report path when `--timings` was requested, or `None` when no Cargo build ran.
    Timings(Option<PathBuf>),
    /// The build ended: seconds it took.
    Done {
        secs: u64,
        profile: Profile,
        plan: Plan,
    },
}

/// The three stages a build passes through, as the Mods page's pills show them.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub enum Stage {
    /// Tools, source and the prebuilt game fetched and made ready.
    Prepare,
    /// The game and the mods compile.
    Compile,
    /// The build is put in place for the instance.
    Install,
}

impl Stage {
    pub const ALL: [Self; 3] = [Self::Prepare, Self::Compile, Self::Install];

    pub fn label(self) -> &'static str {
        match self {
            Self::Prepare => tr("Prepare"),
            Self::Compile => tr("Build"),
            Self::Install => tr("Install"),
        }
    }
}

/// How far a build is: its stage, and how much of the whole when that is known.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Progress {
    pub stage: Stage,
    /// 0 to 1 within the stage, when the step reports it.
    pub fraction: Option<f32>,
}

impl Step {
    pub fn progress(&self) -> Progress {
        let (stage, fraction) = match self {
            Self::Rust(done) => (Stage::Prepare, Some(*done)),
            Self::Tool
            | Self::Source(_)
            | Self::Mixins
            | Self::CachedMixins
            | Self::Plan(..)
            | Self::Crates
            | Self::LeftOut(_)
            | Self::Checking(_)
            | Self::BackedUp(_)
            | Self::Waiting
            | Self::Busy => (Stage::Prepare, None),
            Self::ToolsKept { .. } => (Stage::Prepare, Some(1.)),
            Self::Tools { done, total, .. } => (
                Stage::Prepare,
                (*total > 0).then_some(*done as f32 / *total as f32),
            ),
            Self::Compile { done, total, .. } => (
                Stage::Compile,
                total.filter(|t| *t > 0).map(|t| *done as f32 / t as f32),
            ),
            Self::PrebuiltMods | Self::Timings(_) => (Stage::Compile, None),
            Self::Mod { done, total, .. } => (
                Stage::Compile,
                (*total > 0).then(|| done.saturating_sub(1) as f32 / *total as f32),
            ),
            Self::Install | Self::Held => (Stage::Install, None),
            Self::Done { .. } => (Stage::Install, Some(1.)),
        };
        Progress { stage, fraction }
    }

    pub fn label(&self) -> String {
        match self {
            Self::Rust(done) => trf(
                "Downloading Rust {version} (once): {done}%",
                &[
                    ("version", rust_toolchain::VERSION),
                    ("done", &format!("{:.0}", done * 100.0)),
                ],
            ),
            Self::Tool => tr("Building horizon-mixins (once)").into(),
            Self::Source(revision) => trf(
                "Downloading Horizon's source at {revision}",
                &[("revision", &revision[..7])],
            ),
            Self::Mixins => tr("Applying the mixins").into(),
            Self::CachedMixins => tr("Reusing patched game source").into(),
            Self::Crates => tr("Checking native dependency pins and the game graph").into(),
            Self::Tools { build, done, total } => trf(
                "Getting the mod tools for {build}: {done} of {total} MB",
                &[
                    ("build", build),
                    ("done", &(done / 1_000_000).to_string()),
                    ("total", &total.div_ceil(1_000_000).max(1).to_string()),
                ],
            ),
            Self::ToolsKept { build } => trf(
                "Using the mod tools for {build} kept from an earlier build",
                &[("build", build)],
            ),
            Self::BackedUp(said) => said.clone(),
            Self::Checking(count) => match count {
                1 => tr("Checking 1 mod").into(),
                count => trf("Checking {count} mods", &[("count", &count.to_string())]),
            },
            Self::PrebuiltMods => tr("Compiling the mods against the prebuilt game").into(),
            Self::Mod { id, done, total } => trf(
                "Compiling {mod} ({done} of {total})",
                &[
                    ("mod", id),
                    ("done", &done.to_string()),
                    ("total", &total.to_string()),
                ],
            ),
            Self::Plan(plan, profile) => format!("{} ({})", plan.label(), profile.name()),
            Self::Compile {
                done,
                total,
                name,
                profile,
            } => match total {
                Some(total) => trf(
                    "Compiling the game ({profile}): {done} of {total} crates, now {name}",
                    &[
                        ("profile", profile.name()),
                        ("done", &done.to_string()),
                        ("total", &total.to_string()),
                        ("name", name),
                    ],
                ),
                None => trf(
                    "Compiling the game ({profile}): {done} crates, now {name}",
                    &[
                        ("profile", profile.name()),
                        ("done", &done.to_string()),
                        ("name", name),
                    ],
                ),
            },
            Self::Install => tr("Installing the build").into(),
            Self::Held => tr(
                "Waiting for another program, such as an antivirus, to let go of the new build…",
            )
            .into(),
            Self::Waiting => tr("Cleaning up the last build…").into(),
            Self::Busy => tr("Waiting for another build or a cache cleanup to finish…").into(),
            Self::LeftOut(left) => left.label(),
            Self::Timings(Some(path)) => trf(
                "Cargo timings: {path}",
                &[("path", &path.display().to_string())],
            ),
            Self::Timings(None) => tr("Cargo timings: no Cargo build ran.").into(),
            Self::Done { secs, .. } => trf(
                "Your mods are built (took {secs} s).",
                &[("secs", &secs.to_string())],
            ),
        }
    }

    /// The step as the window's build card says it, in a player's words: the compiler and the
    /// mod tools by what they are, the toolchain's own steps as getting ready. The command line
    /// and the log keep [`Self::label`].
    pub fn shown(&self) -> String {
        match self {
            Self::Rust(_) => tr("Downloading the compiler").into(),
            Self::Tool => tr("Getting the mod tools ready").into(),
            // The last step when the build is already there.
            Self::Plan(Plan::UpToDate, _) => tr("Up to date (no build needed)").into(),
            Self::Source(_) | Self::Crates | Self::Plan(..) => tr("Getting ready to build").into(),
            Self::Mixins | Self::CachedMixins | Self::PrebuiltMods => {
                tr("Preparing your mods").into()
            }
            Self::Tools { done, total, .. } => trf(
                "Downloading the mod tools: {done} of {total} MB",
                &[
                    ("done", &(done / 1_000_000).to_string()),
                    ("total", &total.div_ceil(1_000_000).max(1).to_string()),
                ],
            ),
            Self::ToolsKept { .. } => tr("Using the mod tools already downloaded").into(),
            Self::Compile { .. } => tr("Building the game with your mods").into(),
            Self::Mod { id, done, total } => trf(
                "Building {mod} ({done} of {total})",
                &[
                    ("mod", id),
                    ("done", &done.to_string()),
                    ("total", &total.to_string()),
                ],
            ),
            _ => self.label(),
        }
    }
}

fn write_verbose_line(line: &str) {
    let mut stderr = std::io::stderr().lock();
    let _ = writeln!(stderr, "{line}");
    let _ = stderr.flush();
}

fn write_verbose_block(block: &str) {
    let mut stderr = std::io::stderr().lock();
    let _ = stderr.write_all(block.as_bytes());
    if !block.ends_with('\n') {
        let _ = stderr.write_all(b"\n");
    }
    let _ = stderr.flush();
}

/// Runs `cmd`, its output appended to the build log; `line` sees each line of its standard error.
/// An error ends with its first `error` lines and the last lines: a failed build script's output
/// alone could push the line naming its crate out of the last ones.
fn run(cmd: Command, what: &str, line: impl FnMut(&str)) -> Result<(), String> {
    run_verbose(cmd, what, false, line)
}

/// [`run`] that optionally mirrors filtered standard-error lines live to stderr.
fn run_verbose(
    cmd: Command,
    what: &str,
    verbose: bool,
    line: impl FnMut(&str),
) -> Result<(), String> {
    run_checked_inner(
        cmd,
        what,
        line,
        move |kept| {
            if verbose {
                write_verbose_line(kept);
            }
        },
        None::<fn(std::process::ChildStdout)>,
    )
    .map_err(|e| e.error)
}

/// A failed command, with diagnostic ownership for build isolation.
struct Ran {
    error: String,
}

fn run_checked_streaming(
    cmd: Command,
    what: &str,
    verbose: bool,
    line: impl FnMut(&str),
    on_stdout: impl FnOnce(std::process::ChildStdout) + Send,
) -> Result<(), Ran> {
    run_checked_inner(
        cmd,
        what,
        line,
        move |kept| {
            if verbose {
                write_verbose_line(kept);
            }
        },
        Some(on_stdout),
    )
}

fn run_checked_inner(
    mut cmd: Command,
    what: &str,
    mut line: impl FnMut(&str),
    mut mirror: impl FnMut(&str),
    on_stdout: Option<impl FnOnce(std::process::ChildStdout) + Send>,
) -> Result<(), Ran> {
    let ran = |error: String| Ran { error };
    let mut log = fs::OpenOptions::new()
        .create(true)
        .append(true)
        .open(log_path())
        .map_err(|e| ran(e.to_string()))?;
    if CANCEL.load(Ordering::Relaxed) {
        return Err(ran(CANCELLED.into()));
    }
    let _ = writeln!(log, "$ {cmd:?}");
    // The output is read for whose fault an error is: colour codes would hide that.
    cmd.env("CARGO_TERM_COLOR", "never");
    if on_stdout.is_some() {
        cmd.stdout(Stdio::piped());
    } else {
        cmd.stdout(log.try_clone().map_err(|e| ran(e.to_string()))?);
    }
    #[cfg(unix)]
    std::os::unix::process::CommandExt::process_group(&mut cmd, 0);
    let started = std::time::Instant::now();
    let mut child = cmd
        .stderr(Stdio::piped())
        .spawn()
        .map_err(|e| ran(app_control(format!("Could not start {what}: {e}"))))?;
    let finished = Arc::new(AtomicBool::new(false));
    let watcher = {
        let (pid, finished) = (child.id(), finished.clone());
        std::thread::spawn(move || {
            while !finished.load(Ordering::Relaxed) {
                if CANCEL.load(Ordering::Relaxed) {
                    kill_tree(pid);
                    return;
                }
                std::thread::sleep(std::time::Duration::from_millis(100));
            }
        })
    };
    let stdout = on_stdout.map(|handle| (handle, child.stdout.take().expect("piped")));
    std::thread::scope(|scope| {
        let stdout_reader = stdout.map(|(handle, pipe)| scope.spawn(move || handle(pipe)));
        let mut tail = std::collections::VecDeque::new();
        let mut errors = culprit::Errors::default();
        let mut blocked = false;
        let stderr = BufReader::new(child.stderr.take().expect("piped"));
        let read_result = diagnostics::for_each_lossy_line(stderr, |text| {
            if let Some(kept) = log_text(&text) {
                let _ = writeln!(log, "{kept}");
                mirror(&kept);
            }
            line(&text);
            blocked |= rust_toolchain::blocked_by_app_control(&text);
            errors.line(&text);
            if tail.len() == 12 {
                tail.pop_front();
            }
            tail.push_back(text);
        });
        if let Some(reader) = stdout_reader {
            let _ = reader.join();
        }
        let status = child.wait();
        // Before the watcher's join, which can wait out its 100 ms poll.
        let took = started.elapsed();
        finished.store(true, Ordering::Relaxed);
        let _ = watcher.join();
        if CANCEL.load(Ordering::Relaxed) {
            let _ = writeln!(log, "Build cancelled.");
            return Err(ran(CANCELLED.into()));
        }
        let status = status.map_err(|e| ran(e.to_string()))?;
        if status.success() {
            read_result.map_err(|e| ran(e.to_string()))?;
            // Every command of a native build says how long it took, so the log accounts for
            // the whole build and not only the steps that time themselves. The command's stdout
            // went into this log and may not have ended its last line.
            let mut last = *b"\n";
            if let Ok(mut read) = fs::File::open(log_path()) {
                if read.seek(SeekFrom::End(-1)).is_ok() {
                    let _ = read.read_exact(&mut last);
                }
            }
            let _ = writeln!(
                log,
                "{}{}",
                if last[0] == b'\n' { "" } else { "\n" },
                trf(
                    "{step}: {ms} ms",
                    &[("step", what), ("ms", &took.as_millis().to_string())],
                )
            );
            return Ok(());
        }
        let tail: Vec<String> = tail.into();
        errors.finish();
        let error = diagnostics::with_file_times_hint(diagnostics::with_internals_hint(failure(
            what,
            &status.to_string(),
            &errors.kept,
            &tail,
        )));
        Err(Ran {
            error: match blocked {
                true => with_app_control(error),
                false => app_control(error),
            },
        })
    })
}

/// What a cancelled build fails with: the card shows no error for it.
pub const CANCELLED: &str = "Build cancelled";

/// Ends the build with [`CANCELLED`] when the player cancelled it: checked between stages and
/// before anything is installed or selected, so a cancel never ends as a finished build.
fn check_cancelled() -> Result<(), String> {
    if CANCEL.load(Ordering::Relaxed) {
        return Err(CANCELLED.into());
    }
    Ok(())
}

static CANCEL: AtomicBool = AtomicBool::new(false);

/// Clears an earlier build's Stop. A build's starter calls it before the build's Stop can be
/// pressed (the window, before it shows the card and spawns the worker), so a Stop pressed
/// before the worker runs still ends that build; [`build_then`] doesn't clear it.
pub fn arm_cancel() {
    CANCEL.store(false, Ordering::Relaxed);
}

/// Stops the build under way: its command is killed and the build ends with [`CANCELLED`].
pub fn cancel() {
    CANCEL.store(true, Ordering::Relaxed);
}

/// Ends `pid` and everything it started (cargo's rustc and build scripts).
fn kill_tree(pid: u32) {
    #[cfg(unix)]
    // SAFETY: a negative pid signals the process group `run` made for this command.
    unsafe {
        libc::kill(-(pid as i32), libc::SIGTERM);
    }
    #[cfg(windows)]
    let _ = Command::new("taskkill")
        .args(["/T", "/F", "/PID", &pid.to_string()])
        .status();
}

/// `error` led by what to do when Windows' Smart App Control refused one of the build's
/// programs (#5911): cargo's own lines only say a build script was "never executed".
fn app_control(error: String) -> String {
    match rust_toolchain::blocked_by_app_control(&error) {
        true => with_app_control(error),
        false => error,
    }
}

fn with_app_control(error: String) -> String {
    format!("{}\n\n{error}", rust_toolchain::smart_app_control())
}

/// [`run`]'s error: the `errors` lines not already among the last ones (`tail`), then those.
pub fn failure(what: &str, status: &str, errors: &[String], tail: &[String]) -> String {
    let end = diagnostic(&tail.join("\n")).unwrap_or_else(|| tail.join("\n"));
    let first: Vec<&str> = errors
        .iter()
        .filter(|e| !e.lines().all(|line| tail.iter().any(|t| t == line)))
        .map(String::as_str)
        .collect();
    let (shown, first) = if first.is_empty() {
        ("The end of its output", String::new())
    } else {
        (
            "Its first errors and the end of its output",
            format!("{}\n…\n", first.join("\n")),
        )
    };
    format!(
        "{what} failed ({status}). {shown}, the whole of it in {}:\n{first}{end}",
        log_path().display()
    )
}

/// The mod among `ids` whose own compile `error` reports ([`failure`] led by `prebuilt::compiling`),
/// when its code is at fault: not for a linker, a full disk or a process that was ended.
pub fn compile_failed_mod<'a>(error: &str, ids: &'a [String]) -> Option<&'a String> {
    if !culprit::code_only(error) {
        return None;
    }
    ids.iter().find(|id| {
        // The launcher's own line: the compiler never begins one with a mod's words.
        let own = format!("{} failed (", compiling_mod(id));
        error.lines().any(|line| line.starts_with(&own))
    })
}

/// The mod among `ids` whose build script, features or Cargo.toml sections stopped the build
/// `error` describes, and why: `error` holds that refusal word for word (the build log keeps it).
pub fn refused_mod<'a>(error: &str, ids: &'a [String]) -> Option<(&'a String, Refusal)> {
    ids.iter().find_map(|id| {
        Refusal::of_mod(id)
            // The whole line: one mod's id can end another's (`ore`, `fast-ore`).
            .find(|refusal| {
                let refusal = refusal.to_string();
                error.lines().any(|line| line.trim_end() == refusal)
            })
            .map(|refusal| (id, refusal))
    })
}

/// Extracts the mod id from a mixin manifest or mod file path (e.g. `.../mixins.incoming/<mod_id>/...`
/// or `.../mods.incoming/<mod_id>/...`).
fn mod_id_from_file(file: &str) -> Option<&str> {
    for prefix in ["mixins.incoming", "mods.incoming"] {
        if let Some(pos) = file.find(prefix) {
            let rest = &file[pos + prefix.len()..];
            let sub = rest.trim_start_matches(['/', '\\']);
            if let Some(end) = sub.find(['/', '\\']) {
                let id = &sub[..end];
                if !id.is_empty() {
                    return Some(id);
                }
            }
        }
    }
    None
}

/// A horizon-mixins diagnostic (`{"code", "message", "file"}`) in one line, led by the mod it
/// names (`mod_id`, its `injection_id`, or extracted from its `file` path for `E_MODULE_CONFLICT`),
/// so a player with several mods sees which one doesn't apply to the build's Horizon: their files'
/// paths are deep in the launcher's folder.
fn diagnostic(text: &str) -> Option<String> {
    let start = text.find('{')?;
    let value: serde_json::Value = serde_json::from_str(&text[start..]).ok()?;
    let mod_id = value["mod_id"]
        .as_str()
        .or_else(|| value["file"].as_str().and_then(mod_id_from_file));
    let culprit = match (mod_id, value["injection_id"].as_str()) {
        (Some(m), Some(i)) => format!("{m} ({i}): "),
        (Some(m), None) => format!("{m}: "),
        _ => String::new(),
    };
    let mut line = format!(
        "{culprit}{}: {}",
        value["code"].as_str()?,
        value["message"].as_str()?
    );
    if let Some(file) = value["file"].as_str() {
        line += &format!(" ({file})");
    }
    Some(line)
}

/// horizon-mixins at commit `rev`, built once with the launcher's cargo (`cargo install --locked`)
/// from the source the releases list pins; `progress` hears [`Step::Tool`] only when it is built.
fn tool(rust: &Toolchain, rev: &str, progress: &impl Fn(Step)) -> Result<PathBuf, String> {
    let dir = root().join("tools").join(&rev[..12]);
    let bin = dir
        .join("bin")
        .join(format!("horizon-mixins{}", std::env::consts::EXE_SUFFIX));
    let key = format!("horizon-mixins@{rev}");
    let pin = listed(|snapshot| Ok(pinned_object(snapshot, &key)?.sha256.clone()))?;
    if !bin.is_file() || !made_under(&dir, &pin) {
        progress(Step::Tool);
        let _ = fs::remove_file(dir.join(PIN));
        let partial = dir.join(".source");
        let top = unpack_object_until(
            &format!("horizon-mixins@{rev}"),
            &partial,
            256 << 20,
            &|| Ok(()),
        )?;
        let mut cmd = rust.command(&rust.cargo());
        rust_toolchain::low_priority(&mut cmd);
        rust.configure_cargo(&mut cmd);
        cmd.args(["install", "--locked", "--path"])
            .arg(top.join("crates/horizon-mixins-cli"))
            .arg("--root")
            .arg(&dir);
        let built = run(cmd, "Building horizon-mixins", |_| {});
        let _ = fs::remove_dir_all(&partial);
        built?;
        fs::write(dir.join(PIN), &pin).map_err(|e| e.to_string())?;
    }
    crate::storage::mark_used(&dir).map_err(cache_error)?;
    Ok(bin)
}

/// The current list's digest of the Horizon source at `revision`.
fn source_pin(revision: &str) -> Result<String, String> {
    listed(|snapshot| {
        Ok(pinned_object(snapshot, &format!("horizon@{revision}"))?
            .sha256
            .clone())
    })
}

/// The file in a cache folder naming the list's digest of what the folder was made from.
const PIN: &str = ".pin";

/// The pin recorded in a source folder unpacked from a developer install's own snapshot.
const DEVELOPER_PIN: &str = "developer-source";

/// Whether the cache folder `dir` was made from what the current list pins at `pin`: one made
/// before the lists, or under another pin, is made again, never reused.
fn made_under(dir: &Path, pin: &str) -> bool {
    fs::read_to_string(dir.join(PIN)).is_ok_and(|made| made == pin)
}

/// External mixins traverse ordinary module declarations, not generated OUT_DIR includes.
/// Prepare their input separately so neither the downloaded source nor a cached snapshot changes.
fn prepare_mixins_source(source: &Path, prepared: &Path) -> Result<(), String> {
    // sync removes old files, not their directories. A leftover area directory without its
    // marker would make module discovery refuse the next revision after an interrupted build.
    if prepared.exists() {
        fs::remove_dir_all(prepared).map_err(|e| format!("{}: {e}", prepared.display()))?;
    }
    let result = sync(source, prepared)
        .and_then(|()| horizon_platform::mod_build::api_gen::materialize_game_modules(prepared));
    if result.is_err() {
        let _ = fs::remove_dir_all(prepared);
    }
    result
}

/// `horizon-mixins apply`: the mods in `mods` applied to `source`, into `out`. It runs
/// `cargo metadata`, so it gets the launcher's toolchain like a build does: on a computer with no
/// Rust of its own, a plain command found no cargo (E_METADATA).
fn apply(rust: &Toolchain, tool: &Path, source: &Path, mods: &Path, out: &Path) -> Command {
    let mut cmd = rust.command(tool);
    cmd.arg("apply").arg("--workspace").arg(source);
    cmd.arg("--mods").arg(mods).arg("--out").arg(out);
    cmd
}

/// The launcher's cargo running `subcommand` on the workspace `dir`, at low priority, with only
/// the workspace's own Cargo configuration ([`compile`]).
fn cargo(rust: &Toolchain, dir: &Path, subcommand: &str) -> Command {
    let mut cmd = rust.command(&rust.cargo());
    rust_toolchain::low_priority(&mut cmd);
    rust.configure_cargo(&mut cmd);
    cmd.arg(subcommand);
    let config = dir.join(".cargo").join("config.toml");
    if config.is_file() {
        cmd.arg("--config").arg(config);
    }
    cmd.arg("--manifest-path").arg(dir.join("Cargo.toml"));
    cmd
}

fn read_lock(dir: &Path) -> Result<String, String> {
    let path = dir.join("Cargo.lock");
    fs::read_to_string(&path).map_err(|e| format!("{}: {e}", path.display()))
}

fn source(revision: &str) -> Result<PathBuf, String> {
    source_until(revision, &|| Ok(()))
}

/// [`source`] that asks `stop` before the download and for each file unpacked (a build passes
/// [`check_cancelled`]; internals sync, outside a build, never stops).
fn source_until(revision: &str, stop: &dyn Fn() -> Result<(), String>) -> Result<PathBuf, String> {
    let dir = root().join("source").join(revision);
    // A developer install's commit is in no releases list: its own snapshot is the source.
    if let Some(snapshot) = crate::developer_install::source_snapshot(revision) {
        if !made_under(&dir, DEVELOPER_PIN) {
            let partial = root().join("source").join(format!(".{revision}.partial"));
            let _ = fs::remove_dir_all(&partial);
            let made = (|| {
                fs::create_dir_all(&partial).map_err(|e| e.to_string())?;
                let file = fs::File::open(&snapshot)
                    .map_err(|e| format!("{}: {e}", snapshot.display()))?;
                unpack_source(file, &partial, stop)?;
                fs::write(partial.join(PIN), DEVELOPER_PIN).map_err(|e| e.to_string())?;
                let _ = fs::remove_dir_all(&dir);
                fs::rename(&partial, &dir).map_err(|e| e.to_string())
            })();
            if made.is_err() {
                let _ = fs::remove_dir_all(&partial);
            }
            made?;
        }
        crate::storage::mark_used(&dir).map_err(cache_error)?;
        return Ok(dir);
    }
    let key = format!("horizon@{revision}");
    let pin = source_pin(revision)?;
    if made_under(&dir, &pin) {
        crate::storage::mark_used(&dir).map_err(cache_error)?;
        return Ok(dir);
    }
    let partial = root().join("source").join(format!(".{revision}.partial"));
    let top = unpack_object_until(&key, &partial, u64::MAX, stop)?;
    fs::write(top.join(PIN), &pin).map_err(|e| e.to_string())?;
    let _ = fs::remove_dir_all(&dir);
    fs::rename(&top, &dir).map_err(|e| e.to_string())?;
    let _ = fs::remove_dir_all(&partial);
    crate::storage::mark_used(&dir).map_err(cache_error)?;
    Ok(dir)
}

/// GitHub's archive (`.tar.gz`) at `url`, unpacked into the fresh folder `partial`: the archive's
/// one top folder, which is returned. Links are left out; at most `limit` bytes are unpacked.
/// Unpacks the tar `reader` into `partial`, asking `stop` before each entry: its error ends the
/// unpack word for word.
fn unpack_source(
    reader: impl std::io::Read,
    partial: &Path,
    stop: &dyn Fn() -> Result<(), String>,
) -> Result<(), String> {
    let mut archive = tar::Archive::new(reader);
    for entry in archive.entries().map_err(|e| e.to_string())? {
        stop()?;
        let mut entry =
            entry.map_err(|e| trf("Source interrupted: {error}", &[("error", &e.to_string())]))?;
        let kind = entry.header().entry_type();
        // Match downloaded sources: horizon-mixins refuses links, which the build does not need.
        if !(kind.is_file() || kind.is_dir()) {
            continue;
        }
        if !entry.unpack_in(partial).map_err(|e| {
            trf(
                "Could not unpack the source: {error}",
                &[("error", &e.to_string())],
            )
        })? {
            return Err(tr("The source archive contains a path outside its folder.").into());
        }
    }
    Ok(())
}

pub(crate) fn unpack_archive(url: &str, partial: &Path, limit: u64) -> Result<PathBuf, String> {
    unpack_archive_until(url, partial, limit, &|| Ok(()))
}

/// [`unpack_archive`] that asks `stop` before the download and for each file unpacked: its
/// error ends it word for word, and `partial` is removed with what was unpacked so far.
pub(super) fn unpack_archive_until(
    url: &str,
    partial: &Path,
    limit: u64,
    stop: &dyn Fn() -> Result<(), String>,
) -> Result<PathBuf, String> {
    stop()?;
    let _ = fs::remove_dir_all(partial);
    fs::create_dir_all(partial).map_err(|e| e.to_string())?;
    let unpacked = backend::get(url).and_then(|response| {
        let reader = flate2::read::GzDecoder::new(response.into_reader()).take(limit);
        unpack_source(reader, partial, stop)
    });
    if let Err(error) = unpacked {
        let _ = fs::remove_dir_all(partial);
        // A request that failed while Stop was pending ends as the stop, not as its error.
        stop()?;
        return Err(error);
    }
    // The archive's one top folder (<repo>-<commit>/) is the source's root.
    fs::read_dir(partial)
        .map_err(|e| e.to_string())?
        .flatten()
        .map(|e| e.path())
        .find(|p| p.is_dir())
        .ok_or_else(|| "The source archive is empty.".into())
}

/// The source `key` the releases list pins, downloaded whole from its bases and checked, then
/// unpacked as [`unpack_archive_until`] does.
pub(super) fn unpack_object_until(
    key: &str,
    partial: &Path,
    limit: u64,
    stop: &dyn Fn() -> Result<(), String>,
) -> Result<PathBuf, String> {
    stop()?;
    let lists = lists();
    let snapshot = lists.as_ref().as_ref().map_err(String::clone)?;
    let object = pinned_object(snapshot, key)?;
    let _ = fs::remove_dir_all(partial);
    fs::create_dir_all(partial).map_err(|e| e.to_string())?;
    // Downloaded whole and checked before anything is unpacked.
    let archive = partial.with_extension("tar.gz");
    let unpacked = crate::dist::download(
        &snapshot.releases()?.bases,
        "objects",
        (&object.sha256, &object.sha256, Some(object.size)),
        &archive,
        &|_| {},
        stop,
    )
    .and_then(|()| fs::File::open(&archive).map_err(|e| e.to_string()))
    .and_then(|file| {
        let reader = flate2::read::GzDecoder::new(file).take(limit);
        unpack_source(reader, partial, stop)
    });
    let _ = fs::remove_file(&archive);
    if let Err(error) = unpacked {
        let _ = fs::remove_dir_all(partial);
        // A request that failed while Stop was pending ends as the stop, not as its error.
        stop()?;
        return Err(error);
    }
    // The archive's one top folder (<repo>-<commit>/) is the source's root.
    fs::read_dir(partial)
        .map_err(|e| e.to_string())?
        .flatten()
        .map(|e| e.path())
        .find(|p| p.is_dir())
        .ok_or_else(|| "The source archive is empty.".into())
}

/// Makes `to` hold `from`'s files, writing only those that changed, so Cargo, which goes by file
/// times, recompiles only what the mods changed. A file written gets the current time, not
/// `from`'s: a copy keeps the original's time on Windows and macOS, and an unpacked source has
/// its commit's, which can be older than the last build. Cargo would take that file for one it
/// already compiled and link the older crate (#10421).
fn sync(from: &Path, to: &Path) -> Result<(), String> {
    let new = files(from)?;
    let old = if to.is_dir() { files(to)? } else { Vec::new() };
    for (name, path) in &new {
        let target = to.join(name);
        if fs::read(&target).ok() != fs::read(path).ok() {
            fs::create_dir_all(target.parent().unwrap_or(to)).map_err(|e| e.to_string())?;
            fs::copy(path, &target)
                .and_then(|_| fs::File::options().write(true).open(&target))
                .and_then(|file| file.set_modified(std::time::SystemTime::now()))
                .map_err(|e| format!("{}: {e}", target.display()))?;
        }
    }
    for (name, path) in old {
        if new.binary_search_by(|(n, _)| n.cmp(&name)).is_err() {
            let _ = fs::remove_file(path);
        }
    }
    Ok(())
}

/// Copy a bundle without its API package's Cargo build output.
fn copy_bundle(bundle: &Bundle, to: &Path) -> Result<(), String> {
    package::copy(bundle, to)
}

/// Stage supporting modules for horizon-mixins, before applying mixins.
fn stage_mixins(mods: &[Bundle], to: &Path) -> Result<Vec<Bundle>, String> {
    if to.exists() {
        fs::remove_dir_all(to).map_err(|e| e.to_string())?;
    }
    fs::create_dir_all(to).map_err(|e| e.to_string())?;
    let mut staged = Vec::new();
    for bundle in mods.iter().filter(|bundle| bundle.needs_mixins()) {
        let dir = to.join(&bundle.manifest.id);
        package::copy_tool_input(bundle, &dir)?;
        let copied = Bundle {
            dir,
            ..bundle.clone()
        };
        package::tool_manifest(&copied)?;
        staged.push(copied);
    }
    Ok(staged)
}

/// What a build of `folder`'s mods came out as: the version it installed and what it did.
#[derive(Clone, Debug)]
struct Built {
    version: String,
    /// Which case the build was, said before anything ran.
    plan: Plan,
    /// The profile it compiled with.
    profile: Profile,
    /// How long the whole build took.
    secs: u64,
    /// The mods turned on that it was built without.
    left_out: Vec<LeftOut>,
}

/// Why a native build or internals check stopped.
#[derive(Debug)]
pub enum Failed {
    /// No native-code permission has been recorded for this install.
    NoConsent,
    /// These native mods (by id) were never consented to as they now stand: a new mod, or
    /// one whose files changed since the consent. The window asks about them by name; the
    /// command line's `--trust-native-code` consents to them for the build.
    Unconsented(Vec<String>),
    /// These mods stopped it (`error` says how), while `compiling` or before: it can run again
    /// without them.
    Mods {
        left: Vec<LeftOut>,
        error: String,
        compiling: bool,
        /// `error` is the grouped refusal naming every mod in `left`:
        /// retry diagnostics must not prepend per-mod labels to it.
        grouped: bool,
    },
    /// Every mod was left out.
    Nothing,
    /// Mods this build can't use were saved into worlds: the player chooses (stay, or back the
    /// worlds up and build without them).
    Worlds(Box<AtStake>),
    /// The base version (named) is installed but not prepared. The command line says how to
    /// prepare it; the window prepares it (`prepare_first`).
    NotPrepared(String),
    Other(String),
}

impl From<Stopped> for Failed {
    fn from(stopped: Stopped) -> Self {
        Self::Other(stopped.into())
    }
}

impl From<String> for Failed {
    fn from(error: String) -> Self {
        Self::Other(error)
    }
}

impl std::fmt::Display for Failed {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Mods { error, .. } | Self::Other(error) => f.write_str(error),
            Self::Worlds(stake) => f.write_str(&stake.text),
            Self::NotPrepared(tag) => f.write_str(&backend::prepare_hint(tag)),
            Self::Nothing => f.write_str(tr("There are no mods to build: the folder has none, or every mod was left out.")),
            Self::NoConsent => f.write_str(tr("Native mods run inside your game with your rights; mixins compile code into the game. Allow native mods in Settings, Storage, or pass --trust-native-code.")),
            Self::Unconsented(mods) => write!(f, "{}", trf("You haven't allowed these native mods yet: {mods}. Native mods run inside your game with your rights. Allow them by building from the launcher window, or pass --trust-native-code.", &[("mods", &mods.join(", "))])),
        }
    }
}
impl std::error::Error for Failed {}

/// Who started a build: what its failures say, in its log and to its caller.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Caller {
    Window,
    CommandLine,
}

/// Diagnostic output choices for a native mod build.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Diagnostics {
    /// Pass `--timings` to Cargo on registry builds and report the retained timing HTML path.
    pub timings: bool,
    /// Mirror filtered compiler and Cargo diagnostics live to stderr.
    pub verbose: bool,
}

/// Options for a standalone dedicated-server export ([`build_server`]).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct ServerExport {
    pub allow_jar_downloads: bool,
    pub diagnostics: Diagnostics,
}

/// What the player asked of a [`build`]: who asked, whether the worlds saved with mods it
/// switches off are backed up first, and any extra build diagnostics.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Asked {
    pub caller: Caller,
    pub back_up: BackUp,
    pub diagnostics: Diagnostics,
}

impl Failed {
    /// What this failure says to `caller`: the window prepares an unprepared base itself, so
    /// it never shows the command line's hint (#18659).
    pub fn said(&self, caller: Caller) -> String {
        match (self, caller) {
            (Self::NotPrepared(tag), Caller::Window) => trf(
                "{version} is not prepared yet. Build again to prepare it first.",
                &[("version", tag)],
            ),
            _ => self.to_string(),
        }
    }
}
impl From<Failed> for String {
    fn from(failed: Failed) -> Self {
        failed.to_string()
    }
}

/// Refuse before staging, fetching a prebuilt game or downloading a compiler.
pub fn require_consent() -> Result<(), Failed> {
    if backend::Settings::load().native_mods_allowed_at.is_some() {
        Ok(())
    } else {
        Err(Failed::NoConsent)
    }
}

thread_local! {
    /// This process's command line passed `--trust-native-code`: an explicit, per-invocation
    /// consent to the native mods this build is given, recorded for them as it goes. The
    /// window never sets it, so a window build always asks per mod first.
    static CLI_TRUSTED: std::cell::Cell<bool> = const { std::cell::Cell::new(false) };
}

/// Record that this process's command line explicitly trusted native code
/// (`--trust-native-code`): the next builds on this thread consent to the native mods they
/// are given, by id and file digest, instead of refusing the unconsented ones.
pub fn trust_native_code() {
    CLI_TRUSTED.with(|trusted| trusted.set(true));
}

/// The per-mod consent check a build of already-installed native mods (or a server export)
/// runs on its native bundles (`id`, file digest): a mod never consented to as it now
/// stands stops it by name, unless this process's command line trusted native code, which
/// records consent to exactly these mods instead. The one-time migration from the global
/// permission runs first, so mods turned on before it stay grandfathered.
fn check_mod_consents(mods: &[(String, Option<String>)]) -> Result<(), Failed> {
    if mods.is_empty() {
        return Ok(());
    }
    let mut settings = backend::Settings::load();
    // The migration must be durable before this build relies on it: a failed save would
    // leave the disk saying it never ran, and the next run would grandfather mods turned
    // on since. Refuse the build instead.
    if crate::native_status::migrate_native_consents(&mut settings) {
        settings.save().map_err(Failed::Other)?;
    }
    let consented: Vec<(String, String)> = mods
        .iter()
        .filter_map(|(id, digest)| digest.clone().map(|digest| (id.clone(), digest)))
        .collect();
    let mut unconsented: Vec<String> = settings.unconsented_native_mods(&consented);
    // A mod whose files can't be read has no digest to bind a consent to, trusted or not.
    let unreadable: Vec<String> = mods
        .iter()
        .filter(|(_, digest)| digest.is_none())
        .map(|(id, _)| id.clone())
        .collect();
    if unconsented.is_empty() && unreadable.is_empty() {
        return Ok(());
    }
    if unreadable.is_empty() && CLI_TRUSTED.with(std::cell::Cell::get) {
        return settings
            .record_native_mod_consents(&consented)
            .map_err(Failed::Other);
    }
    unconsented.extend(unreadable);
    Err(Failed::Unconsented(unconsented))
}

/// Isolation and jar-download choices for an explicit build.
#[derive(Default)]
struct BuildOptions<'a> {
    allow_jar_downloads: bool,
    /// Bind consent to each native mod built: refuse (by name) a mod never consented to as
    /// it now stands. Only builds of mods already installed in an instance, and server
    /// exports, set it; an explicit folder build is the command line's own choice of folder,
    /// under the global permission its caller already required.
    check_consent: bool,
    /// An explicitly selected source folder is independent of the instance's mod list.
    external_source: bool,
    skip: &'a [LeftOut],
    registry_consent: Option<&'a dyn Fn(&RegistryInventory) -> bool>,
    /// The game folder whose worlds a mod switched off for this build must not be lost from:
    /// the instance's ([`guard_worlds`]).
    worlds: Option<&'a Path>,
    /// The worlds the player chose to back up, to build without the mods saved in them.
    back_up: BackUp,
    diagnostics: Diagnostics,
}

/// What the player agreed to about the worlds saved with mods a build switches off.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub enum BackUp {
    /// Nothing yet: the build stops and names them.
    #[default]
    Ask,
    /// To back up these worlds and build without these mods, as they were shown: any other mod
    /// or world is asked about.
    Shown(Vec<(PathBuf, Vec<String>)>),
    /// To back up whichever it is: the command line's `--back-up-worlds`.
    All,
    /// This, but the backups are made with the switch to the build ([`build_then`]).
    Later(Box<BackUp>),
}

impl BackUp {
    /// The answer to a question about `at_stake`: worlds, each with the mods saved in it.
    pub(crate) fn shown(at_stake: &[(&crate::worlds::World, Vec<String>)]) -> Self {
        let pairs = at_stake.iter();
        Self::Shown(
            pairs
                .map(|(w, mods)| (w.path.clone(), mods.clone()))
                .collect(),
        )
    }

    /// Both this and `more`.
    fn and(&self, more: Self) -> Self {
        match (self, more) {
            (Self::Later(this), more) => this.and(more),
            (Self::Ask, more) => more,
            (Self::Shown(old), Self::Shown(new)) => Self::Shown([old.clone(), new].concat()),
            (old, Self::Ask) => old.clone(),
            _ => Self::All,
        }
    }

    fn covers(&self, world: &Path, mods: &[String]) -> bool {
        match self {
            Self::Ask => false,
            Self::Shown(shown) => mods.iter().all(|id| {
                let mut shown = shown.iter();
                shown.any(|(path, mods)| path == world && mods.contains(id))
            }),
            Self::All => true,
            Self::Later(this) => this.covers(world, mods),
        }
    }

    /// Whether the player agreed to back up `world`.
    pub(crate) fn names(&self, world: &Path) -> bool {
        matches!(self, Self::Shown(shown) if shown.iter().any(|(path, _)| path == world))
    }
}

/// Mods saved into worlds that a build would switch off ([`Failed::Worlds`]): what the player
/// reads, and what the choice is between.
#[derive(Clone, Debug, PartialEq)]
pub struct AtStake {
    /// The mods and the worlds saved with them, and that opening the worlds without them
    /// removes their content for good.
    pub text: String,
    /// The worlds' names.
    pub worlds: Vec<String>,
    /// Every mod the stop is about.
    pub mods: Vec<String>,
    /// The mods among them that looked compatible and didn't build.
    pub unbuilt: Vec<String>,
    /// What agreeing covers: these mods in these worlds, and what was agreed to before.
    pub agreed: BackUp,
    /// Where backups go.
    pub backups: PathBuf,
    /// The build the instance plays now, as people read it: "Stay on" it is the default.
    pub stay: String,
    /// The release or Nightly the stopped build was on: the other choice builds on it again.
    pub base: String,
}

/// Each project's fit to `sdk`'s build, by mod id, in `projects`' order; the surface and build
/// data are read only when a mod made for another build asks.
fn judge_all(
    projects: &[api::Project<'_>],
    sdk: &sdk_cache::Sdk,
    base: &sdk_cache::Base,
) -> Result<Vec<(String, fit::Verdict)>, sdk_cache::Refusal> {
    let mut surface: Option<std::rc::Rc<mod_surface::Surface>> = None;
    let mut game_fingerprints: Option<std::rc::Rc<std::collections::BTreeMap<String, String>>> =
        None;
    let mut verdicts = Vec::new();
    for project in projects {
        let verdict = fit::judge_with_game_loader(
            project,
            sdk.commit(),
            &sdk.index.build.game,
            &mut || {
                if surface.is_none() {
                    surface = Some(std::rc::Rc::new(sdk_cache::surface(sdk, base)?));
                }
                Ok(surface.clone().expect("read above"))
            },
            &mut || {
                if game_fingerprints.is_none() {
                    game_fingerprints =
                        Some(std::rc::Rc::new(sdk_cache::game_fingerprints(sdk, base)?));
                }
                Ok(game_fingerprints.clone().expect("read above"))
            },
        )?;
        verdicts.push((project.bundle.manifest.id.clone(), verdict));
    }
    Ok(verdicts)
}

/// [`refused`], unless the player stopped the build while the request ran: then [`CANCELLED`],
/// so the card shows no error for it.
fn refused_unless_stopped(refusal: sdk_cache::Refusal) -> String {
    match check_cancelled() {
        Err(stopped) => stopped,
        Ok(()) => refused(refusal),
    }
}

/// A build's refusal of the mod tools, as the player reads it. A refused signature is short on
/// screen, so its reason goes to the build log, where a report can quote it.
fn refused(refusal: sdk_cache::Refusal) -> String {
    if let sdk_cache::Refusal::Unsigned { build, why } = &refusal {
        let _ = append_log(&trf(
            "The mod tools for {build} were refused: {why}",
            &[("build", build), ("why", why)],
        ));
    }
    refusal.to_string()
}

/// Never switch a mod off silently in a game folder with worlds (SDK design §10.1, "Worlds"):
/// when a world in `home` was saved with a mod of `left`, the build stops with
/// [`Failed::Worlds`] naming them, unless `back_up` covers them; then each of those worlds
/// is backed up first, and a backup that fails stops the build with nothing switched off.
fn guard_worlds(
    home: &Path,
    left: &[LeftOut],
    verdicts: &[(String, fit::Verdict)],
    build: &str,
    back_up: &BackUp,
    progress: &impl Fn(Step),
) -> Result<(), Failed> {
    let ids: Vec<String> = left.iter().map(|l| l.id.clone()).collect();
    let all = crate::worlds::list(home);
    let at_stake = crate::worlds::saved_with(&all, &ids);
    if at_stake.is_empty() {
        return Ok(());
    }
    if !at_stake
        .iter()
        .all(|(world, mods)| back_up.covers(&world.path, mods))
    {
        // One paragraph per world holding several plainly-unfit mods, instead
        // of repeating the warning once per mod (#24312). Mods of mixed kinds
        // (made for a newer build, or failed to build) keep their per-mod
        // paragraphs, which say why each was left out.
        let plain =
            |l: &LeftOut| !matches!(l.why, isolate::Why::Newer(_) | isolate::Why::DidNotBuild(_));
        let grouped: Vec<_> = at_stake
            .iter()
            .filter_map(|(world, saved)| {
                let mods: Vec<String> = left
                    .iter()
                    .filter(|l| plain(l) && saved.contains(&l.id))
                    .map(|l| l.id.clone())
                    .collect();
                (mods.len() > 1).then_some((world, mods))
            })
            .collect();
        // A mod in a grouped world is still warned about for its other
        // worlds: suppression is per world (keyed by path so two folders
        // sharing a LevelName don't collide) and only for plain mods
        // (Newer/DidNotBuild mods aren't in the grouped paragraph).
        let mut paragraphs: Vec<String> = grouped
            .iter()
            .map(|(world, mods)| fit::worlds_at_stake_grouped(mods, build, &world.name))
            .collect();
        paragraphs.extend(left.iter().filter_map(|l| {
            let worlds: Vec<String> = at_stake
                .iter()
                .filter(|(world, mods)| {
                    mods.contains(&l.id)
                        && (!plain(l) || !grouped.iter().any(|(other, _)| other.path == world.path))
                })
                .map(|(world, _)| world.name.clone())
                .collect();
            (!worlds.is_empty()).then(|| match l.why {
                isolate::Why::DidNotBuild(_) => fit::worlds_at_stake_unbuilt(&l.id, build, &worlds),
                isolate::Why::Newer(_) => {
                    let pinned = verdicts
                        .iter()
                        .find(|(id, _)| id == &l.id)
                        .and_then(|(_, verdict)| verdict.newer_build());
                    match pinned {
                        Some(made_for) => {
                            fit::worlds_at_stake_newer(&l.id, build, &worlds, made_for)
                        }
                        None => fit::worlds_at_stake(&l.id, build, &worlds),
                    }
                }
                _ => fit::worlds_at_stake(&l.id, build, &worlds),
            })
        }));
        let text = paragraphs.join("\n\n");
        return Err(Failed::Worlds(Box::new(AtStake {
            text,
            worlds: at_stake
                .iter()
                .map(|(world, _)| world.name.clone())
                .collect(),
            mods: left
                .iter()
                .filter(|l| at_stake.iter().any(|(_, mods)| mods.contains(&l.id)))
                .map(|l| l.id.clone())
                .collect(),
            unbuilt: left
                .iter()
                .filter(|l| matches!(l.why, isolate::Why::DidNotBuild(_)))
                .filter(|l| at_stake.iter().any(|(_, mods)| mods.contains(&l.id)))
                .map(|l| l.id.clone())
                .collect(),
            agreed: back_up.and(BackUp::shown(&at_stake)),
            backups: home.join("backups"),
            stay: String::new(),
            base: String::new(),
        })));
    }
    if matches!(back_up, BackUp::Later(_)) {
        return Ok(());
    }
    for (world, _) in &at_stake {
        let made = crate::worlds::backup(home, world).map_err(|error| {
            Failed::Other(trf(
                "Backing up {world} failed, so nothing was switched off or updated: {error}",
                &[("world", &world.name), ("error", &error)],
            ))
        })?;
        let said = trf(
            "Backed up {world} to {path}",
            &[
                ("world", &world.name),
                ("path", &made.display().to_string()),
            ],
        );
        append_log(&said)?;
        progress(Step::BackedUp(said));
    }
    Ok(())
}

/// [`guard_worlds`] for a build kept from earlier, perhaps from another instance: what it left out
/// (`kept`) is switched off here too, so the worlds of this instance are asked about unless this
/// build already did, for the mods in `asked`.
fn guard_reused(
    home: &Path,
    kept: &[LeftOut],
    asked: &[LeftOut],
    build: &str,
    back_up: &BackUp,
    progress: &impl Fn(Step),
) -> Result<(), Failed> {
    let new: Vec<LeftOut> = kept
        .iter()
        .filter(|left| !asked.iter().any(|a| a.id == left.id))
        .cloned()
        .collect();
    guard_worlds(home, &new, &[], build, back_up, progress)
}

/// The pipeline both targets build with ([`build`], [`build_server`]): `folder`'s mods on the
/// Horizon revision they pin (else `base`'s, the installed version whose game files the build
/// reuses: a native build's own revision when it is one, [`base_for`]), compiled as `target`
/// (the game, or the headless engine) and installed as its own version,
/// `native-<revision>-<key>` (the key hashes the revision, the mods' files, the tool's commit,
/// the profile and the target). A build already made is used again. A mod pinned to another
/// Horizon revision is refused: the error starts with [`MISMATCH`] and names the mismatched pins.
/// Building never changes a mod's Horizon pin to match the installed game. Isolation leaves out
/// only a mod blamed by mixin or compiler diagnostics and its required dependents; servers refuse
/// failures without leaving anything out.
/// Nothing of the player's outside the launcher's data is touched: no instance is edited and
/// no version selected here.
fn pipeline(
    lease: &crate::native_cache::Cache,
    base: &str,
    folder: &Path,
    profile: Profile,
    target: Target,
    options: BuildOptions<'_>,
    progress: &impl Fn(Step),
) -> Result<Built, Failed> {
    let started = std::time::Instant::now();
    let _lists = Operation::start();
    let built_on = checked_about(base)?;
    backend::ready(base).map_err(|not| match not {
        backend::NotReady::Unprepared(tag) => Failed::NotPrepared(tag),
        not => Failed::Other(not.into()),
    })?;
    let platform = platform_for_game(base)?;
    fs::create_dir_all(root()).map_err(|e| e.to_string())?;
    timed("native.base", started)?;
    let scanning = std::time::Instant::now();
    // An installed build already unpacked a private snapshot under this lease. An explicit
    // folder (and every server export) still needs an isolated copy before it can be judged.
    let incoming = root().join("mods.incoming");
    let staged = target == Target::Client && options.check_consent && folder == incoming;
    if !staged {
        clear_incoming(&incoming)?;
    }
    let mut digests = std::collections::HashMap::new();
    let copy_to = (!staged).then_some(incoming.as_path());
    let requested = scan_with(folder, |dir| package::snapshot(dir, copy_to, &mut digests))?;
    if requested.is_empty() {
        return Err(Failed::Nothing);
    }
    timed("native.snapshot", scanning)?;
    // A native build starts from the release or Nightly it was made from, on its own revision.
    let origin = built_on.as_ref().map_or(base, |a| a.base.as_str());
    let consenting = std::time::Instant::now();
    // Consent binds to each native mod as it now stands, checked on the copy the build uses
    // before anything is compiled from it (a mod changed since the window asked is asked
    // about again, by name; a mod changed between the scan and the copy consents to the
    // bytes copied, never to bytes the check never saw).
    if options.check_consent {
        let mods: Vec<_> = requested
            .iter()
            .filter(|bundle| bundle.manifest.native.is_some())
            .map(|bundle| {
                let id = &bundle.manifest.id;
                (id.clone(), Some(digests[id].clone()))
            })
            .collect();
        check_mod_consents(&mods)?;
    }
    timed("native.consent", consenting)?;
    let resolving = std::time::Instant::now();
    // The cache identifies every requested input, including a mod left out after a failure:
    // replacing its files must retry it rather than reuse a build that excluded the old copy.
    let mods: Vec<Bundle> = requested
        .iter()
        .filter(|b| b.manifest.native.is_some())
        .cloned()
        .collect();
    let side = match target {
        Target::Client => horizon_platform::mod_package::manifest::Side::Client,
        Target::Server => horizon_platform::mod_package::manifest::Side::Server,
    };
    let instance = folder.parent().unwrap_or_else(|| Path::new("."));
    let settings = horizon_platform::mod_package::mod_list::ModList::load(instance);
    let content: Vec<_> = horizon_platform::mod_package::selection::content_packages(
        instance,
        &settings.enabled,
        &[],
    )
    .collect();
    // The wasm mods a native mod may depend on are beside its folder or the instance's: a build of
    // installed mods stages them outside it, so its game folder is `worlds`, not the staging
    // folder's parent.
    let mut wasm_mods = content.clone();
    if let Some(home) = options.worlds.filter(|home| *home != instance) {
        let enabled = horizon_platform::mod_package::mod_list::ModList::load(home).enabled;
        wasm_mods.extend(
            horizon_platform::mod_package::selection::content_packages(home, &enabled, &[]).filter(
                |m| {
                    let id = &m.package.manifest.id;
                    !content.iter().any(|c| c.package.manifest.id == *id)
                },
            ),
        );
    }
    let declared: Vec<Vec<dependencies::Dependency>> = mods
        .iter()
        .map(|bundle| {
            let mut declared = dependencies::from_manifest(&bundle.manifest.dependencies, side);
            declared.retain(|dependency| !across_targets(&dependency.id, &requested, &wasm_mods));
            declared
        })
        .collect();
    let pairs: Vec<(&Bundle, &[dependencies::Dependency])> = mods
        .iter()
        .zip(&declared)
        .map(|(b, d)| (b, d.as_slice()))
        .collect();
    let left_out = isolate::with_dependents(options.skip, &pairs);
    let (mods, declared): (Vec<Bundle>, Vec<Vec<dependencies::Dependency>>) = mods
        .into_iter()
        .zip(declared)
        .filter(|(b, _)| !left_out.iter().any(|l| l.id == b.manifest.id))
        .unzip();
    // A retry that left every native mod out (the player chose to build
    // without what doesn't fit) still builds the stock game, recording
    // them as left out; only a build that never had native mods to begin
    // with has nothing to do (#24310).
    if mods.is_empty()
        && options.skip.is_empty()
        && requested.iter().all(|b| b.manifest.wasm.is_none())
    {
        return Err(Failed::Nothing);
    }
    let inputs: Vec<_> = mods
        .iter()
        .zip(&declared)
        .map(|(bundle, deps)| dependencies::Mod {
            id: &bundle.manifest.id,
            version: &bundle.manifest.version,
            has_api: true,
            code: true,
            dependencies: deps,
        })
        .collect();
    // Native sources live beside the instance's horizon-mods directory. Read
    // its policy before compiling, but never use dispatch overrides to stage
    // an incomplete or reversed Cargo library graph.
    let overrides = dependencies::Overrides::read(
        &instance.join(horizon_platform::mod_package::mod_list::DIR),
    )?;
    let requested_ids: std::collections::HashSet<_> = requested
        .iter()
        .map(|bundle| bundle.manifest.id.as_str())
        .collect();
    let applicable: Vec<_> = requested
        .iter()
        .filter(|bundle| !left_out.iter().any(|left| left.id == bundle.manifest.id))
        .map(|bundle| &bundle.manifest)
        .chain(
            content
                .iter()
                .filter(|source| {
                    let manifest = &source.package.manifest;
                    let code = manifest.native.is_some() || manifest.wasm.is_some();
                    !code || !requested_ids.contains(manifest.id.as_str())
                })
                .map(|source| &source.package.manifest),
        )
        .chain(
            // The instance's wasm mods, when it isn't the staging folder's parent: a native
            // mod's wasm dependency is checked against them.
            wasm_mods
                .iter()
                .map(|source| &source.package.manifest)
                .filter(|manifest| {
                    manifest.wasm.is_some()
                        && !requested_ids.contains(manifest.id.as_str())
                        && !content.iter().any(|c| c.package.manifest.id == manifest.id)
                }),
        )
        .collect();
    dependencies::resolve_manifests(&applicable, side, &overrides)
        .map_err(|error| error.to_string())?;
    let resolution = dependencies::resolve_links(&inputs)
        .map_err(|error| format!("code link requirements refused: {error}"))?;
    // The build goes on without the mods `left`, which stopped it with `error`: nothing after this
    // says so.
    let leave_out = |left: Vec<LeftOut>, error: &str, compiling, build: &str| -> Failed {
        let ids: Vec<&str> = left.iter().map(|l| l.id.as_str()).collect();
        let _ = append_log(&format!("[{}] stopped the build: {error}", ids.join(", ")));
        if let Some(home) = options.worlds {
            let pairs: Vec<(&Bundle, &[dependencies::Dependency])> = mods
                .iter()
                .zip(&declared)
                .map(|(b, d)| (b, d.as_slice()))
                .collect();
            let going = isolate::with_dependents(&left, &pairs);
            let guarded = guard_worlds(home, &going, &[], build, &options.back_up, progress);
            if let Err(stop) = guarded {
                return stop;
            }
        }
        let labels: Vec<String> = left.iter().map(LeftOut::label).collect();
        Failed::Mods {
            error: format!("{}\n\n{error}", labels.join("\n")),
            compiling,
            left,
            grouped: false,
        }
    };
    let mut projects = Vec::with_capacity(mods.len());
    for bundle in &mods {
        match api::Project::read(bundle) {
            Ok(project) => projects.push(project),
            Err(error) if target == Target::Server => return Err(error.to_string().into()),
            Err(error) => {
                let error = error.to_string();
                let build = sdk_cache::shown(&build_revision(base, built_on.as_ref())?, None);
                let why = isolate::Why::DidNotBuild(Some(error.clone()));
                let left = vec![LeftOut::new(bundle, why)];
                return Err(leave_out(left, &error, false, &build));
            }
        }
    }
    for &index in &resolution.order {
        let bundle = &mods[index];
        if !bundle.manifest.internals.is_empty() {
            let paths = bundle
                .manifest
                .internals
                .iter()
                .map(|internal| internal.path.as_str())
                .collect::<Vec<_>>()
                .join(", ");
            append_log(&trf(
                "{mod} uses {count} game internals: {paths}",
                &[
                    ("mod", &bundle.manifest.id),
                    ("count", &bundle.manifest.internals.len().to_string()),
                    ("paths", &paths),
                ],
            ))?;
        }
    }
    timed("native.dependencies", resolving)?;
    let checking = std::time::Instant::now();
    let revision = build_revision(base, built_on.as_ref())?;
    let developer = crate::developer_install::is_developer(origin);
    let sdk_base = sdk_cache::reader();
    // A developer install's checkout has no published surface to test against: its mods are
    // made for it exactly. Any other build tests each mod made for another build (SDK design §10).
    let sdk = if developer {
        if let Some(list) = mismatch(&mods, &revision) {
            return Err(mismatch_error(&list).into());
        }
        None
    } else {
        check_cancelled()?;
        Some(sdk_cache::index(&sdk_base, &revision).map_err(refused_unless_stopped)?)
    };
    timed("native.sdk", checking)?;
    let judging = std::time::Instant::now();
    let mut fitted: Vec<String> = Vec::new();
    let mut untested: Vec<String> = Vec::new();
    if let Some(sdk) = &sdk {
        progress(Step::Checking(projects.len()));
        let verdicts = judge_all(&projects, sdk, &sdk_base).map_err(|r| r.to_string())?;
        let mut unusable = Vec::new();
        for (id, verdict) in verdicts {
            match verdict {
                fit::Verdict::MadeFor => {}
                fit::Verdict::Fits { .. } => fitted.push(id),
                fit::Verdict::Untested { ref misfits, .. } => {
                    append_log(&format!("{id}: {}", fit::line(&id, &verdict, &sdk.shown())))?;
                    for misfit in misfits {
                        append_log(&format!("{id}: {}", fit::change(misfit)))?;
                    }
                    untested.push(id);
                }
                unfit => unusable.push((id, unfit)),
            }
        }
        if !unusable.is_empty() {
            let shown = sdk.shown();
            let texts: Vec<String> = unusable
                .iter()
                .map(|(id, verdict)| fit::refusal(id, verdict, &shown))
                .collect();
            for (id, verdict) in &unusable {
                // The log has every changed item; messages name at most a few.
                if let fit::Verdict::DoesNotFit { misfits, .. } = verdict {
                    for misfit in misfits {
                        append_log(&format!("{id}: {}", fit::change(misfit)))?;
                    }
                }
            }
            for text in &texts {
                append_log(text)?;
            }
            // A server has no Mods page: the refusal and what to do are printed, and nothing is
            // switched off for it.
            if target == Target::Server {
                return Err(texts.join("\n\n").into());
            }
            let pairs: Vec<(&Bundle, &[dependencies::Dependency])> = mods
                .iter()
                .zip(&declared)
                .map(|(b, d)| (b, d.as_slice()))
                .collect();
            let unfit: Vec<LeftOut> = unusable
                .iter()
                .filter_map(|(id, verdict)| {
                    let bundle = mods.iter().find(|b| &b.manifest.id == id)?;
                    let line = fit::line(id, verdict, &shown);
                    let why = if verdict.newer_build().is_some() {
                        isolate::Why::Newer(line)
                    } else {
                        isolate::Why::Unfit(line)
                    };
                    Some(LeftOut::new(bundle, why))
                })
                .collect();
            let left = isolate::with_dependents(&unfit, &pairs);
            if let Some(home) = options.worlds {
                guard_worlds(home, &left, &unusable, &shown, &options.back_up, progress)?;
            }
            // Several mods that don't fit read as one refusal, not one
            // paragraph per mod (#24312); mixed verdicts keep theirs.
            let (error, grouped) = if unusable.len() > 1
                && unusable
                    .iter()
                    .all(|(_, verdict)| matches!(verdict, fit::Verdict::DoesNotFit { .. }))
            {
                (fit::refusal_grouped(&unusable, &shown), true)
            } else {
                (texts.join("\n\n"), false)
            };
            return Err(Failed::Mods {
                left,
                error,
                compiling: false,
                grouped,
            });
        }
    }
    timed("native.fit", judging)?;
    if target == Target::Server {
        let preparing = std::time::Instant::now();
        // The server export never carries a jar that takes no `data/`: no server opens it.
        let jars = horizon_platform::mod_package::manifest::jar_requirements_for(
            horizon_platform::mod_package::manifest::Side::Server,
            mods.iter()
                .map(|bundle| (bundle.manifest.id.as_str(), bundle.manifest.jar.as_slice())),
        )
        .map_err(|error| crate::jars::LaunchError::Conflict(error).to_string())?;
        crate::jars::prepare(
            &backend::game_home(),
            &jars,
            crate::jars::Permission::headless(options.allow_jar_downloads),
        )
        .map_err(|error| error.to_string())?;
        timed("native.jars", preparing)?;
    }
    let pinning = std::time::Instant::now();
    // A mod made for another build that doesn't compile on this one is switched off here, and the
    // others build: the compile is the final check.
    // Switching it off follows the world rules like any other switch-off: when worlds were saved
    // with it (or with a mod that needs it), the build stops unless the player chose to back
    // them up.
    let (worlds, back_up) = (options.worlds, &options.back_up);
    let shown = sdk
        .as_ref()
        .map_or_else(|| sdk_cache::shown(&revision, None), |sdk| sdk.shown());
    let blame_on = |e: Stopped, found: culprit::Found| -> Failed {
        let failed = found.mods;
        let left: Vec<LeftOut> = mods
            .iter()
            .filter(|b| failed.contains(&b.manifest.id))
            .map(|b| {
                let own = found.error.as_ref().unwrap_or(&e);
                let why = culprit::reason(own, &b.manifest.id);
                LeftOut::new(b, isolate::Why::DidNotBuild(Some(why)))
            })
            .collect();
        if left.is_empty() {
            return e.into();
        }
        // Every mod that is only tried may fail; one that fits failing is the exception,
        // unless the launcher itself refused it or gave it other versions of its crates.
        let compiling = !e.is_refusal()
            && left
                .iter()
                .any(|l| fitted.contains(&l.id) && !e.moved.contains(&l.id));
        leave_out(left, &e, compiling, &shown)
    };
    // Mods in the order they compile, for telling which one stopped it.
    let suspects: Vec<culprit::Mod<'_>> = resolution
        .order
        .iter()
        .map(|&index| {
            let id = mods[index].manifest.id.as_str();
            let place = |id: &str| {
                let mut order = resolution.order.iter();
                order.position(|&other| mods[other].manifest.id == id)
            };
            let untested = untested.iter().any(|m| m == id);
            culprit::Mod {
                id,
                package: &projects[index].package,
                blameable: untested || fitted.iter().any(|m| m == id),
                untested,
                needs: declared[index]
                    .iter()
                    .filter(|dependency| !dependency.optional)
                    .filter_map(|dependency| place(&dependency.id))
                    .collect(),
            }
        })
        .collect();
    // A server export leaves nothing out.
    if target == Target::Client {
        // Without the list nothing is known about a revision, and the build says so below.
        let known = |revision: &str| {
            let key = format!("horizon-mixins@{revision}");
            let has = listed(|lists| Ok(lists.releases()?.objects.contains_key(&key)));
            revision == MIXINS_REV || has.unwrap_or(true)
        };
        if let Some(bundle) = unlisted_mixins(&mods, known) {
            let id = &bundle.manifest.id;
            let why = trf(
                "{mod} is switched off here: it was made with mod tools that Horizon doesn't know, so it can't be built together with your other mods. Its author has to build it again with the current ones.",
                &[("mod", id)],
            );
            let found = culprit::Found {
                mods: vec![id.clone()],
                error: None,
            };
            return Err(blame_on(Stopped::because(id, why), found));
        }
    }
    let mixins = newest(
        &mods,
        "horizon-mixins",
        |b| Some(&b.native().mixins),
        || Ok(MIXINS_REV.into()),
        Some(MIXINS_REV),
        |r| committed(&format!("horizon-mixins@{r}")),
    )?;
    timed("native.pins", pinning)?;
    let lookup = std::time::Instant::now();
    // Keep developer provenance distinct from a signed base at the same source commit.
    let developer_key = crate::developer_install::is_developer(origin)
        .then(|| format!("{}:{origin}", platform.cache_key().unwrap_or_default()));
    let version = version_by(
        RULES,
        &revision,
        &mixins,
        profile,
        target,
        developer_key.as_deref().or(platform.cache_key()),
        sdk.as_ref().map(|sdk| sdk.sha256()),
        options.external_source,
        &requested,
    )?;
    if let Some(reason) = prebuilt::refusal(&projects, &declared) {
        let refused = suspects
            .iter()
            .filter(|m| m.blameable && Some(m.id) == reason.mod_id())
            .map(|m| m.id.to_owned())
            .collect();
        let found = culprit::Found {
            mods: refused,
            error: None,
        };
        return Err(blame_on(reason.to_string().into(), found));
    }
    // Reuse only after the current policy, fit and consent checks. The version covers every
    // requested mod, but isolation can change which of them the executable actually contains.
    let directory = target.directory(&version);
    let marker = directory.join(".installed");
    let kept = (marker.is_file() && directory.join(target.binary()).is_file())
        .then(|| about_in(&directory))
        .flatten()
        .filter(|record| {
            record.target == target
                && record.horizon == revision
                && left_out
                    .iter()
                    .all(|left| record.left_out.iter().any(|old| old.id == left.id))
                // A failed compile is remembered until the inputs change. Fit exclusions,
                // on the other hand, must still be warranted by today's SDK check.
                && record.left_out.iter().all(|old| {
                    // One without its reason is from a launcher that refused more mods.
                    !matches!(old.why, Why::Unfit(_) | Why::Newer(_) | Why::DidNotBuild(None))
                        || left_out.iter().any(|left| left.id == old.id)
                })
        });
    timed("native.lookup", lookup)?;
    check_cancelled()?;
    if let Some(record) = kept {
        if let Some(home) = worlds {
            guard_reused(home, &record.left_out, &left_out, &shown, back_up, progress)?;
        }
        timed("native.reuse", started)?;
        progress(Step::Plan(Plan::UpToDate, profile));
        // Used again: it counts as the newest of the builds kept (`prune`).
        let _ = fs::write(marker, "");
        if options.diagnostics.timings {
            let step = Step::Timings(None);
            let _ = append_log(&step.label());
            progress(step);
        }
        let _ = fs::remove_dir_all(&incoming);
        return Ok(Built {
            version,
            plan: Plan::UpToDate,
            profile,
            secs: started.elapsed().as_secs(),
            left_out: record.left_out,
        });
    }
    timed("Planning the build", started)?;
    let fetching = std::time::Instant::now();
    let game = {
        let local = developer_key
            .is_some()
            .then(|| std::env::var_os(prebuilt::DEVELOPER_SDK))
            .flatten()
            .map(PathBuf::from);
        match (local, &sdk) {
            (Some(local), _) => prebuilt::developer(&revision, target, &local)?,
            (None, sdk) => {
                // A developer install without its own prebuilt game uses its commit's SDK
                // release, when one is published.
                let fetched;
                let sdk = match sdk {
                    Some(sdk) => sdk,
                    None => {
                        check_cancelled()?;
                        fetched = sdk_cache::index(&sdk_base, &revision)
                            .map_err(refused_unless_stopped)?;
                        &fetched
                    }
                };
                let shown = sdk.shown();
                sdk_cache::slices(
                    lease,
                    sdk,
                    &sdk_base,
                    prebuilt::Route::of(&projects),
                    target,
                    // Nothing to fetch (every slice kept from an earlier build) is said as such,
                    // never as a download of nothing.
                    &|got: sdk_cache::Fetched| {
                        progress(match got.total {
                            0 => Step::ToolsKept {
                                build: shown.clone(),
                            },
                            total => Step::Tools {
                                build: shown.clone(),
                                done: got.done,
                                total,
                            },
                        })
                    },
                    &check_cancelled,
                )
                .map_err(refused)?
            }
        }
    };
    timed("Checking the prebuilt game", fetching)?;
    check_cancelled()?;
    progress(Step::Plan(Plan::Prebuilt, profile));
    // The record carries each declaration's hash as the build checked it: an absent one from
    // the pinned catalog (`internals::Catalog::pinned`).
    let about = |route: &str, catalog: &internals::Catalog, renamed: &[String]| {
        serde_json::json!({
            "base": origin,
            "horizon": revision,
            "horizon_mixins": mixins,
            "rust": rust_toolchain::VERSION,
            "profile": profile.name(),
            "route": route,
            "external_source": options.external_source,
            "rules": RULES,
            "left_out": left_out.iter().map(|left| {
                let mut json = left.to_json();
                json["sha256"] = serde_json::json!(digests.get(&left.id));
                json
            }).collect::<Vec<_>>(),
            "target": target.name(),
            "rust_target": platform.target,
            "secs": started.elapsed().as_secs(),
            "mods": requested.iter().filter(|m| !left_out.iter().any(|l| l.id == m.manifest.id)).map(|m| {
                let pinned = catalog.pinned(&m.manifest);
                serde_json::json!({
                    "id": m.manifest.id,
                    "version": m.manifest.version,
                    "sha256": digests.get(&m.manifest.id),
                    "internals": pinned.internals,
                    "renamed": renamed.contains(&m.manifest.id),
                })
            }).collect::<Vec<_>>(),
        })
    };
    let linker = || match target {
        // The headless build links none of the sound or controller libraries: it needs
        // only a C compiler and the C library's headers ([`rust_toolchain::linker_server`]).
        Target::Client => rust_toolchain::linker(),
        Target::Server => rust_toolchain::linker_server(),
    };
    {
        let game = &game;
        let checking = std::time::Instant::now();
        linker()?;
        let rust = rust_toolchain::install_until(|f| progress(Step::Rust(f)), &check_cancelled)?;
        timed("Checking the Rust toolchain", checking)?;
        progress(Step::PrebuiltMods);
        let compiling = std::time::Instant::now();
        let route = prebuilt::Route::of(&projects);
        append_log(&trf(
            "Native mods route: {route}.",
            &[("route", route.name())],
        ))?;
        // What compiles: the mods, those with new names in this SDK as the renamed copies.
        let renames::Sources {
            bundles: mods,
            renamed,
            as_written,
            held,
        } = renames::sources(&projects, &game.api, &root().join("renamed-mods"))?;
        for (id, name, called) in &held {
            append_log(&format!(
                "{id}: {}",
                trf(
                    "The name {name} inside the macro {macro} stays as written.",
                    &[("name", name), ("macro", called)]
                )
            ))?;
        }
        for (id, name) in &as_written {
            append_log(&format!(
                "{id}: {}",
                trf(
                    "Not adjusted to this Nightly: it uses the name {name} for something of its own.",
                    &[("name", name)]
                )
            ))?;
        }
        for id in &renamed {
            append_log(&format!(
                "{id}: {}",
                tr("Made for an earlier Nightly, adjusted to this one.")
            ))?;
        }
        let projects = mods
            .iter()
            .map(api::Project::read)
            .collect::<Result<Vec<_>, _>>()
            .map_err(|error| error.to_string())?;
        let compile = |projects: &[api::Project<'_>],
                       declared: &[Vec<dependencies::Dependency>],
                       resolution: &dependencies::Resolution| {
            prebuilt::compile(
                &rust,
                game,
                &root().join("prebuilt-build"),
                folder,
                route,
                projects,
                declared,
                resolution,
                options.registry_consent,
                options.diagnostics,
                &|report| {
                    let step = Step::Timings(report);
                    let _ = append_log(&step.label());
                    progress(step);
                },
                &|id, done, total| {
                    progress(Step::Mod {
                        id: id.to_owned(),
                        done,
                        total,
                    })
                },
            )
        };
        // Some of the mods, given as places in `resolution.order`, on the same route and into
        // the same folders, so that only what changed compiles again.
        let compile_some = |places: &[usize]| -> Result<(), Stopped> {
            check_cancelled()?;
            let chosen: Vec<usize> = places.iter().map(|&at| resolution.order[at]).collect();
            let names: Vec<&str> = chosen
                .iter()
                .map(|&index| mods[index].manifest.id.as_str())
                .collect();
            append_log(&format!(
                "Finding the mod that stops the build: trying [{}]",
                names.join(", ")
            ))?;
            let projects = chosen
                .iter()
                .map(|&index| api::Project::read(&mods[index]))
                .collect::<Result<Vec<_>, _>>()
                .map_err(|error| error.to_string())?;
            let declared: Vec<_> = chosen.iter().map(|&i| declared[i].clone()).collect();
            let resolution = dependencies::Resolution {
                order: (0..chosen.len()).collect(),
                warnings: Vec::new(),
            };
            let built = compile(&projects, &declared, &resolution).map(drop);
            if let Err(error) = &built {
                append_log(&format!("That build failed too: {error}"))?;
            }
            built
        };
        let (binary, libraries) = match compile(&projects, &declared, &resolution) {
            Ok(built) => built,
            // A server export leaves nothing out.
            Err(error) if target == Target::Server => return Err(error.into()),
            Err(error) => {
                let found = culprit::find(&error, &suspects, compile_some);
                check_cancelled()?;
                return Err(blame_on(error, found));
            }
        };
        // The whole step; the tool's own build and the function replacement have their lines.
        append_log(&trf(
            "Mods compiled against the prebuilt game in {seconds} s",
            &[(
                "seconds",
                &format!("{:.1}", compiling.elapsed().as_secs_f64()),
            )],
        ))?;
        check_cancelled()?;
        progress(Step::Install);
        let installing = std::time::Instant::now();
        let ordered: Vec<_> = resolution.order.iter().map(|&i| mods[i].clone()).collect();
        install(
            base,
            &version,
            target,
            &binary,
            &libraries,
            &about(
                route.name(),
                &internals::Catalog::read(&game.api)?,
                &renamed,
            ),
            &ordered,
            progress,
        )?;
        timed("Installing the build", installing)?;
    }
    let _ = fs::remove_dir_all(&incoming);
    Ok(Built {
        version,
        plan: Plan::Prebuilt,
        profile,
        secs: started.elapsed().as_secs(),
        left_out,
    })
}

/// How many times a build compiles again without the mods the compiler's errors were traced to:
/// each costs a compile, where a mod that doesn't apply costs only horizon-mixins' run.
const COMPILE_RETRIES: usize = 3;

/// Runs `pipeline` until it builds, each time without the mods that stopped it before (they
/// are said with `progress` as they are left out, and those needing them once it built). The
/// error, when it can't, starts with the mods already left out.
fn isolated(
    mut pipeline: impl FnMut(&[LeftOut]) -> Result<Built, Failed>,
    progress: &impl Fn(Step),
) -> Result<Built, Failed> {
    let mut skip: Vec<LeftOut> = Vec::new();
    let mut compiles = 0;
    let mut last = String::new();
    let mut last_grouped = false;
    let said = |skip: &[LeftOut], error: String| {
        let labels: Vec<String> = skip.iter().map(LeftOut::label).collect();
        Failed::Other(match labels.is_empty() {
            true => error,
            false => format!("{}\n\n{error}", labels.join("\n")),
        })
    };
    loop {
        match pipeline(&skip) {
            Ok(built) => {
                for left in built.left_out.iter().filter(|l| !skip.contains(l)) {
                    log_warning(&left.label());
                    progress(Step::LeftOut(left.clone()));
                }
                return Ok(built);
            }
            Err(Failed::Mods {
                left,
                error,
                compiling,
                grouped,
            }) => {
                compiles += usize::from(compiling);
                let new: Vec<LeftOut> = left
                    .into_iter()
                    .filter(|l| !skip.iter().any(|s| s.id == l.id))
                    .collect();
                if new.is_empty() || compiles > COMPILE_RETRIES {
                    // A grouped refusal already names every mod left out;
                    // labels above it would say the same thing twice.
                    return Err(if grouped {
                        Failed::Other(error)
                    } else {
                        said(&skip, error)
                    });
                }
                for left in new {
                    log_warning(&left.label());
                    progress(Step::LeftOut(left.clone()));
                    skip.push(left);
                }
                last_grouped = grouped;
                last = error;
            }
            // Nothing was left out yet: there is no earlier diagnostic to repeat.
            Err(Failed::Nothing) if skip.is_empty() => return Err(Failed::Nothing),
            Err(Failed::Nothing) if last_grouped => return Err(Failed::Other(last)),
            Err(Failed::Nothing) => return Err(said(&skip, last)),
            Err(Failed::NoConsent) => return Err(Failed::NoConsent),
            Err(Failed::Unconsented(mods)) => return Err(Failed::Unconsented(mods)),
            Err(Failed::Worlds(stake)) => return Err(Failed::Worlds(stake)),
            Err(Failed::NotPrepared(tag)) => return Err(Failed::NotPrepared(tag)),
            Err(Failed::Other(error)) if error == CANCELLED => return Err(Failed::Other(error)),
            Err(Failed::Other(error)) => return Err(said(&skip, error)),
        }
    }
}

/// Builds `folder`'s mods on the Horizon revision they pin (else `base`'s, the installed version
/// whose game files the build reuses: a native build's own revision when it is one, [`base_for`])
/// and points `instance` at the build, the default one included. Returns the build's version; a
/// build already made is used again. Mods pinning different revisions cannot build together:
/// the error starts with [`MISMATCH`] and names them; `cargo horizon-mod update --horizon
/// <commit>` in each mod's folder pins it to the installed game, then build again.
/// `profile` is an explicit override; None applies the instance's choice only when needed.
pub fn build(
    base: &str,
    folder: &Path,
    instance: &Instance,
    profile: Option<Profile>,
    asked: Asked,
    progress: impl Fn(Step),
    registry_consent: impl Fn(&RegistryInventory) -> bool,
) -> Result<String, Failed> {
    arm_cancel();
    build_then(
        base,
        || Ok(folder.to_owned()),
        folder == installed_incoming(),
        instance,
        profile,
        asked,
        progress,
        registry_consent,
        None,
        |result| result,
    )
}

/// [`build`] of the native mods turned on in `instance`, staged once the build has its turn and
/// lease ([`build_then`]): a build queued behind another never replaces the shared staging folder
/// that one builds from (#19294).
pub fn build_installed(
    base: &str,
    instance: &Instance,
    profile: Option<Profile>,
    asked: Asked,
    progress: impl Fn(Step),
    registry_consent: impl Fn(&RegistryInventory) -> bool,
) -> Result<String, Failed> {
    arm_cancel();
    build_then(
        base,
        || stage_for_build(&instance.home),
        true,
        instance,
        profile,
        asked,
        progress,
        registry_consent,
        None,
        |result| result,
    )
}

/// Held by a build from start to the end of its cleanup, within this launcher (#18669).
static BUILD_TURN: std::sync::Mutex<()> = std::sync::Mutex::new(());

/// What [`build_turn`] hands a build: its turn in this launcher, and the build lease (or why
/// there is none).
type Turn = (
    std::sync::MutexGuard<'static, ()>,
    Result<crate::native_cache::Cache, String>,
);

/// Waits for this launcher's last build to end its cleanup: it hands its result on before the
/// cleanup ends, so a build started meanwhile (Try again, or backing up worlds) waits instead
/// of being refused as busy. Then waits for the build lease ([`lease`]) another launcher's
/// build, a cache cleanup or Settings → Storage may hold (#19294). Stop ends either wait.
/// Native mods turned off meanwhile are checked again once both are taken, before any build
/// step. Every wait a window build needs before it starts belongs here.
fn build_turn(progress: &impl Fn(Step)) -> Result<Turn, Failed> {
    let mut waiting = false;
    let turn = loop {
        match BUILD_TURN.try_lock() {
            Ok(turn) => break turn,
            Err(std::sync::TryLockError::Poisoned(poisoned)) => break poisoned.into_inner(),
            Err(std::sync::TryLockError::WouldBlock) => {}
        }
        if !waiting {
            waiting = true;
            progress(Step::Waiting);
        }
        check_cancelled()?;
        std::thread::sleep(std::time::Duration::from_millis(100));
    };
    // A Stop pressed before this build's worker ran ends it here, not at its first command.
    check_cancelled()?;
    let cache = lease(progress)?;
    require_consent()?;
    Ok((turn, cache))
}

/// Moves an instance to the build of the version it is given.
pub type Switch<'a> = dyn Fn(&str) -> Result<(), String> + 'a;

/// [`build`], handing its result to `deliver` before the old-build cleanup runs (under the same
/// build lease), so the window need not wait for the cleanup. Returns what `deliver` returned,
/// once the cleanup has ended. `stage` gives the folder of mods to build; it runs once this build
/// has its turn and its lease, so what it writes (the shared [`stage_for_build`] folder) is not
/// replaced by a build it waited for. `installed` says whether those are the instance's
/// installed mods ([`stage_for_build`]), whose old-format files the log warns of.
/// With `switch` it ends with that instead of only pointing the instance at the build: an update
/// whose mods change with it. The backups the player agreed to are then `switch`'s to make, once the
/// build is there.
#[allow(clippy::too_many_arguments)]
pub fn build_then<R>(
    base: &str,
    stage: impl FnOnce() -> Result<PathBuf, String>,
    installed: bool,
    instance: &Instance,
    profile: Option<Profile>,
    asked: Asked,
    progress: impl Fn(Step),
    registry_consent: impl Fn(&RegistryInventory) -> bool,
    switch: Option<&Switch<'_>>,
    deliver: impl FnOnce(Result<String, Failed>) -> R,
) -> R {
    let Asked {
        caller,
        mut back_up,
        diagnostics,
    } = asked;
    if switch.is_some() {
        back_up = BackUp::Later(Box::new(back_up));
    }
    if let Err(error) = require_consent() {
        return deliver(Err(error));
    }
    // Refreshed before the turn and lease are taken: nothing waits behind its fetch.
    let _lists = Operation::start();
    let (_turn, cache) = match build_turn(&progress) {
        Ok(turn) => turn,
        Err(error) => return deliver(Err(error)),
    };
    if let Some(error) = backend::native_mod_architecture_error() {
        return deliver(Err(Failed::Other(error)));
    }
    let said = |error: &Failed| error.said(caller);
    let attempt = |cache: Result<&crate::native_cache::Cache, &str>| {
        // After `logged` empties the log: the player reads it to learn why a mod is missing.
        if installed {
            warn_legacy(&instance.home)?;
        }
        let lease = cache.map_err(|error| Failed::Other(error.into()))?;
        let staging = std::time::Instant::now();
        let folder = stage()?;
        timed("native.stage", staging)?;
        let folder = folder.as_path();
        // The only automatic profile is Optimized. Let the pipeline check the copied mods
        // once, rather than first judging the unprotected source folder for a route preview.
        check_cancelled()?;
        let profile = profile.unwrap_or_default();
        // Leaving a mod out builds again: the player isn't asked about the same crates twice.
        let approved = std::cell::RefCell::new(Vec::<RegistryInventory>::new());
        let registry_consent = |inventory: &RegistryInventory| {
            let known = approved
                .borrow()
                .iter()
                .any(|asked| asked.covers(inventory));
            let yes = known || registry_consent(inventory);
            if yes && !known {
                approved.borrow_mut().push(inventory.clone());
            }
            yes
        };
        let built = isolated(
            |skip| {
                pipeline(
                    lease,
                    base,
                    folder,
                    profile,
                    Target::Client,
                    BuildOptions {
                        check_consent: installed,
                        external_source: !installed,
                        skip,
                        registry_consent: Some(&registry_consent),
                        worlds: Some(&instance.home),
                        back_up: back_up.clone(),
                        diagnostics,
                        ..BuildOptions::default()
                    },
                    &progress,
                )
            },
            &progress,
        )
        .map_err(|failed| match failed {
            // "Stay" keeps the build the instance plays now.
            Failed::Worlds(stake) => Failed::Worlds(Box::new(AtStake {
                stay: playing(instance),
                base: base.to_owned(),
                ..*stake
            })),
            other => other,
        })?;
        check_cancelled()?;
        // A version or channel the player saved while this built wins: the build stays
        // available, the instance keeps their choice.
        match switch {
            Some(switch) => switch(&built.version)?,
            None => {
                crate::held_update::play_native(instance, &built.version)?;
            }
        }
        // logged_then() stamps shared build caches under the retained build lease.
        if built.plan != Plan::UpToDate {
            progress(Step::Done {
                secs: built.secs,
                profile: built.profile,
                plan: built.plan,
            });
        }
        Ok(built.version)
    };
    logged_then(said, cache, attempt, deliver, clean_up)
}

/// The release or Nightly `instance` plays now (the one a native build of it started from).
pub fn playing(instance: &Instance) -> String {
    let Ok(version) = instance.resolve_version(None) else {
        return String::new();
    };
    about(&version).map_or(version, |about| about.base)
}

/// Builds `folder`'s mods as the headless engine a dedicated server runs (`horizon-engine`,
/// docs/server.md): the same pipeline as [`build`] on the same revision, compiled with
/// `--no-default-features`, installed as its own version (its key distinct from the game's, so
/// the two never stand in for each other) and exported into `output` as a standalone runtime
/// folder: the built engine, the base version's resources and the build's record. The folder
/// lives outside the launcher's managed versions, where nothing of the launcher's can remove
/// it; nothing of it is overwritten, and a folder already at `output`
/// is refused before anything is downloaded or compiled. No instance is edited and no version
/// selected: a server build changes nothing the launcher's window plays. Returns the absolute
/// path of the exported engine binary.
pub fn build_server(
    base: &str,
    folder: &Path,
    output: &Path,
    profile: Option<Profile>,
    options: ServerExport,
    progress: impl Fn(Step),
    registry_consent: impl Fn(&RegistryInventory) -> bool,
) -> Result<PathBuf, Failed> {
    require_consent()?;
    CANCEL.store(false, Ordering::Relaxed);
    let _lists = Operation::start();
    // Only the command line exports a server: its errors are already the command line's words.
    logged(String::clone, &progress, |cache| {
        // Native mods turned off while this waited for the lease end it before anything.
        require_consent().map_err(String::from)?;
        if output.symlink_metadata().is_ok() {
            return Err(trf(
                "{path} already exists. Move it away, or build into another folder.",
                &[("path", &output.display().to_string())],
            ));
        }
        let parent = output
            .parent()
            .filter(|p| !p.as_os_str().is_empty())
            .unwrap_or(Path::new("."));
        fs::create_dir_all(parent).map_err(|e| e.to_string())?;
        let output = parent.canonicalize().map_err(|e| e.to_string())?.join(
            output
                .file_name()
                .ok_or_else(|| tr("Choose a new folder for the server export."))?,
        );
        for managed in [backend::version_dir(""), root()] {
            if managed
                .canonicalize()
                .is_ok_and(|dir| output.starts_with(dir))
            {
                return Err(tr("Export the server outside the launcher's managed folders.").into());
            }
        }
        let lease = cache.map_err(str::to_owned)?;
        check_cancelled()?;
        let profile = profile.unwrap_or_default();
        let built = pipeline(
            lease,
            base,
            folder,
            profile,
            Target::Server,
            BuildOptions {
                allow_jar_downloads: options.allow_jar_downloads,
                check_consent: true,
                registry_consent: Some(&registry_consent),
                diagnostics: options.diagnostics,
                ..BuildOptions::default()
            },
            &progress,
        )
        .map_err(String::from)?;
        export(&Target::Server.directory(&built.version), &output)?;
        // logged() stamps shared build caches under the retained build lease.
        if built.plan != Plan::UpToDate {
            progress(Step::Done {
                secs: built.secs,
                profile: built.profile,
                plan: built.plan,
            });
        }
        let engine = output.join(Target::Server.binary());
        Ok(std::path::absolute(&engine).unwrap_or(engine))
    })
    .map_err(Failed::Other)
}

/// Copies the built version folder `from` into `output` (outside the managed versions) as one
/// piece: staged in a hidden folder beside `output`, then renamed into place, so an interrupted
/// export leaves nothing half-written at `output` and overwrites nothing already there.
/// Executable files keep their permissions ([`backend::copy_dir`], a clone where the disk can).
fn export(from: &Path, output: &Path) -> Result<(), String> {
    let name = output.file_name().ok_or_else(|| {
        trf(
            "{path} is not a folder to build into.",
            &[("path", &output.display().to_string())],
        )
    })?;
    let parent = output.parent().unwrap_or(output);
    fs::create_dir_all(parent).map_err(|e| format!("{}: {e}", parent.display()))?;
    let staging = parent.join(format!(
        ".{}.{}.exporting",
        name.to_string_lossy(),
        std::process::id()
    ));
    fs::create_dir(&staging).map_err(|e| format!("{}: {e}", staging.display()))?;
    if let Err(e) = copy_runtime(from, &staging) {
        let _ = fs::remove_dir_all(&staging);
        return Err(trf(
            "Could not copy the build: {error}",
            &[("error", &e.to_string())],
        ));
    }
    if output.symlink_metadata().is_ok() {
        let _ = fs::remove_dir_all(&staging);
        return Err(trf(
            "{path} already exists. Move it away, or build into another folder.",
            &[("path", &output.display().to_string())],
        ));
    }
    fs::rename(&staging, output).map_err(|e| {
        let _ = fs::remove_dir_all(&staging);
        trf(
            "Could not move the build to {path}: {error}",
            &[
                ("path", &output.display().to_string()),
                ("error", &e.to_string()),
            ],
        )
    })
}

/// Reflinks are independent files but may not preserve executable permissions.
fn copy_runtime(from: &Path, to: &Path) -> std::io::Result<()> {
    fs::create_dir_all(to)?;
    for entry in fs::read_dir(from)? {
        let entry = entry?;
        let destination = to.join(entry.file_name());
        if entry.file_type()?.is_dir() {
            copy_runtime(&entry.path(), &destination)?;
        } else {
            horizon_platform::prepare::clone_or_copy(&entry.path(), &destination)?;
            fs::set_permissions(&destination, entry.metadata()?.permissions())?;
        }
    }
    Ok(())
}

mod installation;
/// Installs `binary` as version `version`, retaining the base's runtime helpers. Clients
/// reference the base's prepared resources; standalone server exports still carry their own.
mod library_record;
use installation::install;

/// Copies version folder `from` into `to` but for what a new build of `target` makes its own
/// ([`carried_over`]), cloned where the disk can. Also an imported build's start (`build_import`).
pub(crate) fn copy_base(
    from: &Path,
    to: &Path,
    target: Target,
    share_resources: bool,
) -> Result<(), String> {
    for entry in fs::read_dir(from).map_err(|e| e.to_string())?.flatten() {
        let name = entry.file_name();
        if !carried_over(&name, target) || (share_resources && name == ".local") {
            continue;
        }
        let to = to.join(&name);
        let copied = if entry.path().is_dir() {
            backend::copy_dir(&entry.path(), &to)
        } else {
            // A clone is a new file: horizon-ctl and horizon-server keep their permissions.
            horizon_platform::prepare::clone_or_copy(&entry.path(), &to)
                .and_then(|()| fs::set_permissions(&to, entry.metadata()?.permissions()))
        };
        copied.map_err(|e| format!("Could not copy {}: {e}", entry.path().display()))?;
        backend::installation::step("copied")?;
    }
    Ok(())
}

/// Whether a file of the version a build starts from goes into the new build. The game (the
/// target's own binary), its record, and unsupported `native-data/` artifacts are not carried
/// over. A server build is the headless engine: it keeps neither the game's own binary
/// nor any `horizon-engine` the base shipped, which would run unmodded beside its own.
fn carried_over(name: &std::ffi::OsStr, target: Target) -> bool {
    let mut own: Vec<String> = [
        "Horizon.app",
        "native-mods.json",
        "native-data",
        horizon_platform::mod_package::mod_list::NATIVE_DIR,
    ]
    .iter()
    .map(|s| s.to_string())
    .collect();
    own.push(backend::CLIENT.to_string());
    own.push(".installed".to_string());
    if target == Target::Server {
        own.push("horizon-engine".to_string());
    }
    let named = |n: &str| name == std::ffi::OsStr::new(n);
    !own.iter()
        .any(|n| named(n) || named(&format!("{n}{}", std::env::consts::EXE_SUFFIX)))
}

#[cfg(test)]
pub(crate) mod tests;

#[cfg(test)]
mod registry_binary_tests {
    #[test]
    fn source_preparation_lookup_requires_exact_build_and_target() {
        let index = horizon_platform::mod_package::index::Index::parse(include_str!(
            "../../crates/horizon-mod-package/tests/index/index-v1.json"
        ))
        .unwrap();
        let mut version = index.project("coords_hud").unwrap().versions[0].clone();
        version.native_binaries = vec![horizon_platform::mod_package::index::NativeBinary {
            build: "exact-build".into(),
            target: "aarch64-apple-darwin".into(),
            file: version.file.clone(),
        }];
        assert_eq!(
            version
                .native_binary("exact-build", "aarch64-apple-darwin")
                .unwrap()
                .file
                .name,
            "coords_hud-0.1.0.hmod"
        );
        assert!(version
            .native_binary("other-build", "aarch64-apple-darwin")
            .is_err());
        assert!(version
            .native_binary("exact-build", "x86_64-apple-darwin")
            .is_err());
        version.native_binaries.clear();
        assert!(version
            .native_binary("exact-build", "aarch64-apple-darwin")
            .is_err());
    }
}

#[cfg(all(test, unix))]
#[path = "native_mods/tests/runtime_leases.rs"]
mod runtime_leases_tests;
