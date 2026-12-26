# Vocal Forge

Vocal Forge is an early desktop prototype of a voice-training app. You pick a
singing exercise, and it listens to your microphone and shows your pitch and
loudness as you sing. It also plays a reference tone to match, and it keeps a
local history of your results for each singer.

It is written in Rust with egui. Everything stays on your computer: there are
no accounts and no network access.

## Status

**Working prototype.** All six exercises (breathing, humming, lip trill,
crescendo, pitch range and a pitch-matching game) are playable end to end, with
scoring and per-singer history. Pitch detection and the scoring formulas are
unit-tested on synthetic signals, but they have **not been tuned with real
singers or real microphones yet**, so treat the scores as a guide.

The long-term plan is in [`docs/VISION.md`](docs/VISION.md).

## Features

**Home.** A greeting, a *today's warm-up* checklist (breathing, humming, lip
trill, crescendo), your practice streak with a weekly activity chart, a card per
exercise with a score sparkline and your best score, and a piano strip showing
your measured vocal range.

**Who's practising?** With two or more profiles the app asks who is singing at
launch (with no profile it offers a short set-up). Switching singer is also in
the top bar. Results, streaks, history and microphone calibration are all per
singer.

| Exercise | What you do | What is scored (0–100) |
|---|---|---|
| Diaphragmatic breathing | Follow a pacer orb: inhale, hold, then a long hissed "sss" | Duration of the hiss against the plan, and loudness steadiness, per breath |
| Humming / buzz | Hold a hummed target note; a live *buzz meter* shows a resonance estimate | Pitch stability, time on target, steady loudness. Resonance is reported separately |
| Lip trills with pitch slides | Follow a moving target (fifth up and back, octave siren, ...) | Tracking error against the glide, coverage, smoothness (breaks and cracks) |
| Sustained vowel crescendo | Hold one vowel on a target note, swell soft to loud | Pitch stability, time on target, size and smoothness of the loudness ramp |
| Pitch match (ear training) | Hear a note, sing it back; lock on and hold it for half a second | Per round: speed to lock and accuracy of the locked stretch; overall is the mean |
| Pitch range | Slide to your lowest and highest comfortable notes | Lowest and highest *held* notes (about 0.35 s within half a semitone) and the span |

**Range training.** Nine low, high and whole-range exercises (scales and slides
on vowels, hum, lip trill or a straw), plus two control exercises. Each of the nine starts inside your range and moves a
semitone after each clean round, at most 8 rounds, and your next session resumes
just inside where you last sang cleanly. Two ranges are kept per singer, the
notes *touched* and the notes held with *good quality*, shown on the piano strip
and day by day in History. The octave is strict here, and the microphone is
ignored while the starting note plays. Quality is an uncalibrated guide, not a
health check: see [docs/RANGE_TRAINING.md](docs/RANGE_TRAINING.md) for sources,
rules and limits.

The two control exercises stay on one comfortable note and never change a range.
**Long soft ee** scores how steady and how long, not how loud, and remembers your
best. **Swell and fade** looks for a smooth rise and fall on a steady pitch,
comparing loudness only within that breath.

Lip trill, humming and pitch match forgive singing the right note in a different
octave. Every result is saved to the active singer's history; scores are stored
in `metrics.overall_score`.

**The pitch scope.** A scrolling, glowing pitch trail with a target band, a
guide curve for glides, an animated orb at the present moment, a loudness meter
with your gate marked, and a confetti burst for a great score or a locked-on note.

**Resonance heuristic.** For voiced frames the app takes an FFT and compares the
energy in 2–4 kHz (the "singer's formant" region) with the voice band, and
combines that with a harmonic-to-noise estimate from the pitch detector's
clarity. It is a rough, **uncalibrated** guide and is labelled that way.

**Microphone calibration.** *Settings → Calibrate for your room* measures about
three seconds of quiet and sets a loudness gate: `clamp(95th percentile + 8 dB,
-70, -25)`. Sound under the gate is not treated as your voice. It is saved per
singer (or for the session when no singer is selected). With the demo voice on,
the measurement is shown but not saved.

**Devices and errors.** Choose the input and output device in Settings (saved).
Opening devices never blocks the window; a missing or failing microphone shows
a clear message with **Retry** and **Use the demo voice**, and a saved device
that has disappeared falls back to the system default. Audio errors never panic.

**Demo voice.** A built-in synthetic voice (harmonics, vibrato, a little breath
noise and a 3 kHz formant, plus steady and hiss modes) stands in for a singer
when there is no microphone. In each exercise it behaves like someone doing it,
which makes the app testable and demo-able without a person. Its results are
listed in History, marked *(demo)*, but never count towards a singer's
bests, streaks, range or resume point.

**History.** Per singer: totals, streaks, a sparkline and best score per
exercise, the range map and the 40 most recent results. Timestamps are shown in
UTC.

### Screenshots

