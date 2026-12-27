# Vocal Forge: from prototype to a world-class vocal trainer

This document describes where Vocal Forge should go, why, and in what order.
It is written after a hardening pass (phase 1) and before the big UI/exercise
push (phase 3). Items marked **[this pass]** are being built now; the rest is
the roadmap.

## 1. What "world-class" means here

A great vocal trainer does five things better than a tuner app or a video course:

1. **Shows you your voice instantly and beautifully.** Latency under ~50 ms,
   a pitch display that feels like an instrument, not a debug plot.
2. **Tells you what to do next.** A beginner should never face a menu of
   exercises and wonder where to start. The app builds the day's practice.
3. **Makes progress visible and rewarding.** Singers improve slowly. Streaks,
   range maps and score history keep people practising long enough to improve.
4. **Teaches, not just measures.** Each exercise explains *why* (breath support,
   resonance, register transitions) and gives feedback in words a singer uses.
5. **Respects privacy and works offline.** Everything stays on the device.
   No accounts, no cloud, no recordings uploaded.

## 2. Principles

- **Real-time first.** Anything in the live path (capture → pitch → pixels) must
  be lock-free, allocation-free and measured. Analysis must never block the UI.
- **Honest scoring.** Scores must be explainable (every number maps to a
  visible measurement), stable (a glitch frame can't wreck a score) and, where a
  heuristic is uncalibrated (resonance), labelled as such.
- **Per-singer calibration.** Rooms, mics and voices differ wildly. Noise floor,
  comfortable range and a personal baseline should be measured, saved and used.
- **Delight is a feature.** Motion, colour, sound and tiny celebrations are what
  make a daily habit stick. They are part of the product, not polish.
- **Small, testable core.** Pitch, scoring and persistence stay in the pure
  library with unit tests; the UI is a thin layer on top.

## 3. Pillars and ideas

### 3.1 Practice that guides you
| Idea | Why it matters |
|---|---|
| **Daily plan**: a short routine (breathe, hum, trill, one skill exercise) assembled from the singer's history | Removes the "what do I do?" problem; the single biggest retention lever |
| **Guided curricula** (e.g. *First 30 days*, *Finding your head voice*, *Belting safely*) | Gives a path from novice to intermediate |
| **Warm-up / cool-down routines** that chain exercises with transitions | Real teachers sequence work; so should the app |
| **Adaptive difficulty**: target range, tolerance and duration adjust to recent scores | Keeps practice in the productive "just hard enough" zone |
| **Coaching text** after each attempt ("pitch drifted flat as you got louder, try more breath support") | Turns numbers into advice |

### 3.2 Feedback that feels alive
| Idea | Why it matters |
|---|---|
| **Smooth animated pitch trail** with glow, fade and a pulsing "now" marker | The core visual; it should be satisfying to watch your own voice |
| **Target lock-on feedback**: the band glows, the marker changes colour, a ripple fires when you hold the note | Instant, wordless reinforcement |
| **Celebrations** (confetti, score ring count-up) on good attempts | Reward loop |
| **Pitch visuals variants**: piano roll, vertical meter, "tuner needle" | Different learners prefer different mental models |
| **Waveform/spectrum view** toggle | Lets curious singers see harmonics and the singer's-formant region |
| **Theming**: dark/light/high-contrast, colour-blind-safe palettes | Accessibility and personal taste |

### 3.3 Skills and exercises
Breathing (paced inhale/hold/hiss), humming and resonance, lip trills and sirens,
sustained notes and crescendos, **pitch matching** (game), **ear training**
(interval and melody echo), **range finding**, plus later: scales and arpeggios
with a moving guide, vibrato rate/extent training, vowel modification
(formant targets), register-transition (passaggio) glides, dynamic control and
articulation drills.

### 3.4 Progress and motivation
| Idea | Why it matters |
|---|---|
| **Streaks** with a forgiving rule (one rest day) | Habit formation without guilt |
| **Vocal range map**: a piano strip showing lowest/highest/comfortable range over time | The most intuitive "I'm improving" graphic for singers |
| **Score history sparklines**, weekly activity, personal bests | Quantified progress |
| **Goals and milestones** (e.g. "hold a 20 s hiss", "reach G4") with badges | Gives short-term wins |
| **Pitch-matching game** with rounds, speed bonuses and high scores | Makes drilling fun |
| **Analytics**: pitch accuracy trend, stability by time of day, session length | Helps serious users and teachers |

### 3.5 Hearing yourself
| Idea | Why it matters |
|---|---|
| **Recording + playback** of attempts, overlaid with the target and the pitch trace | Singers learn a lot from hearing themselves back |
| **A/B compare** your take with a reference or your previous best | Concrete before/after |
| **Reference tones with timbres** (sine, piano-ish, vowel "ah") and drone/tonic | Easier to match than a pure sine |
| **Metronome / count-in** | Needed for rhythmic exercises |

### 3.6 Platform and quality
- **Input handling**: device selection, noise-floor calibration, level hints
  (too quiet / clipping), echo/feedback warning when speakers are used.
- **Latency measurement** and a low-latency path (smaller buffers, WASAPI
  exclusive / CoreAudio low-latency, ASIO optional).
- **Better pitch tracking**: McLeod/pYIN-style probabilistic tracking with
  Viterbi smoothing, noise-robust voicing decision, octave-error suppression,
  vibrato-aware smoothing.
- **Resonance model**: calibrated singer's-formant measure and harmonic-to-noise
  ratio, trained against teacher ratings; per-vowel formant tracking.
- **Packaging**: signed installers, auto-update, icons, localisation,
  accessibility (screen reader labels, keyboard navigation, large text).
- **Data**: export/import (CSV/JSON), backup, optional encrypted sync between a
  user's own devices, teacher/student sharing as a file.

## 4. Roadmap

Priorities are ordered by *(value to a singer) ÷ (effort)* with dependencies
respected. "Now" is this pass.

### Now: foundation + delight **[this pass]**
1. Hardened audio/analysis core (done in phase 1).
2. Custom theme, typography and an animated pitch trail with target lock-on
   feedback and celebrations.
3. A real home screen: greeting, daily plan, streak, exercise cards with
   last/best scores, weekly activity.
4. All five exercises implemented with scoring and logging: breathing,
   humming (with a live resonance meter), lip trill/siren with a moving
   contour, sustained-vowel crescendo, pitch range.
5. **Pitch-matching game** (ear training) with rounds and a score.
6. Multi-user: "who's practising?" chooser, avatars, per-user history.
7. Microphone calibration (noise floor → voicing threshold) saved per user;
   audio device selection.
8. Progress: score sparklines, vocal range map, streaks, activity chart.

### Next (1–2 releases)
1. Recording and playback of attempts with a pitch-trace overlay.
2. Coaching text generated from the metrics (rule-based first).
3. Adaptive difficulty and a smarter daily plan (weak spots first).
4. Interval/melody ear-training exercises; reference timbres; drone.
5. CSV/JSON export and database backup/restore.
6. Calibrated resonance scoring (collect examples, fit weights, add per-vowel models).
7. Latency measurement and low-latency stream options.

### Later
1. Guided curricula with lessons, goals and badges.
2. Scales/arpeggio trainer with a moving guide; vibrato and register exercises.
3. Probabilistic pitch tracker (pYIN/Viterbi) and vibrato analysis.
4. Teacher mode: share a plan and view a student's exported progress.
5. Optional multi-device sync (end-to-end encrypted); localisation.

Mobile is no longer a "later" item: the phone layout is now the primary design,
starting with Android. See [ADR 0001](adr/0001-mobile-first-ui.md).

## 5. Success measures
- **Time to first sound**: under 10 s from launch to seeing your own pitch.
- **Seven-day retention** and median streak length.
- **Score trend** per exercise per user improves over a month of practice.
- **Latency**: capture-to-pixel under 50 ms on a typical laptop.
- **Crash-free sessions** and zero panics on device changes (hot-unplug tests).

## 6. Risks and open questions
- **Scoring validity.** Nothing replaces a teacher. The app measures pitch,
  steadiness and loudness reliably; resonance and "healthy technique" are
  heuristics until validated against expert ratings.
- **Vocal health.** Avoid pushing range or volume; include rest prompts and
  warnings; never present the app as medical advice.
- **Room and speaker bleed.** Reference tones through speakers contaminate the
  microphone; the UI must nudge users toward headphones.
- **Fonts and icons.** The default egui fonts have limited symbols; custom
  painted icons (or a bundled font) are needed for a polished look.
- **Cross-platform audio quirks** (Bluetooth latency, exclusive-mode devices,
  macOS permissions) need real-device testing that CI can't provide.
