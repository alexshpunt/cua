# Our changes since Cua Driver 0.73.6

The branch `pi-computer-use` had 344 commits on top of upstream `f1bb398202`. This branch starts again from upstream 0.92.2. The list names each of these commits and what happened to it.

| Change | Commits | Result | Reason |
| --- | --- | --- | --- |
| Merges of upstream and of our own branches | 56 | Dropped | The new branch starts from upstream. |
| Fork CI, sync workflows and CI tests | 23 | New design | Two workflows stay: the build of the Windows release and the daily sync. The rest served the old sync and the old upstream gates. |
| cua-spacesd: window streams in a headless session | 6 | Dropped | No program of ours uses these streams. `desktop-axi` only shipped the file `cua-spacesd.exe`. |
| Desktop activity: list, cursor and marks of the agents | 68 | Carried over | `platform-windows/src/activity`. Carried over: the list of the agents with its details, the marks and the cursor of each agent. The cursor has the new arrow of upstream in the color of the agent. Dropped, because `desktop-axi` never sends them: `set_agent_visuals`, `present_agent_activity`, previews of screenshots, status cards, captions of windows, marks on web pages, marks for looks and waits, the cue for typed text and the "Shared input" chip. |
| Retained capture with Windows Graphics Capture | 12 | Dropped | It was an experiment and slower than the default way. Nothing uses it. |
| Stop with three Escape presses, shared input lock, claims of windows | 1 | Carried over | `cua-driver-core/src/fork`. The stop reaches the client as the error code `human_stop`. The extra notification is dropped. |
| Return of the focus and safe activation | 36 | Carried over in a new form | Upstream gives the foreground back after an action, but it keeps the target in front if it cannot prove that the program read the input. `focus_return.rs` adds the proof and the return after it. The note about it in the answer is dropped. |
| Picture of a minimized window | 2 | Carried over | `minimized_peek.rs`. |
| Input in the background by the route matrix | 14 | Carried over where a test failed | `input/key_state.rs`: keys and clicks with Ctrl, Shift or Alt in a background window. `input/route_matrix.rs`: what Blender drops, and that Chrome, Edge and Electron take posted input. `uia/told_click.rs`: programs that ignore posted clicks. The other routes of upstream passed the tests. |
| Clicks in Windows Forms | 3 | Carried over, offered to upstream | `uia/told_click.rs`. The fault of upstream is trycua/cua #12012. |
| Tray, taskbar and native menus | 2 | Carried over | `win32/special.rs`. New: a click on a tray icon waits for the menu of its program. |
| Timed input and pen | 9 | Carried over | `input_timeline`, with the pen. |
| Actions only through UI Automation | 8 | Carried over in the tools of upstream | `click` and `scroll` take `uia_only`. `semantic_action` is dropped. |
| Full structural tree | 2 | Carried over | `uia/full_tree.rs`. |
| Refusal when another window covers the point | 5 | Upstream has it | Upstream lifts the target above the other window for the click, also above one that is always on top. If this fails, it refuses with `target_occluded`. |
| Real pointer: move, hover and wheel at a point | 10 | Carried over in the tools of upstream | `hover` with the delivery mode `foreground` moves the real pointer, and `scroll` takes a point. New: the wheel turns only after Windows moved the pointer, because an earlier turn got lost. `move_pointer` and `scroll_at` are dropped. |
| Restore, move and manage a window | 8 | Carried over in a new form | `set_window_state` is new. `set_window_frame` and `bring_to_front` are from upstream. `manage_window`, `restore_window` and `get_window_control_state` are dropped. |
| Windows of another program inside the target | 3 | Carried over | `win32/embedded.rs`. |
| Drag along a path, and keys held during it | 13 | Upstream has it | Upstream drags along a path. Keys held during a drag have no user in `desktop-axi`, and `input_timeline` does the same. |
| Read of a selected display and virtual desktops | 6 | Upstream has it | Upstream selects a display. `desktop-axi` reads the screen with its own script. |
| Faster and correct pictures of windows | 12 | Upstream has it | Upstream has new capture code. The picture of a window without DPI support is complete, and a click at a point of it arrives there. The `crop` argument has no user and is dropped. |
| Faster lookup of processes and windows | 6 | Upstream has it, with one addition | The actions are faster than before. Upstream reads the elements of a window one by one, so a long list was slow. `uia/small_control.rs` reads a short standard list in one request. |
| Start of a browser with a debugging port | 1 | Carried over | `CUA_DRIVER_ALLOW_DEBUGGING_LAUNCH`. `agent-browser` needs it. |
| Text as key presses of the keyboard layout | 1 | Carried over for consoles | `input/console.rs`. PowerShell in a console window ignores the Unicode packets of `SendInput`, so each character goes to the window as a message, whatever the keyboard layout. New there: both drivers refused each foreground key in a console window, because Windows names another thread as its owner. |
| Contract, schemas and typed SDK | 7 | Dropped | It described our tools in the typed SDK. `desktop-axi` uses MCP. New tools have their schema beside their code. |
| FORK.md and other documents | 16 | New text | `FORK.md` describes the new branch. |
| Repairs of our own code after a merge, and test repairs | 14 | Dropped | These commits repair the old code or its tests. Their subjects do not exist in the new engine. |

