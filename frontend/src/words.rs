//! What the big sign over the picture says.

use shared::{Calibration, Guidance, Job, Live, Machine, Phase, VIEWS_WANTED};

#[derive(Clone, Copy, PartialEq)]
pub enum Tone {
    Calm,
    Guide,
    Wait,
    Ready,
    Firing,
    Good,
    Fault,
}

impl Tone {
    pub fn class(self) -> &'static str {
        match self {
            Tone::Calm => "calm",
            Tone::Guide => "guide",
            Tone::Wait => "wait",
            Tone::Ready => "ready",
            Tone::Firing => "firing",
            Tone::Good => "good",
            Tone::Fault => "fault",
        }
    }
}

pub struct Sign {
    pub tone: Tone,
    pub title: String,
    pub detail: String,
}

fn sign(tone: Tone, title: impl Into<String>, detail: impl Into<String>) -> Sign {
    Sign {
        tone,
        title: title.into(),
        detail: detail.into(),
    }
}

pub fn plural(n: usize, one: &str) -> String {
    format!("{n} {one}{}", if n == 1 { "" } else { "s" })
}

pub fn duration(seconds: f64) -> String {
    let s = seconds.round() as u32;
    match s {
        0 => "under a second".into(),
        1..=59 => format!("{s} s"),
        _ => format!("{} min {} s", s / 60, s % 60),
    }
}

/// "12 mm left, 4 mm up", without parts too small to matter.
fn slide(g: &Guidance) -> String {
    let parts = [(g.right, "right", "left"), (g.down, "down", "up")];
    let most = g.right.abs().max(g.down.abs());
    let say = |mm: f64| match mm.abs() {
        far if far >= 10.0 => format!("{far:.0} mm"),
        near => format!("{near:.1} mm"),
    };
    parts
        .iter()
        .filter(|(mm, _, _)| mm.abs() >= 1.0 || mm.abs() == most)
        .map(|&(mm, ahead, back)| format!("{} {}", say(mm), if mm >= 0.0 { ahead } else { back }))
        .collect::<Vec<_>>()
        .join(", ")
}

fn guide(g: &Guidance) -> Sign {
    if g.turn != 0.0 {
        let way = if g.turn > 0.0 { "right" } else { "left" };
        return sign(
            Tone::Guide,
            format!("Turn it {:.0}° to the {way}", g.turn.to_degrees().abs()),
            "This graphic only fits the laser field at an angle.",
        );
    }
    sign(
        Tone::Guide,
        format!("Slide it {}", slide(g)),
        "Bring the dashed outline into the square.",
    )
}

pub fn learned(job: Option<&Job>) -> bool {
    job.is_some_and(|j| !j.tags.tags.is_empty())
}

pub fn read(live: &Live, job: Option<&Job>, placing: bool) -> Sign {
    let calibrating = live.calibration == Calibration::Running;
    match &live.phase {
        Phase::Fault { message, .. } => sign(Tone::Fault, "Check the machine", message),
        Phase::Marking { done } => sign(
            Tone::Firing,
            format!("Marking, {:.0}%", done * 100.0),
            "The pedal or the stop button ends it.",
        ),
        Phase::Checking => sign(Tone::Wait, "Checking the picture", "Keep your hands away."),
        Phase::Ready if calibrating => sign(
            Tone::Ready,
            "Press the pedal",
            "Marks 80 small dots across the laser field. Eyewear on.",
        ),
        Phase::Ready => {
            let pieces = live.guidance.as_ref().map_or(0, |g| g.items.len());
            sign(
                Tone::Ready,
                "Press the pedal",
                format!(
                    "Marks {}. Hands clear, eyewear on.",
                    plural(pieces, "piece")
                ),
            )
        }
        Phase::Settle { reason } => sign(Tone::Wait, reason, "The pedal does nothing yet."),
        Phase::Position => match &live.guidance {
            Some(g) => guide(g),
            None => sign(Tone::Guide, "Looking for the part", ""),
        },
        Phase::FindPart => sign(
            Tone::Guide,
            "Put the part under the camera",
            "At least two of its tags have to be in view.",
        ),
        Phase::Finished => sign(
            Tone::Good,
            "The whole face is done",
            "Peel off the tags and wipe it clean.",
        ),
        Phase::Idle if live.calibration == Calibration::Missing => sign(
            Tone::Calm,
            "Calibrate the camera",
            "Lay flat scrap in the field, at the height of the part.",
        ),
        Phase::Idle => sign(Tone::Calm, "Choose a design", "Pick one from the list."),
        Phase::Disarmed if live.calibration == Calibration::Missing => sign(
            Tone::Calm,
            "Calibrate the camera",
            "Lay flat scrap in the field, at the height of the part.",
        ),
        Phase::Disarmed if placing => sign(
            Tone::Guide,
            "Drag the corners onto the face",
            "The artwork follows, so you can see when it sits right.",
        ),
        Phase::Disarmed if !learned(job) => match live.views {
            n if n >= VIEWS_WANTED => sign(
                Tone::Guide,
                "Leave the part in full view",
                "Now show me where the corners of the face are.",
            ),
            n => sign(
                Tone::Guide,
                "Slide the tagged part around",
                format!("Let go for a moment in each place. {n} of {VIEWS_WANTED} places seen."),
            ),
        },
        Phase::Disarmed => sign(Tone::Calm, "The pedal is off", "Arm it when you are ready."),
    }
}

