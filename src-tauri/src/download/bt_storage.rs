//! ARC-62: librqbit's synchronous storage can survive its session's cancellation signal.

use super::lifecycle::{Lease, Resources};
use super::{GlobalSpeedLimiter, ThrottleError};
use librqbit::{
    storage::{
        filesystem::FilesystemStorageFactory, BoxStorageFactory, StorageFactory, StorageFactoryExt,
        TorrentStorage,
    },
    ManagedTorrentShared, TorrentMetadata,
};
use std::{
    fs::OpenOptions,
    io::{ErrorKind, IoSlice},
    path::{Component, Path, PathBuf},
    sync::Arc,
};
use tokio_util::sync::CancellationToken;

/// ARC-77: whether this task may open files that already exist at its torrent
/// paths.
///
/// librqbit opens every file of the torrent during `add_torrent` (paused or
/// not) with `create(true).truncate(false)` when `overwrite` is set, so a
/// user's `README.md` in the save directory would be written over in place.
/// A task that has never materialised its files must claim every path with
/// `create_new`; only a task resuming or seeding its own files reuses them.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum BtOutputClaim {
    /// First run: every torrent path must be free; this task creates them.
    ClaimNewFiles,
    /// Resume or seed: the files at the torrent paths are this task's own.
    ReuseExisting,
}

/// Why storage initialisation refused a torrent's output paths. Carried
/// through librqbit's error chain so the engine can report a stable code.
#[derive(Debug)]
pub(super) struct BtOutputRejection {
    pub code: &'static str,
    pub path: PathBuf,
}

impl std::fmt::Display for BtOutputRejection {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self.code {
            BT_OUTPUT_CONFLICT => write!(
                f,
                "{} already exists and does not belong to this torrent task",
                self.path.display()
            ),
            _ => write!(
                f,
                "torrent path {} is not a safe relative path",
                self.path.display()
            ),
        }
    }
}

impl std::error::Error for BtOutputRejection {}

pub(super) const BT_OUTPUT_CONFLICT: &str = "bt_output_conflict";
pub(super) const BT_UNSAFE_PATH: &str = "bt_unsafe_path";

/// Find a [`BtOutputRejection`] anywhere in an error's source chain
/// (librqbit wraps the storage error in context and its `ApiError`).
pub(super) fn find_output_rejection<'a>(
    error: &'a (dyn std::error::Error + 'static),
) -> Option<&'a BtOutputRejection> {
    let mut current = Some(error);
    while let Some(error) = current {
        if let Some(rejection) = error.downcast_ref::<BtOutputRejection>() {
            return Some(rejection);
        }
        current = error.source();
    }
    None
}

#[derive(Clone)]
pub(super) struct OwnedFilesystemFactory {
    output_folder: PathBuf,
    claim: BtOutputClaim,
    lease: Option<Arc<Lease>>,
    shared_limiter: Arc<GlobalSpeedLimiter>,
    upload_limiter: Arc<GlobalSpeedLimiter>,
    upload_active: Arc<std::sync::atomic::AtomicBool>,
    cancel_token: CancellationToken,
}

impl OwnedFilesystemFactory {
    /// `output_folder` must be the folder the torrent is added with (the
    /// session default and the task's save directory are the same path);
    /// librqbit keeps its own copy private.
    pub fn new(
        output_folder: PathBuf,
        claim: BtOutputClaim,
        shared_limiter: Arc<GlobalSpeedLimiter>,
        upload_limiter: Arc<GlobalSpeedLimiter>,
        upload_active: Arc<std::sync::atomic::AtomicBool>,
        cancel_token: CancellationToken,
    ) -> Self {
        Self {
            output_folder,
            claim,
            lease: Resources::current().map(|owner| Arc::new(owner.lease())),
            shared_limiter,
            upload_limiter,
            upload_active,
            cancel_token,
        }
    }
}

impl StorageFactory for OwnedFilesystemFactory {
    type Storage = OwnedStorage;
    fn create(
        &self,
        shared: &ManagedTorrentShared,
        metadata: &TorrentMetadata,
    ) -> anyhow::Result<OwnedStorage> {
        Ok(OwnedStorage {
            inner: Box::new(FilesystemStorageFactory::default().create(shared, metadata)?),
            output_folder: self.output_folder.clone(),
            claim: self.claim,
            lease: self.lease.clone(),
            shared_limiter: self.shared_limiter.clone(),
            upload_limiter: self.upload_limiter.clone(),
            upload_active: self.upload_active.clone(),
            cancel_token: self.cancel_token.clone(),
        })
    }
    fn clone_box(&self) -> BoxStorageFactory {
        self.clone().boxed()
    }
}

