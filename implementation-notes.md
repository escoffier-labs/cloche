# Implementation Notes

Running log of decisions and tradeoffs not captured in commit messages or the spec.

## Repo hygiene (2026-06-01)

- Added `.github/workflows/ci.yml` running fmt/clippy/test on Linux + Windows for
  pushes to `master` and all PRs. Clippy runs with `-D warnings`; verified the tree
  is already warning-clean so CI starts green. Mirrors `release.yml` conventions
  (`actions/checkout@v4`, `dtolnay/rust-toolchain@stable`).
- Added `LICENSE` (Apache-2.0) to match the `license` field already declared in
  `Cargo.toml`. Copyright holder: Solomon Neas, 2026.

## Gallery HTML export (2026-06-01)

- New `src/html.rs`: pure, dependency-free helpers (`base64_encode`, `escape_html`,
  `render`) plus a `GalleryItem` view struct. Kept it a leaf module so `cli.rs`
  depends on `html`, not the reverse.
- Decision: embed images as base64 `data:` URIs so the exported file is a single
  self-contained, shareable artifact (matches the roadmap "sharing batches" goal).
  Tradeoff: larger HTML files vs. zero external file dependencies. Self-containment
  wins for a share-and-send use case.
- Decision: hand-rolled base64 encoder instead of pulling the `base64` crate. The
  repo keeps deps minimal (all `default-features = false`); the encoder is ~20 lines
  with RFC 4648 test vectors, so a new dependency was not worth it.
- `gallery --html <PATH>` writes the file and still prints the normal gallery JSON,
  now with an added `htmlPath` field. `--open` opens the result via the existing
  `open_path` helper. Image selection prefers `presentation_image`, falls back to the
  raw `image`, matching `preview` semantics.

## MCP wrapper (2026-06-01)

- New `src/mcp.rs`: a minimal stdio JSON-RPC 2.0 server (`cloche mcp`) implementing
  `initialize`, `ping`, `tools/list`, `tools/call`, and notification handling.
- Decision: tool calls shell out to the Cloche binary itself (`current_exe`) rather
  than calling internal functions. This keeps the capture contract in exactly one
  place, guarantees byte-identical output to the CLI, and matches the roadmap phrasing
  ("MCP wrapper around the CLI contract"). Tradeoff: one subprocess per tool call;
  negligible next to the cost of a screen capture.
- Dispatch is split into a pure `dispatch()` function (testable with a mock tool
  runner) and `run_tool_via_subprocess()` (the side-effecting part). `tool_command_args`
  is also pure and unit-tested.
- Protocol version reported: `2025-06-18`.

## Polish command (2026-06-11)

- New `cloche polish <INPUT>` styles an existing image into the presentation card
  (rounded window, layered shadows, gradient backdrop) without a live capture.
  Motivation: agent sessions kept being asked to "clean up this screenshot with
  Cloche", which previously had no real implementation, so agents improvised
  ImageMagick recreations with flat white or transparent canvases.
- Output is a single PNG (default `<input>-card.png` next to the input). `--out`
  must end in `.png`; the card always carries alpha for its rounded canvas
  corners, so silently re-encoding to JPEG would corrupt the look.
- `--palette <name>` pins one of the named palettes while every other style
  parameter still derives from the seed (`style_with_palette` in `polish.rs`).
  Palette names come from the `PALETTES` table via `palette_names()` so clap
  help, MCP schema enum, and validation share one source of truth.
- No `metadata.json` and no frame-extent cropping: polish is a single-file
  transform, not a capture. `gallery`/`latest` only scan capture dirs and that
  stays true.
- Result contract is a new `PolishResult` (camelCase wire keys) rather than
  reusing `AppshotResult`, which is capture-shaped (target, backend, window).

## Dependency feature trim (2026-06-12)

- All deps now declare `default-features = false` with explicit feature lists,
  per the AGENTS.md rule. Net effect: clap drops `color`/`suggestions`
  (anstream, colorchoice, strsim gone from the tree; anstyle remains because
  clap_builder depends on it unconditionally). Help and error output verified
  readable without them.
- `image` gained `jpeg` and `webp` decode features: `polish` documents JPEG and
  WebP inputs, and png-only silently broke that contract (caught by a failing
  test before the fix). Encode surface is still PNG-only by design.
- `rand` features: `std`, `std_rng`, `thread_rng`, `os_rng` are exactly what
  `rand::rng()` + `StdRng::seed_from_u64` need. `schemars` keeps `derive` and
  `chrono` (DateTime fields in the contract derive JsonSchema).

## Region capture and clipboard (2026-06-12)

- `capture --target region` reuses the whole capture contract instead of being
  a separate `grab` verb: gallery/latest/preview, metadata.json, and the MCP
  capture tool all picked it up for free. Spec: docs/specs/2026-06-12-region-capture.md.
- Flameshot is driven with `gui --accept-on-select --path <file>`. `--raw` is a
  trap: a running flameshot daemon takes over the capture and prints the PNG on
  ITS stdout, not the client's. Discovered live; encoded as an AGENTS.md gotcha.
- Clipboard copy shells out (wl-copy / xclip) per the no-new-deps rule, in
  src/clipboard.rs with the selection logic split out pure for unit tests.
  Failures are capture warnings, not errors: the shot on disk is still good.
- Clipboard publication runs before best-effort text extraction. AT-SPI can use
  its full three-second timeout, and making clipboard copy wait for it caused
  immediate pastes to retrieve the preceding capture on X11.

## Setup onboarding (2026-06-17)

- `cloche setup` automates the previously manual onboarding: install cloche-grab,
  bind Print (GNOME), register the MCP server with agents, then verify. Spec:
  docs/specs/2026-06-17-setup-onboarding.md, plan: ...-setup-onboarding-plan.md.
- No new deps. JSON configs (.claude.json, openclaw.json) are edited with the
  existing serde_json. Codex's config.toml is edited by guarded text-append
  (append the static `[mcp_servers.cloche]` block only when absent) rather than
  pulling in a TOML crate; the block is static so presence == configured.
- OpenClaw MCP schema confirmed against the live config: top-level
  `mcp.servers.<name> = {command, args}`. Resolved the spec's print-only fallback.
- Pure/side-effect split for testability: desktop classification, slot
  selection, gsettings array parsing, JSON upsert, codex-block detection, and
  the tools/list parser are all unit-tested without a desktop or subprocess.
- The MCP verify check is a REAL end-to-end handshake: it spawns `cloche mcp`,
  writes initialize + tools/list, and asserts capture+polish are listed. This is
  the actual proof an LLM can call cloche, not just a config-file presence check.
- GNOME idempotency keys on the binding command via `is_cloche_command`, which
  matches both the bare `cloche-grab` and any `*/cloche-grab` absolute path.
  Found live: an exact-string match created a duplicate "Cloche Grab" binding
  next to a pre-existing one that used an absolute path. Basename match fixes it.
- `gsettings` ignores HOME (talks to dbus), so sandbox-HOME testing still hits
  the real GNOME session. Test the binding path via dry-run (`bind_gnome(false)`)
  or expect to revert real keybindings afterward.
- `util::env_var` falls back to scraping desktop-process environ, so clearing
  XDG_CURRENT_DESKTOP in the child does NOT force a non-GNOME code path.

## Clean-box onboarding test (2026-06-17)

Tested cloche + brigade as a brand-new user on a pristine Ubuntu 24.04 LXC to
catch "works on my machine" gaps. Findings:

- MSRV vs distro Rust: Ubuntu 24.04 `apt install cargo` is rustc 1.75; cloche
  needs 1.88. `cargo install cloche` fails for apt-Rust users. README now warns
  and points at rustup. (rustup gave 1.96, built clean in ~40s; only extra dep
  was build-essential for the linker.)
- crates.io still serves cloche 0.3.0, NOT 0.4.0, despite the v0.4.0 release
  commit + CHANGELOG. 0.4.0 (reels) was never published. ACTION: publish.
- `--format json` was not machine-safe: generic MCP snippet, non-GNOME hotkey
  steps, abort notice, and the confirm prompt all went to stdout and corrupted
  JSON. Only surfaced on a clean box (no agent clients installed -> generic-print
  path fires). Fixed: all human/prompt output -> stderr; decline still emits a
  valid report. Caught by clean-box test + Codex review.
- Headless coverage achieved: polish/mcp/doctor need no display; capture works
  under Xvfb (import -window root); the GNOME gsettings bind works under
  `dbus-run-session` + XDG_CURRENT_DESKTOP=GNOME + libglib2.0-bin
  (gnome-settings-daemon-common provides the schema, libglib2.0-bin the
  gsettings binary). Full `cloche setup --yes` goes all-green there.
