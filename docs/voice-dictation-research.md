# Voice dictation for Keel

Research and implementation proposal · 23 December 2026

## Decision

Start with **composer dictation**. Click the microphone, speak, stop, edit, then send with the existing controls. Make local transcription the default. The user should be able to dictate while an agent runs without sending, queuing, or interrupting anything.

**First experiment** — On macOS 26+, compare Apple's SpeechTranscriber and DictationTranscriber on the same developer prompts. Prefer SpeechTranscriber for live preview when supported. Give DictationTranscriber an equal trial with a small developer glossary because Apple specifically documents vocabulary hints for it. Both use SpeechAnalyzer, so this comparison needs only one native bridge. Apple manages model assets and performs transcription on the device. [Apple WWDC walkthrough](https://developer.apple.com/videos/play/wwdc2025/277/) · [DictationTranscriber](https://developer.apple.com/documentation/speech/dictationtranscriber) · [Contextual strings](https://developer.apple.com/documentation/speech/analysiscontext/contextualstrings)

**Change the order if coverage is the priority.** If the first release needs one backend across older macOS versions, unsupported Apple locales, or frequent English and Indonesian switching, prototype multilingual Whisper first. Compare base and small via whisper-rs. Verify the pinned native library builds and runs on the oldest supported machines before promising coverage. Apple's OS eligibility alone cannot establish recognition support for a given language. Whisper lists Indonesian, which does not establish accuracy when switching languages mid-sentence. [Whisper languages](https://github.com/openai/whisper/blob/main/whisper/tokenizer.py) · [Apple asset management](https://developer.apple.com/documentation/speech/assetinventory)

**Ship one backend first** if it meets the launch audience's needs. Keep an explicit unavailable state elsewhere. Add a second backend only for a measured gap. No silent network fallback. There is no user OS or locale distribution in this analysis and no claim that a particular recognizer wins on Keel audio.

## Options worth testing