pub(super) struct OwnedStorage {
    // Field order closes the actual files before releasing their ownership.
    inner: Box<dyn TorrentStorage>,
    output_folder: PathBuf,
    claim: BtOutputClaim,
    lease: Option<Arc<Lease>>,
    shared_limiter: Arc<GlobalSpeedLimiter>,
    upload_limiter: Arc<GlobalSpeedLimiter>,
    upload_active: Arc<std::sync::atomic::AtomicBool>,
    cancel_token: CancellationToken,
}

impl TorrentStorage for OwnedStorage {
    fn init(
        &mut self,
        shared: &ManagedTorrentShared,
        metadata: &TorrentMetadata,
    ) -> anyhow::Result<()> {
        // SEC-22 before any file is touched; ARC-77 claims fresh paths before
        // librqbit opens them in place.
        let paths = output_paths(&self.output_folder, metadata)?;
        let claimed = match self.claim {
            BtOutputClaim::ClaimNewFiles => Some(ClaimedOutput::claim(&paths)?),
            BtOutputClaim::ReuseExisting => None,
        };
        let result = self.inner.init(shared, metadata);
        if result.is_err() {
            // The next run starts as a fresh claim again; leaving our empty
            // files behind would make it conflict with itself.
            if let Some(claimed) = claimed {
                claimed.roll_back();
            }
        }
        result
    }
    fn pread_exact(&self, file_id: usize, offset: u64, buf: &mut [u8]) -> anyhow::Result<()> {
        if self
            .upload_active
            .load(std::sync::atomic::Ordering::Acquire)
        {
            self.upload_limiter
                .throttle_blocking(buf.len(), &self.cancel_token)
                .map_err(|_| anyhow::anyhow!("BT upload throttling cancelled"))?;
        }
        self.inner.pread_exact(file_id, offset, buf)
    }
    fn pwrite_all(&self, file_id: usize, offset: u64, buf: &[u8]) -> anyhow::Result<()> {
        self.shared_limiter
            .throttle_blocking(buf.len(), &self.cancel_token)
            .map_err(|error| match error {
                ThrottleError::Cancelled => anyhow::anyhow!("BT download throttling cancelled"),
            })?;
        self.inner.pwrite_all(file_id, offset, buf)
    }
    fn pwrite_all_vectored(
        &self,
        file_id: usize,
        offset: u64,
        bufs: [IoSlice<'_>; 2],
    ) -> anyhow::Result<usize> {
        let total = bufs[0].len().saturating_add(bufs[1].len());
        self.shared_limiter
            .throttle_blocking(total, &self.cancel_token)
            .map_err(|error| match error {
                ThrottleError::Cancelled => anyhow::anyhow!("BT download throttling cancelled"),
            })?;
        self.inner.pwrite_all_vectored(file_id, offset, bufs)
    }
    fn remove_file(&self, file_id: usize, filename: &Path) -> anyhow::Result<()> {
        self.inner.remove_file(file_id, filename)
    }
    fn remove_directory_if_empty(&self, path: &Path) -> anyhow::Result<()> {
        self.inner.remove_directory_if_empty(path)
    }
    fn ensure_file_length(&self, file_id: usize, length: u64) -> anyhow::Result<()> {
        self.inner.ensure_file_length(file_id, length)
    }
    fn take(&self) -> anyhow::Result<Box<dyn TorrentStorage>> {
        Ok(Box::new(Self {
            inner: self.inner.take()?,
            output_folder: self.output_folder.clone(),
            claim: self.claim,
            lease: self.lease.clone(),
            shared_limiter: self.shared_limiter.clone(),
            upload_limiter: self.upload_limiter.clone(),
            upload_active: self.upload_active.clone(),
            cancel_token: self.cancel_token.clone(),
        }))
    }
}

/// The absolute path of every non-padding torrent file, the same join
/// librqbit's filesystem storage performs.
///
/// SEC-22: librqbit rejects `..` and separators inside a component but not a
/// `C:` component, which on Windows `PathBuf::push` treats as a drive prefix
/// that replaces the output folder. Any component that is not a plain name,
/// or that contains `:` (drive letters, NTFS alternate streams), rejects the
/// whole torrent on every platform.
fn output_paths(root: &Path, metadata: &TorrentMetadata) -> anyhow::Result<Vec<PathBuf>> {
    let mut paths = Vec::new();
    for file in metadata.file_infos.iter() {
        if file.attrs.padding {
            continue;
        }
        let relative = &file.relative_filename;
        let safe = relative.components().count() > 0
            && relative.components().all(|component| match component {
                Component::Normal(name) => {
                    let name = name.to_string_lossy();
                    !name.is_empty() && !name.contains(':')
                }
                _ => false,
            });
        if !safe {
            return Err(BtOutputRejection {
                code: BT_UNSAFE_PATH,
                path: relative.clone(),
            }
            .into());
        }
        paths.push(root.join(relative));
    }
    Ok(paths)
}

/// Files and directories this run created while claiming torrent paths.
#[derive(Default)]
struct ClaimedOutput {
    files: Vec<PathBuf>,
    directories: Vec<PathBuf>,
}

impl ClaimedOutput {
    /// Create every path with `create_new`. The first path that already
    /// exists (a user's file, or another torrent's) fails the claim and
    /// removes what this claim created.
    fn claim(paths: &[PathBuf]) -> anyhow::Result<Self> {
        let mut claimed = Self::default();
        for path in paths {
            if let Err(error) = claimed.claim_one(path) {
                claimed.roll_back();
                return Err(error);
            }
        }
        Ok(claimed)
    }

