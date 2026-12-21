use std::{
    ffi::OsString,
    fs, io,
    mem::DropGuard,
    os::windows::ffi::OsStrExt,
    path::Path,
    time::{Duration, Instant},
};

use anyhow::{Context as _, Result};
use windows::{
    Win32::{
        Foundation::ERROR_MORE_DATA,
        System::RestartManager::{
            CCH_RM_SESSION_KEY, RmEndSession, RmGetList, RmRegisterResources, RmShutdown,
            RmStartSession,
        },
    },
    core::{PCWSTR, PWSTR},
};

#[derive(Debug)]
pub(crate) enum Job {
    CreateDir(&'static str),
    CreateDirIfStaged(&'static str),
    Move(&'static str, &'static str),
    MoveIfExists(&'static str, &'static str),
}

pub(crate) const JOBS: &[Job] = &[
    Job::CreateDir("old"),
    Job::Move("Zed.exe", r"old\Zed.exe"),
    Job::CreateDir(r"old\bin"),
    Job::Move(r"bin\Zed.exe", r"old\bin\Zed.exe"),
    Job::Move(r"bin\zed", r"old\bin\zed"),
    // ConPTY prefers a legacy host next to conpty.dll over the architecture-specific one.
    Job::MoveIfExists("OpenConsole.exe", r"old\OpenConsole.exe"),
    Job::CreateDir(r"old\x64"),
    Job::CreateDir(r"old\arm64"),
    Job::MoveIfExists(r"x64\OpenConsole.exe", r"old\x64\OpenConsole.exe"),
    Job::MoveIfExists(r"arm64\OpenConsole.exe", r"old\arm64\OpenConsole.exe"),
    Job::Move("conpty.dll", r"old\conpty.dll"),
    Job::Move(r"install\Zed.exe", "Zed.exe"),
    Job::Move(r"install\bin\Zed.exe", r"bin\Zed.exe"),
    Job::Move(r"install\bin\zed", r"bin\zed"),
    Job::CreateDirIfStaged("x64"),
    Job::CreateDirIfStaged("arm64"),
    Job::MoveIfExists(r"install\x64\OpenConsole.exe", r"x64\OpenConsole.exe"),
    Job::MoveIfExists(r"install\arm64\OpenConsole.exe", r"arm64\OpenConsole.exe"),
    Job::Move(r"install\conpty.dll", "conpty.dll"),
];

impl Job {
    // Only roll back changes we made. Pre-existing directories must still be
    // there when the original console hosts are moved back into them.
    fn apply(&self, app_dir: &Path) -> io::Result<bool> {
        match self {
            Self::CreateDirIfStaged(name)
                if !app_dir.join("install").join(name).try_exists()? =>
            {
                return Ok(false);
            }
            Self::CreateDir(name) | Self::CreateDirIfStaged(name) => {
                let directory = app_dir.join(name);
                if directory.is_dir() {
                    return Ok(false);
                }
                fs::create_dir(directory)?;
            }
            Self::MoveIfExists(from, _) if !app_dir.join(from).try_exists()? => return Ok(false),
            Self::Move(from, to) | Self::MoveIfExists(from, to) => {
                fs::rename(app_dir.join(from), app_dir.join(to))?;
            }
        }
        Ok(true)
    }

    fn rollback(&self, app_dir: &Path) -> io::Result<()> {
        match self {
            Self::CreateDir(name) | Self::CreateDirIfStaged(name) => {
                fs::remove_dir(app_dir.join(name))
            }
            Self::Move(from, to) | Self::MoveIfExists(from, to) => {
                fs::rename(app_dir.join(to), app_dir.join(from))
            }
        }
    }

    fn apply_with_retry(&self, app_dir: &Path) -> io::Result<bool> {
        let start = Instant::now();
        loop {
            match self.apply(app_dir) {
                Err(error)
                    if error.kind() != io::ErrorKind::NotFound
                        && start.elapsed() < Duration::from_secs(3) =>
                {
                    log::warn!("{self:?} failed, retrying: {error}");
                    std::thread::sleep(Duration::from_millis(50));
                }
                result => return result,
            }
        }
    }
}

fn replace_files(app_dir: &Path, mut on_progress: impl FnMut()) -> Result<()> {
    let mut applied = Vec::new();
    for job in JOBS {
        log::info!("Applying {job:?}");
        match job.apply_with_retry(app_dir) {
            Ok(true) => applied.push(job),
            Ok(false) => {}
            Err(error) => {
                let mut rollback_failed = false;
                for previous in applied.into_iter().rev() {
                    if let Err(rollback_error) = previous.rollback(app_dir) {
                        log::error!("Failed to roll back {previous:?}: {rollback_error}");
                        rollback_failed = true;
                    }
                }
                let status = if rollback_failed {
                    "rollback incomplete"
                } else {
                    "no changes retained"
                };
                return Err(error).with_context(|| format!("Update failed at {job:?}, {status}"));
            }
        }
        on_progress();
    }
<<<<<<< HEAD
    [
        // Move old files
        // Not deleting because installing new files can fail
        Job::mkdir(p("old")),
        Job::move_file(p("PaddleBoard.exe"), p("old\\PaddleBoard.exe")),
        Job::mkdir(p("old\\bin")),
        Job::move_file(p("bin\\PaddleBoard.exe"), p("old\\bin\\PaddleBoard.exe")),
        Job::move_file(p("bin\\zed"), p("old\\bin\\zed")),
        //
        // TODO: remove after a few weeks once everyone is on the new version and this file never exists
        Job::move_if_exists(p("OpenConsole.exe"), p("old\\OpenConsole.exe")),
        Job::mkdir(p("old\\x64")),
        Job::mkdir(p("old\\arm64")),
        Job::move_if_exists(p("x64\\OpenConsole.exe"), p("old\\x64\\OpenConsole.exe")),
        Job::move_if_exists(
            p("arm64\\OpenConsole.exe"),
            p("old\\arm64\\OpenConsole.exe"),
        ),
        //
        Job::move_file(p("conpty.dll"), p("old\\conpty.dll")),
        // Copy new files
        Job::move_file(p("install\\PaddleBoard.exe"), p("PaddleBoard.exe")),
        Job::move_file(p("install\\bin\\PaddleBoard.exe"), p("bin\\PaddleBoard.exe")),
        Job::move_file(p("install\\bin\\zed"), p("bin\\zed")),
        //
        Job::mkdir_if_exists(p("x64"), p("install\\x64")),
        Job::mkdir_if_exists(p("arm64"), p("install\\arm64")),
        Job::move_if_exists(
            p("install\\x64\\OpenConsole.exe"),
            p("x64\\OpenConsole.exe"),
        ),
        Job::move_if_exists(
            p("install\\arm64\\OpenConsole.exe"),
            p("arm64\\OpenConsole.exe"),
        ),
        //
        Job::move_file(p("install\\conpty.dll"), p("conpty.dll")),
        // Cleanup installer and updates folder
        Job::rmdir_nofail(p("updates")),
        Job::rmdir_nofail(p("install")),
        // Cleanup old installation
        Job::rmdir_nofail(p("old")),
    ]
});
=======
>>>>>>> zed/main

