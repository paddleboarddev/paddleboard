#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

#[cfg(target_os = "windows")]
mod appx;
#[cfg(target_os = "windows")]
mod dialog;
#[cfg(target_os = "windows")]
mod updater;

#[cfg(target_os = "windows")]
<<<<<<< HEAD
fn main() {
    if let Err(e) = windows_impl::run() {
        // PaddleBoard: product name in user-visible text.
        log::error!("Error: PaddleBoard update failed, {:?}", e);
        windows_impl::show_error(format!("Error: {:?}", e));
=======
fn main() -> std::process::ExitCode {
    let mut arguments = std::env::args_os().skip(1).peekable();
    let action = arguments
        .peek()
        .and_then(|arg| arg.to_str())
        .and_then(appx::Action::parse);
    if let Err(error) = windows_impl::run(action, arguments) {
        if let Some(action) = action {
            log::error!("Failed to {action:?} Explorer extension: {error:#}");
            eprintln!("Failed to {action:?} Explorer extension: {error:#}");
        } else {
            log::error!("Zed update failed: {error:?}");
            dialog::show_error(format!("Error: {error:?}"));
        }
        return std::process::ExitCode::FAILURE;
>>>>>>> zed/main
    }
    std::process::ExitCode::SUCCESS
}

#[cfg(not(target_os = "windows"))]
fn main() {}

#[cfg(target_os = "windows")]
mod windows_impl {
    use std::{
        ffi::{OsStr, OsString},
        path::Path,
    };

    use crate::{appx, dialog};
    use anyhow::{Context as _, Result, ensure};

    #[derive(Debug, PartialEq, Eq)]
    struct Args {
        launch: bool,
        launch_arguments: Vec<OsString>,
    }

<<<<<<< HEAD
    pub(crate) fn run() -> Result<()> {
        let helper_dir = std::env::current_exe()?
            .parent()
            .context("No parent directory")?
            .to_path_buf();
        init_log(&helper_dir)?;
        let app_dir = helper_dir
            .parent()
            .context("No parent directory")?
            .to_path_buf();

        log::info!("======= Starting PaddleBoard update =======");
        let (tx, rx) = std::sync::mpsc::channel();
        let hwnd = create_dialog_window(rx)?.0 as isize;
        let args = parse_args(std::env::args_os().skip(1));
        std::thread::spawn(move || {
            let result = perform_update(
                app_dir.as_path(),
                Some(hwnd),
                args.launch,
                &args.launch_arguments,
            );
            tx.send(result).ok();
            unsafe { PostMessageW(Some(HWND(hwnd as _)), WM_TERMINATE, WPARAM(0), LPARAM(0)) }.ok();
        });
        unsafe {
            let mut message = MSG::default();
            while GetMessageW(&mut message, None, 0, 0).as_bool() {
                DispatchMessageW(&message);
=======
    pub(crate) fn run(
        action: Option<appx::Action>,
        arguments: impl ExactSizeIterator<Item = OsString>,
    ) -> Result<()> {
        let executable = std::env::current_exe()?;
        let helper_dir = executable.parent().context("No parent directory")?;
        if let Err(error) = init_log(helper_dir) {
            if action.is_none() {
                return Err(error);
>>>>>>> zed/main
            }
            eprintln!("Could not open the update log for Explorer integration: {error:#}");
        }
        let app_dir = helper_dir.parent().context("No parent directory")?;
        if let Some(action) = action {
            ensure!(
                arguments.len() == 1,
                "Explorer extension commands take no arguments"
            );
            return action.run(app_dir);
        }

        // Never move the live installation unless Setup has staged its replacement.
        ensure!(
            app_dir.join("install/Zed.exe").is_file(),
            "No staged Zed update"
        );
        log::info!("======= Starting Zed update =======");
        let args = parse_args(arguments);
        dialog::run(app_dir.to_path_buf(), args.launch, args.launch_arguments)
    }

    fn init_log(helper_dir: &Path) -> Result<()> {
        simplelog::WriteLogger::init(
            simplelog::LevelFilter::Info,
            simplelog::Config::default(),
            std::fs::File::options()
                .append(true)
                .create(true)
                .open(helper_dir.join("auto_update_helper.log"))?,
        )?;
        Ok(())
    }

    fn parse_args(input: impl IntoIterator<Item = OsString>) -> Args {
        let mut args = Args {
            launch: true,
            launch_arguments: Vec::new(),
        };

        let mut input = input.into_iter();
        if let Some(arg) = input.next() {
            if arg == OsStr::new("--launch") {
                args.launch = input.next().as_deref() != Some(OsStr::new("false"));
            } else if let Some(launch) = arg.to_str().and_then(|arg| arg.strip_prefix("--launch="))
            {
                args.launch = launch != "false";
            } else {
                args.launch_arguments.push(arg);
            }
            args.launch_arguments.extend(input);
        }

        args
    }

<<<<<<< HEAD
    pub(crate) fn show_error(mut content: String) {
        if content.len() > 600 {
            content.truncate(600);
            content.push_str("...\n");
        }
        let _ = unsafe {
            MessageBoxW(
                None,
                &HSTRING::from(content),
                // PaddleBoard: user-visible copy rebranded from Zed.
                windows::core::w!("Error: PaddleBoard update failed."),
                MB_ICONERROR | MB_SYSTEMMODAL,
            )
        };
    }

=======
>>>>>>> zed/main
    #[cfg(test)]
    mod tests {
        use std::ffi::OsString;

        use crate::windows_impl::parse_args;

        #[test]
        fn test_parse_args() {
            // launch can be specified via two separate arguments
            assert!(parse_args(["--launch".into(), "true".into()]).launch);
            assert!(!parse_args(["--launch".into(), "false".into()]).launch);

            // launch can be specified via one single argument
            assert!(parse_args(["--launch=true".into()]).launch);
            assert!(!parse_args(["--launch=false".into()]).launch);

            // launch defaults to true on no arguments
            assert!(parse_args([]).launch);

            // launch defaults to true on invalid arguments
            assert!(parse_args(["--launch".into()]).launch);
            assert!(parse_args(["--launch=".into()]).launch);
            assert!(parse_args(["--launch=invalid".into()]).launch);
        }

        #[test]
        fn test_parse_args_preserves_launch_arguments() {
            let launch_arguments = vec![
                OsString::from("--user-data-dir"),
                OsString::from(r"C:\Zed Data"),
            ];
            assert_eq!(
                parse_args(launch_arguments.clone()).launch_arguments,
                launch_arguments
            );
        }
    }
}
