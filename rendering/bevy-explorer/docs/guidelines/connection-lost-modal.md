# Connection Lost modal

The React HUD follows Unity Explorer's
[`ErrorPopupWithRetry.prefab`](https://github.com/decentraland/unity-explorer/blob/333aa8826979186f1380058cc75f74b9630e4879/Explorer/Assets/DCL/UI/ErrorPopup/Assets/ErrorPopupWithRetry.prefab)
and the copy supplied by
[`MultiplayerConnectionWatchdog.cs`](https://github.com/decentraland/unity-explorer/blob/333aa8826979186f1380058cc75f74b9630e4879/Explorer/Assets/DCL/PluginSystem/Global/MultiplayerConnectionWatchdog.cs).
`ErrorPopup` composes the existing `ModalShell`, `Button` and popup host, and
`ConnectivityFeedback` opens it; the engine remains the sole owner of connectivity policy.
The same popup carries the loading's Connection Error (Exit Application, and Continue on the
web) and Session Ended (Exit Application only, centred at the same 190-pixel width); both stay
up after Exit Application until the page or the engine goes. The sign-in screens have a
Connection Error of their own (`features/startup/connectionError.ts`: a plain dialog with Exit and
Retry and its own text), which unity-explorer also keeps apart from this popup: do not merge the
two.

At the 1920×1080 reference size, the centered card is 600×417 with a 396×277
content area and 70-pixel vertical padding. It has a 62×62 connection icon, a
20-pixel semibold title, 16-pixel regular description and two 190×46 actions
separated by 15 pixels. The card uses the prefab's purple surface, rounded
background, black scrim, glow positions and original image textures. Retry requests
engine recovery and is disabled while the command is pending. The engine clears the
offline warning when the retry begins and restores it if the probe fails. The dialog
follows the engine's streamed state; a failed probe leaves the controls
visible. A failed command also leaves them available. Recovery dismisses the dialog.
Escape and backdrop clicks cannot dismiss it.

The buttons read **Exit Application** and **Retry**. The message is:

> You appear to be offline. Please check your internet connection and retry.

## Assets and license

These files in `library/ui/apps/hud/features/error` are unchanged copies from
`decentraland/unity-explorer` at `333aa8826979186f1380058cc75f74b9630e4879`,
under its [Apache-2.0 license](https://github.com/decentraland/unity-explorer/blob/333aa8826979186f1380058cc75f74b9630e4879/LICENSE).
The Explorer source tree includes the Apache-2.0 license in `source/LICENSE`.

| Local file | Unity path under `Explorer/Assets/Textures/Common/` |
| --- | --- |
| `connection-lost.png` | `InternetErrorImg.png` |
| `modal-light.png` | `ModalImgBottomLight.png` |
| `radial-glow.png` | `RadialGlow.png` |

Both HUD hosts bundle these shared assets; neither reads a sibling Unity checkout.

## Platform differences

The port retains the React HUD's responsive scale, focus trap and button motion.
Unity uses width-based canvas scaling; the HUD uses its existing bounded
width/height scale. Unity's hover/click audio and Animator controller are not
ported. CSS and Unity's UI renderer can differ in alpha blending, font rasterization
and antialiasing; prefab values and original textures are preserved, but pixel parity
with a running Unity client has not been established. Exit Application follows the
HUD's existing session sign-out rather than terminating the browser or native process.

The capture is an isolated React fixture with forced disconnected state:

![Connection Lost modal](connection-lost-unity.jpg)