- AT-SPI missing dumps a raw Python traceback into capture warnings instead of a
  clean message (cosmetic; text extraction is best-effort). Candidate cleanup.
- cloche degrades correctly when gsettings is absent: warning + manual fallback,
  no crash.

Brigade (pipx install brigade-cli 0.12.0): full happy path clean -- repo and
workspace quickstart, doctor, tools list, verify-harness, handoff
draft/lint/doctor all OK. Only friction: README "60 seconds" block runs
`brigade ...` right after `pipx install` in the same shell, but pipx warns
`~/.local/bin` is not yet on PATH -> new user hits command-not-found. Suggest a
`pipx ensurepath` + new-shell note between install and first command.

## HyperFrames reel engine (2026-06-19)

Added a second `cloche reels render` engine alongside Remotion, plus the
palette -> DESIGN.md bridge so a reel shares the still `shot-card` identity.

- **Engine shape.** Reused the existing `ReelRenderEngine` enum + dispatch seam
  rather than a new command. `engine` in `ReelRenderResult` was hardcoded
  `"remotion"`; now it reflects the chosen engine via `ReelRenderEngine::name`.
- **No vendored node project.** Unlike the Remotion engine (which ships a
  `remotion/` package in the crate), HyperFrames is invoked through
  `npx hyperframes`. `CLOCHE_HYPERFRAMES_CMD` overrides the launcher
  (whitespace-split) for non-standard setups. This keeps the crate small and
  matches how HyperFrames is meant to be run.
- **Composition generator is a pure fn** (`composition_html`) so it is unit
  tested without I/O. It emits a standalone `index.html` (no `<template>`),
  registers `window.__timelines`, is deterministic (no `Math.random`/`Date.now`/
  `repeat: -1`), and HTML-escapes all user text.
- **Lint-driven fixes (caught by `npx hyperframes lint`):**
  1. Timed `<div>`s MUST have `class="clip"` or the runtime shows them for the
     whole composition (caption/title/outro would never hide). This was a real
     correctness bug, not cosmetic.
  2. System-font keywords (`-apple-system`, `ui-sans-serif`, `Segoe UI`) are not
     auto-resolvable and hard-fail the render. Font stack reduced to
     `Inter, sans-serif` (HyperFrames fetches Inter from Google Fonts).
  3. Switched CSS from `[data-composition-id="..."]` to `#cloche-reel` (added an
     `id` to the root) to clear the self-attribute-selector warnings.
  Final composition: 0 lint errors. Remaining warnings (self-id styling,
  gsap-studio-edit) are benign for headless rendering.
- **Multi-worker encode failure.** On this environment, parallel frame capture
  (`--workers >= 2`) corrupts a frame and the ffmpeg image2 encode dies with
  `Could not find codec parameters ... unspecified size` (HyperFrames suggests
  `--docker`). Isolated to worker count, NOT quality. So the bridge exposes
  `--workers` and defaults it to **1** for reliability; users raise it on stable
  setups. Doctor reports all-green including Docker, so it is a parallel-capture
  race, not a missing dependency.
- **Palette bridge (`src/design.rs`).** `design_md(style, title)` converts a
  `PresentationStyle` (the same struct behind `cloche polish`/`capture`) into a
  HyperFrames `DESIGN.md` with the 4 Visual-Identity-Gate sections. The engine
  both writes that DESIGN.md into the staged project AND uses the exact hex
  values in the composition CSS, so still and motion share one brand.
  `--palette`/`--style-seed` on `reels render` resolve the style the same way
  capture does (`resolve_reel_style`).
- **Verified end-to-end:** `cloche reels render --engine hyperframes` produced a
  valid h264 1080x1920 ~4s MP4; extracted frames confirm the title card,
  bottom caption, and aurora-teal palette render at their scheduled times.

## Reels smoothness pass, Remotion engine (2026-07-11)

Rendered reels were stuttery. Root causes and fixes, following the official
remotion-dev/skills best practices (interpolate + Easing.bezier, ease-out
enters, ease-in exits, everything a pure function of the frame):

- **Zoom snap-out bug.** The old template found the active zoom cue and ramped
  scale in over 300ms linearly; at `endMs` the cue stopped matching and scale
  jumped back to 1 in a single frame. Replaced with `cueEnvelope()`: an eased
  ramp in, hold, and eased ramp out that lands exactly at `endMs`. Envelopes
  are `enter * (1 - exit)` so overlapping ramps stay continuous.
- **Everything now animates.** Captions rise/drop in with an ease-out bezier
  and leave with ease-in; title/outro cards fade, lift, and settle instead of
  opacity-only pops. Zoom cues gained optional `x`/`y` focus points
  (transform-origin), defaulting to center.
- **60fps default.** Composition default (CLI `--fps` and `defaultReelProps`)
  went 30 -> 60. Overlay motion animates at the composition rate, so 60 keeps
  zooms/cards smooth even over 30fps footage. Footage frames just repeat.
- **CFR staging transcode.** `stage_remotion_video_asset` now re-encodes the
  input via ffmpeg to constant frame rate at the composition fps
  (`-fps_mode cfr`, yuv420p, crf 16, faststart) instead of byte-copying.
  Screen-recording timestamps are messy and make `<OffthreadVideo>` seeks
  judder; Remotion's own docs recommend re-encoding for accurate seeking.
  Falls back to the old copy with a warning when ffmpeg is missing, so the
  no-ffmpeg path still renders.
- **Crisper frames.** The render invocation passes `--jpeg-quality 95` and
  `--crf 16`; Remotion's defaults (JPEG 80) read soft on text-heavy footage.
- **TypeScript 7 breaks the Remotion bundler.** The template lockfile had
  drifted to typescript 7.0.2 (the Go port), which no longer exposes `ts.sys`
  through `require('typescript')`; `@remotion/bundler`'s esbuild-loader
  crashes reading tsconfig. Pinned the template devDependency to exact 5.9.3.
  If a future upgrade reintroduces TS 7, expect
  `Cannot read properties of undefined (reading 'readFile')` at bundle time.
- Verified end-to-end: synthetic 30fps testsrc clip -> `cloche reels render`
  -> 6.0s 1080x1920 60fps MP4, zero warnings; extracted frames confirm title
  card, captions, and focused zoom render at their scheduled times.

## Reels title/outro became scenes, not overlays (2026-07-11)

Follow-up to the smoothness pass after reviewing rendered frames: translucent
black cards over running footage read as ghost text at every fade edge, and
the outro faded OUT at the video's end, so reels ended on raw footage.
Redesign in `Reel.tsx`:

- Title/outro are scene covers. The title is fully on at frame 0 and releases
  into the footage; the outro eases in and holds to the final frame (players
  freeze on a clean branded card, not a half-dissolved overlay).
- The footage stage fades and sinks (scale -6%) while covered; card text sits
  directly on the brand gradient with a soft shadow. No black scrim layer.
- Transitions fade through the background, staggered: footage is gone by
  cover 0.55, text only appears after cover 0.45. Text and bright footage
  never overlap, which was the single ugliest artifact.

## Remocn components in the reel template (2026-07-11)

