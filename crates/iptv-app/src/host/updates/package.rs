//! Native package authorization, selection and installation.
use std::rc::Rc;

use iptv_core::{capabilities::Platform, message::key};
use iptv_runtime::Runtime;

#[cfg(windows)]
use super::until_update_cancelled;
use super::{Metadata, UpdatePrompts};

pub(crate) enum PackageAction {
    #[cfg(target_os = "macos")]
    MacOS(String),
    /// The verified APK, and the release page for a device that cannot install it.
    #[cfg(target_os = "android")]
    Install {
        asset: iptv_runtime::app_updates::ReleaseAsset,
        url: String,
        tv: bool,
    },
    #[cfg(target_os = "linux")]
    AppImage {
        asset: iptv_runtime::app_updates::ReleaseAsset,
        summary: String,
    },
    /// A deb, rpm or pacman install: Patina shows the verified package and
    /// the command that installs it, and never installs it itself.
    #[cfg(target_os = "linux")]
    Instructions(super::linux::Instructions),
    #[cfg(windows)]
    Windows(iptv_runtime::app_updates::ReleaseAsset),
    Download(String),
}

impl PackageAction {
    pub(crate) async fn run(self, _owner: &Rc<Runtime>, prompts: &impl UpdatePrompts) {
        match self {
            #[cfg(target_os = "macos")]
            Self::MacOS(version) => super::macos::update(_owner, prompts, version).await,
            #[cfg(target_os = "linux")]
            Self::AppImage { asset, summary } => {
                super::linux::update(_owner, prompts, asset, &summary).await
            }
            #[cfg(target_os = "linux")]
            Self::Instructions(instructions) => instructions.show(prompts).await,
            #[cfg(windows)]
            Self::Windows(asset) => {
                let owner = _owner;
                let recording = owner.wait_for_recording_background().await;
                if prompts.cancelled() {
                    return;
                }
                if recording == iptv_runtime::model::RecordingBackground::Needed {
                    return prompts.notify(key("Finish recording before installing the update."));
                }
                let setup = if let Some(setup) = owner.take_windows_setup(&asset) {
                    setup
                } else {
                    prompts.stage(key("Downloading…"));
                    let stage = if let Some(stage) = owner.take_update_download(&asset) {
                        Some(stage)
                    } else if let Ok(directory) = owner.windows_setup_directory() {
                        // Patina's own per-user directory, not a %TEMP% that
                        // TMP or TEMP may point at a folder others can write.
                        owner.download_update(asset.clone(), directory).await
                    } else {
                        None
                    };
                    let Some(stage) = stage else {
                        if prompts.cancelled() {
                            return;
                        }
                        return prompts.notify(key("Update download failed. Try again."));
                    };
                    if prompts.cancelled() {
                        return;
                    }
                    if !prompts.is_open() {
                        owner.retain_update_download(asset, stage);
                        return;
                    }
                    prompts.stage(key("Verifying installer…"));
                    let Some(result) = until_update_cancelled(
                        prompts,
                        owner.prepare_windows_setup(stage, asset.clone()),
                    )
                    .await
                    else {
                        return;
                    };
                    let Some(setup) = result else {
                        if prompts.cancelled() {
                            return;
                        }
                        return prompts
                            .notify(key("The installer could not be verified or opened."));
                    };
                    setup
                };
                if prompts.cancelled() {
                    return;
                }
                if !prompts.is_open() {
                    owner.retain_windows_setup(asset, setup);
                    return;
                }
                let confirmed = prompts
                    .ask(super::Prompt {
                        title: key("Install update?"),
                        description: prompts
                            .translate(key("Patina will close before the installer opens."))
                            .to_owned(),
                        actions: vec![("install", key("Install update")).into()],
                        dismiss: key("Cancel"),
                    })
                    .await;
                if prompts.cancelled() {
                    return;
                }
                if confirmed != Some("install") {
                    owner.retain_windows_setup(asset, setup);
                    return;
                }
                match owner.shutdown_recording_host_for_update() {
                    Some(true) => {}
                    Some(false) => {
                        owner.retain_windows_setup(asset, setup);
                        return prompts.notify(key(
                            "The recording host is still closing. Try updating again.",
                        ));
                    }
                    None => {
                        owner.retain_windows_setup(asset, setup);
                        return prompts
                            .notify(key("Finish recording before installing the update."));
                    }
                }
                // Setup waits for every Patina process to exit, so a
                // failure to start is still reported here, not after exit.
                // The verified setup is kept for another try.
                match setup.start() {
                    Ok(()) => prompts.close_after_shutdown(),
                    Err(setup) => {
                        owner.start_recordings();
                        owner.retain_windows_setup(asset, setup);
                        prompts.notify(key("The installer could not be verified or opened."));
                    }
                }
            }

            Self::Download(url) => {
                prompts.open_url(&url).await;
            }
            #[cfg(target_os = "android")]
            Self::Install { asset, url, tv } => {
                let owner = _owner;
                let Some(code) = asset.android_code() else {
                    return prompts.notify(key("Update check failed. Try again."));
                };
                let length = asset.length();
                let device = super::android::AndroidDevice {
                    owner,
                    asset: asset.clone(),
                    tv,
                };
                super::android_install::install(
                    &device,
                    &super::android_install::PromptScreen(prompts),
                    length,
                    code,
                    &url,
                    |session| owner.stream_update(asset.clone(), session),
                )
                .await;
            }
        }
    }
}

