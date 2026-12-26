//! Holds the time a project has for a frame, by drawing coarser while it takes longer.

use std::time::{Duration, Instant};

use godot::{
    classes::{Engine as Godot, ProjectSettings, RenderingServer, Viewport},
    prelude::*,
    register::info::PropertyHint,
};
use oneiroi::budget::FrameBudget;

use crate::draw::{DETAIL, END};

/// How many milliseconds a frame may take, 0 for as many as it needs. Read in every frame,
/// so a menu of a game can change it.
const SETTING: &str = "oneiroi/drawing/frame_budget_ms";

/// Shows the setting in the project settings.
pub fn register() {
    let mut settings = ProjectSettings::singleton();
    if !settings.has_setting(SETTING) {
        settings.set_setting(SETTING, &0.0.to_variant());
    }
    settings.set_initial_value(SETTING, &0.0.to_variant());
    settings.set_as_basic(SETTING, true);
    let hint = vdict! {
        "name" => SETTING,
        "type" => VariantType::FLOAT,
        "hint" => PropertyHint::RANGE,
        "hint_string" => "0,50,0.1,or_greater,suffix:ms",
    };
    settings.add_property_info(&hint);
}

/// What the device did in a frame, by timestamps Godot has read back some frames later.
#[derive(Debug, Clone, Copy, PartialEq)]
struct Took {
    /// Nanoseconds from the first timestamp to the last.
    whole: u64,
    /// Those of our passes, which only run in frames in which something moved.
    detail: Option<u64>,
}

/// Of the names and times of a frame, in order.
fn took(stamps: impl Iterator<Item = (String, u64)>) -> Option<Took> {
    let (mut ends, mut from, mut detail) = (None, None, None);
    for (name, at) in stamps {
        let first = ends.map_or(at, |(first, _)| first);
        ends = Some((first, at));
        if name == DETAIL {
            from = Some(at);
        } else if name == END {
            detail = from.take().map(|from| at.saturating_sub(from));
        }
    }
    let (first, last) = ends?;
    Some(Took {
        whole: last.saturating_sub(first),
        detail,
    })
}

#[derive(Default)]
pub struct Budget {
    held: FrameBudget,
    /// The viewports Godot puts timestamps around for this.
    measured: Vec<Rid>,
    /// The last frame which was observed, and when.
    observed: Option<(u64, Instant)>,
    /// How long our passes took when they ran last.
    detail: u64,
}

impl Budget {
    /// How many times coarser to draw what is seen in `viewport` than what can be seen
    /// there. Never in the editor: it only draws when something changes, and what somebody
    /// looks at there should be as fine as it can.
    pub fn strain(&mut self, viewport: &Gd<Viewport>) -> f32 {
        let budget = match Godot::singleton().is_editor_hint() {
            true => 0.0,
            false => ProjectSettings::singleton()
                .get_setting(SETTING)
                .try_to_relaxed::<f64>()
                .unwrap_or(0.0),
        };
        let budget = (budget > 0.0 && budget < 1e6).then(|| Duration::from_secs_f64(budget / 1e3));
        self.held.set(budget);
        if budget.is_none() {
            self.observed = None;
            return self.held.strain();
        }
        self.measure(viewport);
        self.observe();
        self.held.strain()
    }

    /// The viewport itself, and the window around it with the interface.
    fn measure(&mut self, viewport: &Gd<Viewport>) {
        let root = viewport.get_tree().get_root();
        for viewport in [
            Some(viewport.get_viewport_rid()),
            Some(root.get_viewport_rid()),
        ] {
            if let Some(rid) = viewport.filter(|rid| !self.measured.contains(rid)) {
                RenderingServer::singleton().viewport_set_measure_render_time(rid, true);
                self.measured.push(rid);
            }
        }
    }

    fn observe(&mut self) {
        let Some(rd) = RenderingServer::singleton().get_rendering_device() else {
            return;
        };
        let frame = rd.get_captured_timestamps_frame();
        if self.observed.is_some_and(|(last, _)| last == frame) {
            return;
        }
        let stamps = (0..rd.get_captured_timestamps_count()).map(|index| {
            let name = rd.get_captured_timestamp_name(index);
            (name.to_string(), rd.get_captured_timestamp_gpu_time(index))
        });
        let Some(took) = took(stamps) else { return };
        // Where nothing moved our passes did not run, but they do once the strain changes.
        // Without them it would go down and up again forever.
        let missing = match took.detail {
            Some(detail) => {
                self.detail = detail;
                0
            }
            None => self.detail,
        };
        let now = Instant::now();
        let since = self.observed.map_or(Duration::ZERO, |(_, last)| now - last);
        self.held
            .observe(Duration::from_nanos(took.whole + missing), since);
        self.observed = Some((frame, now));
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_frame_takes_from_its_first_timestamp_to_its_last() {
        let of =
            |stamps: &[(&str, u64)]| took(stamps.iter().map(|(name, at)| (name.to_string(), *at)));
        let moved = [
            (DETAIL, 100),
            (END, 130),
            ("vp_begin_1", 135),
            ("vp_end_1", 200),
        ];
        assert_eq!(
            of(&moved),
            Some(Took {
                whole: 100,
                detail: Some(30)
            })
        );
        assert_eq!(
            of(&moved[2..]),
            Some(Took {
                whole: 65,
                detail: None
            })
        );
        assert_eq!(of(&[]), None);
    }
}