Vendored two components from Remocn (github.com/Remocn/remocn, MIT,
"production-ready animations, transitions, backgrounds, and scenes for
Remotion") into `remotion/src/remocn/`:

- `shader-grain-gradient.tsx`: animated grain-gradient background via
  `@paper-design/shaders-react` (new template dependency; the Rust crate's
  no-deps rule is untouched). The shader runs paused (`speed=0`) and is driven
  from `useCurrentFrame`, so it stays a pure function of time across parallel
  render tabs. Replaces the static CSS gradient + blurred divs in `Reel.tsx`.
  Verified it renders in headless Chrome on this machine (default GL).
- `staggered-words.tsx`: per-word staggered rise (adapted from remocn's
  staggered-fade-up: transparent, driven by explicit local ms so scene covers
  control the reveal). Used for title/outro text.

Vendoring (the shadcn model remocn is built on) rather than importing from a
package keeps the template self-contained and lets us strip their hardcoded
white background and font tokens. If more remocn pieces are wanted later
(fade-through, zoom-blur, simulated-cursor for future `reels record`
integration), copy + adapt the same way and keep the MIT attribution header.

## Space-themed backdrops (2026-07-17)

`src/space.rs` renders procedural deep-space scenes behind shot-cards:
fbm value-noise nebula in the palette's two glow tints, thresholded so most
of the frame stays black sky (real astro frames carry color on a fraction of
the field), a dust-lane darkening pass, three star layers (dense faint, mid,
a few spiked hero stars, warm-dominated color mix), and 0-2 corner-anchored
bodies per seed (shaded planet with optional rings, cratered moon, galaxy
smudge, edge sun). Bodies anchor to corners because the capture window covers
the canvas center; only the padding band shows.

Tradeoffs made:

- The palette table went from tuples to a struct with a `BackdropKind`; the
  8 space palettes are color-sampled from astrophotography of the named
  objects (Orion, Carina, Pleiades, Rho Ophiuchi, Milky Way core, Andromeda,
  Horsehead/Flame, Lagoon/Trifid).
- Random rotation (`style_from_seed`) now picks space palettes only, per
  owner preference; the 5 legacy gradients remain reachable via `--palette`.
  Reels pinned to a gradient name keep working.
- Scene randomness derives from `style.seed` xor a salt, so `--style-seed`
  reproduces the exact scene and the same-seed determinism test still holds.
- `PresentationStyleInfo` (JSON contract) is untouched: the palette name
  already identifies the backdrop kind, so no schema change.
- Everything is hand-rolled on `image` + `rand` (no new dependencies).

## Planet/moon refinement from measured Hubble data (2026-07-17)

A brigade run scraped 30 ESA Hubble Top 100 images and median-cut quantized
the actual pixels (artifacts in untracked `run_artifacts/`). Changes grounded
in the measurements:

- Planet disc/band colors are now the measured warm cream/tan/gold pairs from
  the Jupiter and Saturn portraits (plus one Neptune-blue for variety),
  replacing palette-glow tinting that made planets look dyed.
- Limb darkening strengthened to ~3x (measured limb vs disc-center ratio);
  the blue atmosphere rim was replaced with a faint whitened echo of the body
  color (measured limbs darken and desaturate, they do not glow blue).
- Terminator uses a smoothstep S-curve (matches measured scanline falloff).
- Gas-giant bands are 3D-projected latitude with an axis tilt so they curve
  near the limb; rings gained a cylindrical globe shadow on the night side.
- Craters are directional relief (sun-facing wall shadowed, far rim
  highlighted) instead of flat dark dots; moons got maria mottling and
  surface roughness noise so they stop reading as smooth clay balls.

## Nebula-first rewrite, planets removed (2026-07-17)

Owner verdict: procedural planets/moons never looked good and the Hubble
reference frames are all about the gas. `src/space.rs` dropped the entire
body system (sphere/ring/crater rendering) and became nebula-first:

- Domain-warped fbm (a noise field offsets the sample point of another)
  turns soft blobs into curled filaments; three decorrelated cloud systems
  carry glow_a, glow_b, and stops[2] so one frame holds multiple hues.
- The base sky stays near-black; brightness lives inside the gas. A
  presence-based void multiplier pulls no-cloud regions toward black.
- Key transfer-curve lesson: fbm output effectively spans ~0.3-0.7, so the
  wisp() shaping must remap that band to 0..1 before powf, or cloud cores
  never saturate and every frame reads as grey haze regardless of palette.
- New features per Hubble refs: ridge ionization fronts (thin whitened
  crests), pink star-forming knots, star clusters at the ionization core,
  spikes on most mid-bright stars, galaxy color variety (spiral/elliptical/
  lenticular), and a 1-in-8 ultra-deep-field seed: black sky with 35-70 tiny
  galaxies and almost no gas.

## Scene-seed caveat (2026-07-17)

Scene generation draws a canvas-area-dependent number of RNG values while
placing field stars, so everything rolled after the starfield (cores, hero
galaxies, planetary nebulae) depends on canvas dimensions as well as the
seed. `--style-seed` reproduces a scene exactly only for the same input
size. Fine for the actual contract (same input, same card), but seed lists
computed at one canvas size do not transfer to another.

## JWST look (2026-07-17)

Roughly 45% of seeds now render a JWST variant (`scene.jwst`), driven by the
last reference batch of James Webb frames:

- 6-point snowflake diffraction spikes (`jwst_spike`): six primary rays at
  30-degree spacing plus two fainter half-length horizontal struts, matching
  the hexagonal-mirror + secondary-strut signature. Hubble scenes keep the
  4-point cross. The whole frame commits to one instrument look.
- Clumpy dust: a high-frequency lump field multiplies the cloud values down in
  the gaps, breaking the smooth fbm haze into cauliflower globules like Webb's
  elephant-trunk pillars.
- Inverted hero-galaxy palette: JWST mid-IR spirals read as red/orange PAH-dust
  arms around an electric blue-white old-star core, the reverse of the Hubble
  warm-core/blue-arm scheme.

The reachability test now also asserts both spike styles occur and at least one
JWST-palette hero appears across 400 seeds.

## Telescope cameo pass (2026-07-18)

Four more instrument looks joined the pool alongside Hubble/JWST:

- ALMA protoplanetary disc (HL Tau): tilted copper disc with dark concentric
  gap rings and a hot core, in the focal-object slot with the ring nebula and
  butterfly.
- SDO extreme-UV sun: 40% of suns render as a hard-limbed granulated gold
  disc with limb brightening, a short corona, and 2-4 coronal loop arcs,
  instead of the smooth glow.
- Chandra remnant (Cas A): new scene kind - a fragmented shell of teal/gold/
  red shards with a faint blue synchrotron haze inside.
- Planck CMB easter egg: ~1 in 24 seeds render the pure blue-to-orange
  temperature mottle with nothing else drawn.

The reachability test asserts all four appear across 400 seeds.

## Scene-pick flag (2026-07-18)

`cloche polish --scene <name>` pins the space scene look instead of leaving it
to the seed. Names: nebula, jwst, hubble, galaxy, alma, ring, butterfly, sun,
sdo, cluster, deep-field, veil, remnant, cmb (also exposed on the MCP `polish`
tool). `SceneKind` lives in `space.rs`; `PresentationStyle` carries an optional
`scene` the CLI sets after building the style.

Design note: `Scene::generate` honors the pin at each decision point, and the
unpinned (`None`) path draws the RNG in exactly the original order so existing
seeds render identically. Where a roll was previously behind a short-circuit
gate (hero, focal object), the pinned override stays inside that gate so it
never consumes an extra draw on the unpinned path. `--scene` on a gradient
palette is a no-op warning, since gradients have no scene.

## Occlusion fix + edge-on galaxy + lensing (2026-07-18)

- Focal occlusion: corner-anchored hero galaxies now hug the corner
  (inset 0.1 -> 0.04) and the focal-object slot uses 0.06, so bright cores
  land inside the visible padding band instead of behind the window. A hero
  spiral also dims the surrounding nebula to 0.3x so it reads as a galaxy on a
  dark field rather than competing with the gas.
- Edge-on dust-lane galaxy (Sombrero/Needle): a fourth focal object - a
  knife-edge sliver (flatten 0.14) with a warm bulge, split by a dark dust
  lane along the major axis. Pin: `edge-on`.
- Gravitational lensing: deep-field scenes gain (~40%, or forced) a warm
  elliptical lens galaxy ringed by 3-5 thin blue arcs bowed at 1.6-2.6x its
  radius. Pin: `lensing` (forces a deep field with the lens).
- `SceneKind` grew to 16 names; the pinned-scene test covers both new looks.

## Tighter card padding (2026-07-18)

Dropped the randomized card padding from 100..=132 to 58..=78 (reference-size
px, scaled at render). The space backdrop was reading as the focal point; the
screenshot should be. At the default ~900px window this shrank the border from
~103px to ~59px per side, so the window fills more of the card while a thin
space frame and the drop shadow still read. Applies to gradient cards too.

## License relicense to MIT (2026-07-25)

- Relicensed the project from Apache-2.0 to MIT to match the rest of the
  Escoffier Labs open-source fleet (e.g. brigade) and the README badge that
  already claimed MIT. Copyright holder remains Solomon Neas, 2026.
- Surfaces updated together: `LICENSE`, `Cargo.toml` `license`, `CONTRIBUTING.md`,
  README badge, and CHANGELOG. Issue #24 / PR #26 started as a badge-only fix
  toward Apache; redirected to the full MIT relicense so the contributor PR
  still lands the correction.

## Same-second shot stems (2026-07-25)

`shot_stem()` used second-resolution UTC only, so two captures in one second
shared a stem and overwrote flat artifacts. Each `cloche capture` is its own
process and calls `shot_stem` once, so a process-local counter alone still
collides (every process starts at 0). Stem is now
`cloche-shot-<UTC>Z-<pid>-<n>`: pid covers hotkey/scripted cross-process
same-second captures; the counter covers repeated in-process calls and keeps
the uniqueness regression test deterministic. Millis alone was rejected
because sub-ms loops can still collide.

## Nested flat capture discovery (2026-07-25)

`find_captures` only inspected direct root entries and treated matching
directories as legacy (`metadata.json` only), so flat `<stem>.json` files
inside a per-shot or custom out-dir were invisible to gallery/latest/preview.
Now: matching `cloche-shot*` / `appshot*` dirs collect legacy + flat sidecars;
other immediate subdirs are scanned one level for flat sidecars only (so
`/tmp/cloche-demo` works without treating every nested `metadata.json` as a
shot). Sidecar paths are canonicalized into a seen-set so overlapping
`--root` values (parent + child) do not double-count. No deep recursion.

## Codex payload flat out-dirs (2026-07-25)

`codex-payload` directory input only joined `metadata.json`, so the default
flat layout (`<stem>.json` in the out-dir) made the README quickstart fail.
Resolution lives in `captures::resolve_metadata_path`: rank legacy
`metadata.json` with flat `cloche-shot*.json` / `appshot*.json` by
`created_at` and take the newest, so a reused pre-migration out-dir does not
shadow a newer flat capture. Picked newest over hard errors on ambiguity so a
re-used demo out-dir keeps working.

## Codex payload card opt-in (#21) (2026-07-25)

`codex-payload` kept attaching `metadata.image` (raw) while Agent Use pointed
at `image.path` without saying so. Default stays raw so existing automation is
unchanged; `--card` selects `presentationImage` and errors clearly when the
capture has no card. Documented both paths in README Agent Use.

## Window match + preview path tests (#25) (2026-07-25)

Extracted pure `parse_wmctrl_output` / `find_window_among` / `window_matches`
so case-insensitive title/app matching and the no-match path are unit-tested
without shelling out to `wmctrl`. Preview coverage hits `pick_preview_image`
(card vs raw) and `resolve_preview_path` (legacy dir, flat sidecar, direct
image) with fixture metadata on disk.

## Docs drift sweep (#23) (2026-07-25)

Single PR aligned README Modes/Output Files/Command Reference, ROADMAP
"current vs next", and CHANGELOG compare links with the shipped tree: reels
render is experimental-but-real, flat gallery layout is the default artifact
story, and platform caveats (`wmctrl` hard-fail, Windows clipboard) match the
code. Kept GIF and `reels record` as future so the roadmap still has a next
slice.

## Active-target fallbacks without xdotool (2026-07-25)

`capture --target active` required xdotool to identify a window before the
gnome-screenshot/scrot fallbacks could run, even though those helpers resolve
the focused window themselves (`-w` / `-u`). Planning is now
`next_active_x11_steps`: xdotool+import first when both exist, then
gnome-screenshot, then scrot, with no early return when xdotool is missing.
Doctor's helper list is the single `LINUX_REACHABLE_HELPERS` constant (adds
flameshot/xprop used by region/frame-extents; drops unused spectacle/gdbus).
`x11-active-window` capability matches the same readiness predicate.

