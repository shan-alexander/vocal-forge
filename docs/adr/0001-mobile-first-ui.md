# ADR 0001: Mobile-first UI, starting with Android

- **Status:** Accepted
- **Date:** 2026-12-25
- **Decided by:** the project owner

## Context

Vocal Forge trains the voice, and people practise wherever they happen to be.
A phone is usually within reach and a computer often is not. The owner wants to
train from a phone, and expects most singers will too.

The current UI was designed for a desktop window:

- The window opens at 1180 × 800 and cannot be smaller than 820 × 600
  (`src/app.rs`), which is wider than a phone held upright.
- Home, Profiles, Settings and the breathing exercise use two columns
  (`src/views.rs`, `src/ui_exercises.rs`).

`docs/VISION.md` had mobile under "Later", as a different front end over the
same core crate. This record brings it forward and makes it the reference design.

Capture, pitch tracking, scoring and storage are already separate modules from
the views, so changing the UI does not require changing how singing is measured.

## Decision

**The phone layout is the primary design for Vocal Forge, and Android is the
first platform it is built for.**

1. **Design for the phone first.** Every screen is designed for a phone held
   upright: one column, touch-sized controls, and nothing that depends on hover
   or a keyboard shortcut.
2. **Other platforms follow.** Desktop, a future browser version and a later iOS
   version use the same screens, navigation and patterns. They do not get
   separate designs.
3. **Larger screens adapt.** Extra width may add spacing, enlarge the pitch
   display or place existing cards side by side. It must not add features or
   navigation that the phone lacks.
4. **One Rust core, thin platform shells.** Audio analysis, scoring, exercises,
   storage and screens stay shared. A shell handles only what its platform
   requires, such as startup, permissions, the storage location and
   pause/resume.
5. **Android ships as a private, directly installed APK first.** An app store
   release is outside this decision.
6. **Stay on `egui` (`eframe`).** Rather than rewriting into Slint, Tauri 2,
   Dioxus, or UniFFI + Jetpack Compose, Vocal Forge keeps `egui` for the
   mobile-first UI and Android trial build. Because `egui` has no built-in
   Material 3 widgets, Material 3 patterns (touch targets, spacing, navigation)
   will be approximated inside `egui`'s custom theming. Revisit only if the
   real-phone trial shows a hard blocker (such as unusable text input or
   accessibility).

## Consequences

**Better**

- The app can be used where people practise.
- There is one design to maintain and test instead of one per platform.
- A small screen forces each exercise to show only what the singer needs.

**Costs**

- The two-column, wide-window layouts are deprecated as the reference design.
  They keep working until each screen is replaced.
- Every screen needs rework, including navigation, the pitch display and result
  cards. Anything shown only on hover needs a visible or tappable equivalent.
- The 820-pixel minimum width has to go, so the phone layout can also be
  developed and checked in a narrow desktop window.
- Desktop users will see a simpler layout that uses less of a wide window.

**Rules for new work**

- A new or changed screen must work at phone width before it is adjusted for
  wider windows.
- UI pull requests include a phone-width screenshot.

## Alternatives considered

- **Keep the desktop design and shrink it for phones.** Rejected: the phone
  would remain the compromise, although it is where most practice is expected.
- **Separate phone and desktop designs.** Rejected: every feature would be
  designed, built and tested twice.
- **Native Android screens over the Rust core.** Not chosen for now: it may
  handle text entry and accessibility better, but those screens could not be
  reused on desktop or the web. See the first open question.

## Open questions

- **Real-phone validation of `egui`.** The toolkit question is resolved in favor
  of staying on `egui` (pending the real-phone trial). On-screen keyboard,
  accessibility and battery use still need verification on a physical Android
  device; a switch to another framework would require a new ADR.
- **How do phones process microphone sound?** Automatic volume control or noise
  reduction could affect calibration and loudness scores.
- **What happens to a session** when a call arrives, the screen locks or the user
  switches apps?
- **What does the browser version need?** Microphone access and saved progress
  have not been tested in WebAssembly.
- **When will the Android shell be ready?** No date is set. It depends on a trial
  build and a test on a real phone.

## Follow-ups

1. Prove that the app builds, installs and hears the microphone on an Android
   phone.
2. Agree on the phone navigation and the layout of Home and one exercise.
3. Convert the remaining screens one at a time, checking each on desktop too.
4. Add the Android shell: microphone permission, private storage, and
   pause/resume.
