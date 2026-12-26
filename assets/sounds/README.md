# Keel notification sounds

Each cue starts with a round electronic tap. A brighter overtone fades first, leaving a soft body to the sound. The slight pitch bend gives the taps a liquid quality. All three use the same original Sound recording, edited into separate cues with changes in timing, pitch, gain and decay.

| Keel event | Asset | Length | Listening cue |
| --- | --- | --- | --- |
| Finished | [done.wav](done.wav) | 540 ms | Three quick rising taps blend into a single flourish. The last note rings out. |
| NeedsInput | [needs-input.wav](needs-input.wav) | 580 ms | Two bright scoops 250 ms apart. The second lifts like a question. |
| Error | [error.wav](error.wav) | 430 ms | Two low taps 138 ms apart. The second bends downward and closes quickly. |

## Research and design choices

- Apple recommends brief, distinctive custom alerts consistent with the app. I kept the longest cue under 600 ms so even the spaced pair leaves room for the next event. That duration is a design choice for Keel. [Apple notification guidelines](https://developer.apple.com/design/human-interface-guidelines/notifications)
- Experiments on short interface sounds suggest using rhythm, register and timbre together, particularly when people hear each cue in isolation. Here the number of taps separates completion from the other two events. The two pairs differ in spacing, register and direction so listeners have several ways to recognize them. [Glasgow earcon guidelines](https://www.dcs.gla.ac.uk/~stephen/earcon_guidelines.shtml)
- Experiments on warning sounds found that speed, pitch, harmonics and the shape of a sound over time affect perceived urgency. A stopped coding turn can usually wait. I used a quick downward gesture and kept the error at the same average signal level as completion. The mapping is a design hypothesis for Keel. [Edworthy, Loxley and Dennis, 1991](https://pubmed.ncbi.nlm.nih.gov/1860703/)
- Keep the existing banner, unread marker, mute and background controls available. People may miss a cue in noise or work with audio off. [Microsoft sound guidance](https://learn.microsoft.com/en-us/windows/win32/uxguide/vis-sound)

## Playback and validation

Use the 48 kHz mono 16-bit PCM WAVs for app playback. The files measure −21.5 dBFS RMS each, with true peaks at or below −7.6 dBFS. Equal RMS does not guarantee equal perceived volume. The WAVs were auditioned and checked for clipping. Keel embeds all three WAVs. With Keel (default) selected in Settings → Notifications, use Preview next to each trigger to hear its cue. A system sound or imported file overrides all three and has one shared preview. None silences them all.

For a listening test, demonstrate each cue once, then shuffle five instances per event with the screen hidden. Record which events listeners confuse on laptop speakers at low volume and again on headphones. Ask about fatigue after a work session, especially for the frequent completion cue. These tests remain open.