## Contract naming: outDir + MCP capture schema (#22) (2026-07-25)

Flat layout made `outputDir` misleading (it is the gallery / `--out-dir` root,
not a per-shot folder). Renamed the Rust field to `out_dir` so the camelCase
wire key is `outDir`, with `#[serde(alias = "outputDir")]` on `AppshotResult`
so old sidecars still deserialize. MCP `capture` now advertises `format`
(enum `json` only), `required: []`, and an `outDir` description that matches
the flat layout; the wrapper still forces `--format json` and rejects other
values. README Command Reference lists `schema --for reel-render` beside
polish.
## Persisted backdrop preferences (2026-07-25)

Issue #27 Phase 1: a config the CLI and MCP paths read so backdrop choice stops
being a per-invocation flag. Phase 2 (`cloche studio`) is deliberately not here;
the config is the durable thing a UI would write to, so it lands first.

- **JSON, not TOML.** The `[polish]` sketch in the issue implied TOML, but a
  TOML crate is a new dependency for one small file. `serde_json` is already in
  the tree and every other Cloche surface is JSON, so `config.json` it is. Same
  reasoning as the `setup` agent-config work above.
- **Pool selection lives in `polish`, not `space.rs`.** `style_from_seed_in_pool`
  takes palette and scene allow-lists. The scene is picked at the `polish` layer
  and pinned via the existing `style.scene` field rather than teaching
  `Scene::generate` about pools: that function blends kinds with its own rolls
  (a JWST roll can layer onto a galaxy), so filtering inside it would only bias
  the result, not confine it. Pinning confines it exactly.
- **Empty pool means unconstrained, and the scene draw happens last.**
  `style_from_seed(seed)` is now `style_from_seed_in_pool(seed, &[], &[])`, so
  every existing `--style-seed` had to keep rendering identically. Drawing the
  scene after every other field keeps the rng sequence untouched when no scene
  pool is set; `empty_pools_reproduce_the_unconstrained_style` compares composed
  pixels, not just field values, to hold that.
- **Config names are validated by the caller, not by `polish`.** Clap
  pre-validates flags, but a hand-edited config can name anything.
  `config::resolve_style` filters unknown names into `warnings` and `polish`
  treats its allow-lists as advisory, falling back to the built-in space pool
  rather than erroring. A typo in a preferences file should not cost a
  screenshot.
- **`run_polish` takes a config path.** Resolving `config::path()` inside it
  would make every polish test depend on the developer's own preferences file.
  The path is threaded from `polish()` so tests point at a temp file or a
  nonexistent one.
- **Reels are untouched.** `resolve_reel_style` has its own seed/palette pairing
  for brand continuity with a still card, and the issue scopes the preferences
  to `capture`/`polish`. Wiring reels to the config would silently change
  existing reel renders.

## cloche studio (2026-07-25)

Issue #27 Phase 2. A local page over the same config `capture` and `polish`
read, so backdrop choice can be made by eye instead of by name.

- **A card is 4% backdrop, so the picker needed a new render path.** Measured:
  a 960x640 input renders to 1044x724, a 42px sky border. Padding scales with
  input size (`REFERENCE_SIZE`), so that fraction holds at every size. Whole
  cards are therefore indistinguishable from each other as swatches, and space
  scene features end up behind the card. `polish::render_backdrop` exposes the
  existing private `backdrop()` painter at an arbitrary size with no card on
  top. It is the same painting `compose_card` composites onto, so a swatch and
  the real thing cannot drift.
- **Hand-rolled HTTP on `std::net`, no dependency.** It serves one page and
  four endpoints to one client at a time. `serve()` reads the request line,
  walks headers for `Content-Length`, and reads exactly that many body bytes.
  Header and body sizes are capped so one client cannot hold the accept loop.
- **Swatch dimensions are clamped to 8..=2048.** They arrive on a query string
  and a space scene is painted per pixel, so an unclamped `w=999999` is a free
  denial of service against a local port.
- **The POST endpoint re-validates every palette and scene name.** The page
  never sends a bad one, but anything that can reach the port can post, and the
  file it writes is read on every subsequent capture. Rejecting at the boundary
  keeps a bad name out of the config rather than relying on the reader's
  warnings.
- **Loopback with no auth is the deliberate shape.** The page rewrites your
  styling config; the bind address is the security boundary, which is why
  `--host` carries a warning rather than a convenience default.
- **The hero preview uses the newest capture on disk.** That is the honest
  preview (it shows what your shots will actually look like) but it means
  opening the studio displays whatever you last screenshotted. Documented in the
  README rather than papered over.
- **`include_str!` for the page**, with `/src/*.html` added to the `Cargo.toml`
  include list. Without that line `cargo publish` drops the file and the binary
  fails to build from the published crate.

## Pattern backdrops and an append-safe palette table (2026-07-25)

Three things that had to happen together: more palettes, a third backdrop
family, and a selection function that lets the table grow.

- **Selection scores names, it does not index positions.** The old pick was
  `pool[rng.random_range(0..pool.len())]`, which makes the pool length the
  modulus: adding one space palette changes what *every* existing seed renders,
  and because `random_range` uses rejection sampling the draws after it shift
  too, so padding and shadow move as well. Rendezvous hashing (score every
  candidate with FNV-1a over seed+name, take the max) means a newcomer only
  takes the seeds it wins. Measured in
  `growing_the_table_leaves_most_seeds_alone`: adding a 13th name leaves >85% of
  seeds untouched. Switching to it was a one-time break, taken deliberately in
  one release rather than once per palette forever.
