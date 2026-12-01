//! PaddleBoard-managed local inference.
//!
//! This crate is the runtime *manager* that makes "Local Models" a zero-install
//! experience: it provisions a pinned `llama-server` binary, downloads a curated
//! GGUF model with progress, and supervises the server on an ephemeral loopback
//! port. The existing `llama.cpp` language-model provider is a pure HTTP client,
//! so once the managed server is listening the provider discovers the model with
//! no additional LLM code — the whole feature is assets plus process lifecycle.

mod download;
mod server;
pub mod ui;

use anyhow::{Context as _, Result};
use download::download_file_with_progress;
use futures::AsyncReadExt as _;
use gpui::{
    App, AppContext as _, AsyncApp, BackgroundExecutor, Context, Entity, Global, Task, WeakEntity,
};
use http_client::HttpClient;
use server::{READINESS_POLL_INTERVAL, READINESS_TIMEOUT, ServerHandle};
use sha2::{Digest as _, Sha256};
use std::path::{Path, PathBuf};
use std::sync::Arc;

/// The pinned llama.cpp release. Bundled binaries and the dev-mode install both
/// track this tag; see `script/fetch-llama-server`.
///
// TODO(local-models): phase 2 should drive this from a signed manifest fetched
// at runtime so security patches can ship without a full app release. Until then
// the bundled binary is patched by cutting a new app release (see PR notes on the
// llama.cpp security-advisory maintenance obligation).
const LLAMA_CPP_VERSION: &str = "b12818";

/// Below this much RAM, the chat server's window is capped at
/// [`LOW_MEMORY_CONTEXT_SIZE`]. Gemma 4 E4B at its full 128K window is ~7 GB
/// resident before any prompt (measured on b9874, against ~5.1 GB at 8K), which
/// is too much to take for granted on an 8 GB machine.
const LOW_MEMORY_THRESHOLD_BYTES: u64 = 16 * 1024 * 1024 * 1024;

/// The capped window on low-memory machines, where the default is Gemma 4 E2B
/// (~3.3 GB resident at this size). Auto-compaction needs 80K, so it does not
/// run here.
const LOW_MEMORY_CONTEXT_SIZE: u32 = 32_768;

// ---------------------------------------------------------------------------
// Model catalog
// ---------------------------------------------------------------------------

/// A curated, openly-licensed model that PaddleBoard can download and run. Kept
/// deliberately tiny in phase 1; arbitrary Hugging Face models come later.
#[derive(Clone, Copy, Debug)]
pub struct CatalogModel {
    /// Stable id persisted in settings.
    pub id: &'static str,
    pub display_name: &'static str,
    pub description: &'static str,
    /// Hugging Face `owner/repo` holding the GGUF.
    pub repo: &'static str,
    /// GGUF file name within the repo.
    pub file: &'static str,
    pub size_bytes: u64,
    /// The window the model was trained for (`<arch>.context_length` in the
    /// GGUF). The managed server is launched with it, subject to
    /// [`server_context_size`]; going past it degrades output.
    pub context_size: u32,
    pub sha256: &'static str,
}

impl CatalogModel {
    pub fn download_url(&self) -> String {
        format!(
            "https://huggingface.co/{}/resolve/main/{}",
            self.repo, self.file
        )
    }

    /// Approximate on-disk size in gigabytes, for display.
    pub fn approx_size_gb(&self) -> f32 {
        self.size_bytes as f32 / 1_000_000_000.0
    }
}

/// The default managed model: a capable general-purpose choice.
pub const DEFAULT_MODEL_ID: &str = "gemma-4-e4b";

/// The default below [`LOW_MEMORY_THRESHOLD_BYTES`]. Gemma 4 E4B's resident size
/// is ~5.1 GB at 8K and ~5.5 GB at 32K (weights included, measured on b9874),
/// against ~3.3 GB for E2B at 32K.
pub const LOW_MEMORY_MODEL_ID: &str = "gemma-4-e2b";

/// The models the Local Models picker offers: Gemma 4, Q4_K_M GGUFs from
/// Unsloth's ungated mirrors, so no Hugging Face auth is required. Nothing is
/// bundled with the app; the selected model is downloaded on first use.
pub const CATALOG: &[CatalogModel] = &[
    CatalogModel {
        id: "gemma-4-e4b",
        display_name: "Gemma 4 E4B",
        description: "Google's Gemma 4 E4B (4-bit). A capable general-purpose model. ~5.0 GB download.",
        repo: "unsloth/gemma-4-E4B-it-GGUF",
        file: "gemma-4-E4B-it-Q4_K_M.gguf",
        size_bytes: 4_977_171_584,
        context_size: 131_072,
        sha256: "85a896a047553e842f25297ee5b031d64ff30147d9c4af17b1e4b394cd1fab87",
    },
    CatalogModel {
        id: "gemma-4-e2b",
        display_name: "Gemma 4 E2B",
        description: "Google's Gemma 4 E2B (4-bit). Smaller and faster; for machines with less memory. ~3.1 GB download.",
        repo: "unsloth/gemma-4-E2B-it-GGUF",
        file: "gemma-4-E2B-it-Q4_K_M.gguf",
        size_bytes: 3_106_738_272,
        context_size: 131_072,
        sha256: "740185b21d22ceb83a11c3aa62ad5842ef32c70f6096d756bbee85a1e4ec34b8",
    },
];

/// Gemma 3 models from before Gemma 4, kept only so existing setups keep
/// working: enabling Local Models persists the chosen id, and these users
/// already have the file on disk. They resolve through [`catalog_model`] but
/// are never offered in the picker. Gemma 3's chat template has no tool
/// support, so on these the agent can only chat.
pub const LEGACY_CATALOG: &[CatalogModel] = &[
    CatalogModel {
        id: "gemma-3-4b",
        display_name: "Gemma 3 4B (legacy)",
        description: "Legacy model from an earlier setup. It can't use the agent's tools, so the agent can only chat. Pick a Gemma 4 model to let it read and edit files.",
        repo: "unsloth/gemma-3-4b-it-GGUF",
        file: "gemma-3-4b-it-Q4_K_M.gguf",
        size_bytes: 2_489_894_016,
        context_size: 131_072,
        sha256: "04a43a22e8d2003deda5acc262f68ec1005fa76c735a9962a8c77042a74a7d19",
    },
    CatalogModel {
        id: "gemma-3-1b",
        display_name: "Gemma 3 1B (legacy)",
        description: "Legacy model from an earlier setup. It can't use the agent's tools, so the agent can only chat. Pick a Gemma 4 model to let it read and edit files.",
        repo: "unsloth/gemma-3-1b-it-GGUF",
        file: "gemma-3-1b-it-Q4_K_M.gguf",
        size_bytes: 806_058_272,
        context_size: 32_768,
        sha256: "8270790f3ab69fdfe860b7b64008d9a19986d8df7e407bb018184caa08798ebd",
    },
];