    fn claim_one(&mut self, path: &Path) -> anyhow::Result<()> {
        if let Some(parent) = path.parent() {
            self.create_missing_directories(parent)?;
        }
        match OpenOptions::new().write(true).create_new(true).open(path) {
            Ok(_) => {
                self.files.push(path.to_path_buf());
                Ok(())
            }
            Err(error) if error.kind() == ErrorKind::AlreadyExists => Err(BtOutputRejection {
                code: BT_OUTPUT_CONFLICT,
                path: path.to_path_buf(),
            }
            .into()),
            Err(error) => Err(anyhow::Error::new(error)
                .context(format!("could not create torrent file {}", path.display()))),
        }
    }

    fn create_missing_directories(&mut self, directory: &Path) -> anyhow::Result<()> {
        let missing = directory
            .ancestors()
            .take_while(|ancestor| !ancestor.exists())
            .map(Path::to_path_buf)
            .collect::<Vec<_>>();
        for directory in missing.into_iter().rev() {
            match std::fs::create_dir(&directory) {
                Ok(()) => self.directories.push(directory),
                Err(error) if error.kind() == ErrorKind::AlreadyExists => {}
                Err(error) => {
                    return Err(anyhow::Error::new(error).context(format!(
                        "could not create torrent directory {}",
                        directory.display()
                    )))
                }
            }
        }
        Ok(())
    }