- **FNV-1a is hand-rolled on purpose.** `DefaultHasher` is documented as not
  stable across Rust releases, so using it would mean backdrops changing when
  the toolchain updates.
- **Nothing in the suite caught the old fragility.**
  `empty_pools_reproduce_the_unconstrained_style` compares pooled against
  unpooled, and both move together when the table grows. Table growth needed its
  own test.
- **Patterns mirror the space model exactly.** `BackdropKind::Pattern` with
  `MotifKind` as the second axis, the same way space palettes take a
  `SceneKind`. Pattern palette stops are read differently (stop 0 is the ground,
  stop 2 the ink) which is documented on the `pattern()` constructor, since the
  struct is shared across all three families.
- **Houndstooth is a weave, not a check.** The first implementation was a
  checkerboard split on the anti-diagonal, which renders as plain diagonal
  bands, indistinguishable from the `diagonal` motif. Real dogtooth is what a
  2/2 twill produces when warp and weft each carry a four-thread colour repeat.
  Deriving it from the weave grows the teeth.
  `houndstooth_is_not_just_diagonal_bands` pins that, because the shape compiles
  and passes a not-flat check either way.
- **The studio wedged on browser pre-connects.** The accept loop was strictly
  serial and `read_line` had no deadline, so a socket opened without a request
  blocked every later one. With 55 swatches on the page it stalled every load.
  Fixed with a thread per connection plus read and write timeouts; a serial
  loop was never going to be right for a page that asks for dozens of renders at
  once.
- **An empty pool means unconstrained, not empty.** The page rendered a fresh
  config as "0 of 27 in rotation" with every swatch struck through, when the
  picker was actually drawing from all twelve deep-space palettes. The page now
  distinguishes an explicit pool from the default, and the first click on an
  unconstrained pool materialises it so switching one off removes one.

## Terrain backdrops (2026-07-26)

- **User-authorized fresh correction (mesa + badlands).** After the original
  stopping rule fired, the user authorized another pass. Both scenes passed
  visual inspection on the second render of this pass at seed 7 and 440×300.
  Including the original work and the intervening discarded attempt, each
  scene consumed 6 render-and-look iterations.
- **Mesa (iteration 2).** Edge-anchored broad plateaus: left and right lanes
  sit partly off-frame with ~quarter-canvas half-width and taller relief; an
  optional smaller center lane may appear. Flat caps and stepped/tapered
  inward shoulders are preserved. `fresh_profiles_mesa_reaches_both_outer_bands`
  guards padding-band relief at seed 7 / 440×300. The accepted render carries
  stepped plateau shoulders in both outer bands, outside the centered capture.
- **Badlands (iteration 2).** Four or five broad overlapping triangular ridges,
  including off-frame edge anchors, plus a low relief floor so the silhouette
  never returns to open ground between peaks. Slope lighting is softened
  (wider sample, squared face term, lower mix) to avoid bright full-height
  seam highlights. Horizontal strata and localized diagonal washes are kept.
  `fresh_profiles_badlands_stays_continuous` guards ridge-body continuity at
  seed 7 / 440×300. The accepted render reads as one layered ridge chain
  without the earlier fence-like gaps or vertical drips.

## Alpine terrain cut (2026-07-26)

- Visual QA failed after three iterations (seeds 1/7/42/99, palettes
  dunes/mesa/badlands/glacier, 440×300). Export receipts:
  `20260726-214654-work-verify-3489fc` (iter 1),
  `20260726-215339-work-verify-79cf17` (iter 2),
  `20260726-221354-work-verify-d2ffbe` (iter 3).
- **Iteration 1:** flat horizontal bands in the outer padding strip plus snow
  speckles that read as noise rather than ridge structure.
- **Iteration 2:** repeated sawtooth silhouette with window-like snow patches
  that did not cohere into readable mountain faces.
- **Iteration 3:** rolling bands with a continuous snow rim; still insufficiently
  distinct from glacier and mesa in finished card strips at the same seed/palette.
- Decision: `TerrainKind::Alpine` removed; shipping change retains dunes, mesa,
  badlands, and glacier.

## Hoodoos terrain cut (2026-07-26)

- Visual QA failed after three iterations (seeds 1/7/42/99, palettes
  dunes/mesa/badlands/glacier, 440×300). Export receipts:
  `20260726-221945-work-verify-b63dec` (iter 1),
  `20260726-222329-work-verify-015ad1` (iter 2),
  `20260726-222618-work-verify-c96372` (iter 3).
- **Iteration 1:** tiny T-shaped posts plus striped waterline bedrock in the
  outer padding strip.
- **Iteration 2:** squat mesa-like forms with pale frosting caps that did not
  read as hoodoo spires.
- **Iteration 3:** tall repeated pillars/fence reading with caps too small
  around finished cards.
- Decision: `TerrainKind::Hoodoos` removed; shipping change retains dunes, mesa,
  badlands, and glacier. Both alpine and hoodoos spike scenes were cut; no
  README terrain-kind list change.

## Slot canyon terrain cut (2026-07-26)

- Visual QA matrix: seeds 1, 7, 42, and 99 across palettes `dunes`, `mesa`, `badlands`, `glacier` at 440×300.
- **Iteration 1** (Brigade run `20260726-232114-bad3b350`): full backdrops read as soft edge hills. `contact-backdrops-mask4pct.png` is mostly a smooth gradient with no legible vertical wall face or cross-bedding.
- **Iteration 2** (Brigade run `20260726-232411-54a7f5ed`): still reads as rounded hills. The 4% mask lacks visible strata.
- **Iteration 3** (work-verify `20260726-234207-work-verify-ddb2bc`): mesa-like slabs and full-width striped ramps. The masked card lost the canyon silhouette.
- Decision: `TerrainKind::SlotCanyon` removed before the branch was squashed. Retained kinds: `dunes`, `mesa`, `badlands`, `glacier`.

## Cave mouth terrain cut (2026-07-26)

- Visual QA matrix: seeds 1, 7, 42, and 99 across palettes `dunes`, `mesa`, `badlands`, `glacier` at 440×300.
- **Iteration 1** (work-verify `20260726-233103-work-verify-d460f7`): full backdrops show thin evenly spaced vertical strokes like a teeth fence. The 4% mask lacks a legible enclosing ceiling/side frame.
- **Iteration 2** (Brigade run `20260726-233210-87e24148`): full backdrops show separate rectangular hanging blocks. The 4% mask becomes a smooth dark frame without rock/rib texture.
- **Iteration 3** (work-verify `20260726-234054-work-verify-c08c54`): full sheet still read as a row of stalactite teeth. The 4% masked card reduced to a rectangular textured border with none of the 3–4 forms visible.
- Decision: `TerrainKind::CaveMouth` removed before the branch was squashed. Retained kinds: `dunes`, `mesa`, `badlands`, `glacier`.

## Studio idle rotation CPU burn (#39, 2026-08-09)

- Root cause: `setInterval` called `paintHero()` every 3.2s, which reassigned
  `img.src` to `/api/backdrop` or `/api/card` and forced uncached procedural
  PNG renders for as long as any tab stayed open.
- Fix: idle tick (`idleTick`) only advances caption text via `rollCaption`;
  `paintHero()` runs on user-driven `render()` only. CSS pulse + caption/seed
  readout still move. Timer gated by `prefers-reduced-motion` and skipped while
  `document.hidden`.
- Tradeoff: in random mode the hero image no longer cycles palettes/seeds while
  idle. Captions do. That is intentional; visual cycling required expensive
  server renders.
- No server-side render cache added: after the client fix, idle tabs do not hit
  the render endpoints, so caching would be speculative.

## X11 clipboard ownership

- xclip 0.13 uses INCR for large images. An abandoned transfer leaves xclip
  waiting on one requestor and prevents it from answering any clipboard request,
  including TARGETS. Its background process also inherits stdout and holds
  capture JSON command substitution open until it exits.
- The Linux-only arboard dependency uses `default-features = false` and
  `image-data`, without `wayland-data-control`. Its X11 backend writes the whole
  property in one write and keeps no per-requestor INCR state. The existing
  image crate decodes the PNG into RGBA for arboard. arboard re-encodes the pixels
  as PNG and drops the input PNG's metadata. The child holds both RGBA pixels
  and the encoded PNG in memory while it owns the clipboard.
- After decoding, the child rejects input PNG files larger than 15 MiB before
  taking ownership. This disk-size guard leaves room below X BIG-REQUESTS'
  roughly 16 MiB cap. It is approximate because arboard's re-encoded PNG can
  differ in size. RGBA dimensions do not measure the transmitted property.