pub struct HeadZDisplay {
    pub lamp: String,
    pub hud: String,
    pub lamp_tone: &'static str,
    pub pill_tone: &'static str,
    pub tooltip: String,
    pub framing_note: String,
}

fn format_counts(n: i64) -> String {
    let neg = n < 0;
    let digits = n.unsigned_abs().to_string();
    let mut out = String::with_capacity(digits.len() + digits.len() / 3 + usize::from(neg));
    if neg {
        out.push('-');
    }
    let len = digits.len();
    for (i, ch) in digits.chars().enumerate() {
        if i > 0 && (len - i).is_multiple_of(3) {
            out.push(',');
        }
        out.push(ch);
    }
    out
}

fn format_signed_counts(delta: i64) -> String {
    if delta > 0 {
        format!("+{}", format_counts(delta))
    } else {
        format_counts(delta)
    }
}

pub fn head_z_display(m: &Machine) -> HeadZDisplay {
    let Some(z) = m.head_z.filter(|_| m.connected) else {
        return HeadZDisplay {
            lamp: "—".into(),
            hud: "Z —".into(),
            lamp_tone: "",
            pill_tone: "",
            tooltip: "Head Z-column height unavailable while laser is offline.".into(),
            framing_note:
                "Align workpiece under the visible red outline, then stop framing to arm.".into(),
        };
    };
    let z_txt = format_counts(z);
    match m.calibrated_z {
        Some(cal) if cal == z => HeadZDisplay {
            lamp: format!("{z_txt} ✓"),
            hud: format!("Z {z_txt} ✓"),
            lamp_tone: "good",
            pill_tone: "ok",
            tooltip: format!(
                "Head Z-column: {z_txt} motor counts (matches calibrated Z {z_txt}). Raw controller counts from 0xaa07."
            ),
            framing_note: format!(
                "Align workpiece under the visible red outline · Head Z {z_txt} ct (matches calibration). Stop framing to arm."
            ),
        },
        Some(cal) => {
            let delta = z - cal;
            let d_txt = format_signed_counts(delta);
            let cal_txt = format_counts(cal);
            HeadZDisplay {
                lamp: format!("{z_txt} ({d_txt})"),
                hud: format!("Z {z_txt} Δ{d_txt}"),
                lamp_tone: "busy",
                pill_tone: "warn",
                tooltip: format!(
                    "Head Z-column: {z_txt} motor counts (Δ{d_txt} from calibrated Z {cal_txt}). Verify dual red focus dots or re-calibrate if workpiece height changed."
                ),
                framing_note: format!(
                    "Align workpiece & verify focus dots · Head Z {z_txt} ct (Δ{d_txt} from calibrated Z {cal_txt}). Stop framing to arm."
                ),
            }
        }
        None => HeadZDisplay {
            lamp: format!("{z_txt} ct"),
            hud: format!("Z {z_txt} ct"),
            lamp_tone: "",
            pill_tone: "",
            tooltip: format!(
                "Head Z-column: {z_txt} motor counts (controller 0xaa07). Calibrate camera to record a reference Z height."
            ),
            framing_note: format!(
                "Align workpiece under the visible red outline · Head Z {z_txt} ct (no Z reference recorded yet). Stop framing to arm."
            ),
        },
    }
}
