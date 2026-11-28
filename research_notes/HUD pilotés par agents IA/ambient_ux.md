# UX of ambient / peripheral HUDs on desktop (full-screen transparent overlay, voice AI, macOS)

## Click-through vs interactive cards (how notification banners, Dynamic Island, game overlays handle it)

### Takeaway
The best-documented precedent (Xbox Game Bar) uses a hybrid: pinned widgets are visible over everything and the *user* toggles click-through, which turns off interaction completely. The widget must then hide controls it can no longer offer, such as an input box. On macOS, `ignoresMouseEvents` works on the whole window, so a full-screen HUD that keeps only its visible cards clickable needs custom hit testing or a dynamic toggle. Apple-style glanceable surfaces (Live Activities) are passive at a glance: a tap opens detail, and at most one interactive control is allowed.

### Cited Findings
- Xbox Game Bar: "Click-through ensure that all mouse activity will go through a pinned widget and straight to the underlying game or application." Rationale: in RTS games "having a pinned widget intercept a click is detrimental"; in FPS games the cursor sits mid-screen. — [Microsoft Learn: Supporting click-through](https://learn.microsoft.com/en-us/gaming/game-bar/guide/click-through)
- Game Bar widgets support click-through by default when `PinningSupported` is set. In click-through mode "a user would not be able to set focus, nor interact with those controls; to them it may appear that this widget is broken". Recommendation: hide or disable the input box in a chat widget when `Pinned && ClickThroughEnabled && DisplayMode==PinnedOnly`. — [Microsoft Learn](https://learn.microsoft.com/en-us/gaming/game-bar/guide/click-through)
- Pinned Game Bar widgets "always display on your screen over any game or app, even when Game Bar is dismissed". A Home Bar button toggles click-through for all pinned widgets. Users can set separate transparency for the click-through and non-click-through states. — [Xbox Wire, July 2020 update](https://news.xbox.com/en-us/2020/07/01/xbox-game-bar-update-july-2020/); [ElevenForum tutorial](https://www.elevenforum.com/t/enable-or-disable-mouse-click-through-on-xbox-game-bar-pinned-widgets.14548/latest); [ElevenForum transparency](https://www.elevenforum.com/t/adjust-transparency-of-xbox-game-bar-pinned-widgets-in-windows-11.14550)
- Live Activities: "Focus on simple, direct actions… prefer limiting it to a single element." Tapping opens the app at the right location. Touch-and-hold on compact/minimal shows the expanded view. — [Apple HIG: Live Activities](https://developer.apple.com/design/human-interface-guidelines/live-activities)
- On Mac, active Live Activities appear in the menu bar in their compact, minimal and expanded presentations. Clicking one launches iPhone Mirroring. — [Apple HIG: Live Activities](https://developer.apple.com/design/human-interface-guidelines/live-activities)
- Dynamic Island: up to three activities in the minimal presentation. Show "updated information rather than just a logo". Do not draw content to the island edge. Avoid overlapping elements. — [Apple HIG: Live Activities](https://developer.apple.com/design/human-interface-guidelines/live-activities)
- Apple HIG on in-app (foreground) info: present it "in a way that's discoverable but not distracting or invasive, such as incrementing a badge or subtly inserting new data into the current view." — [Apple HIG: Notifications](https://developer.apple.com/design/human-interface-guidelines/notifications)
- `NSWindow.ignoresMouseEvents`: "true when the window is transparent to mouse events". It is one Boolean for the whole window. — [Apple: ignoresMouseEvents](https://developer.apple.com/documentation/appkit/nswindow/ignoresmouseevents)
- Setting `ignoresMouseEvents` YES makes "the entire window… clickthrough, not just transparent areas". Historically, a transparent borderless window drawn with `drawRect:` passed clicks through fully transparent pixels, but layer-backed (CALayer) content did not. — [cocoa-dev 2009](https://lists.apple.com/archives/cocoa-dev/2009/Apr/msg01881.html); [cocoa-dev 2009 follow-up](https://lists.apple.com/archives/Cocoa-dev/2009/Apr/msg01893.html); [cocoa-dev 2004 SOLVED thread](https://lists.apple.com/archives/cocoa-dev/2004/Mar/msg02227.html)
- Alpha-based click-through has regressed between macOS versions: on Lion, transparent areas of a resizable window still got mouse events. A Sonoma forum thread reports transparent windows that would not click through. A Tahoe 26.3 RC thread reports custom `styleMask` combinations that make windows click-through or totally unresponsive. — [cocoa-dev 2011](https://lists.apple.com/archives/cocoa-dev/2011/Sep/msg00268.html); [Apple Dev Forums 737584](https://developer.apple.com/forums/thread/737584); [Apple Dev Forums 814798](https://developer.apple.com/forums//thread/814798)
- `NSWindow.StyleMask.nonactivatingPanel`: "The window is a panel or a subclass of NSPanel that does not activate the owning app." — [Apple: nonactivatingPanel](https://developer.apple.com/documentation/appkit/nswindow/stylemask-swift.struct/nonactivatingpanel)

### Inferences
- Recommended model for a full-screen HUD: a transparent, non-activating panel that is click-through everywhere except over visible cards. Do not rely on alpha-based pass-through, which is fragile across macOS versions. Instead, either (a) toggle `ignoresMouseEvents` from a global mouse-position monitor (cursor over a card rect = false, elsewhere = true), or (b) split each card into its own small non-activating panel so the OS hit-tests naturally. Option (b) is the most robust: there is no full-screen window to intercept anything.
- Cards should not steal key focus. A non-activating panel lets the user click a card without the frontmost app losing activation. Voice stays the primary input, and keyboard entry should be opt-in (for example, a hotkey that makes the panel key).
- Follow the Game Bar lesson: if a mode makes cards non-interactive, hide affordances (buttons, input fields) so the HUD does not look broken.

### Gaps
- I found no official documentation on how Steam or Discord overlays handle click-through or pinning. Search returned only community threads. Discord's pinned overlay behavior is not verified.
- I found no official Apple sample for per-region click-through on a single transparent window.
- I found no primary source on how the macOS notification banner process (NotificationCenter UI) handles focus. It is believed not to activate the clicked app until the user clicks, but this is unverified.
- Not researched: Stage Manager, screen recorders and meeting-overlay hit-testing (no time budget left).

## Dismiss, pin and expand interactions (macOS notifications, Apple HIG, Material)

### Takeaway
The conventions are well established: transient items auto-hide, swipe toward the screen edge (right on macOS) dismisses, persistent items need an explicit close or a user choice ("Alerts" style or "pin"), and expand reveals detail on demand. Show only one transient message at a time, and keep at most a few actions per item.

### Cited Findings
- macOS: banners "appear on the screen and disappear after a few seconds", while alerts "stay on the screen until you view or dismiss". Style is set per app in System Settings > Notifications. — [Missive FAQ](https://missiveapp.com/faq/how-can-change-desktop-notifications-style); [Apple Support: Get notifications on Mac](https://support.apple.com/bg-bg/guide/mac-help/mchle7f8a9b0/mac)
- On a trackpad, a two-finger swipe right on a banner dismisses it (since Mountain Lion). With a mouse, click-hold and drag right. — [Cult of Mac](https://www.cultofmac.com/news/banish-those-mountain-lion-banner-notifications-with-a-swipe-os-x-tips); [Apple Discussions](https://discussions.apple.com/thread/252229384?page=2); [Missive FAQ](https://missiveapp.com/faq/how-can-change-desktop-notifications-style). One report says the swipe sometimes fails: [MPU forum](https://talk.macpowerusers.com/t/cant-dismiss-macos-notifications-with-a-two-finger-swipe/7326)
- On older macOS (Mojave/Catalina), banner duration was configurable via `defaults write com.apple.notificationcenterui bannerTime -int <seconds>`. I did not verify that this works on current macOS. — [AppleInsider](https://appleinsider.com/articles/21/06/15/how-to-make-mac-notifications-show-longer-or-leave-faster); [OSXDaily](https://osxdaily.com/?p=42770)
- Apple HIG: notifications should give "timely, high-value information they can understand at a glance". Up to four action buttons. "Avoid providing an action that merely opens your app." "Prefer nondestructive actions." "Avoid sending multiple notifications for the same thing." "Use an alert — not a notification — to display an error message." — [Apple HIG: Notifications](https://developer.apple.com/design/human-interface-guidelines/notifications)
- watchOS two-stage model: a short look (brief, discreet) on wrist raise, then a long look with more detail if attention continues. "Avoid using a short look as the only way to communicate important information." — [Apple HIG: Notifications](https://developer.apple.com/design/human-interface-guidelines/notifications)
- Live Activities lifecycle: they suit tasks with a defined start and end, "don't exceed eight hours". End immediately when the task ends. On the Mac menu bar they remain up to four hours after ending. "In most cases, 15 to 30 minutes is adequate" for a custom dismissal time. — [Apple HIG: Live Activities](https://developer.apple.com/design/human-interface-guidelines/live-activities)
- Live Activities: "Update… only when new content is available". "Alert people only for essential updates". Animations max two seconds. "Animate layout changes." — [Apple HIG: Live Activities](https://developer.apple.com/design/human-interface-guidelines/live-activities)
- Material snackbar (Android implementation): only one shows at a time, and a new one dismisses the old. Swipe-to-dismiss works inside a CoordinatorLayout. Durations are `LENGTH_SHORT`, `LENGTH_LONG` and `LENGTH_INDEFINITE` (stays until dismissed or replaced). Tapping the action dismisses it. The optional close icon is `setCloseIconVisible(true)`. Actions are typically undo or retry. — [material-components-android Snackbar.md](https://raw.githubusercontent.com/material-components/material-components-android/master/docs/components/Snackbar.md)

### Inferences
- HUD grammar for the cards:
  - Transient card: auto-hide, and pause the timer on hover.
  - Two-finger swipe right (or a drag) dismisses.
  - Pin keeps the card, matching the Game Bar or macOS "Alerts" style.
  - Click or long-press expands, matching Dynamic Island expanded or watch long look.
  - Voice commands mirror each action ("masque", "épingle", "agrandis").
- Keep one "live" card per ongoing task and update it in place (Live Activities rule). Do not stack a new card per update.
- Errors deserve a distinct, persistent treatment, not a transient banner (Apple HIG rule).

### Gaps
- The exact default macOS banner duration on current versions is undocumented by Apple. Sources say only "a few seconds".
- Material 3 web pages did not render, so I could not confirm M3's exact snackbar durations (commonly cited as 4–10 s). That figure is not verified here.

## Calm technology, peripheral attention, interruption cost, timing and density

### Takeaway
Theory and evidence agree. Information should live in the periphery and move to the center only when it matters. Interruptions are costly (about 23 min average to resume interrupted work, and resumption is slower under high workload). Delivering at task breakpoints cuts frustration and reaction time. People still value awareness notifications despite the disruption. Peripheral content must be glanceable: few elements, large legible type, abstracted state.

### Cited Findings
- Weiser & Brown (Xerox PARC, 1995) coined calm technology, which "engages both the center and the periphery of our attention, and in fact moves back and forth between the two". Putting things in the periphery lets us attune to more things without overload. — [Wikipedia: Calm technology](https://en.wikipedia.org/wiki/Calm_technology); [JSB: calmtech](https://www.johnseelybrown.com/calmtech); [CMU course slides](https://www.cs.cmu.edu/~jasonh/courses/ubicomp-sp2007/slides/09-calm-computing.pdf)
- Amber Case's eight principles (verbatim):
  1. "require the smallest possible amount of attention"
  2. "inform and create calm"
  3. "make use of the periphery"
  4. "amplify the best of technology and the best of humanity"
  5. "can communicate, but doesn't need to speak"
  6. "work even when it fails"
  7. "The right amount of technology is the minimum needed"
  8. "respect social norms"

  — [calmtech.com](https://calmtech.com/)
- Case's critique: much technology uses primary rather than peripheral attention, which makes it tiring. The Calm Tech Institute certification has 81 points across attention, periphery, durability, light, sound and materials. — [O'Reilly](https://oreilly.com/content/principles-calm-technology-we-are-not-bad-at-technology-technology-is-bad-at-us); [IEEE Spectrum](https://spectrum.ieee.org/calm-tech)
- Gloria Mark: 81.9% of interrupted work was resumed the same day, with an average of 23 min 15 s before resuming. People switched "working spheres" about every 10.5 min. About 44% of interruptions were self-initiated. — [Gallup Business Journal interview](https://news.gallup.com/businessjournal/23146/too-many-interruptions-work.aspx)
- Iqbal & Horvitz (CHI 2007): a field study of task suspension and resumption after alerts. Related Iqbal & Bailey work: interruptions during higher mental workload lengthen resumption. — [CHI 2007 PDF](https://www.erichorvitz.com/CHI_2007_Iqbal_Horvitz.pdf); [Horvitz: Attention, Memory, Performance](https://erichorvitz.com/interrupt.htm)
- Iqbal (dissertation, OASIS): breakpoints between units of action carry lower workload. Scheduling notifications at breakpoints reduces frustration and reaction time versus immediate delivery. Breakpoint-prediction models reach 69–87% accuracy. — [IDEALS: Framework for Intelligent Notification Management](https://www.ideals.illinois.edu/items/83111)
- Iqbal & Horvitz (CSCW 2010): a 2-week field study with 20 users, with notifications off in week two. Email notifications serve mainly as awareness. Users find them disruptive but keep them for their awareness value. — [CSCW 2010 PDF](https://www.erichorvitz.com/shamsi_iqbal-eric_horvitz_cscw_2010.pdf)
- Cutrell, Czerwinski & Horvitz (Interact 2001): instant-message interruptions affect ongoing task performance and memory. — [MSR PDF](https://www.microsoft.com/en-us/research/wp-content/uploads/2016/02/Interact2001Messaging.pdf)
- Intelligent notification survey (2017): an overview of timing and deferral strategies. — [arXiv 1711.10171](https://arxiv.org/pdf/1711.10171)
- Matthews (Berkeley 2007): criteria for peripheral displays are appeal, learnability, awareness, effects of breakdowns and distraction. Abstraction techniques (change detection, feature extraction) were compared for multitasking efficiency. The 2003 toolkit paper names abstraction, notification levels and transitions between levels as the key design issues. — [EECS-2007-56](https://www2.eecs.berkeley.edu/Pubs/TechRpts/2007/EECS-2007-56.html); [Peripheral display toolkit 2003](https://www2.eecs.berkeley.edu/Pubs/TechRpts/2003/5782.html); [Evaluating Glanceable Visuals (2006)](https://www2.eecs.berkeley.edu/Pubs/TechRpts/2006/EECS-2006-173.html)
- Apple glanceability rules: "Focus on important information that people need to see at a glance". "Use large, heavier-weight text — a medium weight or higher. Use small text sparingly". The Lock Screen/expanded height is 84–160 pt, with a 14 pt margin. Avoid sensitive info, or show "an innocuous summary". — [Apple HIG: Live Activities](https://developer.apple.com/design/human-interface-guidelines/live-activities)

### Inferences
- Timing:
  - While Alfred speaks, show the card immediately: the user is already attending.
  - For unsolicited or background results, defer to a breakpoint (app switch, typing pause, end of call). Use a quiet peripheral cue (small pill or edge glow) rather than a large card.
  - Map levels in the style of passive, active, time-sensitive and critical, so most content stays passive.
- Density:
  - Use 1 headline plus 1–3 facts per card, medium-weight-or-heavier type, and one primary action.
  - Allow at most about 3 concurrent compact items (Dynamic Island precedent).
  - Put detail behind expand (short look then long look).
- Auto-hide is an inference, not sourced:
  - Spoken-answer cards: hide a few seconds after speech ends, and pause on hover.
  - Ongoing tasks: persist until the task ends, then linger about 15–30 min in a collapsed form (Live Activities rule).
  - Errors: persist.
- Calm principle 6 ("work even when it fails"): if the HUD process dies, the desktop must remain fully usable. This argues for per-card panels rather than one full-screen window that could swallow clicks.

### Gaps
- I could not extract numbers from the Mark, Gudith & Klocke CHI 2008 paper ("The Cost of Interrupted Work: More Speed and Stress"). From memory: people compensate for interruptions by working faster at the cost of more stress. This is not verified here.
- The Iqbal & Horvitz CHI 2007 PDF was binary-only, so its resumption-time figures are not extracted.
- Specific results from Matthews' glanceable-visual experiments (which renditions were fastest) were not available from the abstract page.
- I found no research-backed optimal auto-hide duration for desktop overlay cards.

## Technical notes for macOS (NSPanel, per-region mouse handling, hit-testing, trackpad swipe phases)

### Takeaway
Use non-activating panels so the user's frontmost app keeps focus. Implement per-region click-through yourself, by toggling `ignoresMouseEvents` from the cursor position or by using one panel per card, rather than relying on alpha. Detect swipes from scroll events, using `phase` / `momentumPhase` together with `scrollingDeltaX` and `hasPreciseScrollingDeltas`.

### Cited Findings
- `nonactivatingPanel`: a panel "that does not activate the owning app". — [Apple docs](https://developer.apple.com/documentation/appkit/nswindow/stylemask-swift.struct/nonactivatingpanel)
- `ignoresMouseEvents` is a single window-wide Boolean. — [Apple docs](https://developer.apple.com/documentation/appkit/nswindow/ignoresmouseevents)
- Per-pixel pass-through historically depended on the drawing path (drawRect vs CALayer) and broke across OS releases. Quartz Event Services event taps were suggested as an alternative. — [cocoa-dev 2009](https://lists.apple.com/archives/Cocoa-dev/2009/Apr/msg01860.html); [cocoa-dev 2011](https://lists.apple.com/archives/cocoa-dev/2011/Sep/msg00303.html)
- Scroll gestures report `phase` (began, changed, ended, plus `mayBegin` on the trackpad) while fingers are down, then `momentumPhase` after lift-off. Legacy wheels report `momentumPhase == none`. — [Apple: NSEvent.phase](https://developer.apple.com/documentation/appkit/nsevent/phase-swift.property); [Apple: momentumPhase](https://developer.apple.com/documentation/appkit/nsevent/momentumphase); [cocoa-dev 2012](https://lists.apple.com/archives/cocoa-dev/2012/Mar/msg00468.html)
- For scroll events, use `scrollingDeltaX` (not `deltaX`). `hasPreciseScrollingDeltas` distinguishes trackpad from wheel. `NSEvent.isSwipeTrackingFromScrollEventsEnabled` reflects the user's "swipe between pages" preference. `trackSwipeEvent(...)` is the system fluid-swipe tracker. — [Apple: NSEvent](https://developer.apple.com/documentation/appkit/nsevent); [Tor Browser source](https://gitlab.torproject.org/clairehurst/tor-browser/-/commit/1cbc5fe496844449b1a631cb46e3302e8ab38053); [Mozilla bug 1223414](https://bugzilla.mozilla.org/show_bug.cgi?id=1223414)
- Apple's legacy trackpad event guide covers gesture and touch handling. — [Handling Trackpad Events](https://developer.apple.com/library/mac/documentation/Cocoa/Conceptual/EventOverview/HandlingTouchEvents/HandlingTouchEvents.html)

### Inferences
- Swipe-to-dismiss recipe:
  1. Accumulate `scrollingDeltaX` from `phase == .began` to `.ended`. Require `hasPreciseScrollingDeltas` and a horizontal-dominant motion.
  2. Translate the card live.
  3. On `.ended`, dismiss if the distance or velocity passes a threshold. Otherwise spring back.
  4. Ignore `momentumPhase` events after the decision.
- The scroll events reach the card only if the cursor is over a mouse-accepting region. This is another reason for per-card hit regions.
- Rust/GPUI note: GPUI windows map to NSWindow. Setting `ignoresMouseEvents`, the panel class and the style mask likely needs objc2 calls on the native window handle. Check this against GPUI's platform API; I did not research it.
- Performance: a global mouse-moved monitor for toggling `ignoresMouseEvents` costs little but runs continuously. Per-card panels avoid it entirely.

### Gaps
- I found no current (macOS 15/26) Apple guidance on `hitTest:` returning nil to pass clicks through to other apps' windows. Cross-window pass-through generally requires `ignoresMouseEvents`, but I have no primary source for that.
- Whether `NSEvent.addGlobalMonitorForEvents` for mouse-moved needs the Accessibility/Input Monitoring permission was not verified here.