- A hidden `clipboard-serve` child first calls `set().image(data.clone())` to
  acquire CLIPBOARD without blocking. It writes and flushes a single ready byte
  to a private anonymous stdout pipe, closes fd 1, then calls the blocking
  `set().wait().image(data)` until another application takes ownership. Dropping
  a Rust `Stdout` handle alone would leave fd 1 open, so a `File` owns and closes
  it instead. The child uses discovered desktop environment variables, a
  separate process group, and null stdin/stderr. It never inherits the capture
  caller's stdout pipe.
- The parent closes its copy of the pipe's write end after spawning and waits
  at most 3 seconds for readiness. An `error: ...` line, EOF, a read failure, or
  a timeout becomes a capture warning. A failed readiness check kills and reaps
  the child so it cannot acquire the clipboard after the parent returns.
- Before opening the image or X connection, the child enumerates inherited
  descriptors above 2 in `/proc/self/fd`. It collects them before closing any,
  skips the directory iterator's now-closed descriptor, and closes the rest.
  This releases wrapper locks such as `exec 9>lock; flock -n 9` while preserving
  the readiness pipe on fd 1.
- After readiness, a watchdog queries text through a second arboard Clipboard
  every 30 seconds. `ContentNotAvailable` is expected for a PNG and is ignored.
  Any other error, including Clipboard creation failure, exits the child because
  arboard's blocking wait may never return after the X server disappears.
- Wayland retains wl-copy with null stdout/stderr. Without wl-copy, a discovered
  DISPLAY selects the X11 server. Tests cover selection and hidden-command
  parsing, readiness messages and reading a ready byte without EOF, and the
  encoded-size guard without opening a display or changing the clipboard.

## Studio client-disconnect write noise (#40, 2026-08-09)

- Symptom: hard-reload / tab close while `/api/backdrop` or `/api/card` PNG
  bodies were still writing produced bursts of
  `studio: write response: Broken pipe (os error 32)` on stderr/journal.
- Fix: `write_response_error` maps `ErrorKind::BrokenPipe` and
  `ConnectionReset` to `Ok(())` so the accept loop stays quiet. Other write
  failures still become `Err("write response: …")` and print as before.
- Exit code and server-loop shape are unchanged: the worker thread still ends
  and the accept loop keeps listening either way.
- Out of scope (companion/follow-ups): cancel-on-disconnect, response caching,
  request cancellation. #39 already stopped idle re-renders that amplified the
  spam.

## Remove Reels (2026-11-27)

- Decision: the maintainer removed the Reels feature entirely (`cloche reels
  render`, the Remotion and HyperFrames engines, `src/design.rs`,
  `ReelRenderResult`, the `remotion/` project and its CI job). Cloche is a
  screenshot tool; Shots, polish, gallery, studio, MCP, config, setup and the
  `appshots` alias stay.
- Reason: scope focus. The Node/Remotion toolchain caused recurring `npm audit`
  failures that turned CI red with no code change, and neither engine handled
  desktop recording (they only re-rendered an existing MP4), so the feature
  never reached its planned `record` capture path.
- Consequences: no crate dependency became unused (`rand`, `image`, `serde_json`
  all have non-reel callers), so `Cargo.lock` is unchanged. `polish::random_style`
  existed only for the reel brand and was removed with it. The
  `schema --for reel-render` target no longer exists; this is a breaking change
  for any script that used it.

## Windows clipboard via in-process arboard (2026-11-27)

- Decision: on Windows `copy_png` decodes the PNG with `image` and calls
  `arboard::Clipboard::set_image` directly in the CLI process. No
  `clipboard-serve` child.
- Reason: the Linux detached server exists because X11 selections die with
  their owner. The Windows clipboard stores the data in the OS (arboard uses
  `CF_DIBV5`/`PNG` formats via clipboard-win), so it survives process exit and
  the readiness-pipe machinery has nothing to do.
- Dependency: no new crate. The arboard section now targets
  `cfg(any(linux, windows))` with the same `default-features = false,
  features = ["image-data"]`; `clipboard-win` and `windows-sys` were already in
  `Cargo.lock` through arboard's target-specific deps, so the lock file is
  unchanged.
- The PNG-to-RGBA step is a pure `png_to_rgba` function so tests never open a
  real clipboard. The Linux `serve_png` keeps its own inline decode on purpose
  (Linux behavior unchanged). Failures are returned as strings and become
  warnings, per the capture contract.
- Not verified on a real Windows desktop; CI (windows-latest) compiles and runs
  the unit tests only.

## MCP image content block and size cap (2026-11-27)

- Decision: `capture`, `polish`, and `latest` tool results carry a second content
  block, `{"type":"image","data":<base64>,"mimeType":...}`, after the unchanged
  JSON `text` block. The server still shells out to `current_exe`; it reads the
  file named in the CLI JSON (`presentationImage.path`, `card.path`, or the raw
  `image.path`/`input.path`) only after the subprocess returns.
- Size cap: `MAX_INLINE_IMAGE_BYTES` is 2 MiB of file bytes (about 2.8 MB once
  base64 encoded, on a single stdio line). Chosen as a judgment call, not a
  measured client limit: MCP clients commonly truncate or reject very large tool
  results, and an image that overflows the model's context is worse than a path.
  Over the cap the server adds a text note and leaves the image out. If real
  cards turn out to exceed 2 MiB often, raise the constant or add downscaling
  (that would mean a new code path in the server, so decide it deliberately).
- Failure policy: a missing file, an unreadable file, or unparseable CLI JSON
  never turns a successful capture into an error. Missing and oversized files
  produce a note; unparseable JSON produces no extra block.
- `imageVariant` is cheap because the JSON already has both paths. The preferred
  variant falls back to the other, so `presentation: raw` captures still return
  an image. `includeImage` and `imageVariant` are MCP-only and are not forwarded
  to the CLI. The MIME type comes from the file's magic bytes (PNG, JPEG,
  WebP), falling back to the JSON's `mime` field. The CLI's `ImageInfo.mime` is
  always `image/png`, even for a JPEG or WebP `polish` input, so the JSON label
  alone would mislabel `imageVariant: raw` results.
- The base64 encoder moved from `html.rs` to `util.rs` as `pub(crate)`.

## Smaller card PNGs (2026-11-27)

- Problem: on the maintainer's machine 2,398 polished cards took 1.19 GB against
  223 MB of raw captures (median card 294 KB vs 43 KB raw). The procedural
  backdrops carry per-pixel grain that PNG compresses poorly, and
  `RgbaImage::save` encodes with `CompressionType::Fast` (fdeflate ultra-fast)
  and always writes RGBA.
- Change (lossless, shipped): `polish::encode_card_png` writes zlib level 6
  (`CompressionType::Default`), `FilterType::Adaptive`, and 8-bit RGB when every
  pixel is opaque (always true for `compose_card` output; a card with any
  transparency keeps RGBA). No new dependency; this is the `image` crate's own
  `PngEncoder`. Only the `polish`/`capture` card file path uses it. The studio's
  in-memory previews still use the default encoder (interactive, not stored).
- Measured on 99 real captures (every 23rd sorted raw, `--style-seed` 1001..1099,
  release builds of origin/master vs this change, same seeds):

  | | before | after |
  |---|---|---|
  | total bytes | 47,171,902 | 34,186,325 (-27.5%) |
  | median card | 261,267 | 189,236 (-27.6%) |
  | p90 card | 1,197,885 | 946,291 (-21.0%) |
  | max card | 2,845,996 | 2,260,982 (-20.5%) |
  | median `polish` wall time | 180 ms | 210 ms |
  | mean / max wall time | 271 / 1179 ms | 324 / 1377 ms |

  Wall time is the whole `cloche polish` process (decode, compose, encode, best
  of two runs). All 99 before/after cards decode to identical pixels (max
  channel difference 0, same dimensions).
- Where the 27.5% comes from (re-encoding the baseline cards in isolation):
  dropping alpha alone is -13.9% at fast compression; compression level alone
  is -20.6% on RGBA; both together -27.5%.
- Settings rejected: `Best`/level 9 is 1.2% smaller than level 6 at about 3x the
  encode time (median 63 ms, max 600 ms). Level 3 is 25.2% smaller with a 7 ms
  median encode (71 ms max), the right pick if the interactive hotkey path ever
  feels slow. A fixed `Sub` or `Paeth` filter beat `Adaptive` on some cards and
  lost on others, so `Adaptive` stays.
- Trade-off: the encode is roughly 20 ms slower at the median on a 180 ms
  polish. Cards are written once and read many times, so we took the storage.