`vocal-forge-notes/` (next to the repo in the author's workspace) holds
screenshots made by the tour below. Regenerate them with:

```sh
xvfb-run -a -s "-screen 0 1280x1200x24" cargo run -- --tour ./vocal-forge-notes
```

### Command line

```
vocal-forge [--demo] [--phone] [--tour DIR]
```

`--demo` starts with the synthetic voice. `--tour DIR` runs a scripted walk
through every screen with the demo voice and a temporary database, saving
screenshots into `DIR`, then exits. `--phone` opens a phone-sized window (390 x 844
points), alone or with either of the others.

## Stack

| Part | Choice |
|---|---|
| UI | [egui](https://github.com/emilk/egui) / `eframe` 0.38, glow (OpenGL) renderer with X11/Wayland on Linux |
| Audio I/O | [`cpal`](https://github.com/RustAudio/cpal) 0.18 for microphone capture and reference-tone output |
| Pitch detection | Own pure-Rust **YIN** implementation (`src/pitch.rs`); no C bindings |
| Persistence | SQLite through [`rusqlite`](https://github.com/rusqlite/rusqlite) 0.43 with the `bundled` feature (no system SQLite needed) |
| Data directory | [`directories`](https://docs.rs/directories) 6 |
| Spectrum | Own radix-2 FFT (`src/spectrum.rs`) |
| Screenshots | [`png`](https://docs.rs/png) writes the tour's screenshots |

**Pitch method.** YIN (de Cheveigné & Kawahara, 2002) works like this:
1. Compute the squared-difference function.
2. Normalize it with a cumulative mean.
3. Take the first dip below a 0.15 threshold and refine it with parabolic
   interpolation.
4. Treat frames quieter than the silence threshold, and unvoiced noise, as "no pitch".

It is tuned for 60–1100 Hz, which covers the singing voice. The app analyses
audio about 94 times per second. Unit tests check it on synthetic sines from
82 to 880 Hz at 44.1 and 48 kHz, and on tones with harmonics, all within ±1%.

## Build and run

You need **Rust 1.95 or newer** (stable). Clone the repo, then build and run:

```sh
cargo build --release
cargo run --release
```

### Linux

Install the ALSA and windowing development packages:

```sh
# Debian / Ubuntu
sudo apt-get update
sudo apt-get install -y build-essential pkg-config libasound2-dev \
  libxkbcommon-dev libwayland-dev libx11-dev libxcursor-dev libxrandr-dev libxi-dev \
  libgl1-mesa-dev libegl1-mesa-dev

# Fedora
sudo dnf install gcc pkgconf-pkg-config alsa-lib-devel libxkbcommon-devel \
  wayland-devel libX11-devel libXcursor-devel libXrandr-devel libXi-devel mesa-libGL-devel mesa-libEGL-devel
```

On Linux, cpal talks to ALSA by default. On systems that use PipeWire or
PulseAudio, the ALSA compatibility plugins (`pipewire-alsa` or
`libasound2-plugins`) let the app use the default system devices.

### macOS

```sh
xcode-select --install
cargo run --release
```

**Microphone permission.** The first time the app opens the microphone, macOS
asks for permission. Allow it. If you declined earlier, re-enable it under
*System Settings → Privacy & Security → Microphone*. Audio access for a binary
started from a terminal can also depend on the terminal app's permission.

### Windows

Install the *Visual Studio Build Tools* with the "Desktop development with C++"
workload, plus the Rust MSVC toolchain. Then run `cargo run --release`.
Microphone access is controlled by *Settings → Privacy & security → Microphone*
(allow desktop apps).

### Checks

```sh
cargo test
cargo clippy --all-targets -- -D warnings
cargo fmt --check
```

## Database

The database is a single SQLite file in the OS data directory:

| OS | Location |
|---|---|
| Linux | `~/.local/share/vocal-forge/vocal-forge.sqlite3` (or `$XDG_DATA_HOME/vocal-forge/`) |
| macOS | `~/Library/Application Support/dev.shan-alexander.vocal-forge/vocal-forge.sqlite3` |
| Windows | `%APPDATA%\shan-alexander\vocal-forge\data\vocal-forge.sqlite3` |

To use a different file, for example a test database, set `VOCAL_FORGE_DB`:

```sh
VOCAL_FORGE_DB=/tmp/vf-test.sqlite3 cargo run
```

If the database can't be opened, the app falls back to a temporary in-memory
database and says so in the status bar. The status bar always shows where the
data is stored.

### Schema (version 3)

```sql
CREATE TABLE users (
    id             INTEGER PRIMARY KEY,
    name           TEXT NOT NULL UNIQUE COLLATE NOCASE CHECK (length(trim(name)) > 0),
    voice_type     TEXT,
    notes          TEXT,
    created_at     TEXT NOT NULL DEFAULT (strftime('%Y-%m-%dT%H:%M:%fZ', 'now')),
    noise_floor_db REAL,   -- v2: measured room noise, dBFS
    gate_db        REAL,   -- v2: loudness gate derived from it, dBFS
    calibrated_at  TEXT    -- v2: when it was measured (UTC)
);

CREATE TABLE sessions (
    id          INTEGER PRIMARY KEY,
    user_id     INTEGER NOT NULL REFERENCES users(id) ON DELETE CASCADE,
    started_at  TEXT NOT NULL DEFAULT (strftime('%Y-%m-%dT%H:%M:%fZ', 'now')),
    ended_at    TEXT
);

CREATE TABLE exercise_results (
    id              INTEGER PRIMARY KEY,
    session_id      INTEGER NOT NULL REFERENCES sessions(id) ON DELETE CASCADE,
    kind            TEXT NOT NULL,   -- breathing, humming, lip_trill, crescendo, pitch_match, pitch_range, range_*
    lowest_hz       REAL,
    highest_hz      REAL,
    resonance_score REAL,            -- humming only
    completed       INTEGER NOT NULL DEFAULT 0 CHECK (completed IN (0, 1)),
    metrics         TEXT NOT NULL DEFAULT '{}' CHECK (json_valid(metrics)),
    created_at      TEXT NOT NULL DEFAULT (strftime('%Y-%m-%dT%H:%M:%fZ', 'now'))
);

CREATE TABLE settings (            -- v2: app-wide key/value
    key   TEXT PRIMARY KEY,
    value TEXT NOT NULL
) WITHOUT ROWID;

CREATE TABLE range_results (       -- v3: beside a range_* result (MIDI notes)
    result_id   INTEGER PRIMARY KEY REFERENCES exercise_results(id) ON DELETE CASCADE,
    good_low    INTEGER,           -- held with good quality
    good_high   INTEGER,
    clean_low   INTEGER,           -- last clean round, where next time resumes
    clean_high  INTEGER
);
```

- Migrations 2 and 3 only add columns and tables, so older databases upgrade in
  place and keep their data. Each migration runs in a transaction. Once
  upgraded, an older build refuses to open the file.
- Foreign keys are turned on for every connection (`PRAGMA foreign_keys = ON`),
  and the app checks that they are on.
- Schema changes are ordered migrations tracked in `PRAGMA user_version`.
  The app refuses to open a database written by a newer version, or one with a
  nonsensical version.
- Timestamps are UTC ISO-8601 strings; "today" and streaks use the singer's
  local time (`localtime`).
- `metrics` holds exercise-specific details as JSON, always including
  `overall_score` for scored exercises. Sparklines, bests and streaks are
  computed from it with `json_extract`. `demo_input: true` marks a result of the
  demo voice; every progress query leaves those out.
- Settings keys in use: `input_device`, `output_device`, `tone_volume`.

## Project layout

```
src/
├── main.rs          entry point
├── lib.rs           library root
├── app.rs           app state, audio pump, exercise state machines, CLI
├── views.rs         welcome, home, profiles, history, settings screens
├── ui_exercises.rs  one screen per exercise
├── scope.rs         the pitch scope and level meter widgets
├── theme.rs         palette, typography, charts, icons, confetti
├── tour.rs          scripted demo-voice tour that saves screenshots
├── audio.rs         cpal input/output on their own threads, demo input
├── ring.rs          lock-free sample queue between the audio thread and the UI
├── pitch.rs         YIN pitch detector, RMS / dBFS
├── spectrum.rs      FFT, singer's-formant ratio, HNR, resonance estimate
├── notes.rs         Hz <-> MIDI, note names, cents
├── analysis.rs      streaming tracker, crescendo scoring, pitch-range tracker
├── quality.rs       how good a held note was
├── range.rs         range-training exercise table and session rules
├── ui_range.rs      range-training screen and range history
├── scoring.rs       breathing, humming, lip-trill, pitch-match and calibration scoring
├── synth.rs         reference sine and synthetic demo voice
├── exercises.rs     exercise catalogue, daily plan, match-target picker
└── db.rs            SQLite schema, migrations, users, sessions, results, progress queries
docs/VISION.md       roadmap from prototype to a world-class trainer
docs/RANGE_TRAINING.md  sources, rules and limits of range training
```

## Next steps

The prioritised roadmap, with reasoning, is in [`docs/VISION.md`](docs/VISION.md).
The nearest items:

- **Tune with real voices.** Record a few singers and teachers, compare the
  scores with human ratings, and adjust the formulas and thresholds. The
  resonance estimate in particular needs per-user, per-microphone calibration.
- **Guided curricula.** Turn the daily warm-up into levelled plans that adapt to
  your scores, with rest days and goals.
- **Recording and playback.** Save a take and compare it with an earlier one.
- **Richer ear training.** Intervals, short melodies and call-and-response, built
  on the pitch-match game.
- **Progress analytics.** Range growth and score trends over weeks; export to
  CSV/JSON and back up the database.
- **Latency and robustness.** Measure input-to-display latency, and test more
  devices and sample rates.
- **Polish.** A4 tuning setting, flat note names, accessibility (keyboard use and
  a colour-blind-safe palette), and installers for each OS.

## License

Licensed under either of [Apache License, Version 2.0](LICENSE-APACHE) or
[MIT license](LICENSE-MIT) at your option.
