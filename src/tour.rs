//! A scripted tour of the app driven by the synthetic demo voice: it fills a
//! temporary database with a little practice history, walks through every screen
//! and exercise, and saves screenshots. Run with `vocal-forge --tour DIR`.
//!
//! It exists so the polished UI can be checked (and documented) without a
//! microphone, a person, or a signed-in desktop.

use std::collections::VecDeque;
use std::path::{Path, PathBuf};

use eframe::egui;
use serde_json::json;

use crate::app::{Phase, Screen, VocalForgeApp};
use crate::db::{NewResult, UserInput};
use crate::exercises::ExerciseKind;
use crate::scoring::BreathingPlan;
use crate::ui_range::RangeStep;

/// One scripted action.
pub(crate) enum TourStep {
    /// Navigate.
    Go(Screen),
    /// Press the current screen's start button.
    Start,
    /// Press the current screen's stop button.
    Stop,
    /// Do nothing for this many seconds.
    Wait(f64),
    /// Wait until the current attempt is finished (or this many seconds pass).
    WaitDone(f64),
    /// Save a screenshot under this file stem.
    Shot(&'static str),
    /// Run arbitrary setup.
    Setup(fn(&mut VocalForgeApp)),
    /// Pick the singer by name.
    Pick(&'static str),
    /// Exit the app.
    Quit,
}

/// Tour progress.
pub struct Tour {
    dir: PathBuf,
    steps: VecDeque<TourStep>,
    wait_until: f64,
    deadline: Option<f64>,
    pending_shots: std::sync::Arc<std::sync::atomic::AtomicUsize>,
}

fn script() -> VecDeque<TourStep> {
    use ExerciseKind::*;
    use TourStep::*;
    VecDeque::from(vec![
        Wait(1.0),
        Shot("01-welcome"),
        Pick("Sam"),
        Wait(1.2),
        Shot("02-home"),
        // Humming with the live resonance meter.
        Go(Screen::Exercise(Humming)),
        Wait(0.6),
        Shot("03-humming-ready"),
        Start,
        Wait(2.5 + 5.0),
        Shot("04-humming-live"),
        WaitDone(30.0),
        Wait(1.4),
        Shot("05-humming-result"),
        // Lip trill following a glide.
        Go(Screen::Exercise(LipTrill)),
        Start,
        Wait(2.5 + 4.2),
        Shot("06-lip-trill-live"),
        WaitDone(30.0),
        Wait(1.4),
        Shot("07-lip-trill-result"),
        // Breathing, with a shortened routine so the tour stays brisk.
        Go(Screen::Exercise(Breathing)),
        Setup(|a| {
            a.breath.plan = BreathingPlan {
                inhale_secs: 3.0,
                hold_secs: 1.0,
                exhale_secs: 6.0,
                cycles: 2,
            }
        }),
        Start,
        Wait(2.5 + 3.0 + 1.0 + 3.5),
        Shot("08-breathing-live"),
        WaitDone(60.0),
        Wait(1.4),
        Shot("09-breathing-result"),
        // The matching game.
        Go(Screen::Exercise(PitchMatch)),
        Setup(|a| a.matching.rounds = 3),
        Start,
        Wait(1.2 + 1.6 + 1.4),
        Shot("10-pitch-match-live"),
        Wait(1.3),
        Shot("11-pitch-match-hit"),
        WaitDone(60.0),
        Wait(1.2),
        Shot("12-pitch-match-result"),
        // Crescendo.
        Go(Screen::Exercise(Crescendo)),
        Start,
        Wait(2.5 + 5.5),
        Shot("13-crescendo-live"),
        WaitDone(30.0),
        Wait(1.4),
        Shot("14-crescendo-result"),
        // Range map.
        Go(Screen::Exercise(PitchRange)),
        Start,
        Wait(6.0),
        Shot("15-pitch-range-live"),
        Stop,
        Wait(1.0),
        Shot("16-pitch-range-result"),
        // Range training: the picker, a low exercise and a high one.
        Go(Screen::Range),
        Wait(0.8),
        Shot("22-range-picker"),
        Start,
        Wait(0.7),
        Shot("23-range-cue"),
        Wait(0.8 + 7.6),
        Shot("24-range-low-live"),
        Wait(1.8),
        Shot("25-range-low-round"),
        Wait(3.0 + 1.5 + 8.4 + 1.0),
        Stop,
        Wait(1.0),
        Shot("26-range-low-summary"),
        Setup(|a| {
            a.range_training.reset();
            a.range_training.selected = 4;
        }),
        Wait(0.5),
        Start,
        Wait(1.5 + 4.8),
        Shot("27-range-high-live"),
        Wait(5.5),
        Shot("28-range-high-round"),
        Stop,
        Wait(1.0),
        Shot("29-range-high-summary"),
        Setup(|a| a.range_training.reset()),
        Wait(0.5),
        Shot("30-range-two-ranges"),
        // The two control exercises: a soft hold and a swell and fade.
        Setup(|a| {
            a.range_training.reset();
            a.range_training.selected = 9;
        }),
        Wait(0.5),
        Shot("31-hold-picker"),
        Start,
        Wait(1.5 + 9.0),
        Shot("32-hold-live"),
        Wait(11.6),
        Shot("33-hold-round"),
        Stop,
        Wait(1.0),
        Shot("34-hold-summary"),
        Setup(|a| {
            a.range_training.reset();
            a.range_training.selected = 10;
        }),
        Wait(0.5),
        Start,
        Wait(1.5 + 7.5),
        Shot("35-swell-live"),
        Wait(5.6),
        Shot("36-swell-round"),
        Stop,
        Wait(1.0),
        Shot("37-swell-summary"),
        // Home again (now with today's progress), history, settings + calibration.
        Go(Screen::Home),
        Wait(1.0),
        Shot("17-home-after-practice"),
        Go(Screen::History),
        Wait(1.0),
        Shot("18-history"),
        Go(Screen::Settings),
        Wait(0.5),
        Start,
        Wait(2.2),
        Shot("19-calibrating"),
        WaitDone(10.0),
        Wait(0.8),
        Shot("20-calibrated"),
        Go(Screen::Profiles),
        Wait(0.6),
        Shot("21-profiles"),
        Wait(0.3),
        Quit,
    ])
}

/// Set an app up for the tour: demo voice, two singers, and a week of history.
pub(crate) fn prepare(app: &mut VocalForgeApp, dir: PathBuf) {
    if let Err(e) = std::fs::create_dir_all(&dir) {
        eprintln!("cannot create {}: {e}", dir.display());
    }
    if let Some(db) = &app.db {
        let mk = |name: &str, vt: &str| UserInput {
            name: name.into(),
            voice_type: Some(vt.into()),
            notes: None,
        };
        let _ = db.create_user(&mk("Sam", "Tenor"));
        let _ = db.create_user(&mk("Mira", "Alto"));
    }
    app.reload_users();
    let sam = app.users.iter().find(|u| u.name == "Sam").map(|u| u.id);
    app.select_user(sam);
    seed_history(app);
    app.select_user(None);
    app.set_screen(Screen::Welcome);
    app.use_demo_input();
    app.tour = Some(Tour {
        dir,
        steps: script(),
        wait_until: 0.0,
        deadline: None,
        pending_shots: Default::default(),
    });
}

/// A believable week of practice for the active singer: five days in a row ending
/// yesterday, plus today's breathing and humming. It stands for the singer's own
/// practice, so it is not marked as the demo voice's, which wouldn't count.
fn seed_history(app: &mut VocalForgeApp) {
    // (days ago, kind, score)
    let mut rows: Vec<(u32, ExerciseKind, f64)> = Vec::new();
    for (i, d) in (1..=5u32).rev().enumerate() {
        let g = i as f64 * 3.0;
        rows.push((d, ExerciseKind::Breathing, 52.0 + g * 2.0));
        rows.push((d, ExerciseKind::Humming, 61.0 + g * 1.5));
        if d % 2 == 1 {
            rows.push((d, ExerciseKind::LipTrill, 48.0 + g * 2.5));
        }
        if d != 3 {
            rows.push((d, ExerciseKind::Crescendo, 57.0 + g * 2.0));
        }
    }
    for (i, d) in [4u32, 2, 1].iter().enumerate() {
        rows.push((*d, ExerciseKind::PitchMatch, 58.0 + i as f64 * 11.0));
    }
    rows.push((0, ExerciseKind::Breathing, 81.0));
    rows.push((0, ExerciseKind::Humming, 84.0));
    for (days, kind, score) in rows {
        let new = NewResult {
            kind: kind.id().into(),
            completed: true,
            metrics: json!({ "overall_score": score, "target_note": "G3" }),
            resonance_score: (kind == ExerciseKind::Humming).then_some(score - 8.0),
            ..Default::default()
        };
        if let Ok(id) = app.record(new)
            && let Some(db) = &app.db
        {
            let _ = db.set_result_age(id, days);
        }
    }
    let range = NewResult {
        kind: ExerciseKind::PitchRange.id().into(),
        lowest_hz: Some(130.8),
        highest_hz: Some(493.9),
        completed: true,
        metrics: json!({ "lowest_note": "C3", "highest_note": "B4", "span_semitones": 23.0 }),
        ..Default::default()
    };
    if let Ok(id) = app.record(range)
        && let Some(db) = &app.db
    {
        let _ = db.set_result_age(id, 3);
    }
    // Range training two days ago, so the range cards have both ranges to show.
    let trained = NewResult {
        kind: crate::range::EXERCISES[0].id.into(),
        lowest_hz: Some(146.8),
        highest_hz: Some(392.0),
        completed: true,
        metrics: json!({ "overall_score": 74.0, "touched": { "low": 50, "high": 67 } }),
        ..Default::default()
    };
    let good = crate::range::Ends {
        low: Some(50),
        high: Some(67),
    };
    if let (Some(db), Some(session)) = (&app.db, app.session_id)
        && let Ok(saved) = db.record_range_result(session, &trained, good, good)
    {
        let _ = db.set_result_age(saved.id, 2);
    }
}

fn write_png(path: &Path, img: &egui::ColorImage) -> Result<(), String> {
    let file = std::fs::File::create(path).map_err(|e| e.to_string())?;
    let mut enc = png::Encoder::new(
        std::io::BufWriter::new(file),
        img.resolution()[0] as u32,
        img.resolution()[1] as u32,
    );
    enc.set_color(png::ColorType::Rgba);
    enc.set_depth(png::BitDepth::Eight);
    let mut w = enc.write_header().map_err(|e| e.to_string())?;
    w.write_image_data(img.as_raw()).map_err(|e| e.to_string())
}

impl VocalForgeApp {
    /// The phase of whatever timed attempt the current screen hosts.
    pub(crate) fn current_phase(&self) -> Phase {
        match self.screen {
            Screen::Exercise(ExerciseKind::Crescendo) => self.crescendo.att.phase,
            Screen::Exercise(ExerciseKind::Humming) => self.hum.att.phase,
            Screen::Exercise(ExerciseKind::LipTrill) => self.trill.att.phase,
            Screen::Exercise(ExerciseKind::Breathing) => self.breath.att.phase,
            Screen::Exercise(ExerciseKind::PitchRange) => self.range.att.phase,
            Screen::Exercise(ExerciseKind::PitchMatch) => self.matching.att.phase,
            Screen::Settings => self.calib.att.phase,
            Screen::Range => match self.range_training.step {
                RangeStep::Pick => Phase::Idle,
                RangeStep::Summary => Phase::Done,
                _ => Phase::Running,
            },
            _ => Phase::Idle,
        }
    }

    /// Start the attempt belonging to the current screen.
    pub(crate) fn start_current(&mut self) {
        match self.screen {
            Screen::Exercise(ExerciseKind::Crescendo) => self.start_crescendo(),
            Screen::Exercise(ExerciseKind::Humming) => self.start_hum(),
            Screen::Exercise(ExerciseKind::LipTrill) => self.start_trill(),
            Screen::Exercise(ExerciseKind::Breathing) => self.start_breathing(),
            Screen::Exercise(ExerciseKind::PitchRange) => self.start_range(),
            Screen::Exercise(ExerciseKind::PitchMatch) => self.start_match(),
            Screen::Settings => self.start_calibration(),
            Screen::Range => self.start_range_training(),
            _ => {}
        }
    }

    /// Stop the attempt belonging to the current screen early.
    pub(crate) fn stop_current(&mut self) {
        match self.screen {
            Screen::Exercise(ExerciseKind::Crescendo) => self.stop_crescendo(),
            Screen::Exercise(ExerciseKind::Humming) => self.finish_hum(),
            Screen::Exercise(ExerciseKind::LipTrill) => self.finish_trill(),
            Screen::Exercise(ExerciseKind::Breathing) => self.finish_breathing(false),
            Screen::Exercise(ExerciseKind::PitchRange) => self.finish_range(),
            Screen::Exercise(ExerciseKind::PitchMatch) => self.finish_match(),
            Screen::Range => self.finish_range_training(),
            _ => self.cancel_attempts(),
        }
    }
}

/// Advance the script; called once per frame.
pub(crate) fn step(app: &mut VocalForgeApp, ctx: &egui::Context) {
    let Some(mut tour) = app.tour.take() else {
        return;
    };
    let now = ctx.input(|i| i.time);
    let mut keep = true;
    'run: while now >= tour.wait_until {
        let Some(s) = tour.steps.pop_front() else {
            keep = false;
            break;
        };
        match s {
            TourStep::Go(screen) => app.set_screen(screen),
            TourStep::Start => app.start_current(),
            TourStep::Stop => app.stop_current(),
            TourStep::Wait(secs) => {
                tour.wait_until = now + secs;
            }
            TourStep::WaitDone(timeout) => {
                let deadline = *tour.deadline.get_or_insert(now + timeout);
                if app.current_phase() != Phase::Done && now < deadline {
                    tour.steps.push_front(TourStep::WaitDone(timeout));
                    break 'run;
                }
                tour.deadline = None;
            }
            TourStep::Shot(name) => {
                let path = tour.dir.join(format!("{name}.png"));
                let pending = tour.pending_shots.clone();
                pending.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
                ctx.request_screenshot(move |img| {
                    match write_png(&path, &img) {
                        Ok(()) => println!("saved {}", path.display()),
                        Err(e) => eprintln!("could not save {}: {e}", path.display()),
                    }
                    pending.fetch_sub(1, std::sync::atomic::Ordering::SeqCst);
                });
                tour.wait_until = now + 0.5;
            }
            TourStep::Setup(f) => f(app),
            TourStep::Pick(name) => {
                let id = app.users.iter().find(|u| u.name == name).map(|u| u.id);
                app.select_user(id);
                app.set_screen(Screen::Home);
            }
            TourStep::Quit => {
                if tour.pending_shots.load(std::sync::atomic::Ordering::SeqCst) > 0
                    && now < tour.wait_until + 5.0
                {
                    tour.steps.push_front(TourStep::Quit);
                    tour.wait_until = now + 0.2;
                } else {
                    ctx.send_viewport_cmd(egui::ViewportCommand::Close);
                    keep = false;
                }
                break 'run;
            }
        }
    }
    if keep {
        app.tour = Some(tour);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::db::Db;

    #[test]
    fn script_is_well_formed() {
        let s = script();
        assert!(matches!(s.back(), Some(TourStep::Quit)));
        let shots = s.iter().filter(|x| matches!(x, TourStep::Shot(_))).count();
        assert!(shots >= 15);
        // Every screenshot name is unique (they become file names).
        let mut names: Vec<&str> = s
            .iter()
            .filter_map(|x| {
                if let TourStep::Shot(n) = x {
                    Some(*n)
                } else {
                    None
                }
            })
            .collect();
        names.sort_unstable();
        let before = names.len();
        names.dedup();
        assert_eq!(before, names.len());
    }

    #[test]
    fn prepared_app_has_history_and_streak() {
        let mut app = VocalForgeApp::with_db(Db::open_in_memory().ok(), "t".into(), None);
        let dir = std::env::temp_dir().join("vocal-forge-tour-test");
        // Keep the test hermetic: no audio device is opened by `prepare` except the demo thread.
        prepare(&mut app, dir.clone());
        assert_eq!(app.users.len(), 2);
        assert_eq!(app.screen, Screen::Welcome);
        let sam = app.users.iter().find(|u| u.name == "Sam").unwrap().id;
        app.select_user(Some(sam));
        let d = app.home_data().unwrap();
        assert_eq!(d.streaks.current, 6, "five past days plus today");
        assert_eq!(d.done_today.len(), 2);
        assert!(d.range.0.is_some() && d.range.1.is_some());
        assert!(d.spark["humming"].len() >= 5);
        let _ = std::fs::remove_dir_all(dir);
    }
}
