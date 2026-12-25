# Range training

Low and high exercises that start inside a singer's range and move a semitone
at a time, and two ranges kept per singer: the notes **touched** and the notes
held with **good quality**. This page says what the design relies on, what was
chosen without a source, and what the app cannot do.

Nothing here promises a wider range. The app is a practice aid, not a teacher,
and it gives no medical advice.

## Sources

Each was opened and read on 25 December 2026. For papers behind a paywall only
the PubMed abstract was read.

### Studies and reviews

- Stemple, Lee, D'Amico and Pickup (1994), *Journal of Voice* 8(3):271-278,
  [PubMed](https://pubmed.ncbi.nlm.nih.gov/7987430/). 35 adult women with
  normal voices, randomly placed in exercise, placebo and control groups. After
  **four weeks** the group doing vocal function exercises changed significantly
  in frequency range, maximum phonation time, phonation volume and flow rate.
  The others did not. The abstract does not describe them as singers. It is one
  small, short study and says nothing about what any one person will gain.
- *Does a Systematic Vocal Exercise Program Enhance the Physiologic Range of
  Voice Production in Classical Singing Graduate-Level Students?* (2020),
  *JSLHR* 63(4):1044-1052, [PubMed](https://pubmed.ncbi.nlm.nih.gov/32293967/).
  40 graduate opera majors, randomly assigned to vocal function exercises plus
  voice hygiene, or hygiene only, for 10 weeks. The exercise group's voice
  range profile area grew in total and in the upper and middle thirds; the
  hygiene group showed no significant change. **The abstract reports no
  significant gain in the lowest third.**
- Integrative review of semi-occluded vocal tract exercises (lip trills,
  humming, straws), [PubMed](https://pubmed.ncbi.nlm.nih.gov/34774370/). In
  vocally untrained adults they are reported to lower phonation threshold
  pressure and perceived effort and to reduce vocal fold impact stress.
- Keating, Garellek and Kreiman (2015), *Acoustic properties of different kinds
  of creaky voice*,
  [paper](https://pages.ucsd.edu/~mgarellek/files/Keating_etal_2015_ICPhS.pdf).
  Creak is not one thing: it may be low, irregular, double-pulsed or
  constricted, in different combinations.

### Teachers and voice organisations

- Ingo Titze, *The five best vocal warm-up exercises*,
  [PDF](https://vocology.utah.edu/_resources/documents/titzes_top_five_vocal_warm_ups.pdf):
  lip trills, humming or tubes on glides over a wide range; two-octave pitch
  glides on /i/ or /u/, first downwards only.
- NATS, [Music Theater resources](https://www.nats.org/Music_Theater_-_Resources.html):
  begin in a comfortable part of the range, not the extremes; five-note scales
  moved by half steps within that comfortable part; an octave slide among the
  basic patterns; soft to medium-soft volume while building the upper voice.
- Ragan, *Efficacy of vocal cool-down*, *Journal of Singing* 74(5),
  [PDF](https://www.nats.org/_Library/JOS_On_Point/JOS-074-5-2018-521_-_Efficacy_of_Vocal_Cool-Down_-_Ragan.pdf):
  its protocol includes a hummed glide moved by half steps at a soft to
  medium-soft level.
- *Registers: the snake pit of voice pedagogy*, *Journal of Singing* 77(2),
  [PDF](https://www.nats.org/_Library/JOS_On_Point/JOS-077-02-2020-175.pdf):
  the usual names are vocal fry (M0), chest or modal (M1), falsetto (M2) and
  whistle (M3), and the terms are not agreed.
- NIDCD, [Taking care of your voice](https://www.nidcd.nih.gov/health/taking-care-your-voice):
  do not overuse the voice; avoid singing when hoarse or tired; hoarseness, a
  raw or strained throat, or losing high notes are reasons to see a doctor.
- Teachers' own pages: [Ramsey Voice](https://ramseyvoice.com/how-to-sing-low-notes/)
  (five notes down, 5-4-3-2-1, on "ee", in an easy speaking-like voice) and
  [The Unlimited Voice](https://www.theunlimitedvoice.com/blog/stop-straining-on-your-lower-notes)
  (5-3-1 and 5-4-3-2-1 downwards, including on "foo"; pressing is the common
  fault at the bottom).

- Voice Science, [Vocal Function Exercises](https://www.voicescience.org/sing/vocal-function/)
  (a page for their own practice tool, describing Stemple's routine): its first
  exercise is a sustained "ee" on one pitch, held as long and as steadily as
  you can.
- Voice Science, [Messa di voce](https://www.voicescience.org/lexicon/messa-di-voce/):
  one pitch on one breath, from the softest voice to the loudest and smoothly
  back. It reports Titze et al. (1999), six trained singers, where those using a
  large loudness range tended to shorten the fade, and Köberlein et al. (2025),
  ten professionally trained singers, where slower swells were more stable than
  fast ones. We read these as described on that page, not in the papers.

## The exercises

| Exercise | Trains | Pattern | Sing | Mainly from |
| --- | --- | --- | --- | --- |
| Five down on ee | low | 5-4-3-2-1, rest on 1 | "ee" | Ramsey Voice |
| Five down on oo | low | 5-4-3-2-1 | "oo" | Unlimited Voice (rounded vowels going down) |
| 5-3-1 down on foo | low | 5-3-1 | "foo" | Unlimited Voice |
| Humming slide down | low | slide down a fifth and settle | hum | Titze (downward glides), Ragan |
| Octave slide on oo | high | up an octave, hold, down | "oo" | NATS, Titze |
| Lip-trill slide up | high | up a fifth, hold, down | lip trill | Titze, SOVT review |
| Five up and down on ee | high | 1-2-3-4-5-4-3-2-1, rest on 5 | "ee" | NATS |
| Straw slide, low to high | both | slow slide across the range | straw | Titze, SOVT review |
| Humming slide, high to low | both | slow slide across the range | hum | Titze, SOVT review |
| Long soft ee | control | one note, held | "ee" | Vocal Function Exercises |
| Swell and fade | control | one note, soft, louder, soft | "ah" | Messa di voce |

Each is one entry in `EXERCISES` (`src/range.rs`).

## A session

These numbers are **design choices**, not findings. Teachers' material supports
starting comfortably and moving by half steps; none of it fixes these values.

- Start 5 semitones inside the measured range (3 for whole-range slides), or 2
  semitones inside the last clean note of that exercise. A new exercise borrows
  the singer's own latest clean note at that end. With no range at all, measure
  one with Pitch range, or pick a start note.
- A clean round moves one semitone out. A poor one is repeated once; after two
  the session steps back one semitone, then ends.
- At most 8 rounds, the last an easy one at the starting note, with a 3 s rest
  between rounds.
- Never more than 2 semitones past the furthest note already known.
- A clean round needs the end note to be good quality (for lip trill and straw,
  held for its length) and at least half the sung frames within a semitone of
  the pattern.
- The octave is strict, unlike humming and lip trills elsewhere in the app.
- The microphone is ignored while the starting note plays, and for 0.3 s after.

## Soft holds and swell and fade

These two work on control. The note stays put, three rounds, and **they never
change either range**. The soft level, the moderate peak (the classical form goes
to the loudest), the three rounds and every number below are our design choices,
uncalibrated.

**Which note.** The middle of your good-quality range if it spans at least four
semitones, else the middle of your measured range, else the middle of what good
range there is at both ends, else a note you pick.

**Long soft ee.** The longest stretch within 50 cents of the note, in the exact
octave. Steadiness, clarity and length are scored as below, with full length at
5 s. **Loudness is not scored.** A clean hold needs steadiness of at least 50 and
90 % of the 5 s. A round ends 2 s after you stop, or at 20 s. Your best steady
hold is remembered (so it can't pass 20 s or so).

**Swell and fade.** The longest single breath (gaps up to 0.2 s, at least 3 s),
less 0.15 s at each end. It is split at its loudest point.

| Part | Measured from | Needed for a clean round |
| --- | --- | --- |
| Rise and fall | change in level between the first and last fifth of each side | at least 5 dB each |
| Swell and fade | the crescendo exercise's ramp score (size, full at 12 dB, and straightness), capped by evenness (correlation 0.6 scores 0, 0.95 scores 100); the fade is scored backwards | 50 each |
| Pitch staying put | distance between the highest and lowest half-second average pitch: 15 cents or less is 100, 55 or more is 0 | 50 |

Vibrato averages out of the pitch score. Levels are only compared within one
breath, so no loudness is claimed. A microphone with automatic gain or noise
suppression can flatten a swell. Sound below the calibrated noise gate is not
heard at all, so a very soft voice may need a closer microphone or a new
calibration. Vibrato does lower the hold's steadiness figure.

## How quality is worked out

For each end note the app takes the longest stretch within 50 cents of it, in
the exact octave. Under 0.25 s it was not reached. Otherwise four parts, 0-100:

| Part | Measured from | Full marks | None |
| --- | --- | --- | --- |
| Steadiness | spread of pitch in cents | 15 or less | 45 or more |
| Clarity | harmonic-to-noise ratio, times the share of frames with a pitch | 20 dB | 6 dB |
| Level | median level against the pitched part of the first round | within 9 dB | 21 dB down |
| Length | seconds held against seconds asked (up to 1.5 s) | all of it | none |

Good quality means every measured part is at least 50 and at least 90 % of the
length was held. Louder than the middle notes earns nothing extra. Lip trill and
straw notes are noisy and quiet by design, so they count as touched only.

**The thresholds are uncalibrated.** They were set with synthetic tones (clean,
with noise, and with irregular pulses like vocal fry), not with singers.

### What it cannot detect

- Which register or laryngeal mechanism made the sound.
- Strain, tension, pushing, pain, or whether anything is wrong with a voice.
- Vowel, resonance or musical quality.
- Creak that stays regular: a steady, clean low fry can read as a clear note.
- A noisy room lowers clarity; wide vibrato lowers steadiness; a microphone
  with automatic gain or noise suppression changes level and clarity.
- Reference tone and room echo through speakers: use headphones.

## Pitch detection limits

Range training uses its own detector (`Yin::for_range`), tested with synthetic
audio at 44.1 and 48 kHz:

- Pure and voice-like tones read in the right octave from **G1 (49 Hz) to F6
  (1397 Hz)**, including with light noise. Below about F1 and above about F#6 it
  reports nothing.
- C2 to C4 with a very weak or missing fundamental keep their octave.
- Above that, a tone whose fundamental is very weak can still be read an octave
  off, or not at all. Real microphones that cut bass, hum from mains power and
  room noise have not been tested.

The everyday exercises keep the earlier detector, so their scores are unchanged.
It costs about 0.6-0.7 ms per 10.7 ms frame in a release build, against
0.3-0.4 ms for the everyday one.
