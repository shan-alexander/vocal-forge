# Vocal Forge

Vocal Forge is an early desktop prototype of a voice-training app. You pick a
singing exercise, and it listens to your microphone and shows your pitch and
loudness as you sing. It also plays a reference tone to match, and it keeps a
local history of your results for each singer.

It is written in Rust with egui. Everything stays on your computer: there are
no accounts and no network access.

## Status

**Prototype.** Two of the five exercises work end to end: the *sustained vowel
crescendo* and *pitch range exploration*. The other three are placeholders.
Pitch detection and the scoring formulas work on synthetic test signals, but
they have not been tuned with real singers or real microphones yet.

## Features

**Exercise menu.** There are five exercises:

| Exercise | State | What it does or plans to do |
|---|---|---|
| Diaphragmatic breathing | Coming soon | Timed inhale, hold and long hissed exhale |
| Humming / buzz (mask resonance) | Coming soon | Hum on a target note; planned resonance score |
| Lip trills with pitch slides | Coming soon | Follow a glide curve on the pitch trace |
| **Sustained vowel crescendo** | **Ready** | Hold one vowel on a target note and swell from soft to loud without the pitch drifting |
| **Pitch range exploration** | **Ready** | Find your lowest and highest comfortable held notes |

The two coming-soon exercises that use pitch (humming and lip trills) already
offer free practice with the live pitch tracker and the reference tone.

**Sustained vowel crescendo.**
- Choose a target note. The default comes from the profile's voice type.
- Play a generated sine-wave reference tone, with a volume control.
- Live readout of the fundamental frequency in Hz, the nearest note name and
  the cents offset, plus the cents offset from the target.
- A scrolling 8-second pitch trace with ±25 and ±50 cent target bands.
- An RMS loudness meter in dBFS, and a loudness-over-time graph for the attempt.
- When you stop, or when the set time (4–15 s) runs out, you get three scores
  from 0 to 100:
  - **Pitch stability:** 100 − 2 × (the standard deviation of the pitch, in cents).
  - **Held the target:** the percentage of voiced time within ±50 cents of the target.
  - **Loudness ramp:** 60% for how much louder you got (full credit at a 12 dB rise
    from the first fifth to the last fifth of the attempt), and 40% for how
    steady the rise was (the squared correlation of dB with time).
  - **Overall:** the mean of the three. An attempt counts as completed if voice
    was detected for at least 60% of the planned time (minimum 2 s).
- The result is saved to the active profile.

**Pitch range exploration.**
- Uses the same live tracker and a trace that spans a wide range.
- A note only counts toward your range if you hold it for about 0.35 s within
  ±0.5 semitone. That way glitches and octave jumps don't inflate the range.
- Saves the lowest and highest notes held, and the span in semitones.

**No microphone?** If no input device is found, the app stays open. It shows a
clear "Microphone unavailable" message and offers **Retry** and **Use demo
input**. The demo input is a built-in synthetic voice: a harmonic tone with
vibrato and a soft-to-loud swell, which restarts when you start an attempt.
If a device opens but stays silent, a "No sound? Use the demo voice instead"
link is available.

**Profiles and history.** You can create, view, edit and delete singer profiles.
Each profile has a name, an optional voice type and optional notes. Deleting a
profile also deletes its sessions and results. The app starts a practice session
when you select a profile and ends it when you switch profiles or close the app.
The **History** screen shows, for the active profile:
- the best lowest and highest notes
- the best resonance score (empty until resonance scoring exists)
- attempts and completions per exercise
- the 50 most recent results

## Stack