    // Only delete the backups once every replacement succeeded.
    for name in ["updates", "install", "old"] {
        let directory = app_dir.join(name);
        if let Err(error) = fs::remove_dir_all(&directory)
            && error.kind() != io::ErrorKind::NotFound
        {
            log::warn!("Failed to remove {}: {error}", directory.display());
        }
    }
<<<<<<< HEAD
    [
        Job {
            apply: Box::new(|_| {
                std::thread::sleep(Duration::from_millis(1000));
                if let Ok(config) = std::env::var("PADDLEBOARD_AUTO_UPDATE") {
                    match config.as_str() {
                        "err1" => Err(std::io::Error::other("Simulated error")).context("Anyhow!"),
                        "err2" => Ok(()),
                        _ => panic!("Unknown PADDLEBOARD_AUTO_UPDATE value: {}", config),
                    }
                } else {
                    Ok(())
                }
            }),
            rollback: Box::new(|_| {
                unsafe { std::env::set_var("PADDLEBOARD_AUTO_UPDATE_RB", "rollback1") };
                Ok(())
            }),
        },
        Job::mkdir(p("test1")),
        Job::mkdir_if_exists(p("test_exists"), p("test1")),
        Job::mkdir_if_exists(p("test_missing"), p("dont")),
        Job {
            apply: Box::new(|folder| {
                std::fs::write(folder.join("test1/test"), "test")?;
                Ok(())
            }),
            rollback: Box::new(|folder| {
                std::fs::remove_file(folder.join("test1/test"))?;
                Ok(())
            }),
        },
        Job::move_file(p("test1/test"), p("test1/moved")),
        Job::move_if_exists(p("test1/test"), p("test1/noop")),
        Job {
            apply: Box::new(|_| {
                std::thread::sleep(Duration::from_millis(1000));
                if let Ok(config) = std::env::var("PADDLEBOARD_AUTO_UPDATE") {
                    match config.as_str() {
                        "err1" => Ok(()),
                        "err2" => Err(std::io::Error::other("Simulated error")).context("Anyhow!"),
                        _ => panic!("Unknown PADDLEBOARD_AUTO_UPDATE value: {}", config),
                    }
                } else {
                    Ok(())
                }
            }),
            rollback: Box::new(|_| Ok(())),
        },
        Job::rmdir_nofail(p("test1/nofolder")),
    ]
});
=======
    Ok(())
}
>>>>>>> zed/main

