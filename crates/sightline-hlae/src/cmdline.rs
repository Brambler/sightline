//! The command line HLAE hands to `cs2.exe`.
//!
//! **CS2 started with HLAE always gets `-insecure`.** The game's command
//! line is built by [`Cs2CommandLine`] alone. Its constructor inserts
//! `-insecure` and its API has no way to remove it, so no code path can
//! launch CS2 with HLAE without the flag.

use std::fmt;

/// The flag every HLAE launch of CS2 must carry.
pub const INSECURE: &str = "-insecure";

/// Switches CS2's remote console off. As fixed as `-insecure`;
/// [`crate::console_port`] checks that it worked.
pub const NO_REMOTE_CONSOLE: &str = "-novconsole";

/// Default window size: HLAE's own CS2 default (`hlae/Config.cs`,
/// `CfgLauncherCs2` defaults, L242-243; research §4). A render's settings can
/// pick another size; the game is always windowed.
pub const WINDOW_WIDTH: u32 = 1920;
pub const WINDOW_HEIGHT: u32 = 1080;

/// Window sizes Sightline accepts (its own sanity limits, not CS2's).
pub const MIN_WIDTH: u32 = 320;
pub const MAX_WIDTH: u32 = 7680;
pub const MIN_HEIGHT: u32 = 240;
pub const MAX_HEIGHT: u32 = 4320;

/// Why a window size was refused.
pub fn window_size_problem(width: u32, height: u32) -> Option<String> {
    if !(MIN_WIDTH..=MAX_WIDTH).contains(&width) || !(MIN_HEIGHT..=MAX_HEIGHT).contains(&height) {
        return Some(format!(
            "window size {width}x{height} is outside {MIN_WIDTH}x{MIN_HEIGHT} to {MAX_WIDTH}x{MAX_HEIGHT}"
        ));
    }
    if !width.is_multiple_of(2) || !height.is_multiple_of(2) {
        // The default HLAE preset records yuv420p, which needs even sides.
        return Some(format!(
            "window size {width}x{height} must be even on both sides"
        ));
    }
    None
}

/// Command line HLAE passes to `cs2.exe` (its `-cmdLine` value; HLAE's
/// `Loader.cs` passes it on verbatim).
///
/// Always starts as
/// `-steam -insecure -novconsole -console -sw -w <width> -h <height>`
/// (1920 × 1080 unless [`Cs2CommandLine::with_window`] picks another size):
/// - `-steam -insecure` and `-sw -w -h` are what `hlae/LaunchCs2.cs` builds;
///   `-sw` is windowed (wiki `AfxHookSource2`, "Launch options").
/// - `-console` comes from HLAE's default custom launch options
///   (`hlae/Config.cs`, `CfgLauncherCs2`, L246), so the console is open for
///   Sightline's log lines. HLAE's `+sv_lan 1` isn't needed to play a demo.
/// - `-novconsole` is [`NO_REMOTE_CONSOLE`].
///
/// Callers can only append.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Cs2CommandLine {
    args: Vec<String>,
}

impl Default for Cs2CommandLine {
    fn default() -> Self {
        Self::new()
    }
}

impl Cs2CommandLine {
    /// Windowed (`-sw`) at 1920 × 1080.
    pub fn new() -> Self {
        Self::windowed(WINDOW_WIDTH, WINDOW_HEIGHT)
    }

    /// Windowed (`-sw`) at another size. Refuses sizes outside the limits
    /// above or with an odd side. Still always `-insecure`.
    pub fn with_window(width: u32, height: u32) -> Result<Self, WindowSizeError> {
        match window_size_problem(width, height) {
            Some(why) => Err(WindowSizeError(why)),
            None => Ok(Self::windowed(width, height)),
        }
    }

    fn windowed(width: u32, height: u32) -> Self {
        let args = [
            "-steam",
            INSECURE,
            NO_REMOTE_CONSOLE,
            "-console",
            "-sw",
            "-w",
            &width.to_string(),
            "-h",
            &height.to_string(),
        ]
        .map(String::from)
        .to_vec();
        Self { args }
    }

    /// Append an argument after the fixed ones.
    pub fn push(&mut self, arg: impl Into<String>) -> &mut Self {
        self.args.push(arg.into());
        self
    }

    /// Append a value wrapped in double quotes, as the game's command line
    /// expects for paths with spaces. Refuses values that contain a quote.
    pub fn push_quoted(&mut self, value: &str) -> Result<&mut Self, QuoteError> {
        if value.contains('"') {
            return Err(QuoteError(value.to_string()));
        }
        self.args.push(format!("\"{value}\""));
        Ok(self)
    }

    pub fn args(&self) -> &[String] {
        &self.args
    }
}

impl fmt::Display for Cs2CommandLine {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.args.join(" "))
    }
}

/// A value that can't be quoted on the game's command line.
#[derive(Debug, PartialEq, Eq)]
pub struct QuoteError(pub String);

impl fmt::Display for QuoteError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "can't pass a value containing '\"' to CS2: {}", self.0)
    }
}

impl std::error::Error for QuoteError {}

/// A window size [`Cs2CommandLine::with_window`] refused.
#[derive(Debug, PartialEq, Eq)]
pub struct WindowSizeError(pub String);

impl fmt::Display for WindowSizeError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.0)
    }
}

impl std::error::Error for WindowSizeError {}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn always_insecure_windowed_1080p() {
        let mut cmd = Cs2CommandLine::new();
        assert_eq!(
            cmd.to_string(),
            "-steam -insecure -novconsole -console -sw -w 1920 -h 1080"
        );
        assert_eq!(cmd, Cs2CommandLine::default());
        cmd.push("+mirv_script_load")
            .push_quoted("C:\\a b\\render.js")
            .unwrap();
        for fixed in [INSECURE, NO_REMOTE_CONSOLE] {
            assert_eq!(cmd.args().iter().filter(|a| *a == fixed).count(), 1);
        }
        assert!(
            cmd.to_string()
                .ends_with("-h 1080 +mirv_script_load \"C:\\a b\\render.js\"")
        );
    }

    #[test]
    fn other_window_sizes_stay_windowed_and_insecure() {
        let cmd = Cs2CommandLine::with_window(2560, 1440).unwrap();
        assert_eq!(
            cmd.to_string(),
            "-steam -insecure -novconsole -console -sw -w 2560 -h 1440"
        );
        assert_eq!(
            Cs2CommandLine::with_window(1920, 1080).unwrap(),
            Cs2CommandLine::new()
        );
        assert!(Cs2CommandLine::with_window(1921, 1080).is_err());
        assert!(Cs2CommandLine::with_window(1920, 1081).is_err());
        assert!(Cs2CommandLine::with_window(100, 1080).is_err());
        assert!(Cs2CommandLine::with_window(1920, 9000).is_err());
    }

    #[test]
    fn refuses_quotes() {
        let mut cmd = Cs2CommandLine::new();
        assert!(cmd.push_quoted("a\"b").is_err());
        assert_eq!(cmd.args().len(), 9);
    }
}
