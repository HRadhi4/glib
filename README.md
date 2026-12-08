<p align="center"><img src="assets/glib-logo.png" alt="Glib" width="260"></p>

# glib

<a href="https://ko-fi.com/hradhi4"><img src="https://img.shields.io/badge/Ko--fi-Buy%20me%20a%20coffee-FF5E5B?logo=kofi&logoColor=white" alt="Support on Ko-fi"></a>

A recording app for narration that is read from a script. It runs entirely on your own
computer: after the one-time set-up, nothing you record leaves it.

Glib shows the script one sentence at a time. For every line you record it can:

- **Polish** your real recording: remove "um" and "uh", repeated words and false starts,
  shorten long pauses, remove background noise and give it a finished, even sound. It compares
  what you said with the script and points out wrong or missing words.
- **Rebuild** the line: a natural reader says the script exactly as written, in a British or
  American accent (your choice), and Glib speaks that reading in your voice, learned from samples
  of your voice. No slips, a clear accent and a livelier delivery.

You choose, line by line, which version goes into the final audio file. Every line, polished or
rebuilt, goes through the same finishing chain, so the whole recording sounds consistent.

## Install (Windows 10 or 11, 64-bit)

1. Run **GlibSetup.exe**. If Windows shows a blue "Windows protected your PC" box, choose
   **More info**, then **Run anyway** (the installer is not code-signed yet).
2. Follow the steps. No administrator rights are needed; Glib installs for your user only.
3. The first time Glib opens, it downloads its voice engines (about 1.8 GB) once.

To uninstall, use **Settings > Apps** in Windows. Your recordings and voice samples are kept in
`%LOCALAPPDATA%\Glib` until you delete that folder yourself.

## Use

1. **My Voice**: read the text on screen for a few minutes, in a quiet room with soft furnishings.
   Five minutes or more gives the best match. Each sample gets a quality check.
2. **Record**: paste a script, press **Space**, read the line, press **Space** again.
   Green means the take matches the script. Amber means it needs a second look.
3. Use **Rebuild this line** for lines that are hard to get right, or **Rebuild every line**
   for a whole script in the chosen accent.
   Or skip recording altogether: **Make the audio without recording** (on the new-script page) or
   **Read the whole script in my voice** reads every line in your voice and chosen accent and
   saves the audio file. Only your voice samples are needed.
4. **Export the audio** saves one 24-bit WAV file at your chosen loudness, ready for the video editor.

**Settings** has noise removal strength, the loudness target (-14 LUFS for YouTube, -16 LUFS to
leave room for music), pause lengths, reading speed, the accent (British or American) and reader, and a "Say it this way"
list for words that are spoken differently from how they are written (NASA is said "nasa").

## How it works

| Step | What happens |
|---|---|
| Listening | NVIDIA Parakeet compares each take with the script, word by word |
| Polish | Slips are cut at the quietest nearby moment with short crossfades; each cut is kept only if a second listen confirms the line is closer to the script |
| Rebuild | Kokoro reads the line in a British or American accent, then one of two voice engines speaks it in your voice (below) |
| Finishing | Rumble filter, neural noise removal at 48 kHz (DPDFNet), narration EQ, de-esser, compressor, loudness to a LUFS target (ITU-R BS.1770) and a true-peak limiter at -1 dBTP |

## The two voice engines

| | Natural | Closest to my voice |
|---|---|---|
| How it works | Chatterbox generates fresh speech from the cleanest 10 seconds of your samples | kNN-VC rebuilds every sound from pieces of your own recordings |
| Sounds like you | Partly | Closely |
| Needs | Any samples, even short or a little echoey | 5+ minutes of clean, echo-free samples |
| Risk | A little generic | Copies any room echo or noise in your samples |

Glib chooses automatically: it uses **Closest to my voice** once your samples are long and clean
enough, and **Natural** before that. You can override this in Settings. The quality check on each
voice sample tells you if your room is too noisy or echoey.

## Good to know

- No graphics card is needed. Polish takes a few seconds per line; Rebuild takes a little longer.
- Polish only keeps a cut after listening again and confirming the line is closer to the script.
  If a slip cannot be removed cleanly, it says so instead of damaging the take.
- The word check is advice, not a verdict: unusual words, names and numbers are sometimes misheard.
- Rebuilt audio is computer-generated speech in your voice. Use it only with your own voice.

## Support

If Glib saves you time, you can buy me a coffee on Ko-fi. It helps me keep adding features and fixing problems.

<a href="https://ko-fi.com/hradhi4"><img src="https://img.shields.io/badge/Ko--fi-Buy%20me%20a%20coffee-FF5E5B?logo=kofi&logoColor=white&style=for-the-badge" alt="Support on Ko-fi"></a>

## Licence

Free for noncommercial use under the PolyForm Noncommercial License 1.0.0 (LICENSE.md).
Commercial use needs a separate licence (COMMERCIAL-LICENSE.md). The voice engines have their
own licences (THIRD-PARTY-NOTICES.md).

## For developers

Written in Rust. `crates/core` is the engine: `pipeline.rs` (Polish, Rebuild, reading without a
recording, export), `master.rs` (finishing chain), `align.rs` (script comparison), `engines.rs`
(listening and noise removal), `g2p.rs` (pronunciation), `tts.rs` (reader), `vc.rs` (voice
conversion) and `models.rs` (engine downloads). `crates/app` is the program: the local connection
behind the window, recording, the job queue, and `ui/index.html` (the interface). Build with
`cargo build --release -p glib`. The installer is built and tested on Windows by
`.github/workflows/windows.yml` from `installer/glib.iss`.