- Not shipped, measured only: the remaining bulk is the grain the backdrops add
  (`GRAIN_STRENGTH` 2.4 in `polish.rs`, `sky.rs`, `terrain.rs`, `space.rs`,
  `pattern.rs`). On the same 99 seeds with the lossless encoder, strength 1.2
  gives 30.6 MB (-10.6% more) and strength 0 gives 22.3 MB (-34.8% more, but the
  gradients can band, which is what the grain exists to hide). This changes how
  cards look, so it is left as a decision for the maintainer rather than
  enabled. The screenshot region is never touched by it.

## Split cli.rs into per-command modules (2026-11-27)

`src/cli.rs` had grown to about 1,550 lines: the clap definitions, every command
handler, `image_info` and other helpers, config mutation, and roughly 600 lines
of tests. It is now split with no behavior change:

- `src/cli.rs` keeps only the clap types (`Cli`, `Command`, every `*Args`
  struct and value enum, the palette/scene/motif/sky/terrain value parsers) and
  `dispatch`, which `lib::run` calls after parsing. The `ClipboardServe` parse
  and hidden-from-help tests stay there because they test `Cli` itself.
- `src/commands.rs` plus `src/commands/{capture,polish,doctor,gallery,preview,schema,config}.rs`
  hold one command family each, with their unit tests. `doctor.rs` also hosts
  `list-windows` and `gallery.rs` also hosts `latest`, since each pair is a few
  lines and shares output plumbing. Same file style as `setup.rs` + `setup/`.
- Helpers used by more than one family (`VERSION`, `print_json`, `image_info`,
  `open_path`, and the test-only `temp_dir` and `write_test_image`) live in
  `commands.rs` as private items; the family modules reach them through
  `super::`. Handlers are `pub(crate)` and re-exported from `commands.rs` under
  their original names, so the family modules, not the dispatcher, own the
  command names.
- `run_config` is `pub(super)` and `config_set` and `empty_set_args` are
  test-only helpers in `commands/config.rs`, because the polish tests that pin a
  palette through the persisted config need them.
- Function bodies were moved verbatim. The card-writing call
  (`polish::render_codex_card`) is untouched in `commands/capture.rs` and
  `commands/polish.rs`, and `polish.rs` itself was not edited, so concurrent
  work on the card pipeline rebases onto a single-file move instead of a rewrite.
- Checked by diffing `cloche --help`, every `cloche <cmd> --help`, and
  `cloche schema --for capture|polish|config` (pretty and compact) before and
  after: byte-identical. The test list is unchanged at 259 tests (24 of them
  moved out of `cli::tests`).

## Skip text extraction for region captures (2026-11-27)

- Evidence: on the maintainer's machine, 2,399 `capture --target region` grabs
  (Flameshot) over five months produced extracted text 0 times, and 2,278 of
  them carry the warning "No accessible focused text was exposed by AT-SPI."
  Both extractors read the focused element of the focused window. A region
  selection has no window of its own, so any text they found would belong to
  whichever window had focus, not to the selected area (AT-SPI walks every
  desktop for a focused element). In practice the attempt found nothing and only
  added a warning and up to the 3 second `timeout` wrapper.
- Decision: `text::should_extract_text(target)` returns false for `Region` only,
  and `postprocess_capture` skips the extractor for it. The `text` object is the
  same `TextInfo::default()` that a failed extraction returns (`available: false`,
  `path: null`, `bytes: 0`, `source: null`), so consumers see no shape change.
  No warning is added for the skip: it is the expected outcome, not a problem.
  Clipboard publishing is unchanged and still runs first.
- Windows: no change needed. `capture/windows.rs` rejects `--target region`
  with an error before any capture, so the UI Automation extractor never sees a
  region shot. If Windows region capture is added later, it falls under the same
  function and is skipped too, since UI Automation reads the foreground window.
- Not changed: `screen` still attempts extraction even though it has no single
  target window. The evidence covers region only, and the foreground window at
  capture time can still expose text.

## Halve the backdrop grain (2026-11-27)

The maintainer took up the decision left open in "Smaller card PNGs": backdrop
grain goes from 2.4 to 1.2, not to 0. The grain is what PNG compresses worst and
it exists only to hide gradient banding, so 1.2 keeps the dither and drops about
a tenth of the file size.

- Change: one shared `pub(crate) const GRAIN_STRENGTH: f32 = 1.2` in
  `polish.rs`. `space.rs`, `sky.rs`, `pattern.rs` and `terrain.rs` each held
  their own private `2.4` copy (all five were equal, with comments saying they
  match each other); they now `use crate::polish::GRAIN_STRENGTH`, so a future
  change is one edit instead of five. The `grain_noise`/`hash_noise` helpers stay
  private per module as before. `--style-seed` reproducibility holds, but a seed
  now renders slightly different pixels than before this change (same
  palette, scene and layout, only the grain amplitude differs).
- Tests: no test pinned pixel values or hashes, so none needed new expectations
  (261 tests pass unchanged).
- Size, 50 real captures (every 46th of 2,292 sorted raws, `--style-seed`
  1001..1050, default random palette, lossless encoder from the previous
  section, release builds of origin/master vs this change):

  | | before (2.4) | after (1.2) | delta |
  |---|---|---|---|
  | total bytes | 12,818,693 | 11,423,031 | -10.9% |
  | median card | 149,295 | 131,937 | -11.6% |
  | p90 card | 545,361 | 495,992 | -9.1% |
  | max card | 1,061,328 | 926,586 | -12.7% |

  Same dimensions on all 50 pairs; the largest per-channel difference between
  before and after is 2 levels (about 27% of pixels change at all), which is the
  grain amplitude and nothing else. This matches the earlier 99-capture
  estimate of -10.6%.
- Banding check: a 2400x1500 flat input polished with `--style-seed 4242` on
  nine smooth palettes (five gradient: `violet-haze`, `ember-glow`, `ink-wash`,
  `sea-glass`, `peach-dusk`; four sky: `blue-hour`, `golden-hour`, `cirrus-blue`,
  `alpenglow`). Measured on backdrop-only strips (the top and left margins),
  skipping any line or box that touches 0 or 255 so a clamped channel cannot
  fake a long run. Mean over the nine palettes:

  | grain | longest identical run per line, p90 / mean (px) | 9x9 box means within 0.1 of an integer |
  |---|---|---|
  | 0 (reference) | 572 / 263 | 50.2% |
  | 1.2 (this change) | 58 / 31 | 20.5% |
  | 2.4 (before) | 12 / 7.7 | 22.7% |

  A fully dithered field puts about 20% of box means near an integer; a banded
  one puts far more there. 1.2 sits at the dithered value (20.5%) while grain 0
  does not (50.2%). Runs of identical values are longer at 1.2 than at 2.4,
  which is expected with less noise, but they stay tens of pixels long against
  hundreds with no grain. The worst palette is `cirrus-blue` (mean run 89 px,
  p90 132, box-mean metric 21.0%, i.e. still dithered). A 12x contrast stretch
  of its top margin shows contour edges at grain 0 and none at 1.2.
- Not done: gradients that are shallower than anything in the current palettes
  could still band at 1.2. If one is added, check it with the box-mean metric
  before assuming 1.2 holds.

## Windows clipboard images excluded from History and cloud sync (2026-11-27)

