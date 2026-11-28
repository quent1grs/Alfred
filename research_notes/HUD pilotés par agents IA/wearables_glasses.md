# AI-agent-driven HUDs on wearables and smart glasses (state as of Nov 2026)

## Meta Ray-Ban Display + Neural Band, and Meta Orion: layout, cards, gestures, notification policy

### Takeaway
Meta Ray-Ban Display is a monocular, right-eye, ~20° 600x600 HUD with three horizontal tabs (quick controls / home / app grid). Navigation is driven by a small fixed set of EMG micro-gestures, and notifications appear as pop-up bubbles you swipe away. Reviewers praise the band's reliability but call the UI finicky, laggy and app-poor. Meta publishes developer constraints (600x600, additive display, dark backgrounds, 16-24 px text, D-pad key events), but I found no public rule on auto-hide timing or any preference learning.

### Cited Findings
**Display and layout**
- The HUD floats only in the right eye, slightly below and right of center. It covers about 20° of FOV at 600x600, and the image is "sharp and clear, albeit very translucent". Meta claims ~2% light leakage — [UploadVR hands-on](https://uploadvr.com/meta-ray-ban-display-hands-on-meta-neural-band)
- Three tabs. Home (center, default) shows date/time, notifications, current music and a Meta AI button. The app library (right) is a two-column grid (WhatsApp, Instagram, Messenger, Messages, Calls, Camera, Music, Photos, Captions, Maps, Tutorials, Hypertrail) with 4 rows visible. Quick controls (left) hold volume, brightness, Do Not Disturb, and shortcuts to Captions/Camera/Music — [UploadVR](https://uploadvr.com/meta-ray-ban-display-hands-on-meta-neural-band)
- Another description of the same structure: an app launcher, a home screen for Meta AI and notifications, and a settings page — [Engadget review](https://www.engadget.com/wearables/meta-ray-ban-display-review-chunky-frames-with-impressive-abilities-193127070)

**Neural Band gestures (Meta help pages, current mapping)**
- A double tap of middle finger on thumb wakes the display or turns it on/off. A single middle-finger tap goes back. Index-to-thumb tap selects. A thumb swipe along the index finger scrolls. A double tap of thumb on the side of the index finger starts or exits Meta AI. Pinch-and-twist sets volume or zoom — [Meta help: How to use Neural Band](https://www.meta.com/help/ai-glasses/764536076119235/); [UploadVR](https://uploadvr.com/meta-ray-ban-display-hands-on-meta-neural-band); [RoadtoVR hands-on](https://roadtovr.com/hands-on-meta-ray-ban-display-glasses-neural-band-offer-a-glimpse-of-future-ar-glasses/)
- Users can reassign the thumb double-tap and invert swipe directions in the Meta AI app — [Meta help: configure gestures](https://www.meta.com/help/ai-glasses/981971383959484/)
- Neural handwriting: the user traces letters with a finger to type messages or Meta AI queries — [Meta help: neural handwriting](https://www.meta.com/help/ai-glasses/866944989643926/); [Meta help: handwriting to Meta AI](https://www.meta.com/help/ai-glasses/2377487402774911/)
- Gestures work with the arm resting at the side or on the lap, even in darkness. Each recognized gesture gives haptic feedback — [UploadVR](https://uploadvr.com/meta-ray-ban-display-hands-on-meta-neural-band); [Meta Neural Band page](https://www.meta.com/ai-glasses/accessories/neural-band/?variant=sand)
- Gestures also work with gloves on — [Tom's Guide](https://www.tomsguide.com/computing/smart-glasses/metas-ray-ban-display-smart-glasses-have-a-mind-blowing-feature-and-its-all-to-do-with-its-wrist-strap)

**Notification policy and dismissal**
- Alerts pop up as a bubble as they arrive — [Gizmodo review](https://gizmodo.com/meta-ray-ban-display-smart-glasses-review-is-this-the-future-we-really-want-2000679520)
- A quick thumb swipe dismisses a notification — [Tom's Guide week review](https://www.tomsguide.com/computing/smart-glasses/meta-ray-ban-display-review)
- Only messaging-app notifications show, not every phone notification. The Engadget reviewer wished it covered all of them — [Engadget](https://www.engadget.com/wearables/meta-ray-ban-display-review-chunky-frames-with-impressive-abilities-193127070)
- The user can turn the display off for focused work or conversation — [AOL/CNN-syndicated hands-on](https://www.aol.com/articles/meta-ray-ban-display-glasses-115106794.html)
- Estimated 5-6 h battery with the display lighting up occasionally for notifications — [AOL review roundup](https://www.aol.com/articles/meta-ray-ban-display-review-155352591.html)
- A personal blog (not a formal review) describes a swipe that opens a menu to pause notifications — [Substack](https://donalleniii.substack.com/p/when-screens-go-quiet-why-metas-ray)

**Developer / design constraints (Web Apps for Ray-Ban Display, 2026)**
- Meta opened the display to third-party developers in 2026 with two SDK paths, including web apps — [Meta dev blog](https://developers.meta.com/blog/build-for-display-glasses/); [9to5Google, May 2026](https://9to5google.com/2026/05/15/meta-ray-ban-display-glasses-third-party-apps/); [ppc.land](https://ppc.land/meta-opens-display-glasses-to-developers-with-two-sdk-paths/)
- Viewport rules: fixed 600x600 px, "Avoid scrolling", overflow hidden. Pure black pixels are fully transparent (additive display). Use dark backgrounds and light, high-contrast UI, since bright backgrounds cause glare. Body text is 16 px minimum and primary content 20-24 px. The sample CSS sets an 88 px minimum tap target — [Meta Web Apps build guide](https://wearables.developer.meta.com/docs/develop/webapps/build/)
- Input: the touchpad and Neural Band emit only ArrowUp/Down/Left/Right and Enter key events. There is no pointer, so every element must be focusable. Drag is opt-in and "may never fire". Back steps through history, then shows the native system menu, then exits the app. A pushState guard allows 5 navigation entries — [Meta build guide](https://wearables.developer.meta.com/docs/develop/webapps/build/)
- The display is "small, additive, and often glanced at". Meta recommends short spoken or on-screen results, with on-screen fallback text when TTS reports audio-busy — [Meta build guide](https://wearables.developer.meta.com/docs/develop/webapps/build/)
- Web apps lack camera, microphone, offline support and notifications. Icons must be Unicode symbols or PNG favicons of at least 52x52 (no SVG) — [Meta Web Apps](https://wearables.developer.meta.com/docs/develop/webapps)
- The toolkit adds voice control for web apps through WebMCP, off by default — [Mixed News](https://mixed-news.com/en/meta-ray-ban-display-webmcp-voice-control-web-apps-off-by-default/)
- Meta has a "Designing for AI glasses" developer video. I did not get its content — [Meta dev video](https://developers.meta.com/resources/videos/designing-for-ai-glasses)

**Reviewer praise and criticism**
- Praise: sharp image, with higher angular resolution than Vision Pro. The band recognized every gesture. The volume pinch-twist "feels like magic" — [UploadVR](https://uploadvr.com/meta-ray-ban-display-hands-on-meta-neural-band)
- Criticism: the UI is "too finicky" with too many gestures. Home wastes space when there are no notifications, and the reviewer wants Meta AI on a gesture, not a button. The HUD lags (Snapdragon AR1 Gen 1). The monocular display causes eyestrain or binocular mismatch, so the reviewer avoided long use. The glasses weigh 69 g vs 52 g — [UploadVR](https://uploadvr.com/meta-ray-ban-display-hands-on-meta-neural-band)
- Gizmodo gave 3.5/5: impressive hardware limited by a lack of apps — [Gizmodo](https://gizmodo.com/meta-ray-ban-display-smart-glasses-review-is-this-the-future-we-really-want-2000679520)
- CNET found the narrow gesture set awkward and judged the glasses "not as useful as a smartwatch". It also raised distraction and safety concerns (via search summary; CNET page not fetched) — [AOL syndication](https://www.aol.com/articles/meta-ray-ban-display-glasses-120000814.html)
- Gizmodo op-ed: "smart glasses will not save you from your phone" — [Gizmodo](https://gizmodo.com/sorry-smart-glasses-will-not-save-you-from-your-phone-2000698420)

**Orion prototype (Sept 2024, older info)**
- Input combines voice, eye gaze and hand tracking with an EMG wristband for swipe/click/scroll. An on-device ML processor turns EMG signals into input events — [Meta Orion blog](https://www.meta.com/blog/orion-ar-glasses-augmented-reality/)
- Engadget found finger taps plus eye tracking more precise than VR hand tracking. Orion uses a wireless compute puck — [Engadget Orion hands-on](https://engadget.com/ar-vr/metas-orion-prototype-offers-a-glimpse-into-our-ar-future-123038066.html)
- Meta published an sEMG whitepaper. A reviewer called the band non-invasive and "no different from wearing a smartwatch" — [Android Central](https://www.androidcentral.com/gaming/virtual-reality/meta-semg-wristband-whitepaper)

### Inferences
- Meta's pattern: the agent (Meta AI) is user-summoned (gesture/voice). Proactive surfacing is limited to message notifications. Placement is fixed (one off-center window). Duration is user-controlled (dismiss by swipe, display toggle). There is no evidence of AI-driven placement or timing.
- The D-pad-only input model (4 arrows + Enter) shapes UI design: linear focus lists, no free pointing, max ~5 levels of back stack.

### Gaps
- No official Meta number found for notification/Meta AI card auto-hide duration or display sleep timeout.
- No evidence found of Meta learning user preferences for what to show. Meta AI "memory" on glasses was not researched.
- The Verge's review text could not be retrieved (only an aggregator snippet: score 5, $799).
- Orion's HUD layout and card types were not found in fetched sources.

## Even Realities G1/G2, Brilliant Labs Frame/Halo, Android XR glasses, Apple Vision Pro widgets, Rabbit r1, Humane Ai Pin

### Takeaway
Even G2 is the most mature "agentic HUD" shipping. It has a head-up dashboard, notification banners dismissed by tap, and "Conversate", which proactively shows transcripts, summaries and fact-check cards that the wearer chooses to open. Reviewers love it but find the proactive bubbles too much for every conversation. Android XR display glasses had not shipped by Nov 2026, but Google has detailed docs. Halo and Rabbit lack deep reviews. Humane failed partly on a laser display that washed out in sunlight.

### Cited Findings
**Even Realities G2 (reviewed Feb-Jul 2026; G1 is older)**
- The Dashboard is the home screen. A time block with small weather and date sits on the left, with widgets on the right scrolled by swipe up/down. Widgets "can't be changed out", and you must pass Stocks to reach QuickList and Calendar — [9to5Google review](https://9to5google.com/2026/02/19/review-even-realities-g2-smart-glasses/)
- Tilting the head upward brings up the dashboard; one reviewer uses it most — [search summary of reviews: Wareable](https://www.wareable.com/wearable-tech/even-realities-g2-r1-review). The exact angle was not found.
- The 9to5Google reviewer turned off auto-activation after the display woke accidentally during everyday activities — [9to5Google](https://9to5google.com/2026/02/19/review-even-realities-g2-smart-glasses/)
- Gestures: double-tap wakes. Long-tap opens the side menu. Tap expands a widget (e.g. Calendar). Long-tapping both sensors starts Silent Mode. The temple sensors take forward/back swipes. "Hey, Even" starts Even AI — [9to5Google](https://9to5google.com/2026/02/19/review-even-realities-g2-smart-glasses/)
- R1 ring ($249/$250): worn on the index finger, the thumb swipes or taps a sensor strip. The reviewer found it more natural than temple taps — [9to5Google](https://9to5google.com/2026/02/19/review-even-realities-g2-smart-glasses/)
- Even AI: a floating box near the bottom shows a listening animation. Responses are text only, at a user-adjustable display speed. The glasses have no speakers, so Even AI cannot talk back — [9to5Google](https://9to5google.com/2026/02/19/review-even-realities-g2-smart-glasses/); [TechRadar](https://www.techradar.com/computing/virtual-reality-augmented-reality/even-realities-g2-review)
- Conversate: live transcription, with speakers and topics above the text and a running AI summary above those. Fact-check cards pop up mid-conversation, and the wearer decides whether to open them — [9to5Google](https://9to5google.com/2026/02/19/review-even-realities-g2-smart-glasses/). It also shows real-time definitions for subjects that come up — [The Shortcut](https://www.theshortcut.com/p/even-realities-g2-review)
- TechCrunch found the transcripts and explainer bubbles too much for every conversation. Even AI often failed to activate or misheard outdoors despite 4 mics — [TechCrunch, Jul 2026](https://techcrunch.com/2026/07/11/smart-glasses-without-a-camera-even-realities-bets-productivity-beats-recording-everyone/)
- Even AI activated by accident twice in a ~2 h Conversate session, pulling the user out of the interface (search summary) — [Wareable](https://www.wareable.com/wearable-tech/even-realities-g2-r1-review)
- Notifications float at the top. Tapping dismisses them instead of expanding them. Dismissals don't sync to the phone. Telegram sometimes shows a backlog of read messages, and Slack sometimes shows only the channel name — [9to5Google](https://9to5google.com/2026/02/19/review-even-realities-g2-smart-glasses/)
- The menu has 8 native functions: Notifications, Conversate, Teleprompt, Translate, Navigate, Even AI, Dashboard, Silent Mode. The user picks which sit front and center (search summary) — [Geeky Gadgets](https://www.geeky-gadgets.com/even-realities-g2-review/)
- Verdicts: Gizmodo says "great display… plagued by bugs" — [Gizmodo](https://gizmodo.com/even-realities-even-g2-review-2000687632). Tom's Guide calls it among the best smart glasses — [Tom's Guide](https://www.tomsguide.com/computing/smart-glasses/even-realities-g2-smart-glasses-review). WIRED called Conversate "the biggest innovation" (quoted on Even's own press page) — [Even press page](https://www.evenrealities.com/en-PL/blogs/press/wired-even-g2-trades-cameras-for-real-intelligence)
- Praise: comfortable, sharp at all distances, fast and light UI, useful Conversate and QuickList, 2-3 day battery. Criticism: fixed widgets, unreliable notification sync, poor speech recognition in crowds — [9to5Google](https://9to5google.com/2026/02/19/review-even-realities-g2-smart-glasses/)

**Brilliant Labs Halo (announced Jul 2025; Frame is older)**
- Halo costs $299. It has a 0.2-inch color display in peripheral vision, bone-conduction speakers, a mic array and an IMU. The company claims 14 h battery — [GamesBeat](https://gamesbeat.com/brilliant-labs-is-betting-on-gamification-to-bring-smart-glasses-to-the-masses/); [Engadget](https://www.engadget.com/wearables/brilliant-labs-launches-its-second-generation-smart-glasses-130000032.html)
- The Noa agent "acts" on commands. "Narrative" is an agentic memory system that remembers conversations, which is a form of user-context learning. "Vibe Mode" lets users create apps by voice — [Hackster](https://www.hackster.io/news/brilliant-labs-unveils-the-halo-smart-glasses-with-narrative-ai-and-vibe-mode-9755a165531d); [Skarredghost](https://skarredghost.com/2025/07/31/brilliant-labs-halo/)
- Production delays were reported — [GamesBeat](https://gamesbeat.com/brilliant-labs-is-betting-on-gamification-to-bring-smart-glasses-to-the-masses/)

**Android XR glasses / Gemini**
- As of mid-to-late 2026, the first shipping Android XR glasses (Samsung with Gentle Monster and Warby Parker) are audio-only, launching fall 2026. Display glasses are "Stay tuned" — [android.com/xr](https://www.android.com/xr/); [eWeek](https://www.eweek.com/news/samsung-google-first-android-xr-smart-glasses/)
- A display prototype hands-on: cameras tracked finger movements well. Google promises a brighter final display — [Yahoo Tech](https://tech.yahoo.com/ar-vr/articles/just-tried-googles-android-xr-180000907.html)
- System UI: Home is the lowest layer, inspired by the lock screen. It holds clock, weather, notifications and Gemini visual feedback, plus "Contextual, glanceable information without requiring any input" and "Shortcuts to what you likely want to do next". The system bar hosts Gemini feedback, notifications, chips and the clock. It is invisible when not in use (except on Home), and apps can't use it except for notification chips. Notifications appear condensed in a chip and expand once in focus. Two LEDs (wearer and bystander) are system-controlled — [Android XR sysui](https://developer.android.com/design/ui/ai-glasses/guides/surfaces/sysui)

**Apple Vision Pro (visionOS 26, 2025)**
- Widgets pin to walls or desks and persist where placed. They have fixed, room-scaled sizes. They respond to the viewer's distance (proximity awareness) by changing layout and detail. Text is sized to be glanceable from across the room. Glass or paper textures are available — [Apple HIG widgets](https://developer.apple.com/design/human-interface-guidelines/widgets.md); [Updating widgets for visionOS](https://developer.apple.com/documentation/widgetkit/updating-your-widgets-for-visionos.md); [WWDC25 session 255](https://developer.apple.com/videos/play/wwdc2025/255/); [RoadtoVR](https://www.roadtovr.com/apple-vision-pro-visionos-26-persistent-widgets/)

**Rabbit r1 (rabbitOS 2, Sept 2025; older)**
- The UI was redesigned around cards like a deck of playing cards. The Card Stack is the app drawer, opened by swipe up or scroll wheel. Quick Settings and better gestures were added. "Creations" are apps built by prompt that land in the Card Stack — [Rabbit newsroom](https://www.rabbit.tech/newsroom/rabbitos-2-launch); [9to5Google](https://9to5google.com/2025/09/08/rabbit-r1-gets-do-over-update/); [TechRadar](https://www.techradar.com/ai-platforms-assistants/rabbitos-2-gives-the-rabbit-r1-a-bold-new-look-and-some-very-cool-ai-powers)
- Engadget calls OS 2 a significant improvement. The original r1 was panned ("fails at almost everything") — [Engadget](https://www.engadget.com/rabbit-plots-its-redemption-arc-120000271.html); [Yahoo AU review](https://au.news.yahoo.com/rabbit-r1-review-a-199-ai-toy-that-fails-at-almost-everything-161043050.html)

**Humane Ai Pin (2024; discontinued Feb 2025)**
- Engadget criticized the price, battery, slowness, heat and a hard-to-use projected display — [Engadget](https://www.engadget.com/ai/the-humane-ai-pin-debacle-is-a-reminder-that-ai-alone-doesnt-make-a-compelling-product-190119112.html)
- The laser projection washed out in sunlight or bright light and was unreadable on a palm even on a cloudy day (search summaries of reviews) — [Inverse](https://inverse.com/tech/humane-ai-pin-in-depth-review); [Fast Company](https://www.fastcompany.com/91092156/humanes-ai-pin-was-never-going-to-be-great)
- Humane discontinued the Pin about 1 year after launch, with no refunds. Servers shut down, and HP bought the assets for ~$116M — [MacRumors](https://www.macrumors.com/2025/02/18/humane-ai-pin-discontinued/); [Fortune](https://fortune.com/2025/02/20/the-downfall-of-ai-startup-humane-reveals-the-perils-of-the-ai-race)
- A contrary view: Inverse found it much better after a week of use and updates — [Inverse](https://inverse.com/tech/humane-ai-pin-in-depth-review)

### Inferences
- Even's Conversate is the clearest example of an AI deciding what to show proactively (topic, summary, fact-check). Its mitigation is "offer, don't force": the card appears and the user chooses to open it. Reviewers still felt overload, which supports a mode-based or opt-in proactive layer.
- Common placement rules across products: notifications go top or in a peripheral chip, AI responses go in a bottom box, and the dashboard appears on head-up tilt.
- The Humane failure suggests that display legibility and latency matter more than AI features.

### Gaps
- No 2026 hands-on reviews of shipping Halo found. Noa's display card behavior is unknown.
- Even's exact head-up angle and dashboard/notification auto-hide durations were not found. Even's docs were not fetched.
- G1 specifics were not separately researched (older generation).
- visionOS proximity distance breakpoints were not found.
- No evidence found of any product learning which notifications or cards a user prefers and adapting automatically. Only manual toggles exist (app-level allow lists, widget order, DND).

## Published design guidelines for glanceable/AR HUD content: density, timing, auto-hide, attention

### Takeaway
Google's Android XR "AI glasses" docs (Jetpack Compose Glimmer) are the most complete public guidance. UI is transient and bottom-aligned, one thing at a time, on dark surfaces with no saturated color. Text is sized in visual degrees at a ~1 m focal plane, and notification motion takes ~2 s rather than 500 ms. Strict bridging rules decide which notifications reach the glasses. Meta's guidance covers technical constraints (600x600, additive, 16-24 px, D-pad). Apple's covers spatial persistence and proximity-adaptive detail. No source gives explicit auto-hide durations in seconds.

### Cited Findings
**Google Android XR (display and audio glasses)**
- Principles: design for hands-free voice and gesture, and account for "indirect control and less-precise input". "Prioritize glanceable, transient elements… appear only when needed and recede when the task is complete." "Transparent UI always competes with the real-world." "Optimize for focus": reduce actions and elements and manage density — [Android XR design principles](https://developer.android.com/design/ui/ai-glasses/guides/foundations/design-principles)
- Comfort rules: "Avoid sudden, distracting visual notifications that could obstruct the user's view at critical moments". Audio must not block environmental sounds. Don't make users read large text while walking. Be transparent about data — [design principles](https://developer.android.com/design/ui/ai-glasses/guides/foundations/design-principles)
- Layout: "Design from the bottom up… minimize how much of the real world you cover. Always bottom align UI." "One Thing at a Time" (search summary of Google docs) — [Glimmer skill page](https://developer.android.com/agents/skills/xr/display-glasses-with-jetpack-compose-glimmer/skill); [surfaces overview](https://developer.android.com/design/ui/ai-glasses/guides/surfaces/overview)
- Visual system: content sits at a perceived ~1 m depth on a square display. Reading means a deliberate refocus. A ~500 ms transition felt like a blink, so the notification animation is ~2 s (an avatar circle expands into a pill). Text is sized in degrees of visual angle, using Google Sans Flex with optical sizing, bold weights and wider spacing. The display is additive: black reads as transparent. Bright Material surfaces caused glare, battery drain and halation, so surfaces are dark and content bright. The palette is neutral, with accent color used sparingly. Dark shadows convey depth — [9to5Google, Feb 2026](https://9to5google.com/2026/02/18/android-xr-displays/)
- Notification policy: a notification bridges from phone to glasses only if:
  - it uses a supported style: Standard, MessagingStyle, BigPicture, Progress, Media, or Call only as a Live Update; InboxStyle and others degrade to standard, and RemoteViews never bridge;
  - its channel is IMPORTANCE_HIGH or MAX;
  - its title is non-empty;
  - it is not FLAG_LOCAL_ONLY;
  - it is not an ongoing notification, unless it is a Live Update;
  - it passes user settings: a per-app toggle in the glasses app (off by default except a "Suggested" list), phone app and channel toggles, and phone DND, which also applies to the glasses.

  Display glasses show heads-up notifications (HUNs). MessagingStyle allows tap-to-expand plus direct reply by voice or a smart-reply list (scroll forward), and other styles offer only "clear". Live Updates (rideshare, navigation, calls) become cards on Home (a stack if several). Inside apps they become status chips that "appear briefly whenever a status change occurs" and wake a sleeping display — [Android XR notification behavior](https://developer.android.com/develop/xr/jetpack-xr-sdk/glasses/notifications/behavior)
- Play quality guidelines exist for augmented experiences (not fetched) — [Android XR quality guidelines](https://developer.android.com/docs/quality-guidelines/android-xr/augmented)

**Meta**
- 600x600 fixed viewport, no scrolling. Additive display (black = transparent), dark backgrounds with bright, high-contrast UI. Text 16 px minimum, primary content 20-24 px, 88 px tap targets. D-pad plus Enter input. Keep results short, spoken or on-screen — [Meta build guide](https://wearables.developer.meta.com/docs/develop/webapps/build/)

**Apple visionOS**
- Widgets should respond to viewer distance and adjust layout to stay glanceable. Text is legible across a room, and widgets persist in place — [Apple HIG widgets](https://developer.apple.com/design/human-interface-guidelines/widgets.md); [WWDC25 255](https://developer.apple.com/videos/play/wwdc2025/255/)

### Inferences
- A cross-vendor consensus emerges:
  - Use a dark or transparent background with bright, neutral content and sparse accent.
  - Keep one item at a time, bottom- or periphery-anchored.
  - Show notifications first as a minimal chip or bubble, expanding only on focus or tap.
  - Use slow, gentle motion (~2 s) for interruptions.
  - Filter strictly to high-importance items, gated by user allow-lists and DND.
  - Live or ongoing tasks get a persistent home card plus a brief chip on change.
- Duration is mostly user-driven (tap or swipe to clear, focus to expand) or state-driven (a chip shows on change, then recedes). Fixed timers are not published.

### Gaps
- No published auto-hide duration in seconds was found for HUNs or chips on Android XR, Meta or Even.
- The Meta "Designing for AI glasses" video and Android XR Glimmer component pages (cards, stack) were not fetched in detail.
- The Apple visionOS HIG does not state distance thresholds in fetched material.

## What users and reviewers praised or criticized about these HUDs

### Takeaway
Reviewers praise discreet glanceable info (navigation, messages, captions/transcription, teleprompter) and wrist/ring micro-gestures. They criticize finicky multi-step navigation, lag, accidental activation, notification sync bugs, fixed or uncustomizable layouts, monocular eyestrain, information overload from proactive AI bubbles, poor outdoor speech recognition, and washed-out displays.

### Cited Findings
- Meta: the band recognized every gesture, with haptics, and the image is sharp. The UI is "too finicky", laggy, gives eyestrain (monocular), and has an underused Home — [UploadVR](https://uploadvr.com/meta-ray-ban-display-hands-on-meta-neural-band). Hardware is limited by a lack of apps (3.5/5) — [Gizmodo](https://gizmodo.com/meta-ray-ban-display-smart-glasses-review-is-this-the-future-we-really-want-2000679520). The Engadget reviewer liked dismissing messages without the phone but wanted all notifications — [Engadget](https://www.engadget.com/wearables/meta-ray-ban-display-review-chunky-frames-with-impressive-abilities-193127070)
- Even G2: the reviewer praised a sharp display, a fast and light UI, Conversate, QuickList and battery life. Criticisms: fixed widgets, accidental wake, tap-dismiss not syncing, Slack/Telegram glitches — [9to5Google](https://9to5google.com/2026/02/19/review-even-realities-g2-smart-glasses/). Bubbles were too much for every conversation, and the AI was unreliable outdoors — [TechCrunch](https://techcrunch.com/2026/07/11/smart-glasses-without-a-camera-even-realities-bets-productivity-beats-recording-everyone/). Bugs — [Gizmodo](https://gizmodo.com/even-realities-even-g2-review-2000687632). Stylish but inconsistent — [TechRadar](https://www.techradar.com/computing/virtual-reality-augmented-reality/even-realities-g2-review)
- Humane: the projection was unreadable in sunlight, alongside heat, latency and battery problems — [Engadget](https://www.engadget.com/ai/the-humane-ai-pin-debacle-is-a-reminder-that-ai-alone-doesnt-make-a-compelling-product-190119112.html)
- Rabbit: touch UI was hard at launch; OS 2 cards improve discoverability — [Engadget](https://www.engadget.com/rabbit-plots-its-redemption-arc-120000271.html)

### Inferences
- An agent HUD needs explicit quiet modes, strict relevance filtering, low-latency rendering and an easy one-gesture dismiss and summon. It should keep the proactive layer opt-in per context, such as conversation or navigation.

### Gaps
- No quantitative user studies (dwell time, dismissal rates) found for any shipping product.