    /// Remove only what this claim created; a directory that gained other
    /// entries in the meantime is left alone (`remove_dir` is not recursive).
    fn roll_back(self) {
        for file in self.files.iter().rev() {
            let _ = std::fs::remove_file(file);
        }
        for directory in self.directories.iter().rev() {
            let _ = std::fs::remove_dir(directory);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use librqbit::storage::TorrentStorage;
    use std::sync::mpsc;
    use std::time::Duration;

    struct TestStorage;

    impl TorrentStorage for TestStorage {
        fn init(&mut self, _: &ManagedTorrentShared, _: &TorrentMetadata) -> anyhow::Result<()> {
            Ok(())
        }

        fn pread_exact(&self, _: usize, _: u64, _: &mut [u8]) -> anyhow::Result<()> {
            Ok(())
        }

        fn pwrite_all(&self, _: usize, _: u64, _: &[u8]) -> anyhow::Result<()> {
            Ok(())
        }

        fn remove_file(&self, _: usize, _: &Path) -> anyhow::Result<()> {
            Ok(())
        }

        fn remove_directory_if_empty(&self, _: &Path) -> anyhow::Result<()> {
            Ok(())
        }

        fn ensure_file_length(&self, _: usize, _: u64) -> anyhow::Result<()> {
            Ok(())
        }

        fn take(&self) -> anyhow::Result<Box<dyn TorrentStorage>> {
            Ok(Box::new(Self))
        }
    }

    fn test_storage(limiter: Arc<GlobalSpeedLimiter>) -> OwnedStorage {
        OwnedStorage {
            inner: Box::new(TestStorage),
            output_folder: PathBuf::new(),
            claim: BtOutputClaim::ReuseExisting,
            lease: None,
            shared_limiter: limiter,
            upload_limiter: GlobalSpeedLimiter::disabled(),
            upload_active: Arc::new(std::sync::atomic::AtomicBool::new(false)),
            cancel_token: CancellationToken::new(),
        }
    }

    #[test]
    fn independent_bt_storage_instances_share_the_root_budget() {
        // FUN-35: storage writes are the first synchronous boundary after
        // librqbit receives a piece. Two sessions must consume one root bucket
        // instead of receiving one global burst each.
        let limiter = Arc::new(GlobalSpeedLimiter::new(Some(1_000)));
        let first = test_storage(limiter.clone());
        let second = test_storage(limiter);

        first
            .pwrite_all(0, 0, &[0; 1_000])
            .expect("first session consumes initial burst");

        let (done_tx, done_rx) = mpsc::channel();
        std::thread::spawn(move || {
            second
                .pwrite_all(0, 0, &[0; 1_000])
                .expect("second session waits for shared refill");
            done_tx.send(()).expect("send completion");
        });

        assert!(
            done_rx.recv_timeout(Duration::from_millis(50)).is_err(),
            "the second BT session must not receive a separate initial burst"
        );
        done_rx
            .recv_timeout(Duration::from_secs(2))
            .expect("shared root budget refills");
    }

    #[test]
    fn uploads_share_a_budget_and_verification_reads_are_exempt() {
        let limiter = Arc::new(GlobalSpeedLimiter::new(Some(1_000)));
        let mut first = test_storage(GlobalSpeedLimiter::disabled());
        first.upload_limiter = limiter.clone();
        let mut second = test_storage(GlobalSpeedLimiter::disabled());
        second.upload_limiter = limiter;
        first.pread_exact(0, 0, &mut [0; 1_000]).unwrap();
        first
            .upload_active
            .store(true, std::sync::atomic::Ordering::Release);
        second
            .upload_active
            .store(true, std::sync::atomic::Ordering::Release);
        first.pread_exact(0, 0, &mut [0; 1_000]).unwrap();
        let (tx, rx) = mpsc::channel();
        std::thread::spawn(move || {
            second.pread_exact(0, 0, &mut [0; 1_000]).unwrap();
            tx.send(()).unwrap();
        });
        assert!(rx.recv_timeout(Duration::from_millis(50)).is_err());
        rx.recv_timeout(Duration::from_secs(2)).unwrap();
    }

    #[tokio::test(flavor = "current_thread")]
    async fn bt_storage_and_http_waiters_share_the_root_budget() {
        // FUN-35: an HTTP-family acquire must observe bytes committed by BT,
        // proving the two protocol families use the same process-wide bucket.
        let limiter = Arc::new(GlobalSpeedLimiter::new(Some(1_000)));
        let storage = test_storage(limiter.clone());
        storage
            .pwrite_all(0, 0, &[0; 1_000])
            .expect("BT session consumes initial burst");

        let cancel = CancellationToken::new();
        assert!(
            tokio::time::timeout(Duration::from_millis(50), limiter.throttle(1_000, &cancel))
                .await
                .is_err(),
            "HTTP-family traffic must not receive an independent burst"
        );
        tokio::time::timeout(Duration::from_secs(2), limiter.throttle(1_000, &cancel))
            .await
            .expect("shared root budget refills")
            .expect("HTTP-family acquire succeeds");
    }

    // --- ARC-77 / SEC-22: real librqbit sessions over the owned storage ---

    struct TempDir(PathBuf);

    impl TempDir {
        fn new(label: &str) -> Self {
            let path = std::env::temp_dir().join(format!("vibe-{label}-{}", uuid::Uuid::new_v4()));
            std::fs::create_dir_all(&path).unwrap();
            Self(path)
        }
    }

    impl Drop for TempDir {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.0);
        }
    }

    fn bencode_str(out: &mut Vec<u8>, value: &str) {
        out.extend_from_slice(format!("{}:", value.len()).as_bytes());
        out.extend_from_slice(value.as_bytes());
    }

    /// A metadata-only torrent: one piece whose hash never matches, which is
    /// enough for storage initialisation. `salt` changes the info hash.
    fn torrent(name: &str, files: &[&[&str]], salt: u8) -> Vec<u8> {
        let mut out = b"d4:infod".to_vec();
        if let [single] = files {
            if single.len() == 1 && single[0] == name {
                out.extend_from_slice(b"6:lengthi4e");
            } else {
                panic!("single-file torrents are named after their file");
            }
        } else {
            out.extend_from_slice(b"5:filesl");
            for path in files {
                out.extend_from_slice(b"d6:lengthi4e4:pathl");
                for component in *path {
                    bencode_str(&mut out, component);
                }
                out.extend_from_slice(b"ee");
            }
            out.push(b'e');
        }
        out.extend_from_slice(b"4:name");
        bencode_str(&mut out, name);
        out.extend_from_slice(b"12:piece lengthi16384e6:pieces20:");
        out.extend_from_slice(&[salt; 20]);
        out.extend_from_slice(b"ee");
        out
    }