/// Attempts to use Windows Restart Manager to release file handles held by other processes
/// (e.g., Explorer.exe) on the files we need to move during the update.
///
/// This is a best-effort operation - if it fails, we'll still try the update and rely on
/// the retry logic.
fn release_file_handles(app_dir: &Path) -> Result<()> {
    let files_to_release = [
        app_dir.join("PaddleBoard.exe"),
        app_dir.join("bin\\PaddleBoard.exe"),
        app_dir.join("bin\\zed"),
        app_dir.join("conpty.dll"),
    ];

    log::info!("Attempting to release file handles using Restart Manager...");

    let mut session: u32 = 0;
    let mut session_key = [0u16; CCH_RM_SESSION_KEY as usize + 1];

    let err = unsafe {
        RmStartSession(
            &mut session,
            Some(0),
            PWSTR::from_raw(session_key.as_mut_ptr()),
        )
    };
    if err.is_err() {
        anyhow::bail!("RmStartSession failed: {err:?}");
    }

    let _session_guard = DropGuard::new(session, |session| {
        let error = unsafe { RmEndSession(session) };
        if error.is_err() {
            log::warn!("RmEndSession failed: {error:?}");
        }
    });

    let wide_paths: Vec<Vec<u16>> = files_to_release
        .iter()
        .filter(|path| path.exists())
        .map(|path| {
            path.as_os_str()
                .encode_wide()
                .chain(std::iter::once(0))
                .collect()
        })
        .collect();

    if wide_paths.is_empty() {
        return Ok(());
    }

    let pcwstr_paths: Vec<PCWSTR> = wide_paths
        .iter()
        .map(|path| PCWSTR::from_raw(path.as_ptr()))
        .collect();

    let err = unsafe { RmRegisterResources(session, Some(&pcwstr_paths), None, None) };
    if err.is_err() {
        anyhow::bail!("RmRegisterResources failed: {err:?}");
    }

    let mut needed: u32 = 0;
    let mut count: u32 = 0;
    let mut reboot_reasons: u32 = 0;
    let err = unsafe { RmGetList(session, &mut needed, &mut count, None, &mut reboot_reasons) };
    // We only need the count, so a nonempty list won't fit in the supplied buffer.
    if err.is_err() && err != ERROR_MORE_DATA {
        anyhow::bail!("RmGetList failed: {err:?}");
    }
    if needed == 0 {
        log::info!("No processes are holding handles to the files");
        return Ok(());
    }

    log::info!(
        "{} process(es) are holding handles to the files, requesting release...",
        needed
    );

    let err = unsafe { RmShutdown(session, 0, None) };
    if err.is_err() {
        anyhow::bail!("RmShutdown failed: {:?}", err);
    }

    log::info!("Successfully requested handle release");
    Ok(())
}

#[allow(clippy::disallowed_methods, reason = "doesn't run in the main binary")]
fn zed_launch_command(app_dir: &Path, launch_arguments: &[OsString]) -> std::process::Command {
    let mut command = std::process::Command::new(app_dir.join("PaddleBoard.exe"));
    command.args(launch_arguments);
    command
}

pub(crate) fn perform_update(
    app_dir: &Path,
    launch: bool,
    launch_arguments: &[OsString],
    on_progress: impl FnMut(),
) -> Result<()> {
    if let Err(e) = release_file_handles(app_dir) {
        log::warn!("Restart Manager failed (will continue anyway): {}", e);
    }

    replace_files(app_dir, on_progress)?;

    if launch {
        #[allow(clippy::disallowed_methods, reason = "doesn't run in the main binary")]
        let _child = zed_launch_command(app_dir, launch_arguments)
            .spawn()
            .context("Failed to launch PaddleBoard after update")?;
    }
    log::info!("Update completed successfully");
    Ok(())
}

#[cfg(test)]
mod test {
    use std::{ffi::OsString, fs, path::Path};

    use super::{JOBS, replace_files, zed_launch_command};

    #[test]
    fn test_zed_launch_command_preserves_arguments() {
        let arguments = vec![
            OsString::from("--user-data-dir"),
            OsString::from(r"C:\Zed Data"),
        ];
        let command = zed_launch_command(Path::new(r"C:\Program Files\Zed"), &arguments);

        assert_eq!(
            command.get_program(),
            Path::new(r"C:\Program Files\Zed\Zed.exe").as_os_str()
        );
        assert_eq!(
            command.get_args().collect::<Vec<_>>(),
            arguments
                .iter()
                .map(OsString::as_os_str)
                .collect::<Vec<_>>()
        );
    }