| Part | Choice |
|---|---|
| UI | [egui](https://github.com/emilk/egui) / `eframe` 0.38, glow (OpenGL) renderer with X11/Wayland on Linux |
| Audio I/O | [`cpal`](https://github.com/RustAudio/cpal) 0.18 for microphone capture and reference-tone output |
| Pitch detection | Own pure-Rust **YIN** implementation (`src/pitch.rs`); no C bindings |
| Persistence | SQLite through [`rusqlite`](https://github.com/rusqlite/rusqlite) 0.43 with the `bundled` feature (no system SQLite needed) |
| Data directory | [`directories`](https://docs.rs/directories) 6 |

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

### Schema (version 1)

```sql
CREATE TABLE users (
    id          INTEGER PRIMARY KEY,
    name        TEXT NOT NULL UNIQUE COLLATE NOCASE CHECK (length(trim(name)) > 0),
    voice_type  TEXT,
    notes       TEXT,
    created_at  TEXT NOT NULL DEFAULT (strftime('%Y-%m-%dT%H:%M:%fZ', 'now'))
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
    kind            TEXT NOT NULL,          -- 'crescendo', 'pitch_range', 'humming', ...
    lowest_hz       REAL,
    highest_hz      REAL,
    resonance_score REAL,
    completed       INTEGER NOT NULL DEFAULT 0 CHECK (completed IN (0, 1)),
    metrics         TEXT NOT NULL DEFAULT '{}' CHECK (json_valid(metrics)),
    created_at      TEXT NOT NULL DEFAULT (strftime('%Y-%m-%dT%H:%M:%fZ', 'now'))
);
```

- Foreign keys are turned on for every connection (`PRAGMA foreign_keys = ON`),
  and the app checks that they are on.
- Schema changes are ordered migrations tracked in `PRAGMA user_version`.
  The app refuses to open a database written by a newer version.
- Timestamps are UTC ISO-8601 strings.
- `metrics` holds exercise-specific details as JSON. For the crescendo, that is
  the full score breakdown, the target note and whether the demo voice was
  used. New exercises can add their own fields without changing the schema.

## Project layout

```
src/
├── main.rs        entry point
├── lib.rs         library root
├── app.rs         egui screens: menu, exercises, profiles, history
├── audio.rs       cpal microphone input, demo input, reference-tone output
├── pitch.rs       YIN pitch detector, RMS / dBFS
├── notes.rs       Hz ↔ MIDI, note names, cents
├── analysis.rs    streaming tracker, crescendo scoring, pitch-range tracker
├── synth.rs       reference sine and synthetic demo voice
├── exercises.rs   exercise catalogue
└── db.rs          SQLite schema, migrations, user CRUD, sessions, results
```

## Next steps

### Remaining exercises
- **Diaphragmatic breathing.**
  - Add a visual pacer for inhale 4 · hold 4 · exhale 8, with adjustable ratios.
  - Time the hissed "sss" exhale from the mic level and score how steady it is.
  - Log the longest steady exhale.
- **Humming / buzz.**
  - Hum on a target note with the reference tone.
  - Add a resonance score (see below).
  - Log the best resonance score per session.
- **Lip trills with pitch slides.**
  - Draw a target glide curve on the pitch trace, for example a fifth up and back.
  - Score how closely and smoothly the slide follows the curve.
  - Log the lowest and highest notes reached.

### Resonance scoring heuristic
The goal is to estimate how much "ring" or singer's-formant energy a hum or
vowel has. A suggested approach:
1. **Singer's-formant ratio.** Take an FFT of voiced frames (about 2048–4096
   samples, Hann window). Compare the energy in roughly 2–4 kHz (2.3–3.8 kHz is
   often cited for the singer's formant) with the total energy, and express it
   in dB: `10·log10(E_2-4k / E_total)`.
2. **Harmonic-to-noise ratio (HNR).** Estimate it from the autocorrelation peak
   at the pitch period (`r = acf(T0) / (acf(0) − acf(T0))`), or from YIN's
   clarity. A clean, resonant tone has a high HNR, while breathy tone is lower.
3. **Combine** the two into a 0–1 or 0–100 score and store it in
   `exercise_results.resonance_score`.
4. **Calibrate.**
   - Normalise per user and per device, because mic frequency response and
     distance change the spectrum a lot. One option is to record a baseline
     "normal speaking voice" or "straight tone" sample and report the change
     from it.
   - Compare scores with a teacher's ratings on a few recordings, and fit the
     weights.
   - Consider a narrow-band (third-octave) measure so the result doesn't
     depend on the FFT size.
   - Save the calibration in a future `settings` or per-user column.

### Multi-user switching
- The profile picker in the top bar already switches profiles, and on startup
  the app reselects the last active profile.
- Next:
  - A "who is practising?" screen at launch when there is more than one profile.
  - Optionally, per-profile preferences: target note, reference-tone volume,
    calibration.
  - Avatar or colour per profile.
  - Remember the last exercise.

### Microphone and level calibration
- Show input-device selection.
- Add a noise-floor measurement ("stay quiet for 2 s") to set the silence
  threshold automatically.
- Add an input-gain hint so the level meter sits in a healthy range.
- Detect clipping.
- Save calibration per device.

### Latency
- Use smaller audio buffers where the backend allows.
- Measure and show input-to-display latency.
- Move pitch analysis off the UI thread if frame rates grow.
- Timestamp frames so the trace stays aligned.

### Export and backup
- Export history to CSV or JSON.
- Back up or restore the SQLite file.
- Show charts of progress over time, such as range growth and crescendo scores
  per week.

### Other ideas
- Waveform view alongside the pitch trace.
- A4 tuning setting (e.g. 442 Hz).
- Flat note names (B♭) as an alternative to sharps.
- Guided warm-up routines that chain several exercises.
- Package the app for each OS, with icons and installers.

## License

Licensed under either of [Apache License, Version 2.0](LICENSE-APACHE) or
[MIT license](LICENSE-MIT) at your option.