/// Resolves a persisted model id, including [`LEGACY_CATALOG`] ids.
pub fn catalog_model(id: &str) -> Option<&'static CatalogModel> {
    CATALOG
        .iter()
        .chain(LEGACY_CATALOG)
        .find(|model| model.id == id)
}

/// The default managed embedding model.
pub const DEFAULT_EMBEDDING_MODEL_ID: &str = "embeddinggemma-2";

/// Embedding models, kept separate from `CATALOG` so the chat-model picker
/// never offers a model that can't chat. Consumed by the semantic-search
/// indexer (paddleboard_rag), not by the Local Models UI.
pub const EMBEDDING_CATALOG: &[CatalogModel] = &[CatalogModel {
    id: "embeddinggemma-2",
    display_name: "EmbeddingGemma 2",
    description: "Google's EmbeddingGemma 2 (8-bit, text only) for local semantic search. \
                  ~0.31 GB download.",
    repo: "unsloth/embeddinggemma-2-GGUF",
    file: "embeddinggemma-2-Q8_0.gguf",
    size_bytes: 309_855_520,
    // The model reads up to 8K tokens, but chunks are capped well under 2K, and a
    // bigger window only costs memory on a server that runs alongside chat.
    context_size: 2048,
    sha256: "6f1bd4ac6c5df7444f9cca7ca36cafe6cfa34cd6f49fefb1e0b4be8143aed8bc",
}];

pub fn embedding_catalog_model(id: &str) -> Option<&'static CatalogModel> {
    EMBEDDING_CATALOG.iter().find(|model| model.id == id)
}

/// The default embedding model, tolerating a mistyped id like [`default_model`].
pub fn default_embedding_model() -> &'static CatalogModel {
    embedding_catalog_model(DEFAULT_EMBEDDING_MODEL_ID)
        .or(EMBEDDING_CATALOG.first())
        .expect("the embedding catalog is never empty")
}

/// The default model, falling back to the first catalog entry if the default id
/// is ever mistyped. The catalog is a non-empty compile-time constant.
pub fn default_model() -> &'static CatalogModel {
    catalog_model(DEFAULT_MODEL_ID)
        .or(CATALOG.first())
        .expect("the model catalog is never empty")
}

/// The window to launch a chat model's server with: the model's own trained
/// window, capped on machines with less than [`LOW_MEMORY_THRESHOLD_BYTES`] of
/// RAM. A `total_memory_bytes` of 0 means it couldn't be read, and is treated as
/// enough, since sysinfo reports 0 only where it can't query the system.
pub fn server_context_size(model: &CatalogModel, total_memory_bytes: u64) -> u32 {
    if total_memory_bytes != 0 && total_memory_bytes < LOW_MEMORY_THRESHOLD_BYTES {
        model.context_size.min(LOW_MEMORY_CONTEXT_SIZE)
    } else {
        model.context_size
    }
}

/// The model a new setup starts on, for a machine with `total_memory_bytes` of
/// RAM (0 meaning unknown, treated as enough, as in [`server_context_size`]).
pub fn default_model_id_for(total_memory_bytes: u64) -> &'static str {
    if total_memory_bytes != 0 && total_memory_bytes < LOW_MEMORY_THRESHOLD_BYTES {
        LOW_MEMORY_MODEL_ID
    } else {
        DEFAULT_MODEL_ID
    }
}

/// [`default_model_id_for`] this machine. Settings with no model persisted fall
/// back to this, and the Local Models picker starts on it.
pub fn recommended_model_id() -> &'static str {
    default_model_id_for(total_memory_bytes())
}

fn total_memory_bytes() -> u64 {
    use std::sync::OnceLock;
    use sysinfo::{MemoryRefreshKind, RefreshKind, System};

    // Read once: settings resolve the default model on every reload.
    static TOTAL_MEMORY_BYTES: OnceLock<u64> = OnceLock::new();
    *TOTAL_MEMORY_BYTES.get_or_init(|| {
        System::new_with_specifics(
            RefreshKind::nothing().with_memory(MemoryRefreshKind::nothing().with_ram()),
        )
        .total_memory()
    })
}

/// Directory holding downloaded GGUF files.
pub fn models_dir() -> PathBuf {
    paths::data_dir().join("llama_cpp").join("models")
}

fn model_path(model: &CatalogModel) -> PathBuf {
    models_dir().join(model.file)
}

/// Synchronous best-effort "already downloaded?" check for rendering. A file is
/// considered present only when its size matches, so a truncated transfer is not
/// mistaken for a complete one.
pub fn model_is_downloaded(model: &CatalogModel) -> bool {
    match std::fs::metadata(model_path(model)) {
        Ok(metadata) => metadata.len() == model.size_bytes,
        Err(_) => false,
    }
}

async fn model_present(path: &Path, expected_size: u64) -> bool {
    match smol::fs::metadata(path).await {
        Ok(metadata) => metadata.len() == expected_size,
        Err(_) => false,
    }
}

/// Whether a cached model file is present, the right size, and matches its
/// pinned SHA-256. A size-only check can be fooled by a truncated-then-padded or
/// otherwise corrupt file of the right length, so the digest is re-verified
/// before the file is handed to `llama-server`.
async fn verify_cached_model(path: &Path, model: &CatalogModel) -> Result<bool> {
    if !model_present(path, model.size_bytes).await {
        return Ok(false);
    }
    let digest = sha256_file(path).await?;
    Ok(digest.eq_ignore_ascii_case(model.sha256))
}

/// Streams `path` and returns its lowercase-hex SHA-256. Hashing a multi-GB GGUF
/// takes a couple of seconds — dwarfed by the model-load time — so verifying a
/// cached file before launch is cheap insurance against a corrupt cache.
async fn sha256_file(path: &Path) -> Result<String> {
    let mut file = smol::fs::File::open(path)
        .await
        .with_context(|| format!("opening {path:?} to verify its checksum"))?;
    let mut hasher = Sha256::new();
    let mut buffer = vec![0u8; 128 * 1024];
    loop {
        let read = file
            .read(&mut buffer)
            .await
            .with_context(|| format!("reading {path:?} to verify its checksum"))?;
        if read == 0 {
            break;
        }
        hasher.update(&buffer[..read]);
    }
    Ok(format!("{:x}", hasher.finalize()))
}

// ---------------------------------------------------------------------------
// Binary provisioning
// ---------------------------------------------------------------------------

struct ServerAsset {
    url: &'static str,
    sha256: &'static str,
}

fn server_bin_name() -> &'static str {
    if cfg!(windows) {
        "llama-server.exe"
    } else {
        "llama-server"
    }
}