/// Whether this build can authorize an installation: it carries a manifest
/// key and, on Android, is the direct-download (not Play) package.
pub(crate) fn verified_updates(android_build: Option<(u64, u64)>) -> bool {
    if cfg!(target_os = "android") && android_build.is_none() {
        return false;
    }
    iptv_runtime::app_updates::manifest::enabled()
}

pub(super) fn installed(metadata: Metadata) -> iptv_runtime::app_updates::InstalledPackage {
    let mut installed =
        iptv_runtime::app_updates::InstalledPackage::native(env!("CARGO_PKG_VERSION"));
    // The device host also drives the existing synthetic Android app scenarios.
    if metadata.platform == Platform::Android {
        installed.platform = "android";
        installed.architecture = match std::env::consts::ARCH {
            "aarch64" => "arm64-v8a",
            "arm" => "armeabi-v7a",
            architecture => architecture,
        };
        #[cfg(feature = "test-support")]
        if std::env::var("IPTV_TEST_PLATFORM").as_deref() == Ok("android") {
            // The synthetic device represents the same supported Android ABI
            // on x86 CI hosts as on an ARM Mac.
            installed.architecture = "arm64-v8a";
        }
        installed.format = None;
        installed.minimum = serde_json::json!({"androidApi": 26});
    }
    // Synthetic scenarios name the Linux package format a release stamps
    // beside the executable (`patina-package`).
    #[cfg(all(target_os = "linux", feature = "test-support"))]
    if let Ok(format) = std::env::var("IPTV_TEST_PACKAGE_FORMAT") {
        installed.format = Some(format);
    }
    if let Some((code, api)) = metadata.android_build {
        installed.format = Some("apk".into());
        installed.android_code = Some(code);
        installed.minimum = serde_json::json!({"androidApi": api});
    }
    installed
}

/// Discovery stays usable without installation credentials. Only authenticated
/// metadata (or Sparkle's signed appcast) can authorize an in-app installation.
pub(crate) async fn action_for(
    owner: &Rc<Runtime>,
    metadata: Metadata,
    channel: super::Channel,
    check: &iptv_runtime::app_updates::github::ReleaseCheck,
) -> Result<Option<PackageAction>, &'static str> {
    use iptv_runtime::app_updates::{UpdateResult, github::ReleaseStatus};
    if check.status != ReleaseStatus::UpdateAvailable {
        return Ok(None);
    }
    let Some(download) = check.release.download.as_ref() else {
        return Ok(None);
    };
    let manual = || Ok(Some(PackageAction::Download(download.url.clone())));
    #[cfg(target_os = "macos")]
    if super::macos::supported() {
        return Ok(Some(PackageAction::MacOS(check.release.version.clone())));
    }
    if !automatic_install_supported(metadata) && !verified_instructions_supported() {
        return manual();
    }
    if !verified_updates(metadata.android_build) {
        return manual();
    }
    let verified = owner.check_app_update(installed(metadata), channel).await;
    let UpdateResult::Available {
        version,
        asset,
        summary,
        ..
    } = verified
    else {
        // Verification failure never falls back to an unverified installer.
        return Err(key("The update could not be verified. Try again."));
    };
    if version != check.release.version || asset.url() != download.url {
        return Err(key("The update could not be verified. Try again."));
    }
    #[cfg(target_os = "linux")]
    if cfg!(target_arch = "x86_64") && asset.url().ends_with(".AppImage") {
        return Ok(Some(PackageAction::AppImage { asset, summary }));
    }
    #[cfg(target_os = "linux")]
    if let Some(instructions) = super::linux::Instructions::new(&asset, summary.clone()) {
        return Ok(Some(PackageAction::Instructions(instructions)));
    }
    let _ = summary;
    // The signed manifest authorizes the exact setup bytes. The installer
    // itself carries no Authenticode signature yet, so a preview installs too.
    #[cfg(windows)]
    if asset.url().ends_with("-windows-x86_64-setup.exe") {
        return Ok(Some(PackageAction::Windows(asset)));
    }
    // The direct APK; the Play build has no direct-build identity.
    #[cfg(target_os = "android")]
    if metadata.android_build.is_some() {
        return Ok(Some(PackageAction::Install {
            asset,
            url: check.release.url.clone(),
            tv: metadata.form_factor == iptv_core::capabilities::FormFactor::Tv,
        }));
    }
    manual()
}