## Commits

### Merges of upstream and of our own branches

- `bbd0c3e98` Merge pull request #15 from alexshpunt/feat/lpt-663-fast-bilinear
- `19761b651` Merge pull request #17 from alexshpunt/feat/lpt-673-window-capture-latency
- `b28749f47` Merge pull request #20 from alexshpunt/feat/lpt-695-persistent-wgc
- `da6bcb955` Merge upstream cua-driver-rs-v0.37.0 into the M7 fork
- `03b6c4195` Merge pull request #35 from alexshpunt/feat/lpt-942-no-window-messages
- `6d504b6e3` Merge pull request #36 from alexshpunt/feat/lpt-955-occluded-point
- `fe1f4c095` Merge pull request #37 from alexshpunt/fix/lpt-954-dialog-close
- `d30eaab85` Merge pull request #38 from alexshpunt/feat/lpt-950-watch-crop
- `869bb6eec` Merge pull request #39 from alexshpunt/fix/lpt-965-one-pen
- `dbb6893de` Merge pull request #40 from alexshpunt/fix/window-focus-assisted
- `33c4b82b6` Merge pull request #41 from alexshpunt/fix/lpt-940-resize-tolerance
- `da07005f5` Merge pull request #42 from alexshpunt/lpt-940-fork-docs
- `a4efe44f6` Merge pull request #43 from alexshpunt/fix/lpt-970-batch-pause-test
- `858a8d2c4` Merge remote-tracking branch 'origin/pi-computer-use' into feat/lpt-918-native-observability
- `0982fa189` Merge pull request #44 from alexshpunt/feat/lpt-918-native-observability
- `5c396cd1a` merge: integrate upstream 0.38 with native observability
- `7c039a846` Merge LPT-918 upstream runtime integration and verified SDK harness fixes
- `440c93d05` Merge pull request #47 from alexshpunt/feat/lpt-1088-first-wins-input-code
- `3e69266e1` Merge pull request #48 from alexshpunt/feat/lpt-1088-first-wins-input
- `ef49182c4` Merge pull request #49 from alexshpunt/docs/lpt-1088-record-runtime
- `16fc310dd` Merge pull request #50 from alexshpunt/docs/lpt-1088-fork-runtime-name
- `a518eb5a8` Merge trycua/cua main (cua-driver-rs 0.52.0) into the fork (LPT-1551)
- `3cf8455bf` Merge upstream Cua Driver 0.52 into the fork (LPT-1551) (#73)
- `d8b04fae3` Merge pull request #78 from alexshpunt/fix/lpt-1558-paint-drag
- `0e7cc5061` Merge pull request #80 from alexshpunt/fix/lpt-1656-session-capture
- `a51fda93d` Merge pull request #81 from alexshpunt/feat/lpt-1715-session-window-stream
- `5ab8050b3` Merge pull request #82 from alexshpunt/lpt-1721-windows-media
- `1e0540eff` Merge pull request #83 from alexshpunt/lpt-1721-windows-media-docs
- `9dd83311e` Merge pull request #84 from alexshpunt/lpt-1847-background-input
- `51207cb43` Merge pull request #85 from alexshpunt/lpt-1847-fork-pin
- `0cd994cb4` Merge pull request #86 from alexshpunt/lpt-1855-xaml-focus-return
- `3302fcb16` Merge pull request #87 from alexshpunt/lpt-1855-fork-pin
- `2d6e50916` Merge pull request #88 from alexshpunt/lpt-1855-findings
- `19cf4f9fe` feat(cua-driver): show activity across Windows desktop sessions (#89)
- `a5baf70c8` WIP: merge upstream for Computer Use integration
- `db6d065e5` Merge pull request #90 from alexshpunt/lpt-1887-upstream-sync
- `7684c04ce` Merge pull request #92 from alexshpunt/lpt-1939-minimized-capture
- `4c7cb42d8` Merge pull request #94 from alexshpunt/lpt-2168
- `3f695635d` Merge pull request #96 from alexshpunt/lpt-2169
- `6ee1a289c` Merge pull request #97 from alexshpunt/lpt-2185
- `45e320044` Merge upstream main into pi-computer-use
- `d7325e268` Merge remote-tracking branch 'origin/pi-computer-use' into lpt-2201-upstream
- `1311bcf1c` Merge remote-tracking branch 'origin/pi-computer-use' into lpt-2201-ci-sync
- `eb9fbd0d2` Merge current upstream into pi-computer-use
- `3d4aeabbc` Merge upstream into the Windows fork with resolved driver tests
- `5a2903e07` Merge upstream into the Windows fork with resolved driver tests
- `2deb87f9f` Merge commit '5a2903e07ff2c24d6f868d03263db734801ef803' into lpt-2201-ci-sync
- `d1a27bfff` Merge pull request #100 from alexshpunt/lpt-2201-ci-sync
- `3f7d85765` Merge upstream main into pi-computer-use [skip ci]
- `e5f2a0b6a` Merge commit '3f7d85765eac3bdae8d5cefb8821930ffc6600e9' into lpt-2345-idle-30s
- `aaa56a119` Merge pull request #103 from alexshpunt/lpt-2345-idle-30s
- `a0704837f` Merge upstream main into pi-computer-use [skip ci]
- `73bdee928` Merge pull request #108 from alexshpunt/lpt-3193
- `6ca800935` Merge pull request #111 from alexshpunt/desktop-axi-actions
- `87e29eeb4` Merge pull request #112 from alexshpunt/desktop-axi-tray
- `feec873a5` Merge pull request #113 from alexshpunt/pen-eraser

### Fork CI, sync workflows and CI tests

- `8aa9dd9bb` Windows fork build: skip_tests input for quick builds (LPT-940)
- `7994711ca` fix(cua-driver): embed Windows manifests in cross builds
- `e87ca3ea1` ci: adapt fork workflows to supported runners (#51)
- `408bf0ce5` test: cover fork CI workflow contracts (#52)
- `c9c3d4eb9` ci: prepare the Daytona Linux test guest (#54)
- `4b982822a` ci(windows-fork-build): fail the build when the contract manifest is stale (LPT-1412) (#68)
- `f127dcd52` Make the merged fork build and run its full gate after merge (LPT-1551)
- `e9e12948c` Add SPDX headers to the fork's driver sources; skip upstream-release checks in the fork (LPT-1551)
- `9aa874613` ci: skip upstream maintenance workflows in the fork (LPT-1551) (#75)
- `a24c82498` test: temporarily mutate bitmap scanline check
- `25422ab31` fix: restore bitmap scanline check after mutation
- `1b98d1ffb` ci: prioritize Windows validation for the fork (LPT-1887)
- `e20de21d3` ci(cua-driver): gate fork releases on Windows (LPT-1887)
- `aafa0bd82` ci: remove expired macOS quarantine (LPT-1887)
- `5f31efd65` test: allow an empty quarantine list (LPT-1887)
- `b386f86ae` test(cua-driver): show bench checker failure details (LPT-1887)
- `2804b4b1e` test(cua-driver): report bench oracle errors (LPT-1887)
- `c3df93ceb` fix(ci): compare Quick against the actual change base
- `23909807a` test(ci): keep the Quick contract diff focused
- `4de909aed` fix(ci): compare Quick against the actual change base
- `3d2b29b13` ci: verify upstream candidates before advancing the fork
- `13354e563` ci: mirror image evidence and explain any upstream sync failure
- `c2493c8c6` chore(platform-windows): add the SPDX header to build.rs

### cua-spacesd: window streams in a headless session

- `634044156` fix(cua-spacesd): reconcile fork driver dependency locks
- `91007cfb9` feat(cua-spacesd): stream windows from headless Windows sessions (LPT-1715)
- `b07f8d978` build(cua-spacesd): Windows fork build with NASM; describe headless window streams in FORK.md (LPT-1715)
- `d1ea917b4` fix(cua-spacesd): fit Windows media frames to stream limits
- `34678a7ac` fix(cua-spacesd): respect OpenH264 wrapper edge limits
- `4061f6752` docs: explain Windows stream dimension limits

### Desktop activity: list, cursor and marks of the agents

- `816f8354e` Separate local capture timing from WGC presentation stamps
- `7fcba40f4` feat(windows): add protected native activity presentation and bounded cursor playback
- `816812810` fix(windows): exclude activity payloads from recording and unblock every cursor route
- `305ae69fa` fix(windows): preserve visual settings and reject late events across session revival
- `ebf611f0a` fix(windows): advance presentation deadlines with actual frame elapsed time
- `6057301d6` fix(windows): share stable cursor z-order policy with protected activity surfaces
- `b84197202` chore(contract): regenerate native activity presentation manifest
- `910f813fd` fix(windows): bound and revoke native activity rendering
- `0173aec45` test(windows): cover activity age and drag lifecycle
- `a18737874` fix(contract): validate native visual reply schemas
- `bbecfb1d1` docs(cua-driver): clarify embedded presentation availability
- `84bd835be` feat(cua-driver): activity cards stay until replaced, then fade out
- `e1ae0c9b1` docs(fork): human stop, shared input lock, cursor label, typed text and card timing
- `49eaad41b` docs: name the current runtime in the presentation section
- `7e401354a` fix(cua-driver): describe every set_agent_visuals and present_agent_activity parameter (#67)
- `f07a823a6` feat(driver): show opt-in Windows desktop agent activity
- `9f7675ced` fix(driver): retire disconnected desktop activity publishers
- `586957d43` fix(driver): identify the target application in the activity panel
- `33dded1df` fix(cua-driver): preserve the action in labelled pointer cues (LPT-1482)
- `756c55621` fix(cua-driver): keep the desktop activity contract visible
- `1fe851265` fix(cua-driver): export typed desktop activity calls
- `baaae34f9` fix(cua-driver): reuse activity label validation in the Windows overlay
- `eed2f4f62` test(cua-driver): assert both desktop activity refusal layers
- `de4304dab` feat(windows): keep one passive desktop activity cursor per Pi session
- `9e7499163` chore(contract): regenerate persistent desktop activity schema
- `6dde6bfe5` feat(windows): give persistent cursors compact colour-coded tags
- `cf25f1e21` fix(windows): strengthen cursor name and inactive hierarchy
- `03e77e759` fix(windows): keep the legacy cursor timing window hidden
- `966fb5f29` fix(windows): keep desktop cursors when anchor windows disappear
- `288ad540f` fix(windows): keep verified cursor hotspots exact
- `1897da28b` feat(driver): add interactive persistent desktop activity cards
- `659ea9f4d` fix(driver): close desktop HUD admission and revocation races
- `1cfabe4a8` fix(driver): keep desktop HUD card details legible and non-activating
- `62286d2f7` docs(driver): document desktop activity card cutover
- `2887e7848` Keep desktop activity painting independent of legacy renderers
- `cddf939bc` Polish translucent desktop activity HUD surfaces
- `688f1e304` Keep desktop activity text clear over busy windows
- `d6b9182ee` Keep activity presentation independent of desktop input turns
- `a64ecbee5` feat(cua-driver): show last admitted screenshot in persistent agent card
- `dbe3ce474` chore(cua-driver): regenerate the persistent preview schema
- `0958e4ed9` feat(cua-driver): animate protected desktop activity panels
- `1dc851449` fix(cua-driver): preserve desktop activity replies across clients
- `53d2b28bc` test(cua-driver): separate HUD panels in production paint proof
- `1ce32d3c0` fix(cua-driver): polish protected activity HUD transitions
- `ebca4f574` fix(cua-driver): type the HUD shadow gradient colors
- `47583020d` fix(cua-driver): refine card reveals and avoid obscured tags
- `1cf0106eb` test(cua-driver): measure new inactive rim against its active frame
- `1a0746780` fix(cua-driver): morph tag chevrons and draw the inactive rim
- `66cd49580` Keep Windows desktop activity across SDK idle cleanup
- `5f473d89b` Separate persistent desktop activity accents by Pi PID
- `09e5beb1a` Reserve warm warning hues in the Windows activity HUD
- `e683f4b2e` fix(cua-driver): keep desktop activity bound to the dispatch owner
- `66fbfdaa5` feat(windows): hide an idle agent's desktop activity after 30 seconds
- `ea707c9a3` test(platform-windows): add recordable-marks feature for live recordings
- `a93012635` feat(driver): place marks of web pages from the page area of the browser window
- `84efda3ca` fix(driver): mark images in tests, outline setting gates read frames
- `5c8f29b31` chore(driver): regenerate contract manifest and clients for desktop marks
- `3cc80604a` Draw marks only when cursors or outlines are on
- `a8c1915c0` Let the recordable-marks test build take injected clicks on the activity list
- `bb76db6f3` Count the minimum mark time from the first draw
- `5914fe6db` Draw the activity HUD from v3 state, apart from older drivers
- `78f135e49` fix(activity): a short click on a list row or its toggle no longer gets lost
- `0071c3085` fix(activity): self-review of the desktop marks (not built yet)
- `a9ee802b4` docs(fork): describe the desktop marks
- `9bffa01aa` fix(contract): keep the activity schema below the json! recursion limit
- `fd5d6f733` fix(windows): keep the saved place of the activity list across the new state folder
- `8e6bbb85c` feat(driver): draw on the desktop what an agent does, reads and checks
- `fa32180dd` test(cua-driver): use the fixture work area width

### Retained capture with Windows Graphics Capture

- `cce41be98` test(cua-driver): add retained WGC capture experiment
- `702dfe041` Handle successful null WGC frames without hiding capture failures
- `c0ef1643f` Match Driver physical-pixel DPI mode in retained capture probe
- `4dc511fe3` Report exact clocks when the experimental WGC frame is in the future
- `3848a83dd` Record retained WGC measurements and remaining freshness limits
- `20fd97df3` Probe WGC delivery after a local queue barrier (LPT-673)
- `0e0c5c7a4` docs(cua-driver): record retained WGC transition and lifecycle evidence
- `4a135be23` feat(cua-driver): retain opt-in session-owned Windows capture
- `841dad7e1` test(cua-driver): initialize capture owner in Windows tool fixtures
- `0dfe5ec65` docs(cua-driver): record opt-in WGC candidate qualification
- `c069b6fe9` refactor(cua-driver): keep the WGC probe delivery helper with its owner
- `8ca6fafb9` fix(cua-driver): update Windows capture probe API

### Stop with three Escape presses, shared input lock, claims of windows

- `63ed4f8eb` feat(cua-driver): triple Escape stops agent input, agents take turns per action

### Return of the focus and safe activation

- `fb7d19097` Windows: pause foreground input while the human uses the keyboard or mouse
- `e6d26cb6d` Windows: keep the human's focus during strict UIA actions on the current desktop
- `a2c4962aa` fix(windows): honor human takeover before Document writes
- `0bf666264` feat(cua-driver): hand the foreground back to the human's window after foreground input (LPT-1540) (#69)
- `9cf5b9f70` docs: describe focus return in FORK.md (LPT-1540) (#70)
- `42e9c52d0` test(cua-driver): reproduce queued pointer release before focus return
- `8bf2151c7` fix(cua-driver): retain target posture for unconfirmed native input
- `5581f39fc` fix(cua-driver): retain unread input across restoration paths
- `e493a3e3f` test(cua-driver): probe attached reads against a busy receiver
- `fa4e4ebae` test(cua-driver): isolate fresh key readiness from unlock input
- `459fcf59c` fix(cua-driver): await foreground activation before unlock fallback
- `9f0102ce0` fix(cua-driver): retain opaque input uncertainty from its first insertion
- `80e13268d` fix(cua-driver): finish owned key releases when dialogs hide
- `4fb02ab33` fix(cua-driver): include receiver context in foreground refusals
- `29fd5c249` fix(cua-driver): finish owned releases through hidden-window deactivation
- `36a24752e` test(cua-driver): align Windows observers with input-read safety
- `48c007a16` Foreground clicks carry a read witness: the target thread's key state shows each press and release read, so focus return can hand the foreground back (LPT-1847)
- `82fa54516` Foreground drags carry the read witness too, so focus return hands the foreground back after them (LPT-1847)
- `b6c7dda85` fix(windows): the foreground unlock pulse carries a read witness, so focus return can hand the foreground back after it (LPT-1855)
- `6b526efe3` test(windows): an E2E owner for focus return after the activation unlock pulse (LPT-1855)
- `878da53e0` style: rustfmt the unlock pulse E2E (LPT-1855)
- `31c28c036` test(windows): the unlock pulse E2E checks the foreground, not the result text (LPT-1855)
- `cad985b17` test(windows): pointer posture owners no longer rely on an unconfirmed unlock pulse (LPT-1855)
- `69c3e25dd` fix(windows): activation unlocks with a null mouse input that reaches no window (LPT-1855)
- `40d8d6de5` test(windows): the activation unlock E2E rests the pointer on the human canvas; drop the unused key-state helper (LPT-1855)
- `9ffaa127e` docs(windows): describe the null mouse input as the activation unlock in comments and the invoke_menu record (LPT-1855)
- `f9da30906` docs(fork): pin text names the pi-runtime-0.52.0-0cd994cb release; activation unlock uses a null mouse input (LPT-1855)
- `b46647600` fix(cua-driver): avoid blocking attached input diagnostics
- `87bf7b10a` test(cua-driver): trace foreground transition stall
- `5209b09bf` fix(cua-driver): preserve unobservable final pointer releases
- `2440b1486` test(cua-driver): distinguish activation cursor events
- `e2377e9f1` fix(cua-driver): hand the foreground back when a peeked app activates itself
- `d0c86f123` fix(cua-driver): keep the foreground after a peeked app re-activates itself
- `754ddca2b` fix(cua-driver): assist the foreground hand-back after a peek
- `bd08ad1ee` Windows click: shorter release and foreground settle delays
- `a32e06c24` Windows: explicit foreground input keeps the target active instead of handing focus back

### Picture of a minimized window

- `a3185b67a` feat(cua-driver): peek at minimized windows on request (WIP)
- `5284f86c3` fix(cua-driver): wait for the first frame when a peeked window shows one flat colour

### Input in the background by the route matrix

- `45369bb24` test(cua-driver): cover WebView2 semantic value input
- `890e5f572` test(cua-driver): wait for Electron host startup before minimizing
- `f235ad735` test(cua-driver): capture passive Tauri DOM focus diagnostics
- `2a4be0600` scroll_at receipt: own route and delivery enums; FORK.md background input; test fixes (LPT-1847)
- `81d8efe25` Regenerate contract manifest for background scroll_at (LPT-1847)
- `cb472c25e` key_state: drop the unused button helper (LPT-1847)
- `57ebe44a4` Keys and text for a window whose threads have no focus go to its content window, not to a hidden XAML island (LPT-1847)
- `d7b22dbf3` fix(cua-driver): guard background Chromium input
- `728873d61` fix(cua-driver): refuse unsafe background Chromium drags
- `7e0d165b6` fix(cua-driver): avoid implicit Chromium focus clicks
- `c3c5c873e` fix(cua-driver): refuse unsafe typing before side effects
- `62e8d1281` test(cua-driver): use visible target for refusal checks
- `40dd99c23` test(cua-driver): verify supported Electron background actions
- `d0e8b2369` Windows background input follows the LPT-1846 route matrix; window claims; background lane (LPT-1847)

### Clicks in Windows Forms

- `6c4924d49` fix(windows): post clicks to Windows Forms buttons and list boxes
- `5acced682` fix(windows): click Windows Forms buttons with BM_CLICK, also under another window
- `6b7cedf30` fix(windows): show an item of a Windows Forms list box before the posted click

### Tray, taskbar and native menus

- `cce4dbbcc` feat(windows): list the taskbar and the open list of hidden tray icons
- `e08eeecd8` feat(windows): list open native menus, and give each special window its kind once

### Timed input and pen

- `022f0241e` feat(cua-driver): add input_timeline and fix popup clicks and foreground restore on Windows
- `390ff00cd` input_timeline: describe schema parameters
- `2c8c12b5e` input_timeline: classify as desktop input and list its delivery_mode schema
- `b957a9020` Windows: foreground click moves through SendInput; timelines accept the target's owned popups
- `cac6f49de` Windows: input_timeline uses one synthetic pen per process and no pressure out of contact (LPT-965)
- `5ce873c08` Tests: the batch pause test counts pauses on a paused clock instead of measuring wall time (LPT-970)
- `ebf3417c7` test(cua-driver): measure batch pacing inside desktop admission
- `7c1d19d38` test(cua-driver): isolate batch timing from physical lane contention
- `c4e59e9b0` fix(windows): the eraser of the pen reaches the program

### Actions only through UI Automation

- `d62d5636e` docs(cua-driver): record strict semantic action fork decision
- `eb847c806` feat(cua-driver): add strict Windows semantic element actions
- `f9a1157b3` fix(cua-driver): compare signed UIA error values
- `8e7da515c` fix(cua-driver): document strict semantic parameters
- `8ac536b6e` fix(cua-driver): use canonical semantic token and session schemas
- `ab86b25cb` fix(cua-driver): preserve shell desktop during strict UIA actions
- `c920b66bd` Windows: click and scroll take uia_only, which acts on an element only through UIA patterns and refuses before sending window messages or injection (LPT-942)
- `79d233b09` FORK.md: uia_only for click and scroll; current runtime release (LPT-942)

### Full structural tree

- `b72ba808a` Windows: get_window_state lists the whole structural UIA tree
- `0f170a4b2` Windows: read pattern-scoped UIA states only when the pattern is cached

### Refusal when another window covers the point

- `b4ce39ecf` Windows: a foreground press refuses with pointer_target_occluded when another window covers its point (LPT-955)
- `b147e9388` FORK.md: foreground presses refuse when another window covers the point; current runtime release (LPT-955)
- `d9f380f68` Windows: a click that closes its target reports the same-process window now in front (LPT-954)
- `7e42c10a5` FORK.md: a click that closes its target names the same-process window now in front; current runtime release (LPT-954)
- `2f1a8b1dd` Windows: a covered press point gets 250 ms to clear after activation (LPT-955)

### Real pointer: move, hover and wheel at a point

- `c13edddf0` docs(cua-driver): record accepted native pointer hover contract
- `3127643c0` feat(cua-driver): add exact-window native pointer move and hover
- `79c19547c` fix(cua-driver): start hover dwell after confirmed pointer arrival
- `975e9609a` fix(cua-driver): keep pointer schema provider-compatible
- `ce28c9517` test(cua-driver): register native pointer in protocol inventory
- `ef2c91211` feat(cua-driver): add capture-bound coordinate wheel scroll
- `5697f9673` fix(cua-driver): recheck cancellation before wheel insertion
- `365d627c2` fix(cua-driver): align coordinate scroll session guidance
- `9c7f0a2e4` test(cua-driver): exempt the fork's move_pointer and scroll_at receipts from the ActionResult check (LPT-1551)
- `424ec6bd8` test(cua-driver): isolate key-read permission and journal wheel before WPF

### Restore, move and manage a window

- `28e95c7a0` feat(cua-driver): restore exact minimized Windows targets without input fallback
- `4d119f1d7` feat(cua-driver): add state-bound Windows window management
- `4379acbd4` fix(cua-driver): preserve required nullable window management receipts
- `e2c256ded` Windows: window management focus activates with the no-op key assist, like input (LPT-966)
- `617fd16ed` Windows: a resize settles within the pixel Windows can reach for a scaled window (LPT-940)
- `e6a0e32e9` Window management receipt: a confirmed resize may differ by the scaled-window size difference (LPT-940)
- `808e09694` FORK.md: current runtime release and the resize size difference (LPT-940)
- `1c119c822` test(cua-driver): initialize window-state admission in Windows fixtures

### Windows of another program inside the target

- `bc15892eb` fix(cua-driver): verify embedded UIA targets by window ancestry
- `69247e886` docs: describe embedded UIA targeting
- `3a551cf36` fix(cua-driver): treat windows embedded in the target as the target (#66)

### Drag along a path, and keys held during it

- `9e2ab514b` feat(cua-driver): add bounded Windows held drag paths
- `bba07a9c8` fix(cua-driver): preserve interrupted path receipts on MCP
- `3aa312e10` docs: require EOF-aware MCP receiver for held paths
- `8ce291cfd` Add bounded Windows key holds around complete pointer work
- `7016e5eb1` Split held-key schema to stay within Windows macro expansion limit
- `1008bd6c5` Describe key-hold parameters for the public native schema
- `3b3305044` Keep key holds inside desktop authorization and public action contracts
- `4c54887bb` docs: record Windows key-hold qualification and release limits
- `d5bbc8a86` fix(cua-driver): bind straight Windows drag to its capture
- `1f884e285` test(cua-driver): keep drag admission checks off host config
- `630c7ab24` Windows: foreground drag activates the target and moves through SendInput only
- `d7dba0991` test(cua-driver): expose desktop drag target regression
- `c166189c1` fix(cua-driver): target desktop drag at the initial point

### Read of a selected display and virtual desktops

- `46611e814` feat(cua-driver): read exact Windows displays with native topology
- `c55b172f2` fix(cua-driver): type display capture errors and preserve session schema
- `2bf150067` Use canonical live schemas for selected display tools
- `38f50121c` Describe native display selector parameters on the MCP surface
- `cc923f3d1` Document exact Windows selected-display qualification
- `506239da0` feat(cua-driver): sample Windows shell desktop membership

### Faster and correct pictures of windows

- `4825375a7` perf(cua-driver): use fast Bilinear for Windows overviews
- `b4d98549f` Windows: confirm an unchanged window from its frame size instead of capturing it again for each capture-bound action
- `90c35d96a` Windows: opaque capture pixels when no desktop compositor runs
- `f754b1046` Windows window captures stretch DPI-virtualized windows to their physical frame (LPT-907)
- `3a7fae479` FORK.md: DPI-virtualized window capture; current runtime release (LPT-907)
- `3624b0acd` fix(cua-driver): capture GDI windows in a session without a compositor
- `5c8685ebe` style(cua-driver): rustfmt the capture fallback
- `c4f89ab50` fix(cua-driver): validate the full capture bitmap
- `013118308` test(cua-driver): exercise virtualized bitmap capture
- `2437a85e3` Windows: get_window_state takes a crop for display-only reads and encodes only that region (LPT-950)
- `015bc4980` FORK.md: display-only window reads take a crop; current runtime release (LPT-950)
- `c2d84f094` perf(cua-driver): resize Windows overview pixels before PNG encoding (LPT-654)

### Faster lookup of processes and windows

- `fcf8d9cfe` test(cua-driver): require direct Windows process name lookup
- `db93a1db5` perf(cua-driver): query Windows process metadata once by PID
- `86935a984` test(cua-driver): verify denied direct process queries
- `33e264ffe` test(cua-driver): query a real handle without image access rights
- `bb3a39c74` fix(cua-driver): reconcile Windows APIs and window enumeration
- `f74385e68` fix(cua-driver): preserve nonblocking window discovery and input evidence

### Start of a browser with a debugging port

- `13dbacca9` Windows: let a host opt in to launching browsers with remote debugging

### Text as key presses of the keyboard layout

- `9921ae541` Windows: type text as keystrokes where the target's layout has the character

### Contract, schemas and typed SDK

- `ae7cc20bf` Keep fork input schemas inside the Vertex AI subset checked since 0.37
- `505d090e1` chore(contract): regenerate fork runtime manifest
- `b859e139d` fix(cua-driver): complete typed SDK extension contracts
- `18e2d0da1` fix(cua-driver): regenerate UniFFI bindings from the fork SDK
- `7eda41ce7` chore(cua-driver): regenerate contracts and native bindings after upstream merge
- `7dc67edfc` test(cua-driver): exercise manifest idle expiry through authorization
- `a0933d8a0` test(cua-driver): respect platform-specific tool advertisements

### FORK.md and other documents

- `1a8bbe43c` Describe what this fork changes for Pi Agent Computer Use
- `336daea16` FORK.md: current runtime release (LPT-965)
- `edcb9f788` FORK.md: focus uses the input foreground assist; current runtime release (LPT-966)
- `4b547b547` docs(cua-driver): distinguish shipped runtime from merged source fixes
- `c3c365761` docs: record published runtime4b547b54
- `eeb0f2cd1` docs: record published runtime 3e69266e
- `819000443` docs: describe fork Driver CI and release policy (#53)
- `e1acc2911` docs: prioritize Windows verification in fork
- `5707e7e22` docs: distinguish source pins from the published package
- `6a90768e3` docs: name the 9cf5b9f7 runtime Pi now pins in FORK.md (LPT-1540) (#71)
- `b4fe3e8e0` docs(cua-driver): say what the public action projection drops (LPT-1540) (#72)
- `0b9acd3a7` docs: describe the fork on upstream Cua Driver 0.52 in FORK.md (LPT-1551) (#74)
- `c78401115` docs: make duplicate public GitHub work records optional
- `b41378b6b` docs(cua-driver): describe Windows fixture readiness receipt
- `ea4914b12` docs(fork): pin text names the pi-runtime-0.52.0-9dd83311 release (LPT-1847)
- `7803216bf` docs: guard interactive Windows test cleanup

### Repairs of our own code after a merge, and test repairs

- `a2a1d5dab` test(cua-driver): verify exact refusals and isolated browser effects
- `288dea247` test(cua-driver): locate Edge quiet permission control
- `a47810f7b` test(cua-driver): pass the optional fixture z-order handle
- `0686a7e83` fix(cua-driver): synchronize raised pointer targets with DWM before input
- `456baafb1` fix(cua-driver): preserve desktop admission and cursor playback evidence
- `85b9db2c2` fix(cua-driver): simplify exact integer bound
- `f2a3d7ee4` fix(cua-driver): satisfy Windows clippy checks
- `cb1203bcc` fix(cua-driver): scope unused probe policy allowance
- `938a42adf` fix(cua-driver): retain input admissions through cancellation
- `5bb71f966` fix(cua-driver): bound dispatch stack and retain launch admission
- `a3889670b` test(cua-driver): change foreground without attaching test queue
- `b61e4e6db` test(cua-driver): repair Windows E2E evidence
- `5f4d9fb1a` fix(windows-fixtures): the harness build reads $LASTEXITCODE only after resetting it; guide names CUA_TEST_DRIVER_STDERR (LPT-1855)
- `706d67c3d` test(cua-driver): initialize UIA state for Windows markdown fixtures