/// The pinned llama.cpp release asset for the current platform, or `None` where
/// Local Models are not supported yet (Windows and Intel macOS in phase 1).
fn current_target_asset() -> Option<ServerAsset> {
    #[cfg(all(target_os = "macos", target_arch = "aarch64"))]
    return Some(ServerAsset {
        url: "https://github.com/ggml-org/llama.cpp/releases/download/b12818/llama-b12818-bin-macos-arm64.tar.gz",
        sha256: "b05fc72e0ed39d343f7e955d3fc67087ea56e161dc0cfb462f5f0163af372234",
    });
    #[cfg(all(target_os = "linux", target_arch = "x86_64"))]
    return Some(ServerAsset {
        url: "https://github.com/ggml-org/llama.cpp/releases/download/b12818/llama-b12818-bin-ubuntu-x64.tar.gz",
        sha256: "faaf0008785a151c4dcca27a48c39ee977c857e6161d1a4db11f3796d80f0ec8",
    });
    #[cfg(all(target_os = "linux", target_arch = "aarch64"))]
    return Some(ServerAsset {
        url: "https://github.com/ggml-org/llama.cpp/releases/download/b12818/llama-b12818-bin-ubuntu-arm64.tar.gz",
        sha256: "c1668434991b3d4d2859bd13e99b91e30f949d12512a26eca7e3be022f22976d",
    });
    #[cfg(not(any(
        all(target_os = "macos", target_arch = "aarch64"),
        all(target_os = "linux", target_arch = "x86_64"),
        all(target_os = "linux", target_arch = "aarch64"),
    )))]
    return None;
}

/// Whether the current platform can run Local Models in phase 1.
pub fn platform_supported() -> bool {
    current_target_asset().is_some()
}

/// Locate a bundled `llama-server`: an explicit override wins, then a `llama/`
/// directory beside the executable (macOS bundle + dev builds), then the Linux
/// bundle's `libexec/llama/`.
fn bundled_server_path() -> Option<PathBuf> {
    if let Some(path) = std::env::var_os("PADDLEBOARD_LLAMA_SERVER") {
        let path = PathBuf::from(path);
        return path.is_file().then_some(path);
    }
    let exe = std::env::current_exe().ok()?;
    let exe_dir = exe.parent()?;
    let name = server_bin_name();

    let sibling = exe_dir.join("llama").join(name);
    if sibling.is_file() {
        return Some(sibling);
    }
    if let Some(app_root) = exe_dir.parent() {
        let libexec = app_root.join("libexec").join("llama").join(name);
        if libexec.is_file() {
            return Some(libexec);
        }
    }
    None
}

/// Resolve the `llama-server` binary, installing the pinned release into the data
/// directory when the app is not bundled (so `cargo run` works). The download is
/// SHA-256 verified against the pin before it is used.
pub async fn resolve_or_install_server(
    executor: &BackgroundExecutor,
    http_client: Arc<dyn HttpClient>,
) -> Result<PathBuf> {
    if let Some(path) = bundled_server_path() {
        return Ok(path);
    }
    let Some(asset) = current_target_asset() else {
        anyhow::bail!("Local Models are not supported on this platform yet");
    };

    let containing_dir = paths::data_dir().join("llama_cpp");
    let install_dir = containing_dir.join(LLAMA_CPP_VERSION);
    // The release archive unpacks into a `llama-<version>/` directory.
    let extracted_dir = install_dir.join(format!("llama-{LLAMA_CPP_VERSION}"));
    let server_path = extracted_dir.join(server_bin_name());
    if server_path.is_file() {
        return Ok(server_path);
    }

    smol::fs::create_dir_all(&containing_dir)
        .await
        .with_context(|| format!("creating {containing_dir:?}"))?;
    log::info!("installing llama.cpp {LLAMA_CPP_VERSION} into {install_dir:?}");
    github_releases::download_server_binary(
        executor,
        http_client,
        asset.url,
        Some(asset.sha256),
        &install_dir,
        github_releases::AssetKind::TarGz,
    )
    .await
    .context("downloading the llama.cpp server release")?;

    anyhow::ensure!(
        server_path.is_file(),
        "llama-server missing after extracting {}",
        asset.url
    );
    util::fs::make_file_executable(&server_path)
        .await
        .with_context(|| format!("making {server_path:?} executable"))?;
    Ok(server_path)
}

// ---------------------------------------------------------------------------
// Manager entity
// ---------------------------------------------------------------------------

/// Observable lifecycle state of the managed local server, surfaced to the UI.
#[derive(Clone, Debug, Default, PartialEq)]
pub enum ManagerStatus {
    /// Managed mode is off; nothing is running.
    #[default]
    Idle,
    /// Provisioning the `llama-server` binary.
    Preparing,
    /// Downloading the model weights.
    Downloading {
        model: String,
        received: u64,
        total: Option<u64>,
    },
    /// Server spawned; waiting for the model to finish loading.
    Starting { model: String },
    /// Server is up and serving on `port`.
    Ready { model: String, port: u16 },
    /// Something failed; `message` is user-facing.
    Error { message: String },
    /// This platform can't run Local Models in phase 1.
    Unsupported,
}

/// Which managed server a lifecycle operation targets. The chat and embedding
/// servers run independently: separate processes, ports, status machines, and
/// generations, sharing only the provisioning/download plumbing.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum ServerSlot {
    Chat,
    Embedding,
}

pub struct LlamaManager {
    http_client: Arc<dyn HttpClient>,
    status: ManagerStatus,
    /// The model id the user wants running, or `None` when managed mode is off.
    desired: Option<String>,
    /// The model the picker is set to, mirrored from settings even while managed
    /// mode is off, so the UI can show the selection independent of run state.
    selected_model: String,
    /// The running server. Dropping it kills the process (see `ServerHandle`).
    server: Option<ServerHandle>,
    /// The active provisioning/supervision task. Held so it is cancelled when a
    /// newer run supersedes it.
    _run_task: Option<Task<()>>,
    /// Bumped on every desired-state change so a superseded task can detect that
    /// it is stale and avoid clobbering newer state.
    generation: usize,
    /// The embedding server's independent lifecycle (feature-driven by the
    /// semantic-search indexer rather than by user settings).
    embedding_status: ManagerStatus,
    embedding_server: Option<ServerHandle>,
    _embedding_run_task: Option<Task<()>>,
    embedding_generation: usize,
    _quit_subscription: gpui::Subscription,
}

struct GlobalLlamaManager(Entity<LlamaManager>);
impl Global for GlobalLlamaManager {}

/// Installs the global `LlamaManager`. Idempotent; call once during startup
/// before the language-model providers are registered.
pub fn init(http_client: Arc<dyn HttpClient>, cx: &mut App) {
    if cx.has_global::<GlobalLlamaManager>() {
        return;
    }
    if platform_supported() {
        cx.background_spawn(async {
            reap_stray_servers();
            remove_superseded_files(&paths::data_dir().join("llama_cpp"));
        })
        .detach();
    }
    let manager = cx.new(|cx| LlamaManager::new(http_client, cx));
    cx.set_global(GlobalLlamaManager(manager));
}

/// Whether `command_line` is a managed `llama-server`: the executable is named
/// `llama-server` and some argument points into our `llama_cpp` data directory.
/// The `--model` argument always does — every managed model lives there — even
/// when the binary itself is the bundled one inside the app, so this matches
/// managed servers regardless of how the binary was provisioned, and never a
/// user's own llama.cpp install.
fn matches_managed_server(command_line: &[String], data_dir_marker: &str) -> bool {
    let Some(executable) = command_line.first() else {
        return false;
    };
    Path::new(executable)
        .file_name()
        .is_some_and(|name| name == server_bin_name())
        && command_line
            .iter()
            .any(|argument| argument.contains(data_dir_marker))
}