pub(crate) fn automatic_install_supported(metadata: Metadata) -> bool {
    #[cfg(target_os = "macos")]
    if super::macos::supported() {
        return true;
    }
    if !verified_updates(metadata.android_build) {
        return false;
    }
    if cfg!(target_os = "android") {
        // verified_updates already required the direct APK.
        return true;
    }
    #[cfg(target_os = "linux")]
    {
        linux_format().as_deref() == Some("appimage")
    }
    #[cfg(windows)]
    {
        // Only the per-user setup stamps `exe`; a development build has no stamp.
        let format = std::env::current_exe()
            .ok()
            .and_then(|exe| std::fs::read_to_string(exe.parent()?.join("patina-package")).ok());
        format.is_some_and(|format| format.trim() == "exe")
    }
    #[cfg(not(any(target_os = "linux", windows)))]
    false
}

/// Whether a deb, rpm or pacman install with a manifest key is shown the
/// verified package and its install command.
pub(crate) fn verified_instructions_supported() -> bool {
    #[cfg(target_os = "linux")]
    {
        verified_updates(None)
            && linux_format()
                .is_some_and(|format| matches!(format.as_str(), "deb" | "rpm" | "pacman"))
    }
    #[cfg(not(target_os = "linux"))]
    false
}

/// The Linux package format, stamped beside the executable because the four
/// formats share one build.
#[cfg(target_os = "linux")]
fn linux_format() -> Option<String> {
    #[cfg(feature = "test-support")]
    if let Ok(format) = std::env::var("IPTV_TEST_PACKAGE_FORMAT") {
        return Some(format);
    }
    let exe = std::env::current_exe().ok()?;
    let format = std::fs::read_to_string(exe.parent()?.join("patina-package")).ok()?;
    Some(format.trim().to_owned())
}

/// Whether the active native installer still offers genuine cancellation.
pub(crate) fn can_cancel_install(_owner: &Runtime) -> bool {
    #[cfg(target_os = "macos")]
    return super::macos::cancelable();
    #[cfg(target_os = "linux")]
    return !_owner.app_update_file_commit_active();
    // Android holds a committed update until it answers: its confirmation
    // would still appear after a cancel.
    #[cfg(target_os = "android")]
    return !super::android::committed_pending();
    #[cfg(not(any(target_os = "macos", target_os = "linux", target_os = "android")))]
    true
}

/// Accept cancellation before callers change UI state or persist a skip.
pub(crate) fn try_cancel_current(_owner: &Runtime) -> bool {
    #[cfg(target_os = "macos")]
    return super::macos::try_cancel_current();
    #[cfg(target_os = "linux")]
    return !_owner.app_update_file_commit_active();
    // Android holds a committed update until it answers: its confirmation
    // would still appear after a cancel.
    #[cfg(target_os = "android")]
    return !super::android::committed_pending();
    #[cfg(not(any(target_os = "macos", target_os = "linux", target_os = "android")))]
    true
}

#[cfg(all(
    test,
    any(
        target_os = "android",
        target_os = "linux",
        target_os = "windows",
        target_os = "macos"
    )
))]
mod tests {
    use super::*;

    #[test]
    fn android_discovery_waits_for_the_channel_and_direct_package_identity() {
        let mut metadata = Metadata {
            platform: Platform::Android,
            form_factor: iptv_core::capabilities::FormFactor::Tv,
            direct_apk: None,
            android_build: None,
        };
        assert!(!metadata.ready());
        assert!(
            Metadata {
                platform: Platform::Macos,
                ..metadata
            }
            .ready()
        );
        metadata.direct_apk = Some(true);
        assert!(!metadata.ready());
        metadata.android_build = Some((42, 36));
        assert!(metadata.ready());
        metadata.direct_apk = Some(false);
        metadata.android_build = None;
        assert!(metadata.ready());
    }
}
