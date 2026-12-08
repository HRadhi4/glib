# Third-party components

Glib's own code is covered by LICENSE.md. It relies on the components below, which keep
their own licences.

## Voice engines (downloaded on first run into the Glib data folder)

| Engine | Used for | Licence |
|---|---|---|
| NVIDIA Parakeet TDT 0.6B v2 (ONNX build from the sherpa-onnx project) | Listening to recordings | CC-BY-4.0 (credit NVIDIA) |
| DPDFNet-2 48 kHz HR (Ceva), ONNX build from the sherpa-onnx project | Noise removal | Apache-2.0 |
| Kokoro v1.0 (hexgrad), ONNX build from kokoro-onnx | British and American reader | Apache-2.0 |
| Chatterbox voice conversion (Resemble AI) | Speaking in your voice | MIT |
| Chatterbox ONNX export (onnx-community; INT8 build by TigreGotico) | Running Chatterbox without PyTorch | Apache-2.0 |
| WavLM-Large (Microsoft), first 6 layers, converted to ONNX for Glib | Closest-to-my-voice engine | MIT |
| kNN-VC prematched HiFi-GAN vocoder (Baas, van Niekerk, Kamper), converted to ONNX for Glib | Closest-to-my-voice engine | MIT |

The two kNN-VC files are hosted on this repository's `models` branch with their licence.

Chatterbox's optional Perth watermark is not applied by Glib.

## Built into Glib

Glib is written in Rust. Its main parts:

- ONNX Runtime (MIT) and sherpa-onnx (Apache-2.0), shipped as libraries next to `glib.exe`.
- ort (MIT or Apache-2.0), the Rust connection to ONNX Runtime.
- misaki-rs (MIT), the reader's pronunciation dictionary, and the g2p_en letter-to-sound model
  (Kyubyong Park, Apache-2.0; see LICENSE-g2p_en.txt) for words that are not in it.
- cpal (Apache-2.0) for the microphone, hound (Apache-2.0) and Symphonia (MPL-2.0, unmodified)
  for sound files, tiny_http, ureq, rustls, ndarray, regex, serde and their dependencies, under
  MIT, Apache-2.0, BSD, ISC, Zlib, Unicode and similar permissive licences.

No GPL code is used: the reader no longer depends on eSpeak.

## Installer

Built with Inno Setup (Jordan Russell and Martijn Laan, Inno Setup License).

## Logo

The Glib logo files in `assets`, `installer` and `crates/app/ui/assets` belong to the copyright holder of Glib.
