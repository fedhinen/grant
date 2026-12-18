use std::{path::PathBuf, process::Command, time::Duration};

use serde::{Deserialize, Serialize};

use crate::aws::Error;
use crate::process::{Cancellation, run};

#[derive(Clone, Copy, Debug, Deserialize, Eq, Hash, PartialEq, Serialize)]
#[serde(rename_all = "lowercase")]
pub enum Browser {
    Firefox,
    Chrome,
    Safari,
    Edge,
    Brave,
}

impl Browser {
    pub const ALL: [Self; 5] = [
        Self::Firefox,
        Self::Chrome,
        Self::Safari,
        Self::Edge,
        Self::Brave,
    ];

    pub fn name(self) -> &'static str {
        match self {
            Self::Firefox => "Firefox",
            Self::Chrome => "Chrome",
            Self::Safari => "Safari",
            Self::Edge => "Edge",
            Self::Brave => "Brave",
        }
    }

    pub fn bundle(self) -> &'static str {
        match self {
            Self::Firefox => "org.mozilla.firefox",
            Self::Chrome => "com.google.Chrome",
            Self::Safari => "com.apple.Safari",
            Self::Edge => "com.microsoft.edgemac",
            Self::Brave => "com.brave.Browser",
        }
    }

    #[cfg(target_os = "macos")]
    pub fn installed(self) -> bool {
        use objc2_app_kit::NSWorkspace;
        use objc2_foundation::NSString;

        NSWorkspace::sharedWorkspace()
            .URLForApplicationWithBundleIdentifier(&NSString::from_str(self.bundle()))
            .is_some()
    }

    #[cfg(not(target_os = "macos"))]
    pub fn installed(self) -> bool {
        false
    }

    #[cfg(target_os = "macos")]
    pub fn app_icon(self) -> Option<gpui::Image> {
        use objc2_app_kit::{NSBitmapImageFileType, NSBitmapImageRep, NSWorkspace};
        use objc2_foundation::{NSDictionary, NSString};

        let workspace = NSWorkspace::sharedWorkspace();
        let app =
            workspace.URLForApplicationWithBundleIdentifier(&NSString::from_str(self.bundle()))?;
        let path = app.path()?;
        let icon = workspace.iconForFile(&path);
        let tiff = icon.TIFFRepresentation()?;
        let bitmap = NSBitmapImageRep::imageRepWithData(&tiff)?;
        let properties = NSDictionary::new();
        // No encoder properties are needed for PNG.
        let png = unsafe {
            bitmap.representationUsingType_properties(NSBitmapImageFileType::PNG, &properties)
        }?;
        Some(gpui::Image::from_bytes(
            gpui::ImageFormat::Png,
            png.to_vec(),
        ))
    }

    #[cfg(not(target_os = "macos"))]
    pub fn app_icon(self) -> Option<gpui::Image> {
        None
    }
}

#[derive(Clone, Default)]
pub struct Launcher {
    fixture_log: Option<PathBuf>,
}

impl Launcher {
    pub fn from_env() -> Self {
        Self {
            fixture_log: std::env::var_os("GRANT_BROWSER_FIXTURE_LOG").map(PathBuf::from),
        }
    }

    #[cfg(test)]
    pub fn fixture(path: PathBuf) -> Self {
        Self {
            fixture_log: Some(path),
        }
    }

    pub fn activate_firefox(&self, cancel: &Cancellation) -> Result<(), Error> {
        self.open_url(Browser::Firefox, None, cancel)
    }

    pub fn open(&self, browser: Browser, url: &str, cancel: &Cancellation) -> Result<(), Error> {
        self.open_url(browser, Some(url), cancel)
    }

    fn open_url(
        &self,
        browser: Browser,
        url: Option<&str>,
        cancel: &Cancellation,
    ) -> Result<(), Error> {
        cancel.check()?;
        if let Some(path) = &self.fixture_log {
            use std::{fs::OpenOptions, io::Write};
            return OpenOptions::new()
                .create(true)
                .append(true)
                .open(path)
                .and_then(|mut file| writeln!(file, "{}", browser.bundle()))
                .map_err(|_| Error::BrowserLaunch);
        }
        let command = open_command(browser, url, browser.installed())?;
        let result = run(
            command,
            None,
            Duration::from_secs(10),
            cancel,
            |_, _| Ok(()),
        )
        .map_err(|error| {
            if error == Error::Cancelled {
                error
            } else {
                Error::BrowserLaunch
            }
        })?;
        if result.success {
            Ok(())
        } else {
            Err(Error::BrowserLaunch)
        }
    }
}

fn open_command(browser: Browser, url: Option<&str>, installed: bool) -> Result<Command, Error> {
    if !installed {
        return Err(Error::BrowserMissing);
    }
    let mut command = Command::new("/usr/bin/open");
    command.args(["-b", browser.bundle()]);
    command.args(url);
    Ok(command)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn console_launch_activates_firefox_without_passing_a_url() {
        let command = open_command(Browser::Firefox, None, true).unwrap();
        assert_eq!(command.get_program(), "/usr/bin/open");
        assert!(command.get_args().eq(["-b", "org.mozilla.firefox"]));
        assert_eq!(
            open_command(Browser::Firefox, None, false).err(),
            Some(Error::BrowserMissing)
        );
    }
}