- Decision: on Windows, `copy_png` no longer uses arboard. It opens the
  clipboard once with `clipboard-win`, empties it, writes the two exclusion
  markers (`CanIncludeInClipboardHistory`, `CanUploadToCloudClipboard`, each a
  DWORD of 0 registered by name), then the registered `PNG` format, then
  `CF_DIBV5`, and closes. Markers come first (Daybreak Blue review on #60): if
  the process dies mid-session, any image data Windows already holds is
  covered. Paste ignores these formats, so preference order is unchanged. Always on, no flag. arboard stays the Linux
  path and its Cargo target section is now `cfg(target_os = "linux")`.
- Why arboard could not stay: `arboard::Set::image` (3.6.1,
  `src/platform/windows.rs`) empties the clipboard, writes `PNG` and `CF_DIBV5`,
  and returns, closing the clipboard. It never calls `add_clipboard_exclusions`,
  which only the text, HTML and file-list paths use, and its `exclude_from_*`
  setters are therefore no-ops for images. Setting the markers after it returns
  would need a second open, which breaks the same-session rule below.
- Same-session rule (Microsoft docs): the formats must be placed on the
  clipboard alongside the content they describe, while it is still open. See
  <https://learn.microsoft.com/en-us/windows/win32/dataxchg/clipboard-formats#cloud-clipboard-and-clipboard-history-formats>
  and <https://learn.microsoft.com/en-us/windows/win32/api/winuser/nf-winuser-setclipboarddata>
  (an `OpenClipboard(NULL)` plus `EmptyClipboard` leaves a NULL owner, so a later
  separate session cannot rely on `SetClipboardData`). The sequence here mirrors
  arboard's own text path, which opens with a NULL owner and sets the markers
  after the data in one session. `ExcludeClipboardContentFromMonitorProcessing`
  is deliberately not set: it hides the content from every clipboard manager,
  not just History and cloud sync.
- Fail closed: if any write after the initial empty fails (the `PNG` format,
  `CF_DIBV5`, or either marker), the clipboard is emptied again and the copy
  returns an error, which the capture contract turns into a
  warning. An image with unknown History exposure is not left behind.
- Byte layout is built in pure functions so tests never open a clipboard:
  `rgba_to_dibv5` writes a 124-byte `BITMAPV5HEADER` (`BI_BITFIELDS`, sRGB,
  bottom-up rows, BGRA pixels, as arboard did), the card's own PNG bytes are reused
  for the `PNG` format (`encode_png` only runs for non-PNG input), and the exclusion names and DWORD payload are constants checked
  by tests.
- Dependency accepted (maintainer decision): `clipboard-win` becomes a direct
  Windows-only dependency, `default-features = false`, no features. It was
  already in `Cargo.lock` at 5.4.1 through arboard, so the lock file gains only
  the direct edge. No `windows-sys` direct dependency: the DIB header is
  assembled as bytes. The alternative of hand-rolling the Win32 clipboard calls
  would mean unsafe FFI and `windows-sys` for no gain.
- Not verified on a real Windows desktop: that Win+V omits the image and that
  the card still pastes into Paint, Word and browsers. CI (windows-latest)
  compiles and runs the unit tests only.

## Sky and terrain on the studio page (2026-11-27)

The server side was already complete: `/api/state` returned `skies` and
`terrains`, `save_body` validated them, and `style_from_query` honored `sky` and
`terrain` on sky and terrain palettes. The page was the only gap, plus the
palette catalog already carried `sky` and `terrain` kinds that no grid used.

- **One table for the four second axes.** `studio.html` now has an `AXES` table
  (palette kind, pool key, pin key, flag names, readout and count ids) instead of
  a fourth and fifth copy of the scene and motif branches. Scene and motif
  behavior is unchanged; the table is what keeps the pinned, pool, clash-note,
  and terminal-command paths in step. The comment there says to add an entry, not
  a layer, if a sixth family appears.
- **Sky and terrain palettes stay out of the default random rotation.** That is
  `polish::style_from_seed_in_pool`'s rule (space only unless named), so the
  page shows them the same way as gradient and pattern: off until switched on,
  with the same dead-note wording.
- **Palette swatches use the seed's own kind.** Pattern swatches pin `plaid` so
  the row compares colour, not weave. Sky and terrain palette swatches do not pin
  a kind: the shared fixed seed already rolls the same kind for every palette, so
  the row compares colour without inventing a pairing between palette and kind.
- **Second-axis sheets focus on the first palette of their kind** (`blue-hour`,
  `dunes`), mirroring how scenes and motifs start on the first space and pattern
  palette.
- **`save_body` split into `parse_prefs` plus the write.** The validation is
  unchanged. The split lets a test round-trip sky and terrain pools through
  `config::save_to` and `load_from` on a temp file without touching the real
  config path or mutating process environment.
- **Existing bug fixed on the way:** `render()` removed `on`, `off`, `pinned`,
  and `dead` but never `auto`, so a swatch kept its "auto" class (dimmed image,
  "·auto" suffix) after the pool stopped being empty. It now clears `auto` too.
- **No JS test harness exists.** The repo has no HTML or JS checks beyond Rust
  tests that assert on the embedded page string, so the new page test does the
  same (grid ids, bulk buttons, flag names). The interaction was also checked by
  hand in headless Chrome: pool toggles, hover focus, pinned mode, clash note,
  and the saved `config.json`.

## Opening files from `preview` and `gallery --open`

- **No shell in the launch path.** Windows used `cmd /C start "" <path>`, which
  re-parses the path with cmd rules (`&`, `|`, `^`) and runs whatever `start`
  resolves. It now runs `explorer.exe <absolute path>`, so the path is one argv
  entry. `explorer.exe` returns a nonzero exit code even on success, so the
  spawn result is the only thing checked.
- **Check before opening, not after.** `checked_open_target` requires an
  existing regular file and an extension from a short allowlist, then makes the
  path absolute so an opener cannot read it as a flag. The allowlist is images
  for `preview` and html for the gallery export. The check runs on every
  platform, so a URL-shaped string is not handed to `xdg-open` either.
- **Extension, not content sniffing.** Sniffing would cost a read for no gain
  here: the opener picks a handler from the extension anyway.
## Studio request checks and bounds

- **Host must be `localhost` or an IP literal, not a token.** A rebinding page
  can only reach the server under a DNS name it controls, so refusing every
  non-IP name defeats it without changing the printed URL. On a loopback bind
  the IP must be loopback too. Under `--allow-remote` any IP literal is
  accepted, so the page is opened by address, not by hostname. A startup token
  would also work but changes how the URL is shared, so it is left out.
- **Origin must match `Host`, and a POST must send one.** Same-origin `fetch`
  POSTs always carry `Origin`, so the page works. A cross-site form or no-cors
  fetch can send `text/plain` but cannot send JSON without a preflight, so both
  the content type and origin are required. The cost: `curl` against
  `/api/config` has to send `Origin` and the JSON type. It is not a documented API.
- **Origin must equal `http://<Host>` in every mode.**
- **503 over queueing.** At 16 handlers the accept loop answers 503 and closes
  instead of waiting, because waiting would let idle sockets wedge the loop
  again (see the idle-socket regression test). A browser opens at most six
  connections per host, so the page stays under the cap.
- **One deadline per request.** `IO_TIMEOUT` resets on every byte, so a client
  sending a byte every few seconds could keep a slot for hours and 16 of them
  would lock studio out. The reader gives each read what remains of a 30 s
  request deadline.
- **Early refusals drain.** A 431 is followed by a short, bounded read of what
  the client is still sending, because closing with unread data resets the
  connection and some stacks drop the response. The 503 for the cap does not
  read (the accept loop must not block), so a client that already sent its
  request may see a reset instead.
- **Head budget is shared.** The request line and headers together get
  `MAX_HEADER_BYTES`, enforced with `take` while reading, so a line with no
  newline cannot grow past it.
- **Oversize renders are scaled, not refused.** `w * h` above 1.5 MP shrinks both
  sides keeping the shape, so a hand-built URL still gets an image.
## Capture discovery scope and sidecar image paths

- **Default roots shrank to the gallery.** Discovery used to add `.` and `/tmp`.
  Both are places another process can write a sidecar, and the newest
  `createdAt` wins, so a planted file could become "the latest capture". Callers
  who want them pass `--root`. The cost is that captures written with a custom
  `--out-dir` are no longer found by a bare `cloche latest`.
- **Vetting lives in `read_metadata_file`**, not in the directory scan, so
  `preview <capture.json>` and `codex-payload` get the same protection as
  discovery. An image path (and the `text.path` that `codex-payload` reads)
  survives only if it is an existing regular, non-symlink file with an expected
  extension whose canonical parent is the sidecar's canonical parent. `..`
  segments fail that comparison.
- **Known limit.** This is a check when the sidecar is read. Someone who can
  write the sidecar's directory can still swap a checked file for a symlink
  before a later reader opens it, so `--root` on a folder other people write to
  stays unsafe. Sniffing image bytes where the MCP `latest` tool attaches them
  is the follow-up that closes that.
- **Dropped, not fatal.** A bad path becomes `None` and a stderr warning (a
  file that is just gone is dropped silently, since old captures get deleted);
  the capture is still listed, so one bad field does not hide the others.
  Extension only, no content sniffing: fixtures and some tools write stub bytes.
- **Not done here:** a sidecar owner (uid) check, and having the MCP `latest`
  tool attach an image only when its bytes sniff as one. Both are separate
  follow-ups.

- **MCP and studio keep the default roots only.** The MCP `latest` and `gallery`
  tools and the studio preview take no `--root`, so a capture taken with a
  custom `outDir` is not found through them. Adding a `root` argument would let
  an agent point discovery anywhere, so it was left out; the capture result
  already returns the paths.