/// Kills managed `llama-server` processes orphaned by a previous app instance
/// that died without cleanup (crash or force-quit predating the stdin-pipe
/// watchdog, or any future watchdog failure), so stale servers are reaped on
/// launch instead of accumulating. A matching server is considered orphaned
/// when its parent is gone: reparented to init, or its recorded parent no
/// longer exists. Servers of a live instance keep that instance's watchdog
/// shell as their parent and are never touched.
fn reap_stray_servers() {
    use sysinfo::{ProcessRefreshKind, ProcessesToUpdate, RefreshKind, System, UpdateKind};

    let data_dir_marker = paths::data_dir()
        .join("llama_cpp")
        .to_string_lossy()
        .into_owned();
    let refresh = ProcessRefreshKind::nothing().with_cmd(UpdateKind::Always);
    let mut system = System::new_with_specifics(RefreshKind::nothing().with_processes(refresh));
    system.refresh_processes_specifics(ProcessesToUpdate::All, true, refresh);

    for (pid, process) in system.processes() {
        let command_line: Vec<String> = process
            .cmd()
            .iter()
            .map(|argument| argument.to_string_lossy().into_owned())
            .collect();
        if !matches_managed_server(&command_line, &data_dir_marker) {
            continue;
        }
        let orphaned = match process.parent() {
            None => true,
            Some(parent) => parent.as_u32() == 1 || system.process(parent).is_none(),
        };
        if !orphaned {
            continue;
        }
        if process.kill() {
            log::warn!(
                "killed a stray managed llama-server (pid {pid}) left behind by a previous session"
            );
        } else {
            log::warn!("failed to kill a stray managed llama-server (pid {pid})");
        }
    }
}

/// Model files earlier releases downloaded that nothing uses any more. The
/// embedding model isn't user-selectable, so a replaced one is dead weight.
/// Gemma 3 chat models are not listed: an existing setup may still run one, so
/// they go only after a switch (see [`remove_legacy_chat_models`]).
const RETIRED_MODEL_FILES: &[&str] = &[
    // EmbeddingGemma 300M, replaced by EmbeddingGemma 2 (#133).
    "embeddinggemma-300m-qat-Q8_0.gguf",
];

/// Deletes what earlier releases left in `llama_dir` (the `llama_cpp` data
/// directory): `llama-server` installs for other llama.cpp versions, and
/// [`RETIRED_MODEL_FILES`] plus any partial download of them. Runs once at
/// launch, after [`reap_stray_servers`]. Best-effort: a failure is logged and
/// retried on the next launch.
///
/// Only directories named like a llama.cpp release tag (`b` and digits) are
/// touched, so `models/` and anything a user put there are left alone. If an
/// older PaddleBoard is running at the same time, its server keeps working
/// (an open binary survives deletion on macOS and Linux) and that version
/// re-downloads its install the next time it starts one.
fn remove_superseded_files(llama_dir: &Path) {
    let Ok(entries) = std::fs::read_dir(llama_dir) else {
        return;
    };
    for entry in entries.flatten() {
        let name = entry.file_name();
        let Some(name) = name.to_str() else {
            continue;
        };
        if !is_llama_cpp_tag(name) || name == LLAMA_CPP_VERSION {
            continue;
        }
        if !entry.file_type().is_ok_and(|file_type| file_type.is_dir()) {
            continue;
        }
        let path = entry.path();
        match std::fs::remove_dir_all(&path) {
            Ok(()) => log::info!("removed superseded llama.cpp install {path:?}"),
            Err(error) => {
                log::warn!("failed to remove superseded llama.cpp install {path:?}: {error}")
            }
        }
    }

    remove_model_files(
        &llama_dir.join("models"),
        RETIRED_MODEL_FILES.iter().copied(),
    );
}

/// Deletes the Gemma 3 GGUFs in `models_dir`. Called only once a Gemma 4 chat
/// server is ready: the picker no longer offers Gemma 3, so after a switch the
/// file can never be used again. Waiting for a running Gemma 4 server, rather
/// than reading the selected id, is deliberate: before the settings file has
/// loaded the selection is the default (Gemma 4) even for a Gemma 3 user,
/// but a server only starts once settings say Local Models are on, and then
/// the model comes from the same settings.
fn remove_legacy_chat_models(models_dir: &Path) {
    remove_model_files(models_dir, LEGACY_CATALOG.iter().map(|model| model.file));
}

fn frees_legacy_chat_models(slot: ServerSlot, model: &CatalogModel) -> bool {
    slot == ServerSlot::Chat && CATALOG.iter().any(|current| current.id == model.id)
}

/// Removes each of `files`, and any partial download of it, from `models_dir`.
fn remove_model_files<'a>(models_dir: &Path, files: impl IntoIterator<Item = &'a str>) {
    for file in files {
        for name in [file.to_string(), format!("{file}.partial")] {
            let path = models_dir.join(name);
            match std::fs::remove_file(&path) {
                Ok(()) => log::info!("removed unused model file {path:?}"),
                Err(error) if error.kind() == std::io::ErrorKind::NotFound => {}
                Err(error) => log::warn!("failed to remove unused model file {path:?}: {error}"),
            }
        }
    }
}

/// Whether `name` looks like a llama.cpp release tag such as `b12818`.
fn is_llama_cpp_tag(name: &str) -> bool {
    name.strip_prefix('b').is_some_and(|digits| {
        !digits.is_empty() && digits.bytes().all(|byte| byte.is_ascii_digit())
    })
}

/// The global manager, if [`init`] has run.
pub fn manager(cx: &App) -> Option<Entity<LlamaManager>> {
    cx.try_global::<GlobalLlamaManager>()
        .map(|global| global.0.clone())
}

impl LlamaManager {
    fn new(http_client: Arc<dyn HttpClient>, cx: &mut Context<Self>) -> Self {
        // The stdin-pipe watchdog already covers every exit path (the pipe
        // closes even on SIGKILL), but killing explicitly on a graceful quit is
        // immediate rather than waiting on the watchdog's read to wake.
        let quit_subscription = cx.on_app_quit(|this, _cx| {
            this.server = None;
            this.embedding_server = None;
            async {}
        });
        Self {
            http_client,
            status: if platform_supported() {
                ManagerStatus::Idle
            } else {
                ManagerStatus::Unsupported
            },
            desired: None,
            selected_model: recommended_model_id().to_string(),
            server: None,
            _run_task: None,
            generation: 0,
            embedding_status: if platform_supported() {
                ManagerStatus::Idle
            } else {
                ManagerStatus::Unsupported
            },
            embedding_server: None,
            _embedding_run_task: None,
            embedding_generation: 0,
            _quit_subscription: quit_subscription,
        }
    }

    pub fn status(&self) -> &ManagerStatus {
        &self.status
    }

