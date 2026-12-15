# Working in the 3Yiddish terminal

Run `3yiddish` to open the app. Press **Ctrl+K** or type **/** in an empty composer. Type part of a command, then click a result or use the arrow keys and Enter. Scroll one row at a time with the mouse wheel. Page Up and Page Down move by a screen, and Home and End jump to the first and last results. Esc or a click outside closes the menu. Available commands depend on the current screen, installed models and playback state.

## Hosted or local

On desktop, `3yiddish tui` starts in **Hosted**. Open **Sign in** for JTech Forums. The TUI shares the command-line login in the OS credential store. The desktop and Android apps sign in separately. Hover over the account or open it for credits. Use **Credit history** for charges and **Devices** to renew or revoke sessions. **Earn credits** offers short clip corrections and ZIP submissions for review.

- **Service and modes** changes where the next request goes. Sending audio transcribes it or translates speech to English. Sending text translates it to English or Yiddish. Selecting a mode does not submit the draft.
- **Hosted job** checks an existing job by ID. Esc stops waiting for a single request. The server can still finish it and charge credits. Check job status or credit history before retrying. A hosted retry asks before uploading again.
- **Batch transcription** takes one file path per line. Review the selection before starting. Stop ends a batch after the current file.
- **Private Note** keeps the audio exchange out of saved session text and bulk text exports. Hosted audio still goes to the service. Original files and local recordings may remain on disk. **Hosted privacy** manages diagnostic and model-sharing consent separately from the local queue.
- **Use local service** or `3yiddish tui --local` selects the companion. Choose this for offline Live and draft dictation. Chat always runs locally and keeps your speech service selection. For an existing companion use `3yiddish tui --local --server http://127.0.0.1:8793`. Local requests do not use hosted credits. Android terminal builds use local mode. Use the Android app for JTech sign-in there.

## Shortcuts

| Action | Keys |
| --- | --- |
| Move focus between buttons | Tab and Shift+Tab |
| Activate a focused button | Enter |
| Dismiss a menu, cancel an edit or stop live mode | Esc |
| Start Live Reader or switch the live view | F9 |
| Start or stop ordinary Live | F11 or Ctrl+L |
| Quit | Ctrl+Q |
| Read earlier messages | Mouse wheel or PageUp and PageDown |
| Return to the newest message | Ctrl+End |
| Find a saved session by title, folder or message text | Ctrl+F |
| Export the visible tab as text | Ctrl+E |

## Editing and correcting

Use the arrows to move through the draft, including mixed Yiddish and English. Hold Shift to select. Ctrl+A selects all. Use Ctrl+C to copy a selection, Ctrl+V to paste, Ctrl+Z to undo and Ctrl+Y to redo. With no selection, Ctrl+C still quits. Use Ctrl+J for a new line. Shift+Enter or Alt+Enter also work if the terminal sends a distinct key. Enter submits the draft.

Pause over an icon to see its name. Hover over a message to reveal actions directly below it. Move off the message and its actions to hide them. Click an untimed transcript word to correct it. For a timed word, press F2 first, then click. The word stays highlighted in the transcript. Type its replacement and press Enter or click Save. Press Esc or click Cancel to leave the word unchanged. Corrections use the accent color. With an empty draft, Ctrl+Z undoes the last saved correction in that tab during this session.

## Live Reader

Live Captions and Live Reader follow Service and modes. Hosted streams previews and final phrases using JTech credits. Speech to English translates the audio. Choose Local for on-device recognition. On stop, wait for the last phrase or press Esc again to keep only available captions.

Choose **Dictate into draft** in the command menu, then F10 to finish or Esc to cancel. Hosted sends audio on finish and uses credits. Dictation always inserts a transcript into the draft for review. Desktop system-wide dictation stays local.

Hold the broadcast icon immediately left of the microphone for about 0.6 seconds or press F9. From Chat this opens Transcribe and keeps your chat draft. Each word enters from the right, grows in the center and shrinks toward the left before joining the transcript above. If a long passage arrives at once, the reader speeds up and shows the words in order. This can put the animation behind the speaker. The recognizer may revise a phrase as it hears more speech.

Scroll the written transcript with the wheel, arrows, Page Up or Page Down. Home jumps to the beginning. New speech keeps animating while you read. Press End or scroll back to the bottom to follow new lines again.

Press F9 again or hold the stop button to switch views while the same microphone session continues. A short click on stop, F11 or Esc ends capture and returns the transcript to the conversation. The large letters use terminal blocks or braille dots. Smaller text is used when a phrase cannot fit or the font lacks a glyph.

To try it without opening a microphone, run `THREE_YIDDISH_DEMO=1 3yiddish tui` and press F9.

## Audio

Use F10 to start and stop a take. Listen with Space. T removes quiet edges with a short margin on each side. F10 discards the current take and starts again. Enter submits it. Live mode and Playground have their own recording controls.

Click a voice note to play it. On native desktop playback, click its waveform to seek.

| During playback | Keys |
| --- | --- |
| Pause or resume | Alt+P |
| Skip five seconds | Alt+Left or Alt+Right |
| Cycle through 0.5× to 2× | Alt+S |
| Set loop start, set end, clear loop | Alt+B three times, once at each step |

Speed changes pitch. External players and phone playback have fewer controls. With word timestamps, clicking a word starts playback there. The current word is highlighted. A supplied word confidence below 0.70 gets an underline. Missing scores and timestamps stay unknown.

The transcription indicator uses one row of dots in the terminal accent color. Chat can also use a smooth animation when the terminal supports images. None of these effects require GPU inference.

Long Frontier recordings can show previews as chunks finish. Translated chat can show completed sentences while later sentences are still being translated. Single-result engines show the completed answer. Live mode displays rolling drafts.

## Local storage

The app saves both tabs and drafts under `state/sessions/` in the app home and resumes the most recently saved session. Ctrl+K offers New session, Rename session and Organize session in folder. A folder is a searchable label. Clear the label to ungroup a session. Demo mode skips session persistence.

Session JSON is local plain text. On Unix, new session directories use mode 0700 and files use 0600. Audio references point to existing files. Moving a source recording can prevent playback. Microphone takes are under `state/recordings/`. Removing a session file with the app closed leaves audio and exports intact.

Choose an export format in Ctrl+K. TXT and Markdown contain the current tab. SRT and VTT require complete word timings and use one cue per word. For multiple recordings the cue times follow each other using the available durations. Hover and choose Export for a single message as text. Files go into `state/exports/`.