| Option | Best use | Consequence for Keel |
|---|---|---|
| macOS keyboard Dictation | Immediate baseline | Focus the editor and use the configured Dictation shortcut. Verify marked text and insertion in GPUI. System settings control availability and processing. No Keel recording UI. [Apple instructions](https://support.apple.com/guide/mac-help/mh40584/mac) |
| SpeechAnalyzer with SpeechTranscriber | Live local preview on supported modern Macs | macOS 26+, hardware and locale dependent. Download assets on demand. Volatile segments can change. [Apple](https://developer.apple.com/videos/play/wwdc2025/277/) |
| SpeechAnalyzer with DictationTranscriber | Short prompts, custom vocabulary, some additional devices and locales | Same macOS 26 API floor even though the models support older hardware. Test punctuation and identifier accuracy. [Apple](https://developer.apple.com/documentation/speech/dictationtranscriber) |
| SFSpeechRecognizer | Older Macs where Apple's on-device recognizer works | Check supportsOnDeviceRecognition and set requiresOnDeviceRecognition explicitly. Fail closed if unavailable. Additional authorization and lifecycle handling. Test short utterances and interruption limits. [Apple capability check](https://developer.apple.com/documentation/speech/sfspeechrecognizer/supportsondevicerecognition) · [Recognition requests](https://developer.apple.com/documentation/speech/sfspeechrecognitionrequest/requiresondevicerecognition) |
| whisper.cpp via whisper-rs | Downloadable offline backend with a Rust interface | Native C/C++ build, model distribution and memory cost. Start with stop-to-transcribe. Upstream's rolling-window streaming example repeats inference. [whisper.cpp](https://github.com/ggml-org/whisper.cpp) · [Rust bindings](https://docs.rs/whisper-rs/latest/whisper_rs/) |
| WhisperKit | Alternative if Swift and Core ML are already a good fit | Upstream lists macOS 14+ for the SDK. Additional Swift package and model deployment. Test against whisper.cpp on identical audio before taking both dependencies. [Argmax](https://github.com/argmaxinc/WhisperKit) |
| Parakeet TDT 0.6B v3 | Short offline prompts in its supported languages | 25 European languages including English. Indonesian is absent. Compare batch via FluidAudio/Core ML or transcribe-rs/ONNX. Parakeet EOU is a separate streaming model. Review CC BY 4.0 attribution and the specific converted artifact. [NVIDIA](https://huggingface.co/nvidia/parakeet-tdt-0.6b-v3) · [FluidAudio](https://github.com/FluidInference/FluidAudio) · [transcribe-rs](https://github.com/cjpais/transcribe-rs) |
| Hosted file transcription | Optional fallback for users who accept uploading recordings | Simple bounded request after stop. Easy to cancel before upload. Network delay and service credentials. [OpenAI file transcription](https://developers.openai.com/api/docs/guides/speech-to-text) |
| Hosted streaming | Opt-in live results where local quality or speed falls short | Audio leaves during recording. Cancellation cannot retract audio already sent. Requires connection and partial-result handling. [Deepgram](https://developers.deepgram.com/docs/keyterm) · [OpenAI](https://developers.openai.com/api/docs/models/gpt-live-transcribe) |

### Local model sizing

Upstream estimates for standard whisper.cpp models follow. These are model figures, not measured increments to Keel's resident memory. [Model table and Metal support](https://github.com/ggml-org/whisper.cpp) · [OpenAI weights and MIT license](https://github.com/openai/whisper)

| Model | Disk | Approximate memory | Trial |
|---|---:|---:|---|
| tiny | 75 MiB | 273 MB | Low-resource comparison |
| base | 142 MiB | 388 MB | First multilingual download |
| small | 466 MiB | 852 MB | Test whether fewer corrections justify the extra memory |

Use multilingual weights unless the user chooses English only. Try quantization after establishing an accuracy baseline. The upstream Metal backend makes Apple Silicon attractive. Measure contention with GPUI, Chromium previews, builds and local LLMs. Load lazily, keep one warm context briefly, and evict on idle or memory pressure. With whisper-rs, reuse the context, create per-session state and run inference off the UI thread. Feed normalized mono 16 kHz samples. A 60-second 16-bit mono buffer is about 1.83 MiB. Bound the buffer separately from the much larger model.

Do not ship weights inside every Keel update. Show size and progress before download, pin a version and digest, validate before atomic installation, and provide retry and delete controls. Use a per-user model directory outside the bundle. Include license notices for each distributed component and artifact. Apple-managed assets instead use AssetInventory and its reservation limits. Do not promise Keel can delete a shared Apple model.

### Hosted cost and data handling

USD list-rate comparison using 20 minutes per workday for 22 days, or 440 minutes per user per month. The 100-user column assumes 44,000 minutes. Excludes taxes, retries, negotiated rates, minimums and any privacy-related pricing changes. Recheck when enabling a provider.

| Service | USD/min | One user | 100 users |
|---|---:|---:|---:|
| Local recognition | 0 in API charges | 0 | 0 |
| [OpenAI gpt-transcribe](https://developers.openai.com/api/docs/models/gpt-transcribe) | 0.0045 | 1.98 | 198.00 |
| [OpenAI gpt-live-transcribe](https://developers.openai.com/api/docs/models/gpt-live-transcribe) | 0.0170 | 7.48 | 748.00 |
| [Deepgram Nova-3 monolingual streaming](https://deepgram.com/pricing) | 0.0048 | 2.11 | 211.20 |
| [Deepgram Nova-3 multilingual streaming](https://deepgram.com/pricing) | 0.0058 | 2.55 | 255.20 |
| [Deepgram monolingual with Keyterm Prompting](https://deepgram.com/pricing) | 0.0061 | 2.68 | 268.40 |

For a hosted experiment, start with gpt-transcribe on completed clips. The [file guide](https://developers.openai.com/api/docs/guides/speech-to-text) recommends it and documents prompt, keyword and language hints, a 25 MB limit, and retirement of older transcription models on February 26, 2027. Use in-memory WAV for short clips. Streaming a completed file's response cannot show words while the user is still speaking.

[OpenAI's data controls](https://developers.openai.com/api/docs/guides/your-data) list no abuse-monitoring or application-state retention for /v1/audio/transcriptions and 30 days of default abuse-monitoring retention for /v1/realtime. Confirm the actual endpoint and account controls before making privacy claims. [Deepgram's program](https://developers.deepgram.com/docs/the-deepgram-model-improvement-partnership-program) documents mip_opt_out=true on every request. Require it and confirm effective pricing. [Keyterms](https://developers.deepgram.com/docs/keyterm) can appear in query parameters, so exclude them from request logs.

Offer a separate speech provider setting with an explicit disclosure of the audio destination. Never infer consent from a chat provider login. Use a dedicated user credential or a managed service with short-lived access. Never distribute a shared API secret. Keel's [connection store](../crates/engine/src/connections.rs) keeps service tokens in the engine. If reusing that boundary, design an ephemeral authenticated upload path separate from conversation commands, with no body logging, history or retry queue. This extra work is a reason to defer cloud support.

## Implementation plan for this checkout

### 1. Make the interaction safe

Use a separate mic control in the [regular and new-chat composer](../crates/ui/src/view/composer_view.rs#L939). The [bot DM composer](../crates/ui/src/view/composer_view.rs#L621) renders separately. Leave DMs, approval forms, the terminal and global shortcuts out of the pilot. Provide a focused keyboard toggle, click-to-stop and Escape to discard. Add hold-to-talk later with handling for key repeat, focus loss and missed key-up events. [Claude Code's dictation interface](https://code.claude.com/docs/en/voice-dictation) is a useful precedent for hold mode and caret insertion.

Show preparing, listening, finishing and error states. Start the elapsed timer only when capture begins. Show a level indicator plus text, respect reduced motion and label controls for VoiceOver. Announce start, stop and failures without reading every partial. Offer an explicit stop button even when using a keyboard shortcut. Stop automatically at a visible 60-second pilot limit. A pause is normal when thinking through code.

The existing [primary action](../crates/ui/src/composer.rs#L19) switches among Send, Queue and Stop. [Enter dispatches it](../crates/ui/src/view/mod.rs#L1059). Keep the mic separate. During capture, Enter may finish recording and must consume the event. During finalization, consume repeated Enter events. Guard mouse and keyboard submission consistently. Preserve a deliberate way to interrupt an active agent. Speech itself must never trigger an action.

### 2. Own the session in the UI

Add a small Rust session controller and a macOS-specific adapter under crates/ui/src. Keep microphone access out of headless operation, the agent protocol, CEF and MCP. Give the controller a fake backend for deterministic tests.

- Model Idle → Preparing → Listening → Finishing → Idle. Cancel and failure release resources from every state. Allow one microphone owner across windows.
- Bind a session ID to the window, [chat generation and project](../crates/ui/src/view/mod.rs#L2684), editor identity, draft revision and selected range. Avoid relying on chat ID alone because new chats can have no ID. Invalidate before requesting cancellation, including while permission or model downloads are pending.
- Pass immutable events to GPUI through a bounded channel. Coalesce level and preview updates. Preserve final and terminal events. Never call GPUI from the audio callback. Ignore stale callbacks and duplicate completion.
- Render provisional results in a temporary preview. For Apple, reconcile segments by audio time range and finality. A finalized segment can precede the end of the recording. On stop, close input, finalize through the last buffer, drain results and commit once. Bound finalization time. Offer explicit recovery for incomplete results.
- Cancel and discard on chat or project switch, window closure, loss of app focus or sleep. If the user edits or moves the selection in the same draft, offer **Insert here** or **Discard** when ready. Do not overwrite a newer edit. Defer while an input method is composing.
- Insert through the pinned gpui-base 0.9.1 TextareaState. Use insert for an empty selection or replace for an intentional selection. Both set atomic undo intent. Verify one change event and one undo in the actual multiline editor. Preserve Unicode, spacing, inline tokens, attachments and cursor position. Never rebuild the entire draft with set_value or simulate a clipboard paste.
- [on_composer_changed](../crates/ui/src/view/mod.rs#L4736) checks mentions and schedules draft persistence after 400 ms. Only the committed text should reach it. Hide [prompt suggestions](../crates/ui/src/view/prompt_suggestion.rs) while listening. After insertion, normal draft storage applies, and sending can share text with the chosen agent provider. Explain this separately from where audio is processed.

### 3. Connect native capture and recognition

The checkout pins gpui-fast and already uses objc2 in [the UI manifest](../crates/ui/Cargo.toml). I found no existing speech backend. The installed macOS 26.0 SDK declares SpeechAnalyzer, SpeechTranscriber and DictationTranscriber available from macOS 26.0. The [bundle](../scripts/bundle-mac.sh#L94) declares 12.0. [Publishing](../scripts/publish-mac.sh#L43) targets arm64 and [the DMG workflow](../scripts/dist-mac.sh#L22) also builds x86_64. A declared minimum is not proof every dependency runs there.

For the Apple trial, compile a small Swift bridge using a compatible SDK, with a C-compatible interface for prepare, start, stop, cancel and event delivery. Keep async sequences, native buffer lifetimes and cancellation inside Swift. Guard the new APIs with availability checks, verify weak linking and launch on older systems, and build for the actual Cargo target architecture. Check Swift runtime linking in a packaged build. If this introduces unacceptable toolchain requirements, a Rust capture plus whisper-rs prototype avoids the Swift bridge.

1. Resolve the requested locale against supported locales. Check asset status and offer installation before opening the microphone. Allow cancellation. Do not silently substitute a different language.
2. Request microphone access only on deliberate use. Include NSMicrophoneUsageDescription in both [debug](../scripts/dev-app.sh#L82) and [distribution](../scripts/bundle-mac.sh#L81) main app plists. Handle denial with a Privacy & Security link. For legacy SFSpeechRecognizer include NSSpeechRecognitionUsageDescription and its authorization path. Verify the permission prompts for the chosen on-device API separately. [Apple capture permissions](https://developer.apple.com/documentation/avfoundation/requesting-authorization-to-capture-and-save-media) · [Speech permission](https://developer.apple.com/documentation/speech/asking-permission-to-use-speech-recognition)
3. Supply the [audio input entitlement](https://developer.apple.com/documentation/bundleresources/entitlements/com.apple.security.device.audio-input) for hardened runtime builds. Check the final signature after [the distribution re-sign](../scripts/dist-mac.sh#L34). Keep microphone privileges off unrelated helpers.
4. Use AVAudioEngine input capture. Negotiate the analyzer's compatible format and convert off the audio callback. Handle Bluetooth changes, missing devices, zero input and overflow explicitly. Keep only bounded in-memory audio. Detach taps and release the device on every terminal path. [Apple recording and transcription sample](https://developer.apple.com/documentation/speech/bringing-advanced-speech-to-text-capabilities-to-your-app)
5. Keep raw audio, hints and provisional text out of logs, analytics, crash attachments, RPC journals and durable commands. For offline validation, download assets first, disable networking and verify a complete session. Verify the microphone indicator clears after cancellation.

### 4. Optimize for developer language

Start with an editable local glossary such as Keel, GPUI, Loro, Tokio, serde, CEF and Cargo.toml. Try hints with and without the glossary. Only use a provider's documented hint mechanism. Keep private file paths, repository contents and recent conversation out of hosted hints by default. Use a separate user action to resolve ambiguous file names to real references. A spoken name must not automatically attach a file, invoke a slash command or route a message to a teammate.

Avoid automatic LLM rewriting in the first release. A polished transcript that drops “don't”, changes a version, or converts “main” into another branch can change the work an agent performs. If cleanup is offered later, make it reversible and show the original.

## How to choose the winner

Use the same consented clips for each recognizer and a separate live test for device startup and interruptions. Start with 60 clips from at least three speakers, 10 per category below. Include built-in and Bluetooth microphones, quiet and noisy rooms, and 5, 15 and 45 second prompts. Record exact intended text and mark important tokens. Include languages actual users request.

| Category | Example spoken prompt | Score explicitly |
|---|---|---|
| Natural instruction | “Explain why the sidebar jumps when I switch chats.” | Meaning and editing time |
| Acronyms and product terms | “Check GPUI, CEF and Loro in Keel.” | Exact names and false glossary insertions |
| Paths and identifiers | “Open composer underscore view dot R S and inspect handle primary button.” | composer_view.rs and handle_primary_button, scored separately from raw word accuracy |
| Numbers and negation | “Use version zero point one point fifteen. Don't push to main.” | 0.1.15 and preservation of the prohibition |
| Mixed language | “Tolong cek bagian composer di Keel, jangan ubah Cargo.toml.” | Indonesian, English terms, file name and negation |
| Hesitation and silence | “Change the timeout to ten… actually fifteen seconds.” Plus silent controls. | Final value, no invented words on silence |

Compare system Dictation, both Apple modules where available and Whisper base/small. Add Parakeet for supported locales or one hosted service only with permission to upload the test audio. Run paired trials with and without hints. Keep a holdout set when tuning terms. Report failures by language and hardware, including unsupported combinations. Small pilot samples expose failure modes but cannot establish rare error rates.

**Primary measure** — median time from end of speech to an acceptable draft, including corrections. Also compare against typing the same tasks. Track raw word error rate, case-sensitive exact developer-token recall, erroneous substitutions, lost negations, unedited acceptance rate, cold startup, warm first preview, stop-to-final p50/p95, peak memory and UI responsiveness. Score spoken punctuation normalization separately. Measure with an active agent and browser preview on a low-memory Apple Silicon Mac and a newer machine. Test older macOS and Intel if offered.

**Proposed pilot gates** — zero unintended sends, queues, interruptions, stale insertions or persisted partials in lifecycle tests. Require one-step undo, correct offline behavior, and no local audio uploads. Aim for warm first preview under 750 ms where supported and p95 stop-to-insertion under 1.5 seconds for 15-second clips on the baseline Mac. These are product targets, not measured results. Inspect every polarity or number error before expanding the pilot.

**Test the unhappy paths** — permission denied or revoked, missing asset offline, cancelled download, unplugged mic, silence, repeated start/stop, stop during setup, late results after Escape, rapid project switching, simultaneous windows, typing while finalizing, selected emoji, marked text, inline mentions, running agent, active suggestion, and app shutdown. Use synthetic provider events before real microphone tests.

## Delivery sequence

1. Verify system Dictation in the actual GPUI composer. Build a fake-provider session with safe insertion, cancellation and undo. This tests the shared interaction before integrating a model.
2. Compare the Apple modules and a downloadable Whisper baseline. Use the results and target OS distribution to select one backend. Publish the supported language and device matrix.
3. Pilot with opt-in users. Address correction time and rough edges before adding a second provider, bot DMs, answer fields or global shortcuts. Keep voice commands and continuous listening outside this feature.

This report is based on repository and SDK inspection and linked primary documentation. No app build, model installation, microphone capture, benchmark or hosted transcription request was performed.