    /// Whether managed mode is currently on.
    pub fn is_enabled(&self) -> bool {
        self.desired.is_some()
    }

    /// The model id the picker should show as selected.
    pub fn selected_model(&self) -> &str {
        &self.selected_model
    }

    /// The loopback port the managed server is serving on, once ready.
    pub fn ready_port(&self) -> Option<u16> {
        match &self.status {
            ManagerStatus::Ready { port, .. } => Some(*port),
            _ => None,
        }
    }

    /// Lifecycle state of the managed embedding server.
    pub fn embedding_status(&self) -> &ManagerStatus {
        &self.embedding_status
    }

    /// The loopback port serving `/v1/embeddings`, once ready.
    pub fn embedding_ready_port(&self) -> Option<u16> {
        match &self.embedding_status {
            ManagerStatus::Ready { port, .. } => Some(*port),
            _ => None,
        }
    }

    /// Starts (or restarts) the managed embedding server. Idempotent while the
    /// requested model is already starting or ready. Driven by features that
    /// need embeddings (the semantic-search indexer), not by user settings.
    pub fn ensure_embedding_running(&mut self, model_id: &str, cx: &mut Context<Self>) {
        match &self.embedding_status {
            ManagerStatus::Ready { model, .. }
            | ManagerStatus::Starting { model }
            | ManagerStatus::Downloading { model, .. }
                if model == model_id =>
            {
                return;
            }
            _ => {}
        }
        let Some(model) = embedding_catalog_model(model_id) else {
            self.embedding_status = ManagerStatus::Error {
                message: format!("Unknown local embedding model \"{model_id}\""),
            };
            cx.notify();
            return;
        };
        self.start_slot(ServerSlot::Embedding, *model, cx);
    }

    /// Stops the managed embedding server and returns the slot to `Idle`.
    pub fn stop_embedding(&mut self, cx: &mut Context<Self>) {
        self.embedding_generation += 1;
        self._embedding_run_task = None;
        self.embedding_server = None;
        self.embedding_status = ManagerStatus::Idle;
        cx.notify();
    }

    fn slot_generation(&self, slot: ServerSlot) -> usize {
        match slot {
            ServerSlot::Chat => self.generation,
            ServerSlot::Embedding => self.embedding_generation,
        }
    }

    fn set_slot_status(&mut self, slot: ServerSlot, status: ManagerStatus) {
        match slot {
            ServerSlot::Chat => self.status = status,
            ServerSlot::Embedding => self.embedding_status = status,
        }
    }

    fn store_slot_server(&mut self, slot: ServerSlot, server: Option<ServerHandle>) {
        match slot {
            ServerSlot::Chat => self.server = server,
            ServerSlot::Embedding => self.embedding_server = server,
        }
    }

    /// Applies the managed settings: records the selected model, and starts or
    /// stops the server so it matches `enabled`. Idempotent — an unchanged
    /// (enabled, model) pair does no work beyond mirroring the selection.
    pub fn set_managed(&mut self, enabled: bool, model_id: String, cx: &mut Context<Self>) {
        let desired = enabled.then(|| model_id.clone());
        let selection_changed = self.selected_model != model_id;
        self.selected_model = model_id;
        if self.desired != desired {
            self.desired = desired.clone();
            match desired {
                Some(id) => self.start(id, cx),
                None => self.stop(cx),
            }
        } else if selection_changed {
            cx.notify();
        }
    }

    /// Forces a (re)start of the given model, turning managed mode on. Used by the
    /// explicit "Download"/"Retry" action so it works even when the state is
    /// already `enabled` (e.g. retrying after an error).
    pub fn ensure_running(&mut self, model_id: String, cx: &mut Context<Self>) {
        self.selected_model = model_id.clone();
        self.desired = Some(model_id.clone());
        self.start(model_id, cx);
    }

    fn start(&mut self, model_id: String, cx: &mut Context<Self>) {
        let Some(model) = catalog_model(&model_id) else {
            self.status = ManagerStatus::Error {
                message: format!("Unknown local model \"{model_id}\""),
            };
            cx.notify();
            return;
        };
        self.start_slot(ServerSlot::Chat, *model, cx);
    }

    fn start_slot(&mut self, slot: ServerSlot, model: CatalogModel, cx: &mut Context<Self>) {
        if !platform_supported() {
            self.store_slot_server(slot, None);
            self.set_slot_status(slot, ManagerStatus::Unsupported);
            match slot {
                ServerSlot::Chat => self._run_task = None,
                ServerSlot::Embedding => self._embedding_run_task = None,
            }
            cx.notify();
            return;
        }

        let generation = match slot {
            ServerSlot::Chat => {
                self.generation += 1;
                self.generation
            }
            ServerSlot::Embedding => {
                self.embedding_generation += 1;
                self.embedding_generation
            }
        };
        // Kill any running server in this slot before switching models.
        self.store_slot_server(slot, None);
        self.set_slot_status(slot, ManagerStatus::Preparing);
        cx.notify();

        let http_client = self.http_client.clone();
        let task = cx.spawn(async move |this, cx| {
            if let Err(error) = run(this.clone(), http_client, model, slot, generation, cx).await {
                log::error!("Local Models manager failed ({slot:?}): {error:#}");
                this.update(cx, |this, cx| {
                    this.fail(slot, generation, format!("{error:#}"), cx)
                })
                .ok();
            }
        });
        match slot {
            ServerSlot::Chat => self._run_task = Some(task),
            ServerSlot::Embedding => self._embedding_run_task = Some(task),
        }
    }

    /// Records a failure for `generation` in `slot`: drops any server handle
    /// this run stored — killing an unhealthy `llama-server` (e.g. one that
    /// spawned but never became ready) rather than leaking its RAM/GPU/port —
    /// and surfaces `message` to the UI. Guarded by generation so a superseded
    /// run never clobbers newer state.
    fn fail(&mut self, slot: ServerSlot, generation: usize, message: String, cx: &mut Context<Self>) {
        if self.slot_generation(slot) != generation {
            return;
        }
        self.store_slot_server(slot, None);
        self.set_slot_status(slot, ManagerStatus::Error { message });
        cx.notify();
    }

    fn stop(&mut self, cx: &mut Context<Self>) {
        // Bump the generation so any in-flight run sees itself as stale.
        self.generation += 1;
        self._run_task = None;
        self.server = None;
        self.status = ManagerStatus::Idle;
        cx.notify();
    }
}

/// True while `generation` is still the current generation for `slot`.
fn is_current(
    this: &WeakEntity<LlamaManager>,
    slot: ServerSlot,
    generation: usize,
    cx: &mut AsyncApp,
) -> bool {
    this.update(cx, |this, _| this.slot_generation(slot) == generation)
        .unwrap_or(false)
}

