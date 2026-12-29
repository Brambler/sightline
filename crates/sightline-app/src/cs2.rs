//! Who has CS2. There is one on a PC, and one copy of its settings to put
//! back, so whoever opens it asks here first: renders and Test look
//! (`record`), Play in CS2 (`preview`) and body captures (`bodies`).

use crate::bodies::CaptureJob;
use crate::preview::Preview;
use crate::record::Recorder;

/// Everyone who opens CS2. The one that asks leaves itself out.
#[derive(Clone, Copy, Default)]
pub struct Users<'a> {
    pub render: Option<&'a Recorder>,
    pub play: Option<&'a Preview>,
    pub capture: Option<&'a CaptureJob>,
}

impl Users<'_> {
    /// Why CS2 can't be opened now, for the player.
    pub fn refusal(&self) -> Option<String> {
        let waits = |who: &str| Some(format!("{who}. Wait until it is done."));
        if let Some(r) = self.render.filter(|r| r.busy()) {
            return waits(if r.test {
                "A look is being tested in CS2"
            } else {
                "A render is running in CS2"
            });
        }
        if self.capture.is_some_and(CaptureJob::running) {
            return waits("A body is being captured in CS2");
        }
        if self.play.is_some_and(Preview::alive) {
            return Some("Play in CS2 is open. Close it first.".into());
        }
        if self.play.is_some_and(Preview::asks_about_settings) {
            return Some("Choose which CS2 settings you want first.".into());
        }
        crate::preview::recovering().then(|| {
            "Sightline is putting back CS2's settings from an earlier session. Try again in a \
             moment."
                .into()
        })
    }
}