    const REQUIRED: [&str; 4] = ["Zed.exe", "bin/Zed.exe", "bin/zed", "conpty.dll"];

    fn write_installation(directory: &Path, version: &str, hosts: &[&str]) -> anyhow::Result<()> {
        fs::create_dir_all(directory.join("bin"))?;
        for file in REQUIRED {
            fs::write(directory.join(file), version)?;
        }
        for host in hosts {
            let folder = directory.join(host);
            fs::create_dir_all(&folder)?;
            fs::write(folder.join("OpenConsole.exe"), version)?;
        }
        Ok(())
    }

    #[test]
    fn applies_staged_files_and_cleans_up() -> anyhow::Result<()> {
        let directory = tempfile::tempdir()?;
        let app = directory.path();
        write_installation(app, "old", &["arm64"])?;
        fs::write(app.join("OpenConsole.exe"), "legacy")?;
        write_installation(&app.join("install"), "new", &["x64", "arm64"])?;
        fs::create_dir(app.join("updates"))?;

<<<<<<< HEAD
        let app_dir = tempfile::tempdir().unwrap();
        let app_dir = app_dir.path();
        // Simulate a timeout
        unsafe { std::env::set_var("PADDLEBOARD_AUTO_UPDATE", "err1") };
        let ret = perform_update(app_dir, None, false, &[]);
        assert!(
            ret.is_err_and(|e| e.to_string().as_str() == "Autoupdate failed, nothing to rollback")
        );

        let app_dir = tempfile::tempdir().unwrap();
        let app_dir = app_dir.path();
        // Simulate a timeout
        unsafe { std::env::set_var("PADDLEBOARD_AUTO_UPDATE", "err2") };
        let ret = perform_update(app_dir, None, false, &[]);
        assert!(
            ret.is_err_and(|e| e.to_string().as_str() == "Autoupdate failed, rollback successful")
        );
        assert!(std::env::var("PADDLEBOARD_AUTO_UPDATE_RB").is_ok_and(|e| e == "rollback1"));
=======
        let mut progress = 0;
        replace_files(app, || progress += 1)?;
        assert_eq!(progress, JOBS.len());
        assert!(!app.join("OpenConsole.exe").try_exists()?);
        for file in REQUIRED
            .into_iter()
            .chain(["x64/OpenConsole.exe", "arm64/OpenConsole.exe"])
        {
            assert_eq!(fs::read_to_string(app.join(file))?, "new");
        }
        for folder in ["old", "install", "updates"] {
            assert!(!app.join(folder).exists());
        }
        Ok(())
    }

    #[test]
    fn missing_executable_leaves_existing_backups_alone() -> anyhow::Result<()> {
        let directory = tempfile::tempdir()?;
        let app = directory.path();
        write_installation(&app.join("old"), "backup", &["arm64"])?;
        write_installation(&app.join("install"), "new", &["arm64"])?;

        assert!(replace_files(app, || {}).is_err());
        assert_eq!(fs::read_to_string(app.join("old/Zed.exe"))?, "backup");
        assert_eq!(fs::read_to_string(app.join("install/Zed.exe"))?, "new");
        Ok(())
    }

    #[test]
    fn late_failure_restores_existing_directories_and_staged_files() -> anyhow::Result<()> {
        let directory = tempfile::tempdir()?;
        let app = directory.path();
        let staged = app.join("install");
        write_installation(app, "old", &["x64", "arm64"])?;
        fs::write(app.join("OpenConsole.exe"), "legacy")?;
        write_installation(&staged, "new", &["arm64"])?;
        fs::write(app.join("x64/keep"), "untouched")?;
        fs::remove_file(staged.join("conpty.dll"))?;

        assert!(replace_files(app, || {}).is_err());
        assert_eq!(fs::read_to_string(app.join("OpenConsole.exe"))?, "legacy");
        for file in REQUIRED
            .into_iter()
            .chain(["x64/OpenConsole.exe", "arm64/OpenConsole.exe"])
        {
            assert_eq!(fs::read_to_string(app.join(file))?, "old");
        }
        assert_eq!(fs::read_to_string(app.join("x64/keep"))?, "untouched");
        for file in ["Zed.exe", "bin/Zed.exe", "bin/zed", "arm64/OpenConsole.exe"] {
            assert_eq!(fs::read_to_string(staged.join(file))?, "new");
        }
        assert!(!app.join("old").exists());
        Ok(())
>>>>>>> zed/main
    }
}