/// Provisions the binary, ensures the model is present (downloading with
/// progress), spawns the server, and waits for it to become ready. Every state
/// write is guarded by `generation` so a superseded run never clobbers newer
/// state.
async fn run(
    this: WeakEntity<LlamaManager>,
    http_client: Arc<dyn HttpClient>,
    model: CatalogModel,
    slot: ServerSlot,
    generation: usize,
    cx: &mut AsyncApp,
) -> Result<()> {
    let binary = resolve_or_install_server(cx.background_executor(), http_client.clone())
        .await
        .context("preparing the local model runtime")?;
    if !is_current(&this, slot, generation, cx) {
        return Ok(());
    }

    let model_path = model_path(&model);
    // Re-verify the pinned SHA-256 of any cached file before launching: a
    // size-only match can still be corrupt, and handing a bad file to
    // llama-server fails opaquely much later. On mismatch, delete and re-download.
    if !verify_cached_model(&model_path, &model).await? {
        // Remove a present-but-unverified file first, so a corrupt cache can
        // never be launched even if the re-download is later interrupted.
        if smol::fs::metadata(&model_path).await.is_ok() {
            log::warn!(
                "cached local model {} failed SHA-256 verification; re-downloading",
                model.id
            );
            if let Err(error) = smol::fs::remove_file(&model_path).await {
                log::warn!("failed to remove unverified cached model {model_path:?}: {error:?}");
            }
        }
        let mut progress_cx = cx.clone();
        let progress_this = this.clone();
        let mut last_reported: u64 = 0;
        download_file_with_progress(
            http_client.as_ref(),
            &model.download_url(),
            &model_path,
            Some(model.sha256),
            Some(model.size_bytes),
            move |progress| {
                // Throttle to ~every 4 MiB (plus the final tick) so a multi-GB
                // download doesn't drive thousands of re-renders.
                let is_final = Some(progress.received) == progress.total;
                if !is_final && progress.received.saturating_sub(last_reported) < 4 * 1024 * 1024 {
                    return;
                }
                last_reported = progress.received;
                progress_this
                    .update(&mut progress_cx, |this, cx| {
                        if this.slot_generation(slot) == generation {
                            this.set_slot_status(
                                slot,
                                ManagerStatus::Downloading {
                                    model: model.id.to_string(),
                                    received: progress.received,
                                    total: progress.total,
                                },
                            );
                            cx.notify();
                        }
                    })
                    .ok();
            },
        )
        .await
        .context("downloading the model")?;
    }
    if !is_current(&this, slot, generation, cx) {
        return Ok(());
    }

    let port = server::find_free_port()?;
    let handle = match slot {
        ServerSlot::Chat => {
            let context_size = server_context_size(&model, total_memory_bytes());
            log::info!(
                "starting local model {} with a {context_size}-token window",
                model.id
            );
            server::spawn_llama_server(&binary, &model_path, port, context_size)?
        }
        ServerSlot::Embedding => {
            server::spawn_llama_embedding_server(&binary, &model_path, port, model.context_size)?
        }
    };

    // Store the handle only if this run is still current; otherwise let it drop
    // here, which kills the just-spawned process.
    let mut handle = Some(handle);
    let stored = this.update(cx, |this, cx| {
        if this.slot_generation(slot) != generation {
            return false;
        }
        let handle = handle.take();
        this.store_slot_server(slot, handle);
        this.set_slot_status(
            slot,
            ManagerStatus::Starting {
                model: model.id.to_string(),
            },
        );
        cx.notify();
        true
    })?;
    if !stored {
        return Ok(());
    }

    let health_client = http_client.clone();
    // Schedule the poll delay on the GPUI background executor (the project
    // disallows `smol::Timer::after`).
    let background_executor = cx.background_executor().clone();
    server::poll_until_ready(
        READINESS_TIMEOUT,
        || {
            let health_client = health_client.clone();
            async move { server::health_ready(health_client.as_ref(), port).await }
        },
        || background_executor.timer(READINESS_POLL_INTERVAL),
    )
    .await
    .context("waiting for the model to load")?;
    if !is_current(&this, slot, generation, cx) {
        return Ok(());
    }

    this.update(cx, |this, cx| {
        if this.slot_generation(slot) == generation {
            this.set_slot_status(
                slot,
                ManagerStatus::Ready {
                    model: model.id.to_string(),
                    port,
                },
            );
            cx.notify();
        }
    })?;
    if frees_legacy_chat_models(slot, &model) {
        cx.background_spawn(async { remove_legacy_chat_models(&models_dir()) })
            .detach();
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    const GIB: u64 = 1024 * 1024 * 1024;

    #[test]
    fn superseded_installs_and_retired_models_are_removed() {
        let temp_dir = tempfile::tempdir().unwrap();
        let llama_dir = temp_dir.path();
        let models = llama_dir.join("models");
        std::fs::create_dir_all(&models).unwrap();
        for version in ["b9874", super::LLAMA_CPP_VERSION] {
            let server_dir = llama_dir.join(version).join(format!("llama-{version}"));
            std::fs::create_dir_all(&server_dir).unwrap();
            std::fs::write(server_dir.join("llama-server"), "binary").unwrap();
        }
        std::fs::create_dir_all(llama_dir.join("backup")).unwrap();
        std::fs::create_dir_all(llama_dir.join("b12x")).unwrap();
        std::fs::write(llama_dir.join("b1234"), "a file, not an install").unwrap();
        for file in [
            "embeddinggemma-300m-qat-Q8_0.gguf",
            "embeddinggemma-300m-qat-Q8_0.gguf.partial",
            "embeddinggemma-2-Q8_0.gguf",
            "gemma-3-4b-it-Q4_K_M.gguf",
            "gemma-4-E4B-it-Q4_K_M.gguf",
        ] {
            std::fs::write(models.join(file), "weights").unwrap();
        }

        super::remove_superseded_files(llama_dir);

        assert!(!llama_dir.join("b9874").exists());
        assert!(llama_dir.join(super::LLAMA_CPP_VERSION).is_dir());
        assert!(llama_dir.join("backup").is_dir());
        assert!(llama_dir.join("b12x").is_dir());
        assert!(llama_dir.join("b1234").is_file());
        assert!(!models.join("embeddinggemma-300m-qat-Q8_0.gguf").exists());
        assert!(
            !models
                .join("embeddinggemma-300m-qat-Q8_0.gguf.partial")
                .exists()
        );
        for kept in [
            "embeddinggemma-2-Q8_0.gguf",
            "gemma-3-4b-it-Q4_K_M.gguf",
            "gemma-4-E4B-it-Q4_K_M.gguf",
        ] {
            assert!(models.join(kept).is_file(), "{kept} should be kept");
        }

        // A missing directory is not an error.
        super::remove_superseded_files(&llama_dir.join("missing"));
    }

    #[test]
    fn legacy_chat_models_are_removed_and_current_ones_kept() {
        let temp_dir = tempfile::tempdir().unwrap();
        let models = temp_dir.path();
        let mut kept: Vec<&str> = super::CATALOG.iter().map(|model| model.file).collect();
        kept.extend(super::EMBEDDING_CATALOG.iter().map(|model| model.file));
        for model in super::LEGACY_CATALOG {
            std::fs::write(models.join(model.file), "weights").unwrap();
            std::fs::write(models.join(format!("{}.partial", model.file)), "half").unwrap();
        }
        for file in &kept {
            std::fs::write(models.join(file), "weights").unwrap();
        }

        super::remove_legacy_chat_models(models);

        for model in super::LEGACY_CATALOG {
            assert!(
                !models.join(model.file).exists(),
                "{} should be gone",
                model.file
            );
            assert!(!models.join(format!("{}.partial", model.file)).exists());
        }
        for file in kept {
            assert!(models.join(file).is_file(), "{file} should be kept");
        }
    }

    #[test]
    fn only_a_gemma_4_chat_server_frees_legacy_models() {
        use super::ServerSlot::{Chat, Embedding};
        for model in super::CATALOG {
            assert!(super::frees_legacy_chat_models(Chat, model));
            assert!(!super::frees_legacy_chat_models(Embedding, model));
        }
        for model in super::LEGACY_CATALOG.iter().chain(super::EMBEDDING_CATALOG) {
            assert!(!super::frees_legacy_chat_models(Chat, model));
        }
    }

    #[test]
    fn retired_models_are_not_in_any_catalog() {
        for file in super::RETIRED_MODEL_FILES {
            assert!(
                super::CATALOG
                    .iter()
                    .chain(super::LEGACY_CATALOG)
                    .chain(super::EMBEDDING_CATALOG)
                    .all(|model| model.file != *file),
                "{file} is retired but still in a catalog"
            );
        }
    }

    #[test]
    fn chat_servers_get_the_trained_window_with_enough_memory() {
        for model in super::CATALOG {
            assert_eq!(
                super::server_context_size(model, 16 * GIB),
                model.context_size
            );
            assert_eq!(
                super::server_context_size(model, 64 * GIB),
                model.context_size
            );
        }
    }

    #[test]
    fn the_default_model_can_auto_compact_with_enough_memory() {
        let window = super::server_context_size(super::default_model(), 16 * GIB);
        assert!(u64::from(window) >= MIN_COMPACTION_CONTEXT_WINDOW);
    }

    #[test]
    fn low_memory_machines_get_a_capped_window() {
        let default = super::default_model();
        assert_eq!(super::server_context_size(default, 8 * GIB), 32_768);
        let tiny = super::catalog_model("gemma-3-1b").unwrap();
        assert_eq!(super::server_context_size(tiny, 8 * GIB), tiny.context_size);
    }

    #[test]
    fn low_memory_machines_default_to_the_smaller_gemma_4() {
        assert_eq!(
            super::default_model_id_for(8 * GIB),
            super::LOW_MEMORY_MODEL_ID
        );
        assert_eq!(
            super::default_model_id_for(16 * GIB),
            super::DEFAULT_MODEL_ID
        );
        assert_eq!(super::default_model_id_for(0), super::DEFAULT_MODEL_ID);
        assert!(super::catalog_model(super::LOW_MEMORY_MODEL_ID).is_some());
    }

    #[test]
    fn unreadable_memory_is_treated_as_enough() {
        let default = super::default_model();
        assert_eq!(super::server_context_size(default, 0), default.context_size);
    }

    /// `agent::MIN_COMPACTION_CONTEXT_WINDOW`; this crate can't depend on
    /// `agent`, so the value is repeated here.
    const MIN_COMPACTION_CONTEXT_WINDOW: u64 = 80_000;

    use super::*;

    #[test]
    fn catalog_resolution() {
        assert_eq!(catalog_model("gemma-4-e4b").unwrap().id, "gemma-4-e4b");
        assert_eq!(catalog_model("gemma-4-e2b").unwrap().id, "gemma-4-e2b");
        // Ids persisted by earlier versions must keep resolving, without the
        // picker offering them.
        assert_eq!(catalog_model("gemma-3-4b").unwrap().id, "gemma-3-4b");
        assert_eq!(catalog_model("gemma-3-1b").unwrap().id, "gemma-3-1b");
        assert!(catalog_model("does-not-exist").is_none());
        assert!(CATALOG.iter().all(|model| model.id.starts_with("gemma-4-")));
        assert!(
            LEGACY_CATALOG
                .iter()
                .all(|model| model.id.starts_with("gemma-3-"))
        );
        assert_eq!(default_model().id, DEFAULT_MODEL_ID);
    }

    #[test]
    fn embedding_catalog_is_separate_from_the_chat_catalog() {
        assert_eq!(
            default_embedding_model().id,
            DEFAULT_EMBEDDING_MODEL_ID,
            "the default embedding id resolves"
        );
        // The chat picker must never see embedding models, and vice versa.
        assert!(catalog_model(DEFAULT_EMBEDDING_MODEL_ID).is_none());
        for chat_model in CATALOG {
            assert!(embedding_catalog_model(chat_model.id).is_none());
        }
        let model = default_embedding_model();
        assert!(model.download_url().contains("/resolve/main/"));
        assert!(model.approx_size_gb() < 0.5, "embedding model stays tiny");
    }

    // Failing the embedding slot must not touch the chat slot's state (and the
    // other way around) — the two lifecycles are independent.
    #[gpui::test]
    async fn embedding_failure_does_not_clobber_the_chat_slot(cx: &mut gpui::TestAppContext) {
        let manager = cx.new(|cx| LlamaManager::new(Arc::new(UnusedHttpClient), cx));

        let (chat_generation, embedding_generation) = manager.update(cx, |manager, _| {
            manager.status = ManagerStatus::Ready {
                model: "gemma-3-4b".into(),
                port: 12345,
            };
            (manager.generation, manager.embedding_generation)
        });

        manager.update(cx, |manager, cx| {
            manager.fail(
                ServerSlot::Embedding,
                embedding_generation,
                "embedding model failed to load".to_string(),
                cx,
            );
        });

        manager.read_with(cx, |manager, _| {
            assert!(
                matches!(manager.status, ManagerStatus::Ready { port: 12345, .. }),
                "the chat slot must be untouched by an embedding failure"
            );
            assert!(matches!(
                manager.embedding_status,
                ManagerStatus::Error { .. }
            ));
            assert_eq!(manager.embedding_ready_port(), None);
            assert_eq!(manager.ready_port(), Some(12345));
        });

        // And a stale-generation chat failure must not clobber the embedding slot.
        manager.update(cx, |manager, cx| {
            manager.fail(
                ServerSlot::Chat,
                chat_generation + 1,
                "stale".to_string(),
                cx,
            );
        });
        manager.read_with(cx, |manager, _| {
            assert!(matches!(manager.status, ManagerStatus::Ready { .. }));
        });
    }

    #[test]
    fn stray_sweep_matches_only_managed_servers() {
        let marker = "/Users/jay/Library/Application Support/PaddleBoard/llama_cpp";
        let argument = |text: &str| text.to_string();

        // The exact shape of the observed orphans: data-dir binary + data-dir model.
        let orphan = vec![
            argument(&format!("{marker}/b12818/llama-b12818/llama-server")),
            argument("--host"),
            argument("127.0.0.1"),
            argument("--port"),
            argument("57791"),
            argument("--model"),
            argument(&format!("{marker}/models/embeddinggemma-2-Q8_0.gguf")),
            argument("--ctx-size"),
            argument("2048"),
            argument("--embeddings"),
        ];
        assert!(matches_managed_server(&orphan, marker));

        // A bundled binary still matches through its --model argument.
        let bundled = vec![
            argument("/Applications/PaddleBoard.app/Contents/MacOS/llama/llama-server"),
            argument("--model"),
            argument(&format!("{marker}/models/gemma-3-4b-it-Q4_K_M.gguf")),
        ];
        assert!(matches_managed_server(&bundled, marker));

        // A user's own llama.cpp install must never be touched.
        let unrelated = vec![
            argument("/opt/homebrew/bin/llama-server"),
            argument("--model"),
            argument("/Users/jay/models/own.gguf"),
        ];
        assert!(!matches_managed_server(&unrelated, marker));

        // The watchdog shell wrapper references the same paths but is not the
        // server (argv[0] is sh); killing it would orphan its child.
        let watchdog = vec![
            argument("/bin/sh"),
            argument("-c"),
            argument("\"$0\" \"$@\" &"),
            argument(&format!("{marker}/b12818/llama-b12818/llama-server")),
            argument("--model"),
            argument(&format!("{marker}/models/gemma-3-4b-it-Q4_K_M.gguf")),
        ];
        assert!(!matches_managed_server(&watchdog, marker));

        assert!(!matches_managed_server(&[], marker));
    }

    // A graceful quit must kill both managed servers even though the process
    // is about to exit anyway — deterministic teardown, not watchdog latency.
    #[cfg(unix)]
    #[gpui::test]
    async fn app_quit_kills_the_managed_servers(cx: &mut gpui::TestAppContext) {
        let manager = cx.new(|cx| LlamaManager::new(Arc::new(UnusedHttpClient), cx));

        let mut command = std::process::Command::new("sleep");
        command.arg("300");
        let handle = ServerHandle::spawn_for_test(command).unwrap();
        let pid = handle.pid();
        assert!(process_is_alive(pid));

        manager.update(cx, |manager, _| {
            manager.embedding_server = Some(handle);
        });

        cx.update(|cx| cx.shutdown());

        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(5);
        while process_is_alive(pid) {
            assert!(
                std::time::Instant::now() < deadline,
                "the managed server should be killed by the on_app_quit handler"
            );
            std::thread::sleep(std::time::Duration::from_millis(50));
        }
    }

    #[test]
    fn download_url_targets_hugging_face_resolve() {
        let model = catalog_model("gemma-3-1b").unwrap();
        assert_eq!(
            model.download_url(),
            "https://huggingface.co/unsloth/gemma-3-1b-it-GGUF/resolve/main/gemma-3-1b-it-Q4_K_M.gguf"
        );
    }

    #[test]
    fn one_gigabyte_ish_reports_reasonable_size() {
        let model = catalog_model("gemma-3-4b").unwrap();
        assert!((model.approx_size_gb() - 2.49).abs() < 0.05);
    }

    // A size-matching but hash-mismatching cached file must be rejected (and so
    // re-fetched by `run`), never handed straight to llama-server.
    #[test]
    fn cached_model_verification_rejects_size_match_hash_mismatch() {
        futures::executor::block_on(async {
            let temp_dir = tempfile::tempdir().unwrap();
            let path = temp_dir.path().join("model.gguf");
            let bytes = b"not the genuine weights".to_vec();
            smol::fs::write(&path, &bytes).await.unwrap();

            let model = CatalogModel {
                id: "test",
                display_name: "Test",
                description: "",
                repo: "owner/repo",
                file: "model.gguf",
                // Length matches the bytes on disk, so the size-only check passes...
                size_bytes: bytes.len() as u64,
                context_size: 2048,
                // ...but this pin is for different bytes.
                sha256: "0000000000000000000000000000000000000000000000000000000000000000",
            };

            assert!(
                model_present(&path, model.size_bytes).await,
                "the size-only check should be fooled by the matching length"
            );
            assert!(
                !verify_cached_model(&path, &model).await.unwrap(),
                "hash re-verification must reject the corrupt cache"
            );

            // sha256_file reports the true digest of the bytes on disk, so a pin
            // equal to it would verify as valid.
            let actual = sha256_file(&path).await.unwrap();
            assert_eq!(actual, format!("{:x}", Sha256::digest(&bytes)));
        });
    }

    struct UnusedHttpClient;

    impl HttpClient for UnusedHttpClient {
        fn send(
            &self,
            _request: http_client::http::Request<http_client::AsyncBody>,
        ) -> futures::future::BoxFuture<
            'static,
            Result<http_client::Response<http_client::AsyncBody>>,
        > {
            Box::pin(async { anyhow::bail!("the http client is unused in this test") })
        }

        fn user_agent(&self) -> Option<&http_client::http::HeaderValue> {
            None
        }

        fn proxy(&self) -> Option<&url::Url> {
            None
        }
    }

    #[cfg(unix)]
    fn process_is_alive(pid: u32) -> bool {
        // `kill(pid, 0)` performs no signal delivery but reports (via ESRCH)
        // whether a process with that pid still exists.
        unsafe { libc::kill(pid as libc::pid_t, 0) == 0 }
    }

    // A run that stores its server handle and then fails (e.g. the readiness poll
    // times out) must clear `self.server`, so the unhealthy process is dropped
    // (and killed) instead of leaking its RAM/GPU/port.
    #[cfg(unix)]
    #[gpui::test]
    async fn readiness_failure_clears_and_kills_the_server(cx: &mut gpui::TestAppContext) {
        let manager = cx.new(|cx| LlamaManager::new(Arc::new(UnusedHttpClient), cx));

        // A cheap long-lived process stands in for a spawned-but-never-ready
        // llama-server, as if `run` had just stored its handle.
        let mut command = std::process::Command::new("sleep");
        command.arg("300");
        let handle = ServerHandle::spawn_for_test(command).unwrap();
        let pid = handle.pid();
        assert!(process_is_alive(pid), "the stand-in server should be running");

        let generation = manager.update(cx, |manager, _| {
            manager.server = Some(handle);
            manager.generation
        });

        manager.update(cx, |manager, cx| {
            manager.fail(
                ServerSlot::Chat,
                generation,
                "timed out waiting for the model".to_string(),
                cx,
            );
        });

        manager.read_with(cx, |manager, _| {
            assert!(
                manager.server.is_none(),
                "the leaked server handle must be cleared on failure"
            );
            assert!(matches!(manager.status, ManagerStatus::Error { .. }));
        });

        // Dropping the handle SIGKILLs the process group; wait for it to die.
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(5);
        while process_is_alive(pid) {
            assert!(
                std::time::Instant::now() < deadline,
                "the unhealthy llama-server process should be killed after clearing the handle"
            );
            std::thread::sleep(std::time::Duration::from_millis(50));
        }
    }
}