    async fn add(
        root: &Path,
        claim: BtOutputClaim,
        torrent: Vec<u8>,
    ) -> Result<(), librqbit::ApiError> {
        let factory = OwnedFilesystemFactory::new(
            root.to_path_buf(),
            claim,
            GlobalSpeedLimiter::disabled(),
            GlobalSpeedLimiter::disabled(),
            Arc::new(std::sync::atomic::AtomicBool::new(false)),
            CancellationToken::new(),
        );
        let session = librqbit::Session::new_with_opts(
            root.to_path_buf(),
            librqbit::SessionOptions {
                dht: None,
                disable_trackers: true,
                disable_local_service_discovery: true,
                default_storage_factory: Some(factory.boxed()),
                ..Default::default()
            },
        )
        .await
        .unwrap();
        let api = librqbit::api::Api::new(session.clone(), None);
        // The same options the download engine uses.
        let result = api
            .api_add_torrent(
                librqbit::AddTorrent::from_bytes(torrent),
                Some(librqbit::AddTorrentOptions {
                    paused: true,
                    overwrite: true,
                    output_folder: Some(root.to_string_lossy().into_owned()),
                    ..Default::default()
                }),
            )
            .await
            .map(|_| ());
        session.stop().await;
        result
    }

    fn rejection_code(error: &librqbit::ApiError) -> &'static str {
        find_output_rejection(error)
            .map(|rejection| rejection.code)
            .unwrap_or("none")
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn arc77_fresh_torrent_never_opens_a_users_file() {
        let dir = TempDir::new("arc77-user-file");
        std::fs::write(dir.0.join("notes.txt"), b"user bytes, not the torrent's").unwrap();

        let error = add(
            &dir.0,
            BtOutputClaim::ClaimNewFiles,
            torrent("notes.txt", &[&["notes.txt"]], 1),
        )
        .await
        .expect_err("an existing user file must stop the add");

        assert_eq!(rejection_code(&error), BT_OUTPUT_CONFLICT);
        assert_eq!(
            std::fs::read(dir.0.join("notes.txt")).unwrap(),
            b"user bytes, not the torrent's"
        );
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn arc77_second_torrent_with_the_same_path_is_rejected_and_rolled_back() {
        let dir = TempDir::new("arc77-same-path");
        add(
            &dir.0,
            BtOutputClaim::ClaimNewFiles,
            torrent("a", &[&["shared", "file.bin"], &["a-only.bin"]], 1),
        )
        .await
        .expect("first torrent claims its paths");
        assert!(dir.0.join("shared/file.bin").is_file());

        // `b-only/x.bin` is claimed before the conflict and must be undone.
        let error = add(
            &dir.0,
            BtOutputClaim::ClaimNewFiles,
            torrent("b", &[&["b-only", "x.bin"], &["shared", "file.bin"]], 2),
        )
        .await
        .expect_err("the second torrent must not open the first one's file");

        assert_eq!(rejection_code(&error), BT_OUTPUT_CONFLICT);
        assert!(
            !dir.0.join("b-only").exists(),
            "the partial claim is rolled back"
        );
        assert!(dir.0.join("shared/file.bin").is_file());
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn arc77_resume_reuses_this_tasks_files_in_place() {
        let dir = TempDir::new("arc77-resume");
        std::fs::write(dir.0.join("notes.txt"), b"half").unwrap();

        add(
            &dir.0,
            BtOutputClaim::ReuseExisting,
            torrent("notes.txt", &[&["notes.txt"]], 1),
        )
        .await
        .expect("a task's own files are reopened on resume");

        assert_eq!(std::fs::read(dir.0.join("notes.txt")).unwrap(), b"half");
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn sec22_drive_letter_components_are_rejected_before_any_file_is_created() {
        for claim in [BtOutputClaim::ClaimNewFiles, BtOutputClaim::ReuseExisting] {
            let dir = TempDir::new("sec22-drive");
            let error = add(
                &dir.0,
                claim,
                torrent("set", &[&["ok.txt"], &["C:", "evil.txt"]], 3),
            )
            .await
            .expect_err("a drive-letter component must be refused");

            assert_eq!(rejection_code(&error), BT_UNSAFE_PATH);
            assert!(!dir.0.join("ok.txt").exists(), "{claim:?} created a file");

            let error = add(
                &dir.0,
                claim,
                torrent("ads", &[&["ok.txt"], &["file.txt:stream"]], 4),
            )
            .await
            .expect_err("an alternate-stream name must be refused");
            assert_eq!(rejection_code(&error), BT_UNSAFE_PATH);
        }
    }
}
