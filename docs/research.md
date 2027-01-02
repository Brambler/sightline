# Phase 0 research

Everything below was read from source, not memory. Sources, pinned so links don't rot:

- **HLAE (advancedfx)** at commit [`d732556b`](https://github.com/advancedfx/advancedfx/tree/d732556bb62d8e6b594cec23dcb3f5ebe2f43fbe) (2026-11-24). Links below use `H/` for `https://github.com/advancedfx/advancedfx/blob/d732556bb62d8e6b594cec23dcb3f5ebe2f43fbe/`.
- **HLAE wiki** at commit `42641295` (2026-11-28): <https://github.com/advancedfx/advancedfx/wiki>.
- **awpy 3.3.1** ([docs.rs](https://docs.rs/awpy/3.3.1), [repo](https://github.com/pnxenopoulos/awpy)), its decoder **pbdems2 0.4.2** ([docs.rs](https://docs.rs/pbdems2/0.4.2)).
- **source2-demo 0.6.0** ([docs.rs](https://docs.rs/source2-demo/0.6.0)).
- **CS2 panorama layouts** (Phase 3), read locally from `game\csgo\pak01_dir.vpk` with Source2Viewer-CLI on 2026-11-29. Valve files: cited by path and line, never copied into the repo.
- Local measurements from `spikes/demo-spike` on 2026-11-29 (16-core Windows 11 PC, rustc 1.99.0).

Sections marked **Differs from plan** are where the source contradicts the brief, with a proposed fix.

---

## 1. Campath file format

Written by `CamPath::Save` ([H/shared/CamPath.cpp#L399-L478](https://github.com/advancedfx/advancedfx/blob/d732556bb62d8e6b594cec23dcb3f5ebe2f43fbe/shared/CamPath.cpp#L399-L478)), read by `CamPath::Load` (same file, from [#L480](https://github.com/advancedfx/advancedfx/blob/d732556bb62d8e6b594cec23dcb3f5ebe2f43fbe/shared/CamPath.cpp#L480)). XML via RapidXML.

### Structure

- XML declaration: `version="1.0" encoding="utf-8"`.
- Root `<campath>`, attributes written **only when not default** (L409-418):
  - `positionInterp` = `linear` | `cubic` (omitted = `default`, which builds the cubic interpolator: `PositionInterpMethod_set`, L215-238, `default:` branch).
  - `rotationInterp` = `sLinear` | `sCubic` (omitted = default = sCubic).
  - `fovInterp` = `linear` | `cubic` (omitted = default = cubic).
  - `offset` = seconds, only if non-zero.
  - `hold`, a valueless attribute, only if hold is on. Load tests presence only (`nullptr != holdA`).
  - Enum strings come from `DoubleInterp_ToString` / `QuaternionInterp_ToString` (L45-97); parsing is case-insensitive (`_stricmp`).
- `<points>` holds a fixed XML comment, then one `<p>` per keyframe in time order.
- `<p>` attributes in this order: `t x y z fov rx ry rz qw qx qy qz`, plus valueless `selected` if selected.
  - `rx` = roll, `ry` = pitch, `rz` = yaw, degrees.
  - `qw qx qy qz` = rotation quaternion. On load, the quaternion wins if all four are present; otherwise Euler angles are used.
  - Missing on load: `x y z` → 0, `fov` → 90, angles → 0. `t` is required.
- Numbers: `double2xml` uses `_snprintf_s("%f")` (L392-397), so **6 decimals, no exponent**.
- RapidXML's printer is in `deps/release/rapidxml/`, which is not in the clone. Whether a valueless attribute prints as `hold=""` is unconfirmed; Load only checks presence, so emitting `hold=""` is safe either way. Phase 3 test (campath export moved there): round-trip a Sightline file through HLAE's `mirv_campath load` + `save` and diff.

### Example

A 4-key path in the exact Save layout. Values are illustrative; the quaternions were computed from the angles with HLAE's formula (§3) so the file is self-consistent. `t` is tick / 64 (see §5).

```xml
<?xml version="1.0" encoding="utf-8"?>
<campath>
	<points>
		<!--Points are in Quake coordinates, meaning x=forward, y=left, z=up and rotation order is first rx, then ry and lastly rz.
Rotation direction follows the right-hand grip rule.
rx (roll), ry (pitch), rz(yaw) are the Euler angles in degrees.
qw, qx, qy, qz are the quaternion values.
When read it is sufficient that either rx, ry, rz OR qw, qx, qy, qz are present.
If both are present then qw, qx, qy, qz take precedence.-->
		<p t="100.000000" x="-1660.000000" y="400.000000" z="160.000000" fov="90.000000" rx="0.000000" ry="10.000000" rz="45.000000" qw="0.920364" qx="-0.033353" qy="0.080521" qz="0.381227"/>
		<p t="101.000000" x="-1500.000000" y="520.000000" z="170.000000" fov="90.000000" rx="0.000000" ry="8.000000" rz="30.000000" qw="0.963573" qx="-0.018054" qy="0.067380" qz="0.258189"/>
		<p t="102.500000" x="-1320.000000" y="580.000000" z="180.000000" fov="80.000000" rx="0.000000" ry="5.000000" rz="10.000000" qw="0.995247" qx="-0.003802" qy="0.043453" qz="0.087073"/>
		<p t="104.000000" x="-1180.000000" y="560.000000" z="175.000000" fov="75.000000" rx="0.000000" ry="3.000000" rz="-15.000000" qw="0.991105" qx="0.003417" qy="0.025953" qz="-0.130481"/>
	</points>
</campath>
```

With linear position and an offset, the root becomes `<campath positionInterp="linear" offset="12.500000">`.

### Sightline export rules

- Always write all four quaternion components **and** the Euler angles (HLAE prefers the quaternion; humans read the angles).
- Write interpolation attributes explicitly even when default, so the file doesn't depend on HLAE's default.
- Writer: hand-rolled string formatting is enough (fixed layout, `{:.6}`). Reader for import: `quick-xml` (0.42.0 current), small; ask before adding.

---

## 2. Interpolation math (must match HLAE)

Dispatch: `CamPath::*InterpMethod_set` ([H/shared/CamPath.cpp#L215-L290](https://github.com/advancedfx/advancedfx/blob/d732556bb62d8e6b594cec23dcb3f5ebe2f43fbe/shared/CamPath.cpp#L215-L290)). Classes in [H/shared/AfxMath.h#L416-L720](https://github.com/advancedfx/advancedfx/blob/d732556bb62d8e6b594cec23dcb3f5ebe2f43fbe/shared/AfxMath.h#L416-L720), helpers in [H/shared/AfxMath.cpp](https://github.com/advancedfx/advancedfx/blob/d732556bb62d8e6b594cec23dcb3f5ebe2f43fbe/shared/AfxMath.cpp).

Each channel is interpolated independently over the key times: X, Y, Z and FOV as scalars, rotation as a quaternion.

### Linear (position, FOV): `CLinearDoubleInterpolation` (AfxMath.h L416)

For keys `(t_i, v_i)`, `t_i ≤ t ≤ t_{i+1}`: `v = v_i + (v_{i+1} − v_i)·(t − t_i)/(t_{i+1} − t_i)`.

### Cubic (position, FOV): `CCubicDoubleInterpolation` (AfxMath.h L473)

- **Clamped** cubic spline with **zero end slopes**: `spline(T, X, n, false, 0.0, false, 0.0, X2)` then `splint(...)` (AfxMath.h ~L530; `spline` at AfxMath.cpp L159). This is the Numerical Recipes `spline`/`splint` pair with `yp1 = ypn = 0`.
- Second derivatives `y2` come from the tridiagonal solve; evaluation on `[t_k, t_{k+1}]` with `h = t_{k+1} − t_k`, `a = (t_{k+1} − t)/h`, `b = (t − t_k)/h`:
  `y = a·y_k + b·y_{k+1} + ((a³ − a)·y2_k + (b³ − b)·y2_{k+1})·h²/6`.
- `CanEval()` requires **n ≥ 4** (L494); `Eval` throws below that (L506).

### sLinear (rotation): `CSLinearQuaternionInterpolation` (AfxMath.h L570)

Slerp between neighbouring keys' quaternions, also flipped to the short way (L617).

### sCubic (rotation): `CSCubicQuaternionInterpolation` (AfxMath.h L634)

- Before building, each quaternion is negated if its dot product with the previous one is negative, so the path takes the short way (L680-692).
- `qspline_init(n, 2, AFX_MATH_EPS, wi = 0, wf = 0, ...)`, evaluated with `qspline_interp` (AfxMath.cpp L258-380). This is James McEnnan's CC0 **qspline**: a C² quaternion spline built by iterating on angular velocities (max 2 iterations here), with **zero angular velocity at both ends**.
- Also needs **n ≥ 4** (L657, L669).

### How the CS2 hook evaluates it

[H/AfxHookSource2/main.cpp#L675-L705](https://github.com/advancedfx/advancedfx/blob/d732556bb62d8e6b594cec23dcb3f5ebe2f43fbe/AfxHookSource2/main.cpp#L675-L705):

1. Only when `Enabled_get() && CanEval()`, i.e. every channel can evaluate. Because the default methods are cubic, **a path with fewer than 4 keys does nothing** (the help text says so too: "at least 4 keyframes are required", [MirvCampath.cpp L1052](https://github.com/advancedfx/advancedfx/blob/d732556bb62d8e6b594cec23dcb3f5ebe2f43fbe/shared/MirvCampath.cpp#L1052)). Even with all-linear methods, `CanEval` gates on all channels including the "selected" channel.
2. `campathCurTime = curTime − offset`.
3. With `hold`, the time is clamped to `[lowerBound, upperBound]`.
4. **No extrapolation:** outside the key range (without hold) the game camera is left alone.
5. `Eval` → origin `(X, Y, Z)`, angles from `R.ToQREulerAngles().ToQEulerAngles()` written as (pitch, yaw, roll), FOV written raw to `CViewSetup + 0x498`.

### Plan for sightline-core

Port `spline`, `splint`, `qspline_init`, `qspline_interp` and slerp line by line from AfxMath.cpp into `sightline-core::interp` (qspline is CC0; HLAE is MIT, keep the notices). Tests:

- Linear: exact at keys, midpoint checks.
- Cubic: exact at keys, zero derivative at ends, matches hand-computed Numerical Recipes values.
- Quaternion: short-way flip, unit length, endpoints, zero end angular velocity.
- Golden values: **done 2026-11-29 (owner approved).** [`tools/hlae-golden`](../tools/hlae-golden/README.md) compiles HLAE's own `AfxMath.cpp` at the pinned commit with MSVC 19.44 and writes [`fixtures/hlae/interp_golden.json`](../fixtures/hlae/interp_golden.json) (about 40 KB, synthetic paths only). It covers six paths: all mode combinations, 4 to 8 keys, a yaw wrap through ±180, a 1/64 s gap, large rotation steps, and tick/64 key times. Each has position, quaternion, game-facing Euler angles and FOV at 17+ sample times, plus 12 Euler round-trips. Phase 1 tests compare `sightline-core::interp` against it. Sanity checks on the output: cubic passes through every key exactly, all quaternions are unit length within 2.2e-16, and a clean rebuild gives byte-identical JSON.

**Differs from plan:**

- "Smooth/cubic" in HLAE is a *clamped* spline with zero end velocity, so the camera eases in and out at the first and last key. The preview must do the same, not a Catmull-Rom or natural spline.
- Cubic needs **≥ 4 keys**. Fix: the inspector shows "needs 4+ keys for HLAE" and preview refuses (or falls back visibly) below 4, so preview never shows motion HLAE won't play.
- Outside the key range the path does nothing unless `hold`. Fix: expose `hold` per path; preview mirrors both behaviours.

---

## 3. Coordinates and angles

### Source / CS2 world

- Right-handed, Z up, units are Hammer units (inches). Campath points use the same world coordinates.
- Camera-local frame ("Quake coordinates", the Save comment): **x = forward, y = left, z = up**.
- Angles: pitch about Y, yaw about Z, roll about X, right-hand rule. So **positive pitch looks down** (rotating +X about +Y by +θ gives `(cos θ, 0, −sin θ)`) and **positive yaw turns left** (counter-clockwise seen from above).
- Euler → quaternion ([H/shared/AfxMath.cpp#L1223-L1238](https://github.com/advancedfx/advancedfx/blob/d732556bb62d8e6b594cec23dcb3f5ebe2f43fbe/shared/AfxMath.cpp#L1223-L1238)): `q = qYaw(Z) · qPitch(Y) · qRoll(X)`, each `(cos(θ/2), sin(θ/2)·axis)`. For roll 0 this is `w = cy·cp, x = −sy·sp, y = cy·sp, z = sy·cp` (half-angle cos/sin), which produced the example in §1.
- Quaternion → Euler (`ToQREulerAngles().ToQEulerAngles()`, what HLAE hands the game) isn't a plain inverse. The golden fixture (§2) shows two cases:
  - At pitch ±90 (gimbal lock), yaw comes back as 0 and the yaw goes into roll: `(−90, 45, 0) → (−90, 0, 45)`. The orientation is the same, the numbers differ.
  - Yaw is wrapped: `(10, 370, 0) → (10, 10, 0)`.
  So Sightline's tests compare orientations (quaternion up to sign, or basis vectors), not raw Euler, wherever a path can reach ±90 pitch. The Rust port must still reproduce HLAE's Euler output exactly, because that's what the game camera receives.

### Player data from the demo

- **Origin:** CS2 sends a cell plus an in-cell offset per axis: `world = cell · 512 − 16384 + offset` (pbdems2 `CELL_BITS = 9`, `WORLD_HALF = 16384`). Field names (from a `--dump-fields` run): `CBodyComponent.m_skeletonInstance.m_vecOrigin.m_cell{X,Y,Z}` (uint16) and `.m_vec{X,Y,Z}` (CNetworkedQuantizedFloat). The spike's unit test pins `(36, 174.46094) → 2222.461`.
- This is the pawn's **feet** origin. Eye position = origin + `m_vecViewOffset` (Z only; about 62 for a standing player in the dump, lower crouched). Needed for player POV cameras.
- **Eye angles:** `m_angEyeAngles` (pitch, yaw, roll), degrees.

### CS2 angle encoding bug in source2-demo

CS2 encodes `m_angEyeAngles` with `qangle_precise`: per-component presence bits, then each present component as `(angle + 180)` in 20 bits. pbdems2 subtracts 180 from present components only (`field_decoder.rs` L312-324, `PreciseQAngleMode::Centered`; awpy `demo/adapter.rs` L35). source2-demo 0.6.0 returns the raw `[0, 360)` value and drops the presence bits, so a raw 0 is ambiguous (absent = 0°, or present = −180°). Measured: 4.4% of rows on one demo disagree with awpy, all with an exact raw 0. See §7.

### Renderer (Bevy): the map glTF defines world space

Phase 1 read Source2Viewer's glTF exporter (ValveResourceFormat 21.2, commit [`b995fe6e`](https://github.com/ValveResourceFormat/ValveResourceFormat/blob/b995fe6e71df4738b40a9b4e908f98195601400e/ValveResourceFormat/IO/Gltf/GltfModelExporter.Conversion.cs)). It bakes one transform into every exported vertex:

```text
SourceToGltfScale    = 0.0254                              // inches -> metres
SourceToGltfRotation = Quaternion(-0.5, -0.5, -0.5, 0.5)   // (x, y, z, w)
TransformSourceToGltf = Scale(0.0254) * Rotation
```

That rotation is a cyclic axis permutation: **`world = (y_src, z_src, x_src) · 0.0254`**. glTF and Bevy are both right-handed and Y up, and bevy_gltf 0.20 converts nothing by default (`GltfLoaderSettings::convert_coordinates` defaults to off), so Bevy world space is exactly the exported map's space: metres, +X = Source left, +Y = up, +Z = Source forward. The map loads with no transform.

This replaces the Phase 0 proposal (`bevy = (x, z, −y)` in inches), which would have needed a correction transform on every map.

- **Rotations:** a Source quaternion `(w, x, y, z)` becomes `(w, y, z, x)`.
- **Cameras:** a Source camera looks along local +x; a Bevy camera looks along local −Z. So `camera_world = permute(q) · (w 0, x 0, y 1, z 0)`, a half turn about local Y.
- **Directions** (view arrows) use the permutation without the scale.
- **FOV:** `source_fov_to_vertical` assumes the 4:3 Hor+ rule that HLAE's `ScaleFovInverse` implies. This is provisional (§9.3).

All of this is in `sightline-core::coords`; no other module converts coordinates. Tests there pin:

- the permutation and scale;
- yaw 0 → world +Z, yaw 90 → world +X, pitch +30 → looks down;
- a round trip for random angles;
- agreement with HLAE's Euler → quaternion.

### Exporting a map with Source2Viewer-CLI (checked 2026-11-29)

- **Tool:** Source2Viewer-CLI 21.2 from the [ValveResourceFormat releases](https://github.com/ValveResourceFormat/ValveResourceFormat/releases) (tag commit `6203e8aed537caa6cc3c9326eaf58d0163d45aac`, published 2026-11-26), asset `cli-windows-x64.zip`, 67,735,296 bytes, SHA-256 `baf2c34a5d6a7b8424a9f67444823871bdf585f3a3be8d1bd1c2e92974da41ba` (matches GitHub's digest). `Source2Viewer-CLI.exe` has a valid Authenticode signature (signer: SignPath Foundation). It is kept outside the repo, under `%LOCALAPPDATA%\Sightline\tools\`.
- **Command:** from the official guide, [Exporting maps → Batch Map Export](https://s2v.app/ValveResourceFormat/guides/exporting-maps.html); options in [Command line](https://s2v.app/ValveResourceFormat/guides/command-line.html):

  ```text
  Source2Viewer-CLI.exe -i "steam:730/game/csgo/maps/<map>.vpk" -f "maps/<map>.vmap_c" -o "<out>/<map>.glb" --gltf_export_format glb
  ```

  Sightline uses this **geometry-only** form. `--gltf_export_materials` adds materials; `--gltf_textures_adapt` implies it and also writes textures. The guide says baked lighting, point and spot lights, the sky and the 3D skybox are not exported, and that `_vanity` VPKs hold only the menu scene. A `<map>_physics` file with brush entities (bombsites, buy zones) is written alongside.
- **de_inferno, geometry only:** 636 MB GLB. It has 6732 meshes and 6757 primitives, all indexed triangle lists, no materials and no images. It also has one `KHR_lights_punctual` sun and 2 skinned meshes. 496 nodes carry a transform, which the loader applies.
- **de_inferno, textured:** 1.9 GB of glTF and textures. That is about 4.5 GiB as RGBA8 in memory, with no mipmaps and CPU copies kept. Textured maps are deferred until textures can be compressed or mipmapped (e.g. KTX2).
- **Alignment check:** at tick 12000 of the test demo, a ray cast down from each of the 10 players' feet hit map geometry 0.5–7 Source units below. The map and the players line up through `coords` with no correction.

### Loading the export: shared vertex buffers

Source2Viewer points many primitives at one vertex buffer, each with its own index list. de_inferno's 6757 primitives use only 912 POSITION accessors, and one accessor serves up to 451 primitives. bevy_gltf 0.20.1 makes one `Mesh` per primitive and copies each of its **whole** accessors into it ([`loader/mod.rs`](https://github.com/bevyengine/bevy/blob/v0.20.1/crates/bevy_gltf/src/loader/mod.rs), the `convert_attribute` loop in the mesh pass). For de_inferno that is about 53 GiB of vertex data from 0.5 GiB unique, and it ran the machine out of memory. A geometry-only export doesn't avoid it.

The fix uses bevy_gltf's own hook, `GltfExtensionHandler::on_gltf_primitive` ([`loader/extensions/mod.rs`](https://github.com/bevyengine/bevy/blob/v0.20.1/crates/bevy_gltf/src/loader/extensions/mod.rs)). When a handler fills `user_mesh`, the loader uses that mesh instead of copying the attributes. `sightline-app::map_mesh::CompactPrimitives`:

- keeps only the vertices each primitive's indices reference;
- rewrites the indices to match, as u16 where they fit;
- keeps only POSITION, NORMAL and TEXCOORD_0;
- decodes each shared accessor once per load;
- reuses one old-to-new vertex table for every primitive, resetting only the entries a primitive set (2026-12-05). A fresh table per primitive, the size of its whole accessor, wrote 850 million entries for de_inferno's 8.5 million used vertices (325 million for de_cache's 3.3 million). In a benchmark with de_inferno's primitive and accessor sizes, that step took about 494 ms with fresh tables and about 47 ms with the reused one.

It applies only to the `map://` source, and it leaves skinned, morph-target and non-triangle primitives to bevy_gltf. No new dependency is needed: bevy_gltf re-exports the `gltf` crate (`bevy::gltf::gltf`). The map also loads with `load_lights`, `load_cameras` and `load_animations` off, so the exported sun doesn't add to the scene's own light.

Result for de_inferno, release build: the map loads in about 2 s, and the process peaks at 3.5 GB private memory. That figure includes the 636 MB file, the decoded accessors (both held only during the load), the demo timeline and the GPU driver.

---

## 4. Launching CS2 through HLAE

HLAE has no CLI for its CS2 launcher dialog. The generic custom loader is scriptable; its arguments are parsed in [H/hlae/Program.cs](https://github.com/advancedfx/advancedfx/blob/d732556bb62d8e6b594cec23dcb3f5ebe2f43fbe/hlae/Program.cs) (~L170-230, L325-428), and the CS2 launcher's behaviour (DLL, environment) is in [H/hlae/LaunchCs2.cs](https://github.com/advancedfx/advancedfx/blob/d732556bb62d8e6b594cec23dcb3f5ebe2f43fbe/hlae/LaunchCs2.cs). Sightline reproduces what LaunchCs2 does through the custom loader:

```text
"<HLAE>\HLAE.exe" -customLoader -noGui -autoStart -noConfig
  -hookDllPath "<HLAE>\x64\AfxHookSource2.dll"
  -programPath "<CS2>\game\bin\win64\cs2.exe"
  -cmdLine "-steam -insecure -novconsole -console -sw -w <W> -h <H> <extra>"
  -addEnv "SteamPath=<Steam>"
  -addEnv "SteamClientLaunch=1"
  -addEnv "SteamGameId=730"
  -addEnv "SteamAppId=730"
  -addEnv "SteamOverlayGameId=730"
```

- `<Steam>`: registry `HKLM\SOFTWARE\WOW6432Node\Valve\Steam`, value `InstallPath` (as LaunchCs2 does). User-overridable.
- `<CS2>`: `steamapps\common\Counter-Strike Global Offensive` (local: under `C:\Program Files (x86)\Steam`).
- `-sw -w 1920 -h 1080`: CS2 always runs windowed at a fixed 1920x1080 (owner's request, 2026-11-29). `Cs2CommandLine::new` adds these with `-insecure`; the constants are `WINDOW_WIDTH` and `WINDOW_HEIGHT` in `sightline-hlae::cmdline`. The path camera's preview is framed to the same 16:9 (§12).
- `-novconsole` switches CS2's remote console off (a CS2 launch option; checked with CS2 1.42.0.2 on 2026-12-27). `Cs2CommandLine` always adds it, and `console_port` looks after each launch whether it worked.
- `<extra>` for a render is `+mirv_script_load "<render folder>\render.js"`: CS2 runs `+` arguments as console commands at startup, so the render script loads without typing in the console or writing into the game folder. Checked by renders 4-7 (§12).
- `-noConfig` is also accepted by Program.cs (skip HLAE's saved config); Sightline passes it so the user's HLAE settings don't leak in.
- **`-insecure` is mandatory.** `sightline-hlae` builds the command line through one type, `Cs2CommandLine`, whose constructor always inserts `-insecure` and whose API has no way to remove it; unit tests assert every built command contains it.
- FFmpeg for HLAE's FFmpeg presets: HLAE reads `[Ffmpeg] Path` from `<HLAE>\ffmpeg\ffmpeg.ini` and falls back to `<HLAE>\ffmpeg\bin\ffmpeg.exe` ([shared/AfxOutStreams.cpp](https://github.com/advancedfx/advancedfx/blob/d732556bb62d8e6b594cec23dcb3f5ebe2f43fbe/shared/AfxOutStreams.cpp#L212-L233) L212-233). The 2.193.2 installer writes `Path=C:\Program Files (x86)\HLAE FFMPEG\ffmpeg\bin\ffmpeg.exe` and registers FFmpeg as its own "HLAE FFMPEG" Uninstall entry. Sightline resolves FFmpeg the same way, never from a hard-coded path.

### Installing and updating HLAE (planned installer option)

The owner asked (2026-11-29) for Sightline's installer to offer installing or updating HLAE. What exists today, all checked on 2026-11-29:

- **Where releases live.** GitHub releases of `advancedfx/advancedfx`, read through the REST API: [`GET /repos/advancedfx/advancedfx/releases/latest`](https://docs.github.com/en/rest/releases/releases#get-the-latest-release). Each release has four assets: `HLAE_Setup.exe`, `hlae_<major>_<minor>_<patch>.zip`, and a detached PGP signature (`.asc`) for each. The API also returns a `sha256:` digest per asset.
- **Latest release.** [v2.193.2](https://github.com/advancedfx/advancedfx/releases/tag/v2.193.2), published 2026-11-24. Its tag points at commit `d732556b`, the commit this document cites. `HLAE_Setup.exe` is 8,311,282 bytes, with SHA-256 `348bd5767d058b6c844e9c9c67df7a6c802d138a14cce73a11eb7feaf100eae9`.
- **Signing.** `HLAE_Setup.exe` has no Authenticode signature, and the installed `HLAE.exe` doesn't either. The `.asc` is an EdDSA signature by key `7707F41879766E341A2499D360C1592755AE313F`. That key is registered on the GitHub account that published the release ([`GET /users/{user}/gpg_keys`](https://docs.github.com/en/rest/users/gpg-keys)). `gpg --verify` reports a good signature.
- **What gets installed.** `HLAE_Setup.exe` is a bundle that installs an MSI: Windows lists "HLAE Installer" and "HLAE" separately under Uninstall. The default location is `C:\Program Files (x86)\HLAE`, so installing needs admin rights (UAC). The installed version can be read from the `DisplayVersion` of those Uninstall entries, or from `HLAE.exe`'s `ProductVersion` (for example `2.193.2.0+<commit>`).
- **Licence.** The repository's own code is MIT, but its [README](https://github.com/advancedfx/advancedfx/blob/d732556bb62d8e6b594cec23dcb3f5ebe2f43fbe/README.md) (L87-89) says the licence does not cover submodules. An install also carries per-component licences under `<HLAE>\LICENSES` (Detours, OpenEXR, protobuf, zlib and others). FFmpeg is a separate folder (`<HLAE>\ffmpeg`) with its own licence.

**Proposal (approved 2026-11-29, not built yet):** do not bundle HLAE binaries in Sightline's installer. Offer an "Install / update HLAE" step instead, in the installer and again in Settings:

1. Read the installed version from the Uninstall entries (fall back to `HLAE.exe` `ProductVersion`).
2. Query `releases/latest` and compare versions.
3. Download `HLAE_Setup.exe` and its `.asc`.
4. Check the size and SHA-256 against the API's digest, then verify the PGP signature against fingerprints pinned in Sightline. If the fingerprint is unknown, stop and say so. Never install unverified.
5. Run `HLAE_Setup.exe` interactively, so the user sees UAC and HLAE's own wizard.
6. Re-read the version and show it. Also check that the `ffmpeg.ini` path resolves to a real `ffmpeg.exe`. If it doesn't, offer HLAE's documented fix, a Repair run of the same setup. This happened on the 2.180.1 → 2.193.2 upgrade on this machine, and Repair fixed it (§9, item 2).

Downloading on demand means Sightline never redistributes HLAE or FFmpeg, so their licence terms stay with HLAE. It also lets users pick up HLAE fixes after CS2 updates without a new Sightline release. Still to research before building: HLAE_Setup.exe's command-line options (silent install, install path). It is a WiX Burn bundle (it registers under `Package Cache`), but its options haven't been checked in source, so the plan stays interactive.

**Owner decision (2026-11-29):** build it. Sightline checks the installed HLAE against the latest release, offers an update when it is out of date and the installer when HLAE is missing, then downloads the latest official `HLAE_Setup.exe` and runs it. It is timed with Sightline's own installer, which no phase covers yet. Before building, ask about the dependencies it needs (an HTTP client, and PGP verification or SHA-256 only).

---

## 5. Time base: demo ticks vs campath time

**Differs from plan.** The campath is **not** in ticks or demo time. The hook evaluates it at `g_MirvTime.curtime_get() − offset` (main.cpp L678; drawer uses the same, [CampathDrawer.cpp L603](https://github.com/advancedfx/advancedfx/blob/d732556bb62d8e6b594cec23dcb3f5ebe2f43fbe/AfxHookSource2/CampathDrawer.cpp#L603)): **client curtime**, the game's clock, which doesn't start at 0 when the demo does.

mirv-script exposes both clocks ([H/misc/mirv-script/src/types/mirv.d.ts#L290-L310](https://github.com/advancedfx/advancedfx/blob/d732556bb62d8e6b594cec23dcb3f5ebe2f43fbe/misc/mirv-script/src/types/mirv.d.ts#L290-L310)): `getCurTime()` (game time) and `getDemoTime()` (demo seconds; may be undefined or negative), both since HLAE 2.183.0, plus the current demo tick.

**Fix:**

1. Sightline stores ticks only. One function in `sightline-core::time` converts: `seconds = tick / tick_rate` (64 for CS2 demos; read from the demo header rather than hard-coding).
2. Export campath `t = tick / tick_rate` (demo time).
3. At render time, after seeking and before recording, set `offset = getCurTime() − getDemoTime()` from a small mirv-script, so `curTime − offset = demoTime`.
4. Fallback for older HLAE: seek to keyframe 0's tick, pause, run `mirv_campath offset current#0` ("makes current time being at keyframe 0 time", MirvCampath.cpp L1027).
5. Measured in Phase 3: the offset is constant through playback. The render script logs both clocks on every recorded frame, and Sightline fails the render if they drift apart by more than half a tick. Renders 4-7 drifted at most 0.002 ticks (§12). `demo_timescale` hasn't been tested; renders run at timescale 1.

**Tick gaps:** demos skip tick numbers. One demo had 130,925 sampled ticks over 1..=131045. The timeline stores sorted `(tick, state)` and interpolates between neighbours; it never assumes `index == tick`.

---

## 6. Console commands for a render

Syntax from the help strings in source (wiki pages for Source 2 mostly point back to the Source 1 pages).

| Step | Command | Source |
|---|---|---|
| Load demo | `playdemo "<path>"` (CS2 built-in) | Valve. Quoting checked in Phase 3: a path with spaces in double quotes loads (§12) |
| Seek | `demo_gototick <tick>` | `mirv_skip` is a wrapper that issues this ([main.cpp L1431-1436](https://github.com/advancedfx/advancedfx/blob/d732556bb62d8e6b594cec23dcb3f5ebe2f43fbe/AfxHookSource2/main.cpp#L1431-L1436)) |
| Campath | `mirv_campath clear`, `mirv_campath load <file>`, `mirv_campath enabled 0\|1`, `mirv_campath offset none\|current[#k][±s]\|<s>`, `mirv_campath hold [...]` | [MirvCampath.cpp L1022-1062](https://github.com/advancedfx/advancedfx/blob/d732556bb62d8e6b594cec23dcb3f5ebe2f43fbe/shared/MirvCampath.cpp#L1022-L1062) |
| Scheduled commands | `mirv_cmd addAtTick <iTick> <cmd...>`, `mirv_cmd addAtTime <fTime> <cmd...>` | [CommandSystem.cpp L1309-1450](https://github.com/advancedfx/advancedfx/blob/d732556bb62d8e6b594cec23dcb3f5ebe2f43fbe/shared/CommandSystem.cpp#L1309-L1450) |
| Script | `mirv_script_load <file>` | wiki `Source2:mirv_script_load`; Sightline passes it as `+mirv_script_load "<file>"` on CS2's command line (§4) |
| Hide a HUD panel | `mirv_panorama panelStyle panelId=<id> opacity=<f>` | [DeathMsg.cpp L1938-1970](https://github.com/advancedfx/advancedfx/blob/d732556bb62d8e6b594cec23dcb3f5ebe2f43fbe/AfxHookSource2/DeathMsg.cpp#L1938-L1970) (§12) |
| Recording | `mirv_streams record name <dir>`, `record take <name>`, `record format tga\|bmp`, `record screen enabled 0\|1`, `record screen settings <preset>`, `record startMovieWav 0\|1`, `record fps default\|<f>`, `record start`, `record end` | [RenderSystemDX11Hooks.cpp L6088-6330](https://github.com/advancedfx/advancedfx/blob/d732556bb62d8e6b594cec23dcb3f5ebe2f43fbe/AfxHookSource2/RenderSystemDX11Hooks.cpp#L6088-L6330) |

- Output lands in `{RECORD_PATH}\{TAKE}{0000}\...` (wiki `HLAE-recording-path-reference`). The screen recording has no `screen\` subfolder (§15, corrected 2026-11-30).
- Recording presets (`afxDefault`, `afxClassic`, `afxFfmpeg*`, ...) are defined in [shared/RecordingSettings.cpp](https://github.com/advancedfx/advancedfx/blob/d732556bb62d8e6b594cec23dcb3f5ebe2f43fbe/shared/RecordingSettings.cpp).
- `mirv_streams record campath enabled 1` also saves the active campath next to the frames: useful as a render receipt.
- A fixed frame rate (`host_framerate` or `record fps`) is needed for frame-accurate output. **Phase 3 uses `mirv_streams record fps <f>`**, which fixes the frame rate only while recording; frame steps measured within 0.002 frames (§12). Since Phase 6 the render script also sets `host_framerate` itself from the moment a shot is armed, because the frames before the take begins are not fixed (§13, "The lead-in drift").

The draft below was the Phase 2 plan. **Superseded:** Phase 3 drives the same steps from a mirv-script instead of `mirv_cmd`, because the script can wait for the demo to load and the seek to land, and can write receipts (§12). Kept for the record:

```text
playdemo "<demo>"
// after load (mirv_cmd addAtTick or a mirv-script hook):
demo_gototick <start_tick − preroll>
demo_pause
mirv_campath clear
mirv_campath load "<export>.campath.xml"
mirv_script_load "<align-offset>.js"     // sets offset = curTime − demoTime
mirv_campath enabled 1
mirv_streams record name "<output dir>"
mirv_streams record screen enabled 1
mirv_streams record fps <fps>
mirv_cmd addAtTick <start_tick> mirv_streams record start
mirv_cmd addAtTick <end_tick> mirv_streams record end
demo_resume
```

---

## 7. Demo parser choice

Crates.io on 2026-11-29: `source2-demo 0.6.0`, `awpy 3.3.1` (on `pbdems2 0.4.2`), and `pbdems2` alone. LaihoE's demoparser has a Rust core but no library on crates.io (`cargo search demoparser` returns nothing), so it isn't an option without a git dependency.

### Spike results (release build)

| Demo | Size / rows | source2-demo | awpy |
|---|---|---|---|
| Wingman, de_inferno, patch 14178 | 39 MiB, 43,557 ticks, 4 players | 0.59 s | 0.10 s |
| 5v5, de_cache, patch 14201 | 160 MiB, 1,139,990 rows | 2.16 s, ~228 MiB peak | 0.38 s, ~235 MiB peak |
| Replay, de_inferno, patch 13984 (Jan 2024) | 1,309,250 rows | 2.10 s | 0.40 s |
| Scrim, de_anubis, patch 14015 (Jun 2024) | 188,608 ticks | 4.38 s, 1,885,983 rows | 0.80 s, 1,885,234 rows |

Agreement (rows joined on tick and player):

- Positions match **exactly** at tick offset 0 on all demos. No team or alive mismatches.
- Angles: identical except where source2-demo returns raw 0 (the encoding bug, §3): 7,691 of 174,228 rows (4.4%) on the wingman demo, 1 row on the 2024 replay, 0 on the scrim.
- source2-demo emits 749 extra rows on the scrim: awpy only keeps active pawns.
- Events (awpy, wingman demo): 15 rounds in 0.25 s, 38 kills in 0.07 s, 7,275 grenade trajectory rows (61 grenades) in 0.30 s. 5v5 replay: 22 rounds, 163 kills, 225 grenades.

### What awpy exposes

- `Parser::from_file`, `file_header()` (map, server, build, patch), `snapshot(tick)` (seeks via the nearest full packet), `snapshots_query(every, ticks, start, end)` and `snapshots_query_chunks` (parallel; gap-robust stride).
- `PlayerState` per tick: tick, steamid, name, side, x/y/z, velocity, pitch, yaw, health, armor, helmet/defuser/bomb, active/primary/secondary weapon, grenade counts, money and equipment values, crouched/walking/jumping/scoped/reloading/defusing/blinded, flash duration, inventory.
- `rounds()` (start, freeze end, end, official end, winner, reason), `kills()` (tick, attacker, victim, weapon...), `grenades()` (type, thrower, entity id, x/y/z per tick, start and end tick).

### Decision

**Decided 2026-11-29 (owner approved): `sightline-demo` uses awpy 3.3.1, not source2-demo.** Reasons:

1. Correct CS2 eye angles (source2-demo's are wrong for about 4% of rows on recent demos).
2. About 5× faster thanks to parallel chunks.
3. Typed rounds, kills and grenade trajectories: exactly the timeline markers and grenade drawing the brief asks for. With source2-demo we would write and maintain those from raw game events.
4. CS2-specific; source2-demo spans Dota 2, Deadlock and CS2 and documents no CS2 field names.
5. Smaller tree: 33 unique crates vs 43.

Gaps to fill ourselves either way: `m_vecViewOffset` (eye height) isn't in `PlayerState`, so we read it via pbdems2 or approximate standing/crouched heights from `is_crouched`; and we keep our own compact timeline format (the spike's 28-byte row) for the disk cache.

Rejected alternative: keep source2-demo, fix `qangle_precise` upstream (expose presence bits), and build rounds, kills and grenades ourselves. More work, slower parse.

**Differs from plan:** the brief names source2-demo. Replaced by awpy with the owner's approval. source2-demo stays only in `spikes/demo-spike` as the comparison baseline; no product crate depends on it.

---

## 8. Stack check

Latest on crates.io (2026-11-29):

| Crate | Version | Note |
|---|---|---|
| bevy | 0.20.1 | Current. |
| bevy_egui | 0.43.1 | Current (egui 0.37). Workspace `rust-version` is now 1.97.1, which bevy 0.20.1 needs. |
| ron | 0.12.3 | Project files. |
| serde | 1.0.229 | |
| awpy | 3.3.1 | Demo parser, approved 2026-11-29 (§7). |
| quick-xml | 0.42.0 | Only if we import campaths; ask first. |
| transform-gizmo-bevy | 0.11.0 | Not used. Phase 2 picks keys in screen space and drags them with Bevy's own `Camera::viewport_to_world` rays and a plane test, so no dependency was added. |

---

## 8.1. Native multi-camera preview (2026-12-16)

Checked against the locked crates, not the web prototype:

- [bevy_egui 0.43.1, two_windows.rs](https://docs.rs/crate/bevy_egui/0.43.1/source/examples/two_windows.rs): the preview window has its own `Camera2d`, `RenderTarget::Window(WindowRef::Entity(...))` and `EguiSchedule`. It displays the same registered image as the inset. A [WindowCloseRequested](https://docs.rs/bevy_window/0.20.1/bevy_window/struct.WindowCloseRequested.html) carries the window entity: only the primary window requests application exit. Closing the secondary window drops its camera and resets inset size and position.
- [RenderLayers](https://docs.rs/crate/bevy_camera/0.20.1/source/src/visibility/render_layers.rs) and [visibility checks](https://docs.rs/crate/bevy_camera/0.20.1/source/src/visibility/mod.rs): a mesh is visible to cameras with an intersecting mask. The world uses layer 0 and editing gizmos layer 1. Each distinct first-person subject gets a separate mesh layer (2–4, including descendants). Only lenses inside that player exclude the layer, so the same player remains visible in external angles. Masks are applied before `VisibilitySystems::CheckVisibility`.
- The grid and strip use the existing preview image format and pose conversion, not cached video. `--camera-grid` selects Grid on startup for a selected player shot. The seven framings, eyes and active path evaluate at the playhead. Review uses the demo clock (§5), with hard cuts in the same stable start-tick order as `ShotKind::ordered`. It skips gaps, plays overlapping takes independently and changes neither saved times nor the order of project records.

## 9. Open questions and risks

1. **Parser switch** to awpy (§7): approved 2026-11-29. Closed.
2. **HLAE updated 2026-11-29** from 2.180.1 to 2.193.2 (`ProductVersion 2.193.2.0+d732556b`), which meets the 2.183.0+ that `getCurTime`/`getDemoTime` need. **FFmpeg went missing in the upgrade and was fixed with Repair.** After the upgrade, the old `<HLAE>\ffmpeg\bin` had been removed, and `ffmpeg.ini` pointed at `C:\Program Files (x86)\HLAE FFMPEG\ffmpeg\bin\ffmpeg.exe`, which didn't exist ("HLAE FFMPEG 1.2.18" was registered, but its folder held only `ffmpeg.ini`). HLAE's changelog (2.180.0 entry, in the installed `<HLAE>\changelog.xml`) documents an FFmpeg upgrade bug, with the workaround of running the newest `HLAE_Setup.exe` again and choosing Repair. A Repair run with the same verified installer installed FFmpeg `n9.0.2-17-g2a571b6068-20260930` at that path. Closed. TGA/BMP recording doesn't need FFmpeg; HLAE's FFmpeg presets do.
3. **FOV semantics.** HLAE writes the campath FOV straight into `CViewSetup` (+0x498). Its own `ScaleFovInverse` (main.cpp ~L355) assumes a 4:3 default aspect ratio, which suggests CS2 rescales FOV for wider screens. **Closed 2026-11-29:** a recording at FOV 90 in the 1920x1080 window lines up edge for edge with the preview (§12), so `coords::source_fov_to_vertical` (FOV is horizontal at 4:3, widened for 16:9) is right for this window.
4. **Offset stability** (§5): constant through a render, drift at most 0.002 ticks over renders 4-7. Seeks don't matter to a render, whose script keeps correcting the offset until recording starts (§12, §13); Play in CS2 set it once, right after the seek, and got it wrong (§27.5, 2026-12-29). Pauses and `demo_timescale` during a take are untested. Closed for Phase 3.
5. **Source2Viewer glTF transform and units** (§3): read in Phase 1. It exports in metres, Y up, as a cyclic axis permutation. World space is the map's space. Closed. Checked on an exported de_inferno on 2026-11-29: players stand on the map floor with no correction (§3, "Exporting a map"). Loading it exposed the shared-vertex-buffer problem, which is now fixed (§3, "Loading the export"). Textured maps are still open: they need compressed or mipmapped textures.
6. **Hook offsets break on CS2 updates** (e.g. `+0x498`). HLAE releases follow; Sightline should show the HLAE version and fail with a clear message when the hook doesn't load.
7. **Golden interpolation values**: approved and generated 2026-11-29 (§2, `fixtures/hlae/interp_golden.json`). Closed.
8. **Eye height**: awpy doesn't expose `m_vecViewOffset`.
9. **Grenades**: awpy gives trajectories, not models; Phase 1 draws them as coloured markers and trails.
10. **Personal data**: demos contain player names and SteamIDs. Caches stay local (`*.sltimeline`, captured bodies `*.slbodies`, `/cache/` are git-ignored), and nothing Sightline publishes should include them. The same goes for the settings guard's folder (`%LOCALAPPDATA%\Sightline\guard`, copies of CS2's settings), Play in CS2's session folders (`%TEMP%\Sightline\preview\<pid>-<unix secs>`, SteamIDs and custom names, removed once CS2 closes) and a body capture's scratch folder (`%TEMP%\Sightline\body-capture-<stamp>`, removed after it). CS2's demo playback bar shows the spectated player's name, which is one more reason it is hidden while recording (§12).
11. **Demo compatibility.** CS2 refuses demos recorded before some later game patch. Observed, not from source: a demo with header patch 14201 plays and one with 13984 doesn't, on a game whose `game\csgo\steam.inf` says `PatchVersion=1.42.0.1` (14201 without the dots). Sightline can't tell in advance which old patches CS2 still accepts, so the proposal is a warning, not a block: before launching, compare the demo's patch with `steam.inf` and say "older than the installed game; CS2 may refuse it" when it is lower. **Owner decision (2026-11-29):** warn, never refuse; build it in Phase 4.
12. **Watermark.** Recordings carry CS2's small build/date text at the bottom left. No player data. Its panel id hasn't been found in CS2's panorama files, so it isn't hidden (a guessed id would just fail silently).
13. **Player highlights (X-ray).** Demo playback draws players through walls with a coloured glow, and it ends up in recordings (§12, renders 4-7). The owner asked (2026-11-29) for a setting that turns it off. Found: the `spec_show_xray` cvar (§13). Phase 4 turns it off for renders and puts it back afterwards.
14. **Recording environment and users' configs.** The owner asked (2026-11-29) for the settings people usually change when recording cinematics (skybox, FOV and the like), and for a way to bring in the `.cfg` files they used when setting up by hand. Designed and built in Phase 4 (§13). Constraints:
    - every command comes from a source (HLAE's CS2 hook at the pinned commit, or CS2 itself);
    - Sightline reads the user's file and runs its lines from the render script, the way `render.commands` already does, so nothing is written into the game folder;
    - lines that fight what Sightline controls (FOV and camera from the campath, demo seeking and timescale, `mirv_streams record`) are shown and skipped, not run silently;
    - check whether changed settings stay in the user's normal CS2 config after the session, and put them back if so.
15. **Key bindings file.** Decided 2026-11-29: rebound keys are saved per Windows user in `%APPDATA%\Sightline\settings.ron`. Sightline owns and writes that file, and it holds only the keys that differ from the defaults. It is not the `--config` file, which is hand-written, so rewriting it would drop comments. It is not the project either, because bindings belong to a person, not a shot. Built with the rebind screen (Phase 5, Settings > Keys; the stored shape is in §14).
16. **POV shots and visual presets** (2026-12-02, §22). Checked in game 2026-12-02 (§22.11): `spec_lock_to_accountid` alone does not move a demo spectator, `spec_player <controller index>` does and holds across seeks; the view leaves the eyes on the death tick; `mirv_fov` and `startMovieWav 0` work. Look cvars and crosshair checked in game 2026-12-02 (§23.8): a POV take always shows the observed player's own crosshair, and of the world cvars only fog off (Phase D) and exposure change the picture. Still open: sync by ear. The original questions:
    - does `spec_mode 2` together with `spec_lock_to_accountid` hold a player through a tick range;
    - what happens at the player's death;
    - which of the fog, sky, viewmodel and post cvars are cheat-flagged in demo playback;
    - whose crosshair a spectator sees;
    - whether the take's `audio.wav` stays in sync once the lead-in is trimmed.
17. **Tracked for 0.1.6** (out of scope for the 0.1.5 fixes, 2026-12-05):
    - the solid-parity question in `wall.rs` `inside_solid` (the six rays' crossing parity on open or overlapping meshes);
    - Bevy's glb buffer cloning when the map loads (`scene.rs`);
    - re-verifying the downloaded MSI after the update window shows Ready (`self_update.rs`);
    - a size cap on the demo timeline cache (`sightline-demo/src/cache.rs`);
    - the collision reader parses a node's JSON `extras` again for every reference to that node (`collision.rs`); only a crafted glb makes that slow;
    - the highlight finder's `life_at` probes grow with frames times rounds (`highlights.rs`, `timeline.rs`); only a crafted demo makes that slow;
    - the wall check scans every key for each tick (`wall.rs`).
18. **Tracked after 0.1.7** (council round 1, 2026-12-21, not done now): project ids overflow on a crafted file whose ids reach `u32::MAX` (`project.rs`, `Document::tidy` giving the next id). Only a hand-made file gets there.
19. **2026-12-21:** an agent overwrote a user demo through positional `Set-Content`; rule added (AGENTS.md, "Users' files are read-only").

## 10. Summary of differences from the brief

| Brief says | Source says | Proposed fix |
|---|---|---|
| Campath times follow demo ticks | Campath is evaluated at client curtime − offset | Export `t = tick/64`; set `offset = curTime − demoTime` via mirv-script (§5) |
| "Smooth/cubic" interpolation | Clamped spline / qspline with zero end velocity, needs ≥ 4 keys | Port HLAE's code exactly; warn below 4 keys (§2) |
| Path plays over its range | Nothing happens outside the range unless `hold` | Expose `hold`; preview mirrors it (§2) |
| Parser: source2-demo | Wrong CS2 eye angles; no events; 5× slower | Switched to awpy 3.3.1, approved 2026-11-29 (§7) |
| — | HLAE launcher has no CLI | Use `-customLoader` with LaunchCs2's DLL and env (§4) |
| Load Source2Viewer glTF maps with Bevy's glTF loader | bevy_gltf copies a shared vertex buffer once per primitive: about 53 GiB for de_inferno | Still Bevy's loader, plus its `on_gltf_primitive` hook giving each primitive only its own vertices (`map_mesh`, §3) |
| Textured maps | Textures are about 4.5 GiB uncompressed, with no mipmaps | Geometry-only export for now; textures later through compression (§9.5) |
| Project file holds render settings | Render settings (HLAE recording, §6) weren't modelled until Phase 3 | Done in Phase 3: `render` is a `#[serde(default)]` field of version 1, so older files keep loading (§11) |
| Debug overlay "in both" (Sightline and the game) | mirv-script has no call for drawing text over the game, and the documented API has no HUD hook | In Sightline: the F3 overlay. In the game: a `[sightline] tick … pos … ang … fov …` console line once a second in the same layout, plus per-frame receipts that Sightline compares with the preview automatically (§12) |
| Record what the camera sees | CS2 draws its demo playback bar over demos; `cl_drawhud 0` doesn't hide it | The script hides `HudDemoController` and `trueview_row` with `mirv_panorama` while recording (§12) |
| Load the user's demo | CS2 refuses demos from older patches | Pre-launch patch warning that never blocks; approved, Phase 4 (§9.11) |
| Fixed 1920x1080 window (owner, Phase 3) | Phase 4 asks for render presets with a resolution | Always windowed, 1920x1080 by default, size set per render or preset; the preview's letterbox follows (§13) |
| First-frame lead-in of 2 frames (Phase 3 plan) | Recording started up to 2 frames late (§12) | 3 frames, one frame of margin (§13) |
| Map folder set by the user | The map importer needs a folder to write to | `maps_dir` defaults to `%LOCALAPPDATA%\\Sightline\\maps` (§13) |
| Let the user pick the crosshair a POV records (owner, 2026-12-02) | In a demo POV, CS2 draws the observed player's own crosshair whatever the local crosshair cvars or `cl_show_observer_crosshair` say (§23.8) | Proposed: record with the game's crosshair hidden and draw the chosen one onto the frames after recording (FFmpeg `overlay`), or keep the player's own; owner to decide |
| Sky, fog colour, colour grading, DOF in game (owner, 2026-12-02) | Of the cvars, only fog off and exposure change a POV take; sky off, fog colour, post-processing switches, DOF and mirror don't (§23.8). HLAE's `mirv_sky` does swap and tint the sky (§23.9). ReShade, through HLAE's addon, can grade and blur in game (§23.10) | Offer fog off, exposure and `mirv_sky` in game; grade colour after recording (F3); ReShade as an optional extra, owner to decide |

---

## 11. Sightline project files (`.sightline`)

Sightline's own format; nothing external reads it. HLAE gets campaths (§1) exported separately in Phase 3. Defined in `crates/sightline-app/src/project.rs`, written with **ron 0.12** ([docs.rs](https://docs.rs/ron/0.12.3)) and serde derive.

```ron
(
    version: 2,
    demo: Some("D:/demos/match.dem"),
    map: Some("D:/sightline-maps/de_inferno.glb"),
    paths: [
        (
            name: "Path 1",
            keys: [
                (tick: 12000.0, pos: (100.0, -250.0, 160.0),
                 rot: (w: 1.0, x: 0.0, y: 0.0, z: 0.0), fov: 90.0),
            ],
            position_interp: Cubic,
            rotation_interp: SCubic,
            fov_interp: Cubic,
            hold: false,
        ),
    ],
    render: (
        fps: 60.0,
        preroll_ticks: 128,
        preset: Some("afxFfmpegYuv420p"),
        commands: [],
        quit_after: true,
    ),
    view: Some((
        tick: Some(12000.0),
        camera: Some((pos: (0.0, 0.0, 512.0), pitch: 45.0, yaw: 0.0,
                      fov: 90.0, speed: 600.0)),
        path_camera: false,
        path: 0,
        key: None,
    )),
)
```

- `version` is read first. A newer version than the build knows is refused with a clear message instead of being half-read. Older versions load.
- `demo` and `map` are optional. Relative paths, also of config files, LUTs and the render folder, are resolved against the project file's folder when it is opened. Save writes absolute paths.
- Key `tick` is a demo tick (§5), the single source of time. `pos` is Source units, `rot` a Source-space quaternion in HLAE's convention (§3), `fov` degrees as HLAE stores it (its meaning is checked against a recording, §9.3).
- Interpolator names are HLAE's four (§2); `hold` is HLAE's flag. On export these map one to one onto `positionInterp`, `rotationInterp`, `fovInterp` and `hold` (§1).
- A key whose position, rotation or FOV is not a finite number is refused on load, with the path's name and the tick (round 7). So is a POV shot whose frame rate or FOV is not finite, a number in any visual settings (a path's, a shot's, `render`'s: kill feed lifetime, viewmodel offset and FOV, sky brightness, the colour grade) and `render.fps`. A follow camera's values are not refused: they are reset to defaults on load. The saved `view` isn't checked; it only places the free camera.
- Keys are kept sorted by tick, at most one per tick per path; a file with duplicates or out-of-order keys loads sorted, the later duplicate winning.
- Writes go to a temporary file in the same folder, then rename over the target, so a failed save never leaves half a project.
- Command-line flags win over the project's `demo` and `map`; the project wins over the `--config` file.
- `render` (Phase 3) holds how to record (§12). It and each of its fields default, so files without it load.
- `view` (version 2, Phase 5) is where the session was looking when it was saved: playhead tick, free camera pose and fly speed, Free/Path view, active path and selected key. It is optional and every field defaults, so version 1 files open unchanged; a version 1 file is written back as version 2 on its next save. Changing the view alone doesn't mark the project unsaved.
- `left_out` (UI-5b, the Render workspace's queue): `true` on a path or a POV shot whose tick is cleared, so Start render leaves it out. Ticked is the default, so the field is only written when `true` (`skip_serializing_if`), older files open with everything ticked, and the version stays 3. The ticks are part of the paths and shots, so they are undone like any other edit.
- Version 5 (0.1.7, 2026-12-21) adds the shot list: each path and shot gets an `id` (a number unique among paths, or among shots; written only when not 0), and `list` holds the order the user gave them, `Path(id)`, `Shot(id)` and `Folder((id, name, items: [Path(id), Shot(id), …]))` rows, one folder level. The list replaces sorting by start tick everywhere: the shot list, the timeline, the Render queue, Play list, Previous/next and the batch, which records and numbers its folders (`01-…`) in list order (`RenderBatch::prepare_in_order`); the script seeks before every shot, and seeking backwards was checked in CS2 with the target held (§22.11, "Seeks"); the batch could already seek back, since overlapping takes sorted by start do. A version 1-4 file has no `list` and no ids: it opens with ids given in file order and the list filled in start-tick order (paths without keys last), as those versions showed it. `Document::tidy` keeps the list whole every frame, before an undo step is taken (an added item goes right after the item selected before it, a deleted one leaves the list), so a reorder or an addition is one undo step. The bump keeps a 0.1.6 build from opening a version 5 file and dropping its order and folders. Which folders are collapsed is in `view.collapsed` (folder ids), a view setting like the playhead. Version 5 also adds `names`, the project's custom player names (`{SteamID64: "name"}`, written only when there are any); they are personal data like the shots, are sanitised on load (§22.13), and are part of undo and the unsaved mark. A save never writes over a project from a newer Sightline (`refuse_newer`).
- Version 6 (2026-12-29) adds `show_on: (pov, follow, paths)` to `render.visuals`: the kinds of shot that show the project's HUD and kill feed (§22.13). Missing means all three, so version 1-5 files record as before, and it is written only when a kind is off. A new project (`Document::new_project`) starts with POV shots only; `Document::default` stays "all three", what an old file means. The bump keeps 0.1.9 from opening such a project, showing the HUD on its camera paths and dropping the choice on saving. Visual presets in `settings.ron` hold the same field with the same default, so the user's older presets keep all three; that file stays version 1. Version 6 also adds `from` to any `visuals` copied from a preset (§22.13, "A preset is a link").
- Known limit: the `map://` asset root is fixed when the app starts. Opening a project whose map lies outside it, from the Open button, can't load that map until the app is restarted with `--project`. (Since Phase 5 this is File > Open, the toolbar or dropping the file on the window.)

---

## 12. Recording through HLAE (Phase 3)

The round trip: Sightline exports the active camera path, starts CS2 through HLAE, records the path, and checks the recording against the preview. Code: `sightline-hlae` (`campath`, `cmdline`, `launch`, `script`, `render`) and `sightline-app::record`.

### The render folder

Every render gets its own folder under Sightline's render root: `%TEMP%\Sightline\renders` by default, or `--render-dir` / `render_dir` in the `--config` file. Nothing is written into the game folder.

```text
<root>\<path name>-<unix seconds>\
  job.json                    what was asked for, so a render can be re-checked
  shot.campath.xml            the path, exported with hold on (§1)
  render.js                   the mirv-script
  roundtrip.campath.xml       HLAE's save of shot.campath.xml
  receipt_view.campath.xml    the view the game rendered, one key per frame
  receipt_clock.campath.xml   demo time, demo tick and curtime, one key per frame
  progress.campath.xml        while recording: one key, its time the frames recorded so far
  done.campath.xml | failed-<why>.campath.xml
  take\take0000\...           HLAE's recording
```

### The script

CS2 starts with `+mirv_script_load "<folder>\render.js"` (§4). The script uses only what HLAE's mirv-script typings at `d732556b` declare:

- events, "Since HLAE 2.190.0" ([events.d.ts L2](https://github.com/advancedfx/advancedfx/blob/d732556bb62d8e6b594cec23dcb3f5ebe2f43fbe/misc/mirv-script/src/types/events.d.ts#L2), L22, L33, L40; `on` [L62](https://github.com/advancedfx/advancedfx/blob/d732556bb62d8e6b594cec23dcb3f5ebe2f43fbe/misc/mirv-script/src/types/events.d.ts#L62), `off` [L75](https://github.com/advancedfx/advancedfx/blob/d732556bb62d8e6b594cec23dcb3f5ebe2f43fbe/misc/mirv-script/src/types/events.d.ts#L75)): `clientFrameStageNotify` ([mirv.d.ts L726](https://github.com/advancedfx/advancedfx/blob/d732556bb62d8e6b594cec23dcb3f5ebe2f43fbe/misc/mirv-script/src/types/mirv.d.ts#L726); `curStage` and `isBefore`, [L88-102](https://github.com/advancedfx/advancedfx/blob/d732556bb62d8e6b594cec23dcb3f5ebe2f43fbe/misc/mirv-script/src/types/mirv.d.ts#L88-L102), handler [L482](https://github.com/advancedfx/advancedfx/blob/d732556bb62d8e6b594cec23dcb3f5ebe2f43fbe/misc/mirv-script/src/types/mirv.d.ts#L482)), `cViewRenderSetupView` ([L724](https://github.com/advancedfx/advancedfx/blob/d732556bb62d8e6b594cec23dcb3f5ebe2f43fbe/misc/mirv-script/src/types/mirv.d.ts#L724); `currentView` [L56](https://github.com/advancedfx/advancedfx/blob/d732556bb62d8e6b594cec23dcb3f5ebe2f43fbe/misc/mirv-script/src/types/mirv.d.ts#L56), [L514](https://github.com/advancedfx/advancedfx/blob/d732556bb62d8e6b594cec23dcb3f5ebe2f43fbe/misc/mirv-script/src/types/mirv.d.ts#L514)), `recordStart` ([L718](https://github.com/advancedfx/advancedfx/blob/d732556bb62d8e6b594cec23dcb3f5ebe2f43fbe/misc/mirv-script/src/types/mirv.d.ts#L718); `takeFolder` [L10](https://github.com/advancedfx/advancedfx/blob/d732556bb62d8e6b594cec23dcb3f5ebe2f43fbe/misc/mirv-script/src/types/mirv.d.ts#L10), [L440](https://github.com/advancedfx/advancedfx/blob/d732556bb62d8e6b594cec23dcb3f5ebe2f43fbe/misc/mirv-script/src/types/mirv.d.ts#L440)) and `recordEnd` ([L720](https://github.com/advancedfx/advancedfx/blob/d732556bb62d8e6b594cec23dcb3f5ebe2f43fbe/misc/mirv-script/src/types/mirv.d.ts#L720));
- `mirv.warning` ([L205](https://github.com/advancedfx/advancedfx/blob/d732556bb62d8e6b594cec23dcb3f5ebe2f43fbe/misc/mirv-script/src/types/mirv.d.ts#L205)), `message` ([L213](https://github.com/advancedfx/advancedfx/blob/d732556bb62d8e6b594cec23dcb3f5ebe2f43fbe/misc/mirv-script/src/types/mirv.d.ts#L213)), `exec` ([L221](https://github.com/advancedfx/advancedfx/blob/d732556bb62d8e6b594cec23dcb3f5ebe2f43fbe/misc/mirv-script/src/types/mirv.d.ts#L221)), `getMainCampath` ([L289](https://github.com/advancedfx/advancedfx/blob/d732556bb62d8e6b594cec23dcb3f5ebe2f43fbe/misc/mirv-script/src/types/mirv.d.ts#L289)), `getCurTime` ([L295](https://github.com/advancedfx/advancedfx/blob/d732556bb62d8e6b594cec23dcb3f5ebe2f43fbe/misc/mirv-script/src/types/mirv.d.ts#L295)), `getDemoTime` ([L305](https://github.com/advancedfx/advancedfx/blob/d732556bb62d8e6b594cec23dcb3f5ebe2f43fbe/misc/mirv-script/src/types/mirv.d.ts#L305)), `getDemoTick` ([L315](https://github.com/advancedfx/advancedfx/blob/d732556bb62d8e6b594cec23dcb3f5ebe2f43fbe/misc/mirv-script/src/types/mirv.d.ts#L315)), `isPlayingDemo` ([L320](https://github.com/advancedfx/advancedfx/blob/d732556bb62d8e6b594cec23dcb3f5ebe2f43fbe/misc/mirv-script/src/types/mirv.d.ts#L320)), `isDemoPaused` ([L325](https://github.com/advancedfx/advancedfx/blob/d732556bb62d8e6b594cec23dcb3f5ebe2f43fbe/misc/mirv-script/src/types/mirv.d.ts#L325));
- campaths ([campath.d.ts](https://github.com/advancedfx/advancedfx/blob/d732556bb62d8e6b594cec23dcb3f5ebe2f43fbe/misc/mirv-script/src/types/campath.d.ts)): `AdvancedfxCampathValue` (L3), `AdvancedfxCampath` (L59) with `enabled` (L62), `offset` (L64), `add` (L79), `load` (L119) and `save` (L121);
- maths ([math.d.ts](https://github.com/advancedfx/advancedfx/blob/d732556bb62d8e6b594cec23dcb3f5ebe2f43fbe/misc/mirv-script/src/types/math.d.ts)): `AdvancedfxMathVector3` (L6), `AdvancedfxMathQEulerAngles` (L35), `AdvancedfxMathQuaternion.fromQREulerAngles` (L59), `AdvancedfxMathQREulerAngles.fromQEulerAngles` (L95).

It runs once per frame, after the frame stage HLAE calls 5, as a small state machine:

1. **start**: after 30 frames, `playdemo "<demo>"`.
2. **wait_demo**: until `isPlayingDemo()` and a demo tick exist; fails after 2 minutes.
3. **seek**: `demo_gototick <first key − preroll>` (128 ticks by default), then waits for the tick to land before the first key; fails after a minute or if it lands past the first key.
4. **arm**: load `shot.campath.xml` into the main campath, save it back as `roundtrip.campath.xml`, set `offset = getCurTime() − getDemoTime()` (§5), enable the campath, hide the demo panels (below), run the project's `render.commands`, then `mirv_streams record name "<take folder>"`, `record screen enabled 1`, `record screen settings <preset>` and `record fps <fps>`.
5. **armed**: keeps the offset on the demo clock each frame. When demo time reaches the first key, `mirv_streams record start`.
6. **recording**: from `recordStart`, each frame adds one key to the view receipt (`currentView`, the view after the campath was applied) and one to the clock receipt (`x` = demo time, `y` = demo tick, `z` = curtime), both at campath time. Once a second it prints `[sightline] tick … t … pos … ang … fov … drift …` to the console. When campath time reaches the last key, `mirv_streams record end`.
7. **done**: on `recordEnd`, save both receipts, then an empty `done.campath.xml` (written last, so Sightline never reads half a receipt). Quit CS2 three seconds later if `quit_after`.

Any failure writes `failed-<why>.campath.xml`, stops recording, turns the campath off and shows the panels again. A mirv-script can't write files except through `AdvancedfxCampath.save`, which is why every receipt and marker is a campath file.

**Time left (2026-12-03).** While a shot records, every second of footage (each time the view receipt's `size`, [campath.d.ts L95](https://github.com/advancedfx/advancedfx/blob/d732556bb62d8e6b594cec23dcb3f5ebe2f43fbe/misc/mirv-script/src/types/campath.d.ts#L95), is a multiple of the shot's fps), the script saves `progress.campath.xml` in the shot folder: one key whose time is the frames recorded so far. Nothing else in the folder tells frames mid-shot: an MP4's size doesn't map to frames, and CS2's console isn't read. `RenderBatch::frame_progress` adds, per shot, the frames expected (lead-in included, as `expected_frames`) and the frames done (all of them once the shot is done or failed, else the progress file's count, at most the expected). A file read while it is rewritten reads as no frames. The app's `Pace` (`record.rs`) turns that into a time left: the frames since the first report over the seconds since then (so CS2 loading the demo doesn't count, the seeks between shots do), shown after 3 s of steady frames and never counting down a file read half-written. It doesn't include FFmpeg's work afterwards. Checked with the Node mock of mirv (one save per 60 frames at 60 fps), then in a real CS2 render (2026-12-03): four 1 s shots at 60 fps (256 frames, lead-ins included), all PASS. Each shot wrote one progress file before its `done`. The app said about 11 s left at 128 of 256 frames and about 5 s at 192; the batch actually finished 9.2 s and 4.1 s later. So on short shots the estimate runs a little long. Long shots weren't timed.

**First frame.** `record start` is sent from the frame whose demo time first reaches the first key, and HLAE's take begins on a following frame. So the first recorded frame is 0-2 frames (at most about 33 ms at 60 fps) after the first key. The check doesn't assume the take starts on the key: it compares every recorded frame with the preview at that frame's own demo time, and allows the frame count to differ from the expected count by 2. (Phase 6 found that how late the take begins depended on CS2's real frame time before recording, and fixed it; §13, "The lead-in drift".)

### Hiding CS2's demo panels

Demos play with CS2's playback bar (with the spectated player's name) and a "TrueView" row on screen. `cl_drawhud 0` doesn't hide them. `demoui` is documented by third parties as a toggle for the demo UI ([totalcsgo](https://totalcsgo.com/commands/demoui), [csdb.gg](https://csdb.gg/command/demoui/), [Valve Developer Community](https://developer.valvesoftware.com/wiki/Demoui)), but in render 5 the bar was still recorded.

What works: HLAE's `mirv_panorama panelStyle panelId=<id> opacity=<f>` ([DeathMsg.cpp L1938-1970](https://github.com/advancedfx/advancedfx/blob/d732556bb62d8e6b594cec23dcb3f5ebe2f43fbe/AfxHookSource2/DeathMsg.cpp#L1938-L1970); its help text uses `trueview_row` as the example). The bar's id comes from CS2's own HUD layout: `panorama/layout/hud/hud.xml` L59 is `<CSGOHudDemoController id="HudDemoController" />`. That file was read locally from `game\csgo\pak01_dir.vpk` with Source2Viewer-CLI and isn't kept in the repo (Valve asset). The script sets both panels' opacity to 0 when it arms and back to 1 when the take ends or fails (`HIDDEN_PANELS` in `script.rs`). Renders 6 and 7 have no demo UI. CS2's build/date watermark stays (§9.12).

**Centre alerts (2026-12-05).** A follow shot recorded with the HUD Hidden (`cl_drawhud 0`, `cl_drawhud_force_deathnotices -1`, demo panels hidden) still showed CS2's "The bomb has been planted / 40 seconds till detonation" alert in the middle of the frame. So, like the demo bar, the alerts are drawn whatever `cl_drawhud` says (§22.11 had seen the same with the Crosshair and kill feed HUD). In CS2's `hud.xml` (this build, read the same way as above, not kept) L36-49 are `<Panel id="HudBottomCenter">`, holding a `HudBottomCenter--float` panel with `<CSGOHudProgressBar id="HudProgressBar" />`, `<CSGOHudAlerts id="HudAlerts" />` and two id-less `<CSGOHudHintText>` panels (low and high priority), then `HudVanityLoadout` and the health/ammo panel `jsHudHealthArmorAmmoMore`. The kill feed (`HudDeathNotice`, under `HudTopRight`, L54-57) and the crosshair (`HudReticle`, under `HudInWorld`, L10-14) are elsewhere. `hudalerts.xml` and `hudhinttext.xml` both draw a box with red side bars, so which of the two shows the bomb message wasn't settled; hiding the parent covers both, and CS2 drives `HudAlerts`' own visibility through its `alertstate`, which an opacity on the alert itself could fight. The script now sets `HudBottomCenter`'s opacity to 0 in every shot whose HUD isn't the game's (`ShotLook::hide_alerts`, `ALERT_PANELS` in `script.rs`), per shot, and back to 1 when the batch ends or fails, or when a game-HUD shot follows one that hid it. The script only sets it back if it hid it, so a batch with no such shot never touches the panel (and an opacity the user set in a command stays). Its other children are already hidden by those HUD modes. Confirmed in a render the same day: a camera path with the HUD Hidden, across the plant, recorded no alert (owner). The owner confirmed it on 2026-12-06 for the Crosshair and kill feed HUD (`cl_drawhud 1`) too, so its tooltip no longer warns about the bomb message.

### The check

`RenderJob` (`render.rs`) reads the receipts once `done.campath.xml` exists and compares them with the path Sightline previewed, using the same `PathEvaluator` as the preview:

| Check | Limit |
|---|---|
| `roundtrip.campath.xml` matches `shot.campath.xml` | `%f` precision |
| Position of every frame vs the preview at that frame's demo time | 0.05 units |
| Rotation (angle between the two) | 0.05° |
| FOV | 0.05° |
| Campath time vs demo time (clock drift) | 0.5 ticks |
| Step between frames vs 1 / fps | 0.1 frame |
| Frame count vs `floor((last − first) × fps) + 1` | ± 2 frames |
| View and clock receipts have the same number of frames | exact |
| A video exists in the take folder | present |

`--render` runs a render once the demo loads, prints this report and exits with 0 if every check passes and 1 if not. The Record section of the inspector does the same from the UI.

### Results (2026-11-29, HLAE 2.193.2, de_cache, 5 keys over 512 ticks, 60 fps)

| Render | Frames | Pose error (pos / angle / FOV) | Drift | Demo UI |
|---|---|---|---|---|
| 4 | 481 / 481 | 0.0000 u / 0.0001° / 0.0000° | ≤ 0.002 ticks | bar recorded |
| 5 (`demoui`) | 481 / 481 | same | same | bar recorded |
| 6 (`mirv_panorama` by hand) | 480 / 481 | same | same | hidden |
| 7 (`HIDDEN_PANELS` built in) | 481 / 481 | same | same | hidden |

- Every render passed. Render 6 started one frame late (the first-frame latency above).
- Frame steps were within 0.002 frames of 1/60 s. The video is H.264 1920x1080 at 60 fps (ffprobe).
- Render 4's own demo UI read "Tick: 015956" on frame 240, which is the tick Sightline puts at that frame: an independent check of the timing.
- Framing: Sightline's path camera at tick 15956.97 and frame 239 of render 6, overlaid, line up on the door frame, ledge, beams and sign. This settles §9.3.
- Peak memory of Sightline during a render: about 2.2 GB (de_cache, geometry only).
- Run with `cargo run -p sightline-app -- --project <file.sightline> --render`.

## 13. Phase 4 sources (checked 2026-11-29)

### Demo patch vs the installed game (§9.11)

- The demo header is `CDemoFileHeader`; its `patch_version` is protobuf field 2 (awpy-proto 0.2.11228971+2000943, `src/proto.rs` L49-50). awpy exposes it as `Parser::file_header()`.
- The installed game's patch is the `PatchVersion=` line of `game\csgo\steam.inf`. On 2026-11-29 it read `1.42.0.1`.
- The demo that plays has header patch 14201, which is `1.42.0.1` without the dots. 61 older local replays, January 2024 to November 2026, have header patches that rise with their dates, from 13984 to 14196. Observed, not from source.
- On 2026-12-02 a downloaded demo with header patch 14200 played and recorded normally in the game at 14201. CS2 accepts at least a demo one patch older. Observed, not from source.
- Sightline therefore compares the demo's patch with `PatchVersion` with the dots removed, read as an integer. If either can't be read, it says it can't compare. A lower demo patch gets a warning in the Demo section, the Record section and `--render`. It never blocks a render, because CS2, not Sightline, decides which old demos it plays (owner decision, §9.11).

### Player highlights (X-ray, §9.13)

- The cvar is `spec_show_xray`. CS2's `client.dll` (build of 2026-11-28) registers it with help text saying that at 1 player outlines and name IDs show through walls. The string sits next to `c_cs_player_pawn.cpp` (the glow services).
- HLAE's own CS2 hook reads the same cvar to decide whether to draw glow: [`MirvCommands.cpp` L234](https://github.com/advancedfx/advancedfx/blob/d732556bb62d8e6b594cec23dcb3f5ebe2f43fbe/AfxHookSource2/MirvCommands.cpp#L234) (`new_setGlowProps`) and [`MirvColors.cpp` L291](https://github.com/advancedfx/advancedfx/blob/d732556bb62d8e6b594cec23dcb3f5ebe2f43fbe/AfxHookSource2/MirvColors.cpp#L291) (grenade trails).
- It is saved between sessions: every Steam account's `userdata\<account>\730\local\cfg\cs2_machine_convars.vcfg` holds `"spec_show_xray" "1"`, and CS2 rewrote that file when the last Phase 3 render quit. Setting it to 0 for a render would therefore stick unless it is put back.
- Sightline: `RenderSettings.hide_xray` (default on) runs `spec_show_xray 0` after the user's configs and commands. The render script saves the old value first and restores it (below).

### Settings that outlive a render

- CS2 kept the render window's size. After the Phase 3 renders, the account's `cs2_video.txt` said `setting.defaultres 1920`, `setting.defaultresheight 1080`, `setting.fullscreen 0` and `setting.nowindowborder 0`. CS2 left the previous file as `cs2_video.txt.bak` (2560x1440, borderless). Observed, not from source.
- So, before launching, Sightline copies every `userdata\*\730\local\cfg\cs2_video.txt` it finds. After CS2 exits it writes back the ones that changed, through a temporary file and a rename, and the report says which. Nothing is written while CS2 runs.
- Cvars: before the script runs a command, it looks up the command's first word with `AdvancedfxCVar.getIndexFromName` ([`cvar.d.ts` L43-75](https://github.com/advancedfx/advancedfx/blob/d732556bb62d8e6b594cec23dcb3f5ebe2f43fbe/misc/mirv-script/src/types/cvar.d.ts#L43-L75)). If it is a cvar, the script saves its `value` once. Every saved value is put back when the batch ends or fails, before CS2 quits. `getIndexFromName` only finds cvars that aren't hidden. Commands it can't look up are listed in the console log as "not restored".
- Key bindings live in `cs2_user_keys_0_slot*.vcfg` in the same folder (observed). A render has no keyboard, so imported `bind` lines would only change the user's own keys. They are skipped.

### Users' `.cfg` files (§9.14)

- Sightline reads the file itself. Nothing is copied into the game folder, and nothing there is changed.
- Splitting follows Valve's Source SDK 2013 command buffer, [`src/tier1/commandbuffer.cpp`](https://github.com/ValveSoftware/source-sdk-2013/blob/master/src/tier1/commandbuffer.cpp) (`CCommandBuffer::GetNextCommandLength`):
  - a newline always ends a command;
  - `;` ends a command outside double quotes;
  - `//` outside double quotes starts a comment that runs to the end of the line;
  - double quotes toggle quoting; single quotes are not special.
- CS2's own code isn't public, so this is the Source 1 rule. To leave CS2's parser the final word, each command is sent on its own with `mirv.exec`, which calls the engine's `ExecuteClientCmd` ([`AfxHookSource2Rs.cpp` L35](https://github.com/advancedfx/advancedfx/blob/d732556bb62d8e6b594cec23dcb3f5ebe2f43fbe/AfxHookSource2/AfxHookSource2Rs.cpp#L35)).
- Each command is classified by its first word, compared without case (so a doubt leans toward skipping). The skipped words, and where each one was found:

| Why skipped | Commands | Found in |
|---|---|---|
| The campath owns the camera and FOV | `mirv_campath`, `mirv_camio`, `mirv_fov`, `mirv_input` | HLAE CS2 hook `CON_COMMAND`s |
| | `spec_mode`, `spec_player`, `spec_goto`, `spec_next`, `spec_prev`, `spec_lock_to_accountid`, `fov_cs_debug` | `client.dll` |
| Sightline seeks and times the demo | `playdemo`, `demo_goto`, `demo_gototick`, `demo_pause`, `demo_resume`, `demo_togglepause`, `demo_timescale`, `host_timescale`, `host_framerate` | `engine2.dll` |
| | `mirv_skip` | HLAE CS2 hook |
| Sightline sets up the recording | `mirv_streams record name`, `take`, `start`, `end`, `fps` (other `mirv_streams` lines run, including `record screen …`, `record format …` and `settings …`) | HLAE CS2 hook, [`RenderSystemDX11Hooks.cpp` L6088-6330](https://github.com/advancedfx/advancedfx/blob/d732556bb62d8e6b594cec23dcb3f5ebe2f43fbe/AfxHookSource2/RenderSystemDX11Hooks.cpp#L6088-L6330) |
| Would replace or stop Sightline's script | `mirv_script_load`, `mirv_script_exec` | HLAE CS2 hook |
| Would end the session | `quit`, `exit`, `disconnect` | `engine2.dll` |
| Would save changed settings | `host_writeconfig` | `engine2.dll` |
| Would change the user's keys | `bind`, `unbind`, `unbindall` | `engine2.dll` |
| Reads a file from the game folder | `exec` (import that file instead) | `engine2.dll` |

- The names were checked as whole words in CS2's `client.dll` and `engine2.dll` (build of 2026-11-28) and in HLAE's `AfxHookSource2` at the pinned commit. `stopdemo` was not found in CS2, so it is not on the list.
- Limit: an `alias` runs as written, and the commands inside it aren't checked. The preview marks alias lines.

### Render presets and window size

- The CS2 window is always windowed (`-sw`), at the render settings' width and height, 1920x1080 by default. The owner asked for a fixed 1920x1080 window in Phase 3; Phase 4's "render presets (resolution …)" makes the size a setting. `Cs2CommandLine` still builds the line and still always adds `-insecure`; only `-w`/`-h` change. The path camera's preview letterbox follows the chosen aspect (`PathView::aspect`).
- Presets are named copies of a project's render settings. They are per Windows user, in `%APPDATA%\Sightline\settings.ron` (the file §9.15 chose for key bindings), RON version 1:

  ```ron
  (
      version: 1,
      presets: [
          (name: "1440p 120", settings: (fps: 120.0, width: 2560, height: 1440)),
      ],
  )
  ```

  Every field has a default, so a hand-written file can leave things out. A file that doesn't parse, or has a newer version, is never overwritten.
- The output folder: `--render-dir`, else the project's `render.output_dir`, else the `--config` file's `render_dir`, else `%TEMP%\Sightline\renders`. Never the game folder.

### Batches and the lead-in

- A batch records several camera paths in one CS2 launch (Render all paths in the Record section, `--render-all`). The folder is `<root>\<path name, or "batch">-<unix seconds>\` with `batch.json`, `render.js`, the batch's `done`/`failed-<why>`/`restored`/`note-<what>` markers, and one `NN-<path name>\` folder per shot holding the Phase 3 files (§12) and the take. The layout is written out at the top of `render.rs`.
- Each shot seeks to its own pre-roll, arms its campath, records and ends its take before the next one starts. The checks in §12 run per shot; the batch passes only if every shot does.
- Lead-in: Phase 3's render 6 started one frame late, because `mirv_streams record start` takes effect 0-2 frames after it is sent (§12). Recording now starts `LEAD_IN_FRAMES = 3` frames before the first key, one more than the worst case seen, while the campath holds the first key's pose. The plan said 2; 3 leaves a frame of margin. The report gives each shot's lead-in in frames, fails a shot whose take starts after its first key (`MAX_LATE_START_FRAMES`, 0.01), and counts expected frames from the first recorded frame, so the lead-in doesn't trip the frame-count check.

#### The lead-in drift (found and fixed 2026-11-30)

- **What was seen.** Five real renders in Phase 6 (same demo, same 8-second path, 60 fps) started 2.33, 2.10, 0.63, 0.01 and −0.25 frames before the first key, where 3 was intended. The last one failed the late-start check.
- **Cause, from HLAE's source** (`AfxHookSource2/RenderSystemDX11Hooks.cpp` at `d732556b`):
  - `CAfxStreams::RecordStart` ([L5759-5810](https://github.com/advancedfx/advancedfx/blob/d732556bb62d8e6b594cec23dcb3f5ebe2f43fbe/AfxHookSource2/RenderSystemDX11Hooks.cpp#L5759-L5810)) is where `mirv_streams record fps` takes effect: it saves `host_framerate` and sets it to the override fps (L5803-5805), and saves `engine_no_focus_sleep` and sets it to 0 (L5808-5810).
  - `CAfxStreams::RecordEnd` ([L5920-5957](https://github.com/advancedfx/advancedfx/blob/d732556bb62d8e6b594cec23dcb3f5ebe2f43fbe/AfxHookSource2/RenderSystemDX11Hooks.cpp#L5920-L5957)) puts both back from the values saved at the start (L5948-5949, L5956-5957).
  - So until the take begins, the demo clock steps by CS2's real frame time. The script sends `record start` when the demo is `LEAD_IN_FRAMES` before the first key, and the frames between that and the take beginning each advance the demo by however long CS2 took to draw them. When CS2 is slow, or unfocused and sleeping, those frames are long and eat the lead-in, and the take can begin after the key.
- **Fix.** The render script sets `host_framerate` to the render fps itself when a shot is armed (`fixFrameRate()` in `arm()`), so every frame from arming on is exactly one render frame. It saves the old value at setup with the other cvars and puts it back once the batch is done, after HLAE's `RecordEnd`. (`RecordStart` reads our value back as "old" at L5772/L5804, so `RecordEnd` restores the fixed rate and ours runs last.)
  - It is set through `AdvancedfxCVar` ([`misc/mirv-script/src/types/cvar.d.ts`](https://github.com/advancedfx/advancedfx/blob/d732556bb62d8e6b594cec23dcb3f5ebe2f43fbe/misc/mirv-script/src/types/cvar.d.ts)). `getIndexFromName` finds only non-hidden cvars, so if it fails the script scans indices 0-8191 with `new AdvancedfxCVar(i).name`. If the cvar can't be found the script warns, writes a `note-framerate` marker and records as before.
- **Result.** Three renders after the fix (MP4, and twice the BMP project that had failed) each started 1.81 frames before the first key, passed every check, and left the game settings unchanged. The lead-in is now the same every time; it is less than 3 because the take begins about one frame after `record start` is sent, which the margin covers.

### Kill-feed markers and round navigation

- Kills come from awpy's `kills` table (`Parser::kills()`), stored per kill as tick, attacker and victim (indices into the player list, or none for world damage), both teams, awpy's weapon name and headshot. The timeline cache format went to version 2, so older caches are rebuilt.
- The timeline draws a dot per kill in the attacker's team colour, with a light ring for a headshot; clicking one jumps there. Hovering one shows the kill feed line, which has player names: it is UI only.
- Previous / Next round (buttons, Ctrl+Left / Ctrl+Right) jump to a round's live start: the end of freeze time, else the round start, else its end. Previous from within half a tick of a round's start goes to the round before, like a media player.

### Round grenades

- With "Show this round's grenades" on, the viewport draws every grenade thrown in the playhead's round, from awpy's grenade trajectories (§9.9): the whole flight as a line and a ring where it ended. Throws still to come are fainter. The round is from its start to its official end, else its end.

### Map import with Source2Viewer-CLI

From the [command-line guide](https://s2v.app/ValveResourceFormat/guides/command-line.html) and the [map export guide](https://s2v.app/ValveResourceFormat/guides/exporting-maps.html):

- `-i` takes a file, a folder or a VPK. `steam:<appid>/…` paths are relative to that Steam app's install folder.
- Files a map references are loaded from the game the input belongs to; `--game` is only needed for files copied out of the game folder.
- `-f` filters paths inside a VPK by prefix, ignoring case. `-o` is a folder when it exists, ends with a separator or has no extension.
- Exit codes: 0 success, 2 at least one file failed, 1 bad arguments or nothing to process. Errors go to stderr, and exceptions are appended to `exceptions.txt` in the working directory.

Sightline's command is the guide's (§3), with the VPK's full path from the CS2 install Sightline found (so `cs2_exe` and `steam_dir` overrides apply) instead of `steam:730/`:

```text
Source2Viewer-CLI.exe -i "<CS2>\game\csgo\maps\<map>.vpk" -f "maps/<map>.vmap_c"
    -o "<maps_dir>\.import-<map>\<map>.glb" --gltf_export_format glb
```

- Geometry only, as in §3. It writes `<map>.glb` and `<map>_physics.glb`.
- It runs in a scratch folder inside the map folder, which is also its working directory, so `exceptions.txt` stays there. When it exits 0, the `.glb` files are moved into the map folder, `<map>.glb` last so the map never appears half-moved. An existing `<map>.glb` is never replaced, but for Import again (§41.6). The scratch folder is always removed.
- Which CLI: `source2viewer_cli` in the `--config` file or Settings > Paths, else the newest `Source2Viewer-CLI.exe` under `%LOCALAPPDATA%\Sightline\tools\*\`. Sightline doesn't download it (owner rule).
- The map name must be plain (letters, digits, `_`, `-`, `.`; no `..`), and the VPK must exist.
- Limits: it is stopped above 6 GB of memory (the CLI's working set from `tasklist`, read every second, since the app's memory watchdog doesn't see child processes), after 20 minutes, or on Cancel. The UI shows the time, peak memory and the CLI's last output line.
- The map folder (`maps_dir`) now defaults to `%LOCALAPPDATA%\Sightline\maps`, so an import works without configuring anything. `map://` is fixed at startup, so a folder only chosen later would need a restart.
- Test (2026-11-29, Source2Viewer-CLI 21.2, de_cache, empty map folder, `--import-map --screenshot`): 34 s, CLI peak 1.2 GB, Sightline peak 2.1 GB, scratch folder removed, map loaded. The export is byte-identical to the one made by hand with the guide's command.

---

## 14. Phase 5 sources (checked 2026-11-30)

### File dialogs: rfd 0.17.2

- Owner decisions on 2026-11-30: the ban on native dialogs is lifted, and [`rfd` 0.17.2](https://docs.rs/rfd/0.17.2/rfd/) is added to the workspace.
- Sightline uses the synchronous [`rfd::FileDialog`](https://docs.rs/rfd/0.17.2/rfd/struct.FileDialog.html): `add_filter`, `set_directory`, `set_file_name`, `pick_file`, `pick_folder` and `save_file`. On Windows it is the system's common item dialog.
- The synchronous call blocks its thread until the dialog closes. Each dialog therefore runs on its own `std::thread`, and its result comes back over an `mpsc` channel that Bevy polls once a frame. Only one dialog is open at a time.
- rfd's docs say macOS dialogs must run on the main thread. Sightline is Windows-only, so that limit doesn't apply.
- **Idle while a dialog is open (2026-12-01).** The owner found the dialogs sluggish. Bevy's default [`WinitSettings::game()`](https://docs.rs/bevy/0.20.1/bevy/winit/struct.WinitSettings.html) keeps updating while the window is unfocused (`reactive_low_power` at 60 Hz) and continuously while focused, and Sightline draws through Vulkan (wgpu's pick on the owner's RTX 4070 Ti). While a dialog is open, `files::idle_while_dialog` swaps in `reactive_low_power(250 ms)` for both modes and puts the previous settings back when it closes. bevy_winit re-reads the resource after every update, so the change applies at once.
- **Idle redraw (2026-12-03).** The app now draws only when something can have changed (`crates/sightline-app/src/redraw.rs`); before, it drew continuously (about 84 fps, 1.3 cores, ~7% GPU on the owner's machine with a demo and de_inferno open in a debug build). Sources, all at the versions in `Cargo.lock`:
  - [`UpdateMode::reactive(wait)`](https://docs.rs/bevy/0.20.1/bevy/winit/enum.UpdateMode.html) updates on window and device events (mouse motion included), on a `RequestRedraw` message and after `wait`; `reactive_low_power` ignores device events. Used focused and unfocused respectively, both with `IDLE_WAKE` = 250 ms.
  - bevy_winit 0.20.1 `src/state.rs` `redraw_requested` (from line 532) reads `RequestRedraw` messages written during the update (line 649) and re-reads `WinitSettings` after it (line 674); a changed update mode forces a redraw (line 678). So `WinitSettings` is written only when it really changes.
  - bevy_egui 0.43.1 `src/input.rs` line 226: egui's repaint callback wakes the event loop only for a zero delay (a TODO there for non-zero delays). `src/output.rs` line 112: any outstanding repaint request, whatever its delay, becomes a `RequestRedraw` after the pass. So `request_repaint_after(d)` called every pass means a frame every frame; Sightline doesn't use it. Slow pulses (`theme::breathe`, the tour's ring, the Render button while rendering) call `redraw::animate_slowly`, which switches the wait to `SLOW_WAKE` (30 per second) while one shows.
  - Every frame (`RequestRedraw`) while: playing, a key or mouse button held, a camera glide, a new key's ring, or something loading (demo, map, map import, player models, map textures, HLAE setup, the start screen's demo scan, render pipelines compiling). Not while a render runs, so CS2 isn't slowed; its progress shows at 4 per second.
  - [`Time<Virtual>::set_max_delta`](https://docs.rs/bevy/0.20.1/bevy/time/struct.Virtual.html) (default 250 ms): while idle it is `WAKE_STEP` (one 60 Hz frame), so the first frame after a gap doesn't jump playback or the fly camera.
  - Off for `--screenshot`, `--render` and `--render-all` (continuous, as before); while a file dialog is open `idle_while_dialog` keeps the mode.
  - Measured (same setup, debug build, nothing touched): 4.0 fps, 0.13-0.15 cores, ~2.8% GPU. The 4 fps follows `IDLE_WAKE`.
  - Measured before the change, with Inferno loaded and the window focused: about 7 % GPU (3D engine) and 1.3 of 16 cores, so the app doesn't load the PC heavily. Whether the idle mode removes the lag is for the owner to judge; there is no input automation to open a dialog.
  - If it doesn't, the next suspects are Vulkan's windowed presentation (try `WGPU_BACKEND=dx12`, which wgpu reads through `Backends::from_env`, bevy_render `settings.rs`) and the Windows dialog itself (compare with Notepad's Open dialog).
- There is no input automation, so dialogs are checked by building and by unit tests of what happens with the result. No person has clicked through one yet.

### Drag and drop, closing the window

- Bevy 0.20 reports a file dropped on the window as the message [`FileDragAndDrop::DroppedFile { window, path_buf }`](https://docs.rs/bevy/0.20.1/bevy/window/enum.FileDragAndDrop.html). Sightline sorts it by extension, ignoring case:
  - `.dem` opens the demo;
  - `.sightline` opens the project;
  - anything else gets a toast.
  `HoveredFile` and `HoveredFileCanceled` show and hide a "Drop to open" hint.
- [`WindowPlugin::close_when_requested`](https://docs.rs/bevy/0.20.1/bevy/window/struct.WindowPlugin.html) is `false`. The close button then only sends [`WindowCloseRequested`](https://docs.rs/bevy/0.20.1/bevy/window/struct.WindowCloseRequested.html), so Sightline can ask "Save changes?" before exiting.

### Where demos are found (start screen)

- **CS2's replays folder:** `game\csgo\replays`, next to `game\bin\win64\cs2.exe`.
  - CS2's `client.dll` (build of 2026-11-28) holds the format string `replays/%s.dem`.
  - The folder exists on the owner's install and holds the downloaded match demos.
  - Observed, not from published docs.
- **Downloads:** Windows' Downloads known folder, [`FOLDERID_Downloads` = `{374DE290-123F-4565-9164-39C4925E467B}`](https://learn.microsoft.com/en-us/windows/win32/shell/knownfolderid).
  - Without calling the shell API (the crate forbids `unsafe`), Sightline reads it from `reg query "HKCU\Software\Microsoft\Windows\CurrentVersion\Explorer\User Shell Folders" /v {374DE290-…}`.
  - The value is usually `REG_EXPAND_SZ` `%USERPROFILE%\Downloads`, and Sightline expands the `%VAR%`s itself.
  - If it can't be read, it falls back to `%USERPROFILE%\Downloads`.
- **Folders the user adds** (`demo_folders` in `settings.ron`).
- Up to 30 demos are listed, newest first by modification time. Each shows its map and patch, read from the header only (below).

### Reading a demo's header without parsing it

- awpy 3.3.1's `Parser::file_header` finds `DEM_FileHeader` by scanning from just after the 16-byte file header. It is the first command and a few hundred bytes long.
- `sightline_demo::read_header` therefore gives awpy only the first 256 KiB of the file (`Parser::from_bytes`). That is enough for the map name and `patch_version` (§13).
- Measured on the newest local demo: 0.001 s. A full parse takes seconds.

### Project files version 2

- Version 2 adds `view` (§11). Version 1 files still open.

### Per-user settings (`%APPDATA%\Sightline\settings.ron`)

- Still format version 1. Every new field defaults, and older builds ignore fields they don't know, so no version change was needed. The format is documented at the top of `crates/sightline-app/src/settings.rs`.
- `recent`: up to 10 projects, newest first. Each keeps its map name and path count, so the start screen doesn't open them.
- `demo_folders`, `show_start_screen` and `ui_scale` (egui's zoom factor, 0.75 to 2).
- `reduce_motion` (UI Phase 4, default off): turns off the interface's animations (camera glides, timeline zoom easing, key pops and rings, drawer and toast slides, pulses, hover lifts) by setting egui's `animation_time` to 0. Animations only ever change what is drawn; the demo tick, the path preview's pose and renders are the same either way.
- `paths`: the install paths set in Settings > Paths. The command line and the `--config` file win over them.
- `keys`: only the actions whose chords differ from the defaults (§9.15).
  - Each entry is the action's whole chord list, and `[]` means unbound.
  - An unbound action, or one whose chord another action took, stays that way after a restart.
  - An action added in a later build gets its default chord.
  - Movement keys aren't rebindable yet and aren't stored.

---

## 15. Phase 6 sources (checked 2026-11-30)

HLAE links are to the pinned commit `d732556b` ([advancedfx](https://github.com/advancedfx/advancedfx/tree/d732556bb62d8e6b594cec23dcb3f5ebe2f43fbe)). FFmpeg is the build HLAE uses on the owner's machine, `n9.0.2-17-g2a571b6068-20260930` (GPL, with libx264). Its options were checked against the HTML docs it ships with, which match [ffmpeg.html](https://ffmpeg.org/ffmpeg.html), [ffmpeg-formats.html](https://ffmpeg.org/ffmpeg-formats.html#image2-1) and [ffmpeg-codecs.html](https://ffmpeg.org/ffmpeg-codecs.html#libx264_002c-libx264rgb).

### Output formats are HLAE's own recording presets

Each format in the Render tab is a preset HLAE registers at startup in [`shared/RecordingSettings.cpp`](https://github.com/advancedfx/advancedfx/blob/d732556bb62d8e6b594cec23dcb3f5ebe2f43fbe/shared/RecordingSettings.cpp). The script selects it with `mirv_streams record screen settings <preset>` (§12).

| Render tab | Preset | Encoder arguments (HLAE's) | File |
|---|---|---|---|
| MP4 H.264 (default) | [`afxFfmpegYuv420p`](https://github.com/advancedfx/advancedfx/blob/d732556bb62d8e6b594cec23dcb3f5ebe2f43fbe/shared/RecordingSettings.cpp#L29) | `-c:v libx264 -pix_fmt yuv420p -preset slow -crf 22` | `video.mp4` |
| MP4 lossless | [`afxFfmpegLosslessFast`](https://github.com/advancedfx/advancedfx/blob/d732556bb62d8e6b594cec23dcb3f5ebe2f43fbe/shared/RecordingSettings.cpp#L34) | `-c:v libx264rgb -preset ultrafast -crf 0` | `video.mp4` |
| AVI lossless | [`afxFfmpegHuffyuv`](https://github.com/advancedfx/advancedfx/blob/d732556bb62d8e6b594cec23dcb3f5ebe2f43fbe/shared/RecordingSettings.cpp#L49) | `-c:v huffyuv` | `video.avi` |
| ProRes 422 HQ | [`afxFfmpegProres422HQ`](https://github.com/advancedfx/advancedfx/blob/d732556bb62d8e6b594cec23dcb3f5ebe2f43fbe/shared/RecordingSettings.cpp#L69) | `-c:v prores_ks -profile:v 3 -pix_fmt yuv422p10le` | `video.mov` |
| TGA or BMP image sequence | [`afxClassic`](https://github.com/advancedfx/advancedfx/blob/d732556bb62d8e6b594cec23dcb3f5ebe2f43fbe/shared/RecordingSettings.cpp#L16) | none: HLAE writes one image per frame | `00000.tga`, … |
| PNG image sequence | `afxClassic`, recording TGA | none in HLAE; HLAE's FFmpeg converts the TGAs after CS2 closes (see PNG below) | `00000.png`, … |

- The file's other presets can still be typed in as a custom preset: ProRes Proxy, LT, 422, 4444 and alpha; raw; `afxFfmpegLosslessBest`; `afxSampler30`. Sightline doesn't list them.

### 15.1 MP4 quality (CRF), added 2026-12-03

HLAE's MP4 preset is fixed at `-crf 22` ([`RecordingSettings.cpp` L29](https://github.com/advancedfx/advancedfx/blob/d732556bb62d8e6b594cec23dcb3f5ebe2f43fbe/shared/RecordingSettings.cpp#L29)). Renders looked compressed to the owner, so the Output tab has a Quality setting (`RenderSettings::mp4_crf`, default 22) for MP4 H.264.

- **What CRF means** ([FFmpeg H.264 guide](https://trac.ffmpeg.org/wiki/Encode/H.264)): libx264's constant-quality scale is 0-51 for 8-bit, default 23. Lower is better and bigger; 17-18 is "visually lossless or nearly so"; +6 roughly halves the size and -6 roughly doubles it. 0 is lossless only outside yuv420p, so Sightline's range is 1-51 and lossless stays the "MP4 lossless" format.
- **Choices** (`output::MP4_QUALITY_LEVELS`): Standard 22 (HLAE's own), High 18, Very high 14; any other number shows as Custom.
- **Recording at another CRF.** HLAE adds a recording setting with `mirv_streams settings add ffmpeg <name> "<options>"` ([`RecordingSettings.cpp` L160-180](https://github.com/advancedfx/advancedfx/blob/d732556bb62d8e6b594cec23dcb3f5ebe2f43fbe/shared/RecordingSettings.cpp#L160-L180); usage text at [L279](https://github.com/advancedfx/advancedfx/blob/d732556bb62d8e6b594cec23dcb3f5ebe2f43fbe/shared/RecordingSettings.cpp#L279)).
  - Names starting with `afx` are refused ("Custom presets must not begin with \"afx\"").
  - A name already taken gives "AFXERROR: There is already a setting named …" and nothing is added. So the name carries the CRF, `sightlineMp4Crf<crf>`: one left from an earlier batch in the same game is the same setting.
  - Options are HLAE's MP4 arguments with the CRF replaced, then `{QUOTE}{AFX_OUTPUT_FILE}{QUOTE}`, as in HLAE's own presets (`output::mp4_setting`).
  - A setting added this way gets `ADVANCEDFX_FFMPEG_DEFAULT_PATH`, `{STREAM_PATH}\video.mp4` ([`RecordingSettings.h` L371-376](https://github.com/advancedfx/advancedfx/blob/d732556bb62d8e6b594cec23dcb3f5ebe2f43fbe/shared/RecordingSettings.h#L371-L376)), so the file is where HLAE's preset puts it and the receipt check is unchanged.
  - The script runs the add command once, in its setup, before the first shot (`ScriptConfig::setup`), and records with that setting instead of `afxFfmpegYuv420p`. At 22 nothing is added and HLAE's preset is used, so old projects record exactly as before.
- **Re-encodes follow it too:** frames → MP4 (below) and the retouch pass for a colour grade or a drawn crosshair (§23.12-§23.13) use the same CRF.
- Not checked in CS2 yet (that needs a launch): that HLAE accepts the add command as the script sends it.

### TGA or BMP

- `mirv_streams record format tga|bmp` picks the image type for `afxClassic`. The default is TGA. ([`AfxHookSource2/RenderSystemDX11Hooks.cpp` L6140-6158](https://github.com/advancedfx/advancedfx/blob/d732556bb62d8e6b594cec23dcb3f5ebe2f43fbe/AfxHookSource2/RenderSystemDX11Hooks.cpp#L6140-L6158))
- It is an HLAE setting, not a cvar. The script sends it for every image-sequence render and never for the video presets.
- HLAE writes BMP only for 24-bit images. An image with alpha is written as TGA even when `bmp` is set ([`shared/AfxOutStreams.cpp` L40-52](https://github.com/advancedfx/advancedfx/blob/d732556bb62d8e6b594cec23dcb3f5ebe2f43fbe/shared/AfxOutStreams.cpp#L40-L52)). The screen stream has no alpha (see below), so `bmp` gives BMP files.
- Any other value is refused with "Invalid format" ([L6146-6147](https://github.com/advancedfx/advancedfx/blob/d732556bb62d8e6b594cec23dcb3f5ebe2f43fbe/AfxHookSource2/RenderSystemDX11Hooks.cpp#L6146-L6147)). **HLAE cannot write PNG.** Checked 2026-11-30: HLAE's `main` was still the pinned `d732556b`, and the CS2 hook has no PNG writer. Sightline's PNG output is therefore recorded as TGA and converted afterwards (below).

### Frame files: names, size, where

- **Folder:** `afxClassic` writes to `{STREAM_PATH}\{SEQUENCE_NR}.{EXT}` ([`shared/RecordingSettings.h` L357](https://github.com/advancedfx/advancedfx/blob/d732556bb62d8e6b594cec23dcb3f5ebe2f43fbe/shared/RecordingSettings.h#L357)). The screen recording is a hidden stream with no name of its own, and for it `{STREAM_PATH}` is the take folder itself; only named streams get `take\takeNNNN\{STREAM_NAME}` ([`RenderSystemDX11Hooks.cpp` L3838-3850](https://github.com/advancedfx/advancedfx/blob/d732556bb62d8e6b594cec23dcb3f5ebe2f43fbe/AfxHookSource2/RenderSystemDX11Hooks.cpp#L3838-L3850)). So a shot's frames are `take\takeNNNN\00000.tga`, ..., beside HLAE's `audio.wav`.
  - **Corrected 2026-11-30.** This first said `take\takeNNNN\screen\`, read from the name `screen` at [L4442](https://github.com/advancedfx/advancedfx/blob/d732556bb62d8e6b594cec23dcb3f5ebe2f43fbe/AfxHookSource2/RenderSystemDX11Hooks.cpp#L4442), which is only `{STREAM_NAME}`. The first real TGA render put 484 frames straight in `take0000\`, and L3845-3850 confirm it.
- **Names:**
  - `SEQUENCE_NR` is zero-padded to 5 digits ([`shared/OutputPathTemplate.cpp` L32](https://github.com/advancedfx/advancedfx/blob/d732556bb62d8e6b594cec23dcb3f5ebe2f43fbe/shared/OutputPathTemplate.cpp#L32); padding at [L144-147](https://github.com/advancedfx/advancedfx/blob/d732556bb62d8e6b594cec23dcb3f5ebe2f43fbe/shared/OutputPathTemplate.cpp#L144-L147)).
  - The counter starts at 0 ([`shared/AfxOutStreams.h` L110](https://github.com/advancedfx/advancedfx/blob/d732556bb62d8e6b594cec23dcb3f5ebe2f43fbe/shared/AfxOutStreams.h#L110)).
  - Frames are therefore `00000.tga`, `00001.tga`, …, which is the FFmpeg pattern `%05d.tga`.
- **Pixel format:** CS2's back buffer is copied as RGBA. For the plain screen stream it is converted to BGR, 24 bits per pixel ([`RenderSystemDX11Hooks.cpp` L809-823](https://github.com/advancedfx/advancedfx/blob/d732556bb62d8e6b594cec23dcb3f5ebe2f43fbe/AfxHookSource2/RenderSystemDX11Hooks.cpp#L809-L823)).
- **Size per frame**, from HLAE's writers in [`shared/RawOutput.cpp`](https://github.com/advancedfx/advancedfx/blob/d732556bb62d8e6b594cec23dcb3f5ebe2f43fbe/shared/RawOutput.cpp):
  - **TGA** ([L146-189](https://github.com/advancedfx/advancedfx/blob/d732556bb62d8e6b594cec23dcb3f5ebe2f43fbe/shared/RawOutput.cpp#L146-L189)): an 18-byte header, then the pixels uncompressed. That is `18 + w × h × 3` bytes: 6,220,818 bytes (5.93 MiB) at 1920×1080.
  - **BMP** ([L23-75](https://github.com/advancedfx/advancedfx/blob/d732556bb62d8e6b594cec23dcb3f5ebe2f43fbe/shared/RawOutput.cpp#L23-L75)): a 14-byte file header and a 40-byte info header, then rows padded to 4 bytes. That is `54 + ((w × 24 + 31) / 32 × 4) × h` bytes: 6,220,854 bytes at 1920×1080.
  - The plan estimated 6–8 MB per 1080p TGA frame; the real figure is at its low end.
  - Sightline uses the exact formula rather than a measurement. It has not been checked against a real render yet, because that means launching CS2.
- **Video formats have no estimate.** Their size depends on the picture, so the Render tab says that instead of guessing.

### Where HLAE's FFmpeg is

- HLAE reads `<HLAE folder>\ffmpeg\ffmpeg.ini`, section `[Ffmpeg]`, key `Path`, with `GetPrivateProfileStringW`. If that gives nothing, or a path longer than `MAX_PATH`, it uses `<HLAE folder>\ffmpeg\bin\ffmpeg.exe` ([`shared/AfxOutStreams.cpp` L211-233](https://github.com/advancedfx/advancedfx/blob/d732556bb62d8e6b594cec23dcb3f5ebe2f43fbe/shared/AfxOutStreams.cpp#L211-L233)).
- Sightline finds it the same way (`sightline_hlae::ffmpeg::find_ffmpeg`). Like `GetPrivateProfileString`, it matches the section and key regardless of case and trims spaces around the value.
- **Different from the plan:** the plan said HLAE's install includes FFmpeg. On the owner's machine it doesn't.
  - FFmpeg is the separate "HLAE FFMPEG" package, in its own folder, and `ffmpeg.ini` points to it.
  - Without that package, the video presets and "Also make a video" don't work.
  - Sightline never downloads FFmpeg. The Render tab says when it can't be found.
- HLAE passes the frame rate with `std::to_wstring(double)`, i.e. `60.000000` ([L262](https://github.com/advancedfx/advancedfx/blob/d732556bb62d8e6b594cec23dcb3f5ebe2f43fbe/shared/AfxOutStreams.cpp#L262)). Sightline formats it the same way.

### Frames to video, after CS2 closes

With an image sequence and "Also make a video" on, Sightline waits until CS2 has closed and the render has been checked. Then it runs HLAE's FFmpeg once per shot:

```text
ffmpeg -hide_banner -nostdin -n -framerate <fps> -start_number 0 -i <take>\%05d.<tga|bmp> <encoder> <take>\video.<mp4|avi>
```

- **Global options** ([ffmpeg.html](https://ffmpeg.org/ffmpeg.html#Main-options)):
  - `-hide_banner` drops the copyright banner.
  - `-nostdin` turns off interaction on standard input. There is none: FFmpeg runs on a background thread.
  - `-n` never overwrites. FFmpeg exits at once if the output already exists.
- **Input options** of the image file demuxer ([ffmpeg-formats.html, "image2"](https://ffmpeg.org/ffmpeg-formats.html#image2-1)):
  - `-framerate` is the sequence's frames per second. The default is 25, so Sightline always passes it.
  - `-start_number` is the pattern's first number. The default is 0; Sightline passes it anyway because HLAE starts at 0.
  - The default `pattern_type` is `sequence`, in which `%05d` is a zero-padded 5-digit number.
  - The pixel format and size come from the first image.
- **Encoder**, copied from HLAE's own presets, so "frames then video" gives the same file as recording straight to video:
  - **MP4:** `-c:v libx264 -pix_fmt yuv420p -preset slow -crf <crf>`, as in `afxFfmpegYuv420p` with the CRF from the MP4 quality (§15.1; 22 by default, HLAE's). `-pix_fmt` is in [ffmpeg.html](https://ffmpeg.org/ffmpeg.html#Advanced-Video-options); `preset` and `crf` are libx264 options ([ffmpeg-codecs.html](https://ffmpeg.org/ffmpeg-codecs.html#libx264_002c-libx264rgb)).
  - **AVI:** `-c:v huffyuv`, as in `afxFfmpegHuffyuv`. The bundled FFmpeg's huffyuv encoder accepts `yuv422p rgb24 bgra` (`ffmpeg -h encoder=huffyuv`), so the TGA's `bgr24` is converted to `rgb24` with no loss.
- **Where the video goes:** in the take folder (`take\takeNNNN\video.mp4`), beside the frames.
  - **Different from the plan**, which named the frames folder `frames\`. Sightline keeps the frames where HLAE writes them, so re-checking a render still finds the frames and the shot layout doesn't change.
- **"Delete frames afterwards"** (off by default) deletes the numbered `.tga`/`.bmp` files in the take folder. It does so only after FFmpeg exits 0 and the video exists. Nothing else is deleted.
- **Log:** FFmpeg's output is kept in `take\takeNNNN\ffmpeg.log`.
- **With PNG output** the video is made after the PNG conversion, from the PNGs (`-i <take>\%05d.png`), and "Delete frames afterwards" deletes the PNGs.

### PNG: recorded as TGA, converted by HLAE's FFmpeg

HLAE has no PNG writer (see "TGA or BMP"). The "Image sequence (PNG)" format (`RenderFormat::Png`, `ImageType::Png`) does this:

1. The script records TGA (`ImageType::recorded()` maps PNG to TGA).
2. CS2 closes, the render is checked, and CS2's settings are put back.
3. For each finished shot, HLAE's FFmpeg (found as above) converts the take folder's TGAs to PNGs beside them:

```text
ffmpeg -hide_banner -nostdin -start_number 0 -i <take>\%05d.tga -fps_mode passthrough -c:v png -compression_level 3 -start_number 0 <take>\%05d.png
```

4. Sightline checks that there is a PNG for every TGA, with the same numbers.
5. Only then does it delete the TGAs, unless "Keep the TGA frames" (`RenderSettings::keep_tga`, off by default) is on.
6. If "Also make a video" is on, the video is made from the PNGs.

Each part, from FFmpeg's source at tag `n9.0.2`, which is the version of the HLAE FFMPEG package on the owner's machine (`ffmpeg -version`):

- **Input:**
  - The image2 demuxer's `start_number` defaults to 0 ([`libavformat/img2dec.c` L600-601](https://github.com/FFmpeg/FFmpeg/blob/n9.0.2/libavformat/img2dec.c#L600-L601)). It is passed anyway, as for video.
  - `start_number_range` defaults to 5, which is how far FFmpeg looks for the first file. HLAE always starts at 0.
- **Encoder:** `-c:v png`.
  - The PNG encoder takes `rgb24`, so the TGA's `bgr24` is reordered with no loss.
  - The zlib level is `Z_DEFAULT_COMPRESSION` unless `-compression_level` is given ([`libavcodec/pngenc.c` L1247-1250](https://github.com/FFmpeg/FFmpeg/blob/n9.0.2/libavcodec/pngenc.c#L1247-L1250)). Sightline passes `-compression_level 3` (`PNG_COMPRESSION_LEVEL`, 2026-12-05).
    - Measured with HLAE's FFmpeg on the owner's machine, 120 synthetic 1080p frames: default 6.45 s and 408 MB, level 3 2.93 s and 421 MB (+3%), level 1 1.61 s and 431 MB (+6%). On FFmpeg's `testsrc2` pattern level 3's files were 15% larger (§25), so the cost depends on the picture. A real 1080p game frame came out at 3.4 MB, about 55% of its TGA (§25).
    - PNG is lossless at every level; only the file size changes.
    - 8 FFmpeg processes in parallel at the default level took 6.17 s, so the encoder already uses the cores; splitting a sequence gains nothing.
  - The `pred` filter defaults to paeth.
- **Output numbering:** the image2 muxer's `start_number` defaults to **1** ([`libavformat/img2enc.c` L279](https://github.com/FFmpeg/FFmpeg/blob/n9.0.2/libavformat/img2enc.c#L279)). It is set to 0 so that `00000.tga` becomes `00000.png`.
- **One PNG per TGA:**
  - The image2 muxer's flags are `AVFMT_NOTIMESTAMPS | AVFMT_NODIMENSIONS | AVFMT_NOFILE` ([L306](https://github.com/FFmpeg/FFmpeg/blob/n9.0.2/libavformat/img2enc.c#L306)), without `AVFMT_VARIABLE_FPS`. So FFmpeg's automatic frame-rate mode would pick CFR, which may duplicate or drop frames ([`fftools/ffmpeg_mux_init.c` L754-762](https://github.com/FFmpeg/FFmpeg/blob/n9.0.2/fftools/ffmpeg_mux_init.c#L754-L762)).
  - `-fps_mode passthrough` passes every frame through as it is ([`fftools/ffmpeg_opt.c` L359-371](https://github.com/FFmpeg/FFmpeg/blob/n9.0.2/fftools/ffmpeg_opt.c#L359-L371) lists `cfr`, `vfr`, `passthrough`, `auto`).
- **No `-n`:**
  - FFmpeg's overwrite check looks only at the literal output name ([`fftools/ffmpeg_opt.c` L816-845](https://github.com/FFmpeg/FFmpeg/blob/n9.0.2/fftools/ffmpeg_opt.c#L816-L845)). For `%05d.png` that is a file that never exists, so `-n` would not protect existing PNGs.
  - Instead Sightline refuses a take folder that already has PNG frames, before running FFmpeg.
- **Log:** `take\takeNNNN\ffmpeg-png.log`.
- **On any failure** (no FFmpeg, FFmpeg fails, a count or a number that doesn't match) the TGAs stay. The report says "making the PNGs: …", and the render does not pass.
- **Disk estimate:** the Render tab counts each PNG frame as twice its TGA's size (`ImageType::frame_bytes`, 2026-12-05). CS2 writes the TGAs first, and `convert_to_png` deletes a shot's TGAs only once all its PNGs are written, so a TGA and its PNG sit on disk together. A PNG holds the same pixels, so it is at most about the TGA's size. Counting every shot of a batch that way errs high, since each shot's TGAs go before the next shot converts; with the TGAs kept (`keep_tga`) both stay, and the estimate is exact.

Measured on 2026-11-30:

- **By hand, 30 real 1920×1080 TGAs:**
  - FFmpeg exited 0 and wrote `00000.png` to `00029.png`.
  - Decoded PNG against TGA: PSNR `inf`, so the conversion is lossless.
  - Size: 178 MB of TGA became 93 MB of PNG.
- **A real render** (one shot, 483 frames, 1920×1080, with "Also make a video" MP4):
  - The render passed: 483 of 483 frames.
  - FFmpeg wrote 483 PNGs, `00000.png` to `00482.png`, all `rgb24`. That is 1.47 GB against about 3.0 GB of TGA, about 49%.
  - The 483 TGAs were then deleted; `audio.wav` was kept.
  - The conversion took about 40 s, about 12 frames a second.
  - `video.mp4` has 483 frames at 60 fps.

### Free disk space

- [`sysinfo` 0.39](https://docs.rs/sysinfo/0.39.6/sysinfo/struct.Disks.html) was already built into the workspace through `bevy_diagnostic`. Sightline now depends on it directly, with only its `disk` feature.
- `Disks::new_with_refreshed_list()` lists the volumes. `Disk::mount_point` and `Disk::available_space` give each one's free bytes.
- On Windows it calls `GetDiskFreeSpaceExW` itself, so the crates' `unsafe_code = "forbid"` still holds.
- The render folder may not exist yet, so Sightline starts from it or its nearest existing parent. Its volume is the disk whose mount point is the longest prefix of that path.

### Image-sequence check

- For an image sequence, the render check counts the numbered frame files in the take folder. It compares that count with the expected number of frames, within `MAX_FRAME_COUNT_ERROR` (§12).
- This replaces the "no video found" check for those renders.

### Never the game folder

- Before Phase 6 nothing stopped an output folder inside CS2's install. The rule "render files go in Sightline's render folder, never the game folder" held only because the default was `%TEMP%`. A typed or browsed output folder could have pointed into the game.
- Now the game folder is the ancestor of `cs2.exe` named `game` (CS2 lives in `…\Counter-Strike Global Offensive\game\bin\win64\cs2.exe`), and its parent, the whole install, is what's off limits (`sightline_hlae::output::game_folder`).
- The check compares absolute paths without regard to case and treats `/` as `\` (`output::in_game_folder`). It runs twice: the Render tab shows an error and turns Render off, and the render thread refuses to start if the folder still resolves inside the install (for `--render-dir` too).

## 16. Hiding CS2's build number (checked 2026-11-30)

- Recordings showed CS2's build number and date in the bottom-left corner.
- The cvar is `r_show_build_info`. CS2's `game\csgo\bin\win64\client.dll` (build of 2026-11-28) holds the name next to the help text "Build information. Leave this enabled when submitting bug screenshots and videos, please!". The neighbouring cvar is `r_show_time_info` ("Show real time, large."). Found by searching the DLL's strings, not from published source.
- It is saved between sessions: each Steam account's `userdata\<account>\730\local\cfg\cs2_machine_convars.vcfg` holds `"r_show_build_info" "true"` (one account had `"false"`). So it is a bool, and turning it off for a render would stick unless it is put back.
- HLAE sets cvars by type: `AdvancedfxCVar.value` takes a JS `boolean` for `Bool` cvars and a `number` for the integer and float types ([`cvar.d.ts` L3-41](https://github.com/advancedfx/advancedfx/blob/d732556bb62d8e6b594cec23dcb3f5ebe2f43fbe/misc/mirv-script/src/types/cvar.d.ts#L3-L41)). `new AdvancedfxCVar(index)` also finds hidden cvars (L51-57).
- Sightline (since §17 one of the recording options, `render::BUILD_INFO_CVAR`): at setup the script finds the cvar the way it finds `host_framerate` (§13), checks its type with `getType()`, saves its value with the other cvars, and sets it to `false` (or `0` for a number type) after the user's commands. It sets it again whenever a shot is armed, in case a config turned it back on. The saved value goes back with the others when the batch ends or fails, before CS2 quits. If the cvar can't be found or has another type, the script warns, writes `note-cvar-r_show_build_info` and the report says the build number was left as it was.
- `SettingsGuard` is the backstop: if the script's `restored` marker is missing, `cs2_machine_convars.vcfg` is put back after CS2 closes (§13).

## 17. Recording options (checked 2026-11-30)

The Render tab's Recording options, and the prompt shown before each render, choose what CS2 hides while recording. Each option is a cvar. The names and their values come from the help text next to each name in CS2's `game\csgo\bin\win64\client.dll` (build of 2026-11-28), found by searching the DLL's strings as in §16. Valve publishes no source for these.

| Option | Cvar and value | Help text in `client.dll` (paraphrased) |
|---|---|---|
| HUD: Hidden | `cl_drawhud 0`, `cl_drawhud_force_deathnotices -1` | `cl_drawhud`: draw the HUD. `cl_drawhud_force_deathnotices`: 0 default, 1 draw death notices even when the HUD is off, -1 force none. |
| HUD: Kill feed only | `cl_drawhud 0`, `cl_drawhud_force_deathnotices 1` | as above |
| HUD: As CS2 has it | nothing | |
| Hide names over players | `cl_drawhud_force_teamid_overhead -1` | 1 force team ids, -1 force no team id over heads |
| Hide X-ray outlines | `spec_show_xray 0` | unchanged from Phase 3 |
| Hide the demo playback bar | `HIDDEN_PANELS` (§13) | unchanged; now optional |
| Hide the build number | `r_show_build_info 0` | §16 |
| Hide FPS and ping readouts | `cl_hud_telemetry_frametime_show 0`, `cl_hud_telemetry_ping_show 0` | 0 never, 1 when poor, 2 always |

- **Rejected:** `cl_draw_only_deathnotices` sounds right ("for moviemaking", per its help text), but it also draws the crosshair, so Sightline uses `cl_drawhud` with `cl_drawhud_force_deathnotices` instead.
- **Setting them:** the script finds each cvar by index, as with `host_framerate` (§13), so hidden cvars are found too. It reads the type with `getType()` and gives `AdvancedfxCVar.value` a JS boolean for `Bool` (0/1 only), a number for the integer and float types, and a `BigInt` for the 64-bit integer types ([`cvar.d.ts` L3-41](https://github.com/advancedfx/advancedfx/blob/d732556bb62d8e6b594cec23dcb3f5ebe2f43fbe/misc/mirv-script/src/types/cvar.d.ts#L3-L41)).
- **Order:** the cvars are saved with the others before anything runs. They are set after the user's configs and commands, so the options win, and again whenever a shot is armed. They go back when the batch ends or fails.
- **When a cvar is missing:** a cvar that can't be found, or has a type it can't set, is left alone. The script warns, writes `note-cvar-<name>`, and the report names what was left as it was.
- **Defaults:** every option hides, and HUD is Hidden. Projects saved before this change get the same defaults through serde.
- **Prompt:** `UserSettings::ask_before_render` (default on; also under Settings > Interface) shows the options in a modal before Render in CS2 and Render all start. Headless `--render` never asks.
- **Verified 2026-11-30:** one render on de_cache with the defaults and no commands passed. Its frames showed no HUD, kill feed, build number, FPS/ping or names over players, and no `note-cvar-*` markers were written. Every `cs2_*.vcfg` hashed the same before and after. Kill feed only has not yet been checked on a frame with a kill.

## 18. Phase 7: textures straight from CS2's files (checked 2026-11-30)

Option A (the owner's choice): read the colour textures that CS2 already stores compressed, instead of running Source2Viewer's textured export. Sources: ValvePak at [`c3add49`](https://github.com/ValveResourceFormat/ValvePak/tree/c3add494825b3f9076ebf44550eb1e9b16b3c534) and ValveResourceFormat (Source2Viewer's library, MIT) at [`8e8d5d9`](https://github.com/ValveResourceFormat/ValveResourceFormat/tree/8e8d5d966d79da430c93f6f293162dfce01ef7a0).

- **VPK** ([`Package.Read.cs`](https://github.com/ValveResourceFormat/ValvePak/blob/c3add494825b3f9076ebf44550eb1e9b16b3c534/ValvePak/ValvePak/Package.Read.cs)): magic `0x55AA1234`, version, tree size, and for version 2 four more `u32` section sizes (L175-213). The tree is type / directory / file names, each list ending in an empty string; each file has 18 bytes: CRC32, preload size, archive index, offset, length, `0xFFFF` (L340-420). Archive index `0x7FFF` means the data is in the `_dir.vpk` after the tree; otherwise it's `<name>_NNN.vpk`.
- **Compiled resource** ([`Resource.cs`](https://github.com/ValveResourceFormat/ValveResourceFormat/blob/8e8d5d966d79da430c93f6f293162dfce01ef7a0/ValveResourceFormat/Resource/Resource.cs) L215-290): file size, header version 12, version, block offset, block count; each block is a 4-char type and an offset (relative to that field) and size.
- **Material** (`.vmat_c`, [`Material.cs`](https://github.com/ValveResourceFormat/ValveResourceFormat/blob/8e8d5d966d79da430c93f6f293162dfce01ef7a0/ValveResourceFormat/Resource/ResourceTypes/Material.cs)): the DATA block is binary KeyValues3 ([`BinaryKV3.cs`](https://github.com/ValveResourceFormat/ValveResourceFormat/blob/8e8d5d966d79da430c93f6f293162dfce01ef7a0/ValveResourceFormat/Resource/ResourceTypes/BinaryKV3.cs)): magic `KV3` + version 1-5, a format GUID, then a compression method: 0 none, 1 LZ4, 2 zstd, 4 z3 (L20-35, L424-470).
- **Texture** (`.vtex_c`, [`Texture.cs`](https://github.com/ValveResourceFormat/ValveResourceFormat/blob/8e8d5d966d79da430c93f6f293162dfce01ef7a0/ValveResourceFormat/Resource/ResourceTypes/Texture.cs) L503-620): version 1, flags, reflectivity, width, height, depth, format (`VTexFormat`: DXT1 = 1, BC7 = 20, ATI2N = 21, ATI1N = 27 …), mip count, extra data. Extra data type 4 (`COMPRESSED_MIP_SIZE`) gives the mip compression (0 none, 1 LZ4, 2 zstd) and each mip's compressed size. VRF itself doesn't read zstd mips (L1196-1198).
- **Measured on this install, 2026-11-30** (read-only Python probe, counts only):
  - All 23,404 `.vmat_c` in `pak01_dir.vpk`: KV3 v3, v4 or v5, **all LZ4**. None zstd or uncompressed.
  - 400 `.vtex_c` sampled from pak01: mips LZ4 (314) or uncompressed (86). Formats: DXT1, BC7, ATI1N, ATI2N, RGBA8888. 131 are larger than 1024 px.
  - The map VPKs (de_cache, de_inferno) hold the world and its ~800-900 models but only 7 textures and no materials; materials and nearly all textures are in `pak01`.
- **Conclusion:** Phase 7 needs an LZ4 block decoder and no zstd. (Bevy already compiles `ruzstd` for KTX2, if zstd is ever needed.) *Update, §18.4:* materials and textures need no zstd, but the world nodes that say which material an aggregate fragment uses are zstd. The owner chose Sightline's own zstd decoder (§18.7).

### 18.1 LZ4 decoder (checked 2026-11-30)

The owner asked for Sightline's own LZ4 decoder first, with `lz4_flex` as the fallback. It is `sightline_source2::lz4`, with no dependencies.

- **Format source:** [`doc/lz4_Block_format.md`](https://github.com/lz4/lz4/blob/a3fefb733cc3506be4087ac77e85e09bccae83ab/doc/lz4_Block_format.md) at lz4 commit `a3fefb7`. A token's high 4 bits are the literal length and its low 4 bits plus 4 (`minmatch`) the match length. For either, 15 means more bytes follow, added while they are 255. Literals are followed by a 2-byte little-endian offset (0 is invalid). Match bytes are copied one at a time, so a match may be longer than its offset. The last sequence is literals only. The spec lets a decoder reject blocks that break its other end-of-block rules (last 5 bytes literals, last match 12 bytes before the end); Sightline doesn't enforce those.
- **Sizes:** an LZ4 block doesn't carry its decompressed size. KV3 gives it in its header and textures give it through the mip size. VRF fails unless the block produces exactly that many bytes ([`BinaryKV3.cs` L265-276](https://github.com/ValveResourceFormat/ValveResourceFormat/blob/8e8d5d966d79da430c93f6f293162dfce01ef7a0/ValveResourceFormat/Resource/ResourceTypes/BinaryKV3.cs#L265-L276), [`Texture.cs` L1182-1215](https://github.com/ValveResourceFormat/ValveResourceFormat/blob/8e8d5d966d79da430c93f6f293162dfce01ef7a0/ValveResourceFormat/Resource/ResourceTypes/Texture.cs#L1182-L1215)), and so does Sightline.
- **Raw mips:** a mip whose compressed size is not smaller than its real size is stored raw (`Texture.cs` L1190-1194). Mips are stored smallest first, right after the DATA block (L1151-1173, L383).
- **KV3 layout:** from version 2 on, the header carries a compression frame size, and every LZ4 material on this install has 16384. Version 5 has two LZ4 buffers. Binary blobs are split into frames of up to that size, chained so that a frame may refer back to earlier ones (`BinaryKV3.cs` L770-791). `decompress_append` keeps what is already in the output as history for that. 297 of the 23,404 materials have blobs.
- **Checked on this install, 2026-11-30:** the blocks were dumped to a local scratch file (never the repo) and compared byte for byte with `lz4_flex` 0.14.2 in a scratch project outside the workspace. The dump held all 23,404 materials' KV3 buffers (23,404 buffer 1 and 13,421 buffer 2) and every LZ4 mip of 487 random 2D textures (928 mips). All 37,753 blocks (868.8 MiB out) decoded identically, with exact sizes. 3,000 round trips through `lz4_flex`'s compressor also matched.
  - **Speed:** about 850 MiB/s in a release build, against about 1,740 MiB/s for `lz4_flex`'s safe decoder. That is about 0.13 s for Phase 7's estimated 108 MiB of textures.
  - **Not yet checked on real data:** chained blob frames. History is covered by unit tests only.

### 18.2 Packages, resources and KV3 (checked 2026-11-30)

`sightline_source2::{vpk, resource, kv3}`. The readers follow VRF's 21.2 tag, [`6203e8a`](https://github.com/ValveResourceFormat/ValveResourceFormat/tree/6203e8aed537caa6cc3c9326eaf58d0163d45aac/ValveResourceFormat), which is newer than `8e8d5d9` above. KV3, materials, mesh names and textures follow `6203e8a`; the resource and model readers were written against `8e8d5d9` (their fields are the same in both).

- **VPK:** as §18 above. `vpk::Vpk` reads the tree once and reads a file's bytes from the `_dir.vpk` or its numbered archive on demand; nothing is unpacked to disk.
- **Resource:** as §18 above. `Resource::block(b"DATA")` and `block_at(index)` (models address their embedded meshes by block index).
- **KV3** ([`BinaryKV3.cs`](https://github.com/ValveResourceFormat/ValveResourceFormat/blob/6203e8aed537caa6cc3c9326eaf58d0163d45aac/ValveResourceFormat/Resource/ResourceTypes/BinaryKV3.cs)): versions 1-5, uncompressed, LZ4 (§18.1) or zstd (§18.7). Header `ReadHeader` L424-518, buffers and lanes `ReadBuffer` L536-858, values `ReadValue` L1009-1150. A zstd frame with a dictionary and the old `VKV3` form give `Error::Unsupported`. Every material on this install is LZ4 (§18); the world nodes that place aggregate fragments are zstd (§18.4, §18.8).

### 18.3 Materials and models (checked 2026-11-30)

- **Material** ([`Material.cs`](https://github.com/ValveResourceFormat/ValveResourceFormat/blob/6203e8aed537caa6cc3c9326eaf58d0163d45aac/ValveResourceFormat/Resource/ResourceTypes/Material.cs) L130-170): `m_shaderName`; `m_textureParams`, `m_intParams`, `m_floatParams`, `m_vectorParams` and `m_intAttributes`, each entry `m_name` plus `m_pValue` / `m_nValue` / `m_flValue` / `m_value`. The colour texture is `g_tColor`, or `g_tColor1` on layered shaders (the first layer; Sightline doesn't blend layers). Tools materials (`F_` tools attributes, `materials/tools/`) are left out, as VRF's exporter does.
- **Model** (`.vmdl_c`, `Model.cs`, `ModelLodInfo.cs`, `Mesh.cs`): embedded meshes from the `CTRL` block, referenced meshes from `DATA.m_refMeshes`, LOD masks `m_refLODGroupMasks` (only the lowest LOD is exported), material groups (skins) `m_materialGroups`, and a mesh's draw calls `m_sceneObjects[].m_drawCalls[].m_material`. Field list at the top of `model.rs`.

### 18.4 Which material each map mesh has (checked 2026-11-30)

Source2Viewer-CLI exports maps geometry-only (§3), so the glb has POSITION, NORMAL, TEXCOORD_0 and TANGENT on every primitive but no `materials`. The material is found again from the mesh name, which VRF builds in [`GltfModelExporter.cs`, `GltfModelExporter.Mesh.cs` and `GltfModelExporter.World.cs`](https://github.com/ValveResourceFormat/ValveResourceFormat/tree/6203e8aed537caa6cc3c9326eaf58d0163d45aac/ValveResourceFormat/IO/Gltf):

- Embedded mesh `{model stem}.{mesh name}`; referenced mesh `{vmesh stem}`. Then `.{skin}` for a non-default material group, then `.{material stem}` or `.{material stem}@{draw call}` per world-node material override.
- Primitives are the mesh's draw calls in order, minus tools materials. Sightline checks the glb's primitive count against that list and refuses a mismatch.
- Aggregates (merged world geometry) are `{model stem}_fragment{n}`, one primitive each. Which draw call a fragment draws is `m_nDrawCallIndex` in the world node, which CS2 stores zstd-compressed; Sightline reads it (§18.8). Where the world doesn't say, a fragment's material is known only when all the aggregate's draw calls share one material; otherwise it is ambiguous and stays untextured.
- `map_mesh` tags each spawned primitive with `MapPrimitive { mesh, primitive }` (glTF indices) in bevy_gltf's `on_spawn_mesh_and_material` hook, and keeps TEXCOORD_0 in its compacted meshes.
- The glb's JSON chunk is read alone (12-byte header, then chunk length and type `JSON`: [glTF 2.0 §4.4](https://registry.khronos.org/glTF/specs/2.0/glTF-2.0.html#binary-gltf-layout)), so the background read never loads the geometry a second time.

### 18.5 Textures and how they are drawn (checked 2026-11-30)

- **Layout** ([`Texture.cs`](https://github.com/ValveResourceFormat/ValveResourceFormat/blob/6203e8aed537caa6cc3c9326eaf58d0163d45aac/ValveResourceFormat/Resource/ResourceTypes/Texture.cs): `Read` L505-620, `CalculateBufferSizeForMipLevel` L1067-1129, `SkipMipmaps` L1131-1156, `ReadTexture` L1158-1200): header in `DATA` (version, flags, reflectivity, width, height, depth, format, mip count, extra data); mip sizes and compression from extra data type 4; pixel data after the `DATA` block, smallest mip first, each raw or one LZ4 block. Full field list at the top of `texture.rs`.
- **Formats drawn:** DXT1 → `Bc1RgbaUnormSrgb`, DXT5 → `Bc3RgbaUnormSrgb`, BC7 → `Bc7RgbaUnormSrgb`, RGBA8888 → `Rgba8UnormSrgb`, BGRA8888 → `Bgra8UnormSrgb`. sRGB because glTF base colour textures are sRGB and VRF's glTF export writes the colour texture as base colour. BC formats are used only when the GPU reports them (`CompressedImageFormatSupport`); otherwise those textures are skipped, never decoded on the CPU.
- **Skipped:** cubemaps and volumes, textures the `RED2` block marks as YCoCg (`RetrieveCodecFromResourceEditInfo` L1451-1520), and BC textures whose largest kept mip isn't a multiple of 4 px. None were skipped on de_cache or de_inferno.
- **Size:** the largest mip within 1024 px down to the smallest, as stored. The full chain is about 4/3 of the top mip, so 119 MiB of top mips is 159 MiB uploaded on de_cache.
- **Surface** ([`GltfModelExporter.Material.cs`](https://github.com/ValveResourceFormat/ValveResourceFormat/blob/6203e8aed537caa6cc3c9326eaf58d0163d45aac/ValveResourceFormat/IO/Gltf/GltfModelExporter.Material.cs) L72-112; blend state as VRF guesses it without the game's shaders, [`ShaderDataProvider.cs`](https://github.com/ValveResourceFormat/ValveResourceFormat/blob/6203e8aed537caa6cc3c9326eaf58d0163d45aac/ValveResourceFormat/IO/ShaderDataProvider.cs) `GetBlendState` L817-862, `GetIntAttributes` L933-970): alpha test → `AlphaMode::Mask(g_flAlphaTestReference)`, translucent → `Blend`, else `Opaque`; `F_RENDER_BACKFACES` → double-sided, no culling; `F_UNLIT` → unlit; `g_vColorTint` (sRGB, white by default) → base colour. Roughness 1, metallic 0: only colour is read (the plan's option A).
- **Memory:** images are `RenderAssetUsages::RENDER_WORLD`, so the main world drops the bytes once they are on the GPU.

### 18.6 Measured on this install (2026-11-30)

`--demo … --tick 12000 --screenshot`, under the 6 GB watchdog, textures on and off (the off runs set `map_textures: false` in a copy of the settings, then put the file back). "Before zstd" is the first Phase 7 build; "with world nodes" reads fragments' draw calls (§18.8).

| Map | Build | Primitives textured | Unresolved | Material without colour texture | Aggregates read | Textures | Uploaded | Read | Peak private |
|---|---|---|---|---|---|---|---|---|---|
| de_cache | before zstd, debug | 4,494 / 5,246 (86 %) | 627 | 125 | — | 161 | 158.9 MiB | 1.6-1.9 s | off 2.21, on 2.45 GB |
| de_cache | with world nodes, debug | 5,121 / 5,246 (97.6 %) | 0 | 125 | 295 | 161 | 158.9 MiB | 1.9-2.7 s | on 2.40-2.44 GB |
| de_cache | with world nodes, release | 5,121 / 5,246 (97.6 %) | 0 | 125 | 295 | 161 | 158.9 MiB | 2.1 s | on 2.38 GB |
| de_inferno | before zstd, debug | 5,145 / 6,757 (76 %) | 1,486 | 126 | — | 272 | 241.9 MiB | 2.1-2.4 s | off 3.75, on 4.00 GB |
| de_inferno | with world nodes, debug | 6,631 / 6,757 (98.1 %) | 0 | 126 | 365 | 274 | 244.6 MiB | 3.1-3.4 s | on 4.25-4.26 GB |
| de_inferno | with world nodes, release | 6,631 / 6,757 (98.1 %) | 0 | 126 | 365 | 274 | 244.6 MiB | 2.8 s | on 4.19 GB |

- No texture was skipped on either map.
- The read runs on its own thread while the map loads. In the release runs it finished 1.2 s before the geometry on de_inferno, and 0.35 s after it on de_cache, so de_cache shows grey for a moment before the textures appear.
- The 125 / 126 primitives without a colour texture are glass, a lamp's glass (110 on de_inferno), `materials/dev/black_simple.vmat` and a fountain's water: shaders that have no `g_tColor`. They kept the plain material until §41.5.
- The large flat grey surface near the top of the de_inferno screenshot at this tick is none of these. It stays grey however its primitive is textured (checked by giving every untextured primitive, and every `background`/`backdrop`/sky material, another texture: it didn't change), and it is grey with textures off too. Not yet identified.
- A fallback that textured an ambiguous fragment when every candidate looked the same (same colour texture and surface) textured 0 fragments on both maps, and was removed.

### 18.7 zstd decoder (checked 2026-11-30)

The owner chose Sightline's own zstd decoder over `ruzstd`. It is `sightline_source2::zstd`, with no dependencies.

- **Format source:** [`doc/zstd_compression_format.md`](https://github.com/facebook/zstd/blob/f8745da6ff1ad1e7bab384bd1f9d742439278e99/doc/zstd_compression_format.md) at zstd v1.5.7 ([`f8745da`](https://github.com/facebook/zstd/tree/f8745da6ff1ad1e7bab384bd1f9d742439278e99)). Frames (magic `0xFD2FB528`, header, blocks, optional checksum), skippable frames, raw / RLE / compressed blocks, literals (raw, RLE, Huffman in 1 or 4 streams, new or repeated tree), sequences (FSE with predefined, RLE, new or repeated tables), repeat offsets. The module doc of `zstd.rs` lists it section by section.
- **Checksum:** the low 4 bytes of XXH64 with seed 0, from [`doc/xxhash_spec.md`](https://github.com/Cyan4973/xxHash/blob/e626a72bc2321cd320e953a0ccf1584cad60f363/doc/xxhash_spec.md) at xxHash v0.8.3 ([`e626a72`](https://github.com/Cyan4973/xxHash/tree/e626a72bc2321cd320e953a0ccf1584cad60f363)). Checked when the frame has one.
- **Not supported:** dictionaries (a non-zero `Dictionary_ID` is refused with `Unsupported`).
- **Sizes and safety:** as with LZ4, the caller gives the exact output size (from the KV3 header) and anything else is an error, as in VRF's `DecompressZSTD`. Every size is checked against the input left; a match may not reach back before its frame's start; bad input gives an error, never a panic.
- **Spec erratum:** the worked example in `Huffman-coded Streams` gives the stream `00010000 00001101` for `ABEF`, but under the code table the same document derives just above it, that stream reads `ABFE`. Sightline follows the table; the unit test `huffman_example` uses the corrected stream. The real data below agrees with the table.
- **KV3 with zstd** ([`BinaryKV3.cs`](https://github.com/ValveResourceFormat/ValveResourceFormat/blob/6203e8aed537caa6cc3c9326eaf58d0163d45aac/ValveResourceFormat/Resource/ResourceTypes/BinaryKV3.cs)): before version 5, buffer 1's zstd stream decodes to buffer 1 followed by the blobs (L172-176). In version 5 each buffer is its own stream (L279-298), and the blobs are one more stream of `total - compressed buffer 1 - compressed buffer 2` bytes (L301-362, L800-822); the blob frame-size list must be empty.
- **Checked on this install, 2026-11-30:** every zstd KV3 block in all 42 map VPKs and `pak01_dir.vpk` (165,550 files scanned) was decoded by Sightline and, in a scratch project outside the workspace, by `ruzstd` 0.9.1, with XXH64 compared against `twox-hash`. 171 zstd KV3 blocks (vmdl_c 138, vwnod_c 14, vdata_c 12, vents_c 3, vnmclip_c 2, vphys_c 2; KV3 v3 1, v4 29, v5 141), 404 frames, 539.5 MB in, 1,564.5 MB out:
  - all 404 frames identical to `ruzstd`, and all 171 whole blocks; XXH64 identical on all 404;
  - `kv3::parse` succeeded on all 171;
  - 6.45 s for Sightline against 8.68 s for `ruzstd` (release);
  - 8,080 randomly corrupted frames: 8,076 errors, 4 still decoded (harmless bit flips), 0 panics.

### 18.8 Aggregate fragments from world nodes (checked 2026-11-30)

`sightline_source2::world` reads the world; `mesh_names::Resolver::read_world` uses it.

- **World** ([`World.cs` L45-48](https://github.com/ValveResourceFormat/ValveResourceFormat/blob/6203e8aed537caa6cc3c9326eaf58d0163d45aac/ValveResourceFormat/Resource/ResourceTypes/World.cs#L45-L48)): `maps/{map}/world.vwrld_c`, DATA `m_worldNodes[].m_worldNodePrefix`; each node is `{prefix}.vwnod_c` ([`GltfModelExporter.World.cs` L35-50](https://github.com/ValveResourceFormat/ValveResourceFormat/blob/6203e8aed537caa6cc3c9326eaf58d0163d45aac/ValveResourceFormat/IO/Gltf/GltfModelExporter.World.cs#L35-L50)). de_cache has one node.
- **Aggregates** ([`GltfModelExporter.World.cs` L290-310](https://github.com/ValveResourceFormat/ValveResourceFormat/blob/6203e8aed537caa6cc3c9326eaf58d0163d45aac/ValveResourceFormat/IO/Gltf/GltfModelExporter.World.cs#L290-L310), [`WorldNode.cs`](https://github.com/ValveResourceFormat/ValveResourceFormat/blob/6203e8aed537caa6cc3c9326eaf58d0163d45aac/ValveResourceFormat/Resource/ResourceTypes/WorldNode.cs)): `m_aggregateSceneObjects[]`, each with `m_renderableModel` and `m_aggregateMeshes[].m_nDrawCallIndex`. The glb mesh name uses the model's file name without extension.
- **Fragments** ([`GltfModelExporter.Mesh.cs` `AggregateCreateFragments` L569-690](https://github.com/ValveResourceFormat/ValveResourceFormat/blob/6203e8aed537caa6cc3c9326eaf58d0163d45aac/ValveResourceFormat/IO/Gltf/GltfModelExporter.Mesh.cs#L569-L690)): fragment `n` is `m_aggregateMeshes[n - 1]` and draws `drawCalls[m_nDrawCallIndex]`, where `drawCalls` is every `m_sceneObjects[].m_drawCalls[]` of the model's single embedded mesh, else its single referenced mesh in the lowest LOD. If the first entry has no `m_nDrawCallIndex` (Aperture Desk Job's layout) VRF exports the model whole; Sightline leaves such aggregates out. Tools draw calls aren't exported.
- **Several aggregates, one model:** every aggregate of a model exports `{stem}_fragment{n}` under the same name, so Sightline collects the material of entry `n` from all of them; one material → textured, several → ambiguous. Both maps had none ambiguous.
- **Not done:** the optional per-fragment `m_vTintColor` VRF applies is ignored.
- **Result:** unresolved primitives went from 627 to 0 on de_cache and from 1,486 to 0 on de_inferno (§18.6).

## 19. Phase 8: posed player models (checked 2026-11-30)

The owner first approved level 1 (the default CT and T agents in one fixed pose, turned by yaw), then plan v2: each player's own agent (falling back to the team default, then capsules), posed first, then movement clips driven by the demo (§19.7-§19.8), team colours now and textures later, body yaw from `m_angRotation` plus crouch. Weapons are not approved.

### 19.1 Which models

- CS2's default agents are in `scripts/items/items_game.txt` (in `pak01_dir.vpk`), `customplayer_ct_map_based` and `customplayer_t_map_based` (L18431-18455 on this install): `model_player` is `agents/models/ctm_sas/ctm_sas.vmdl` for CT and `agents/models/tm_phoenix/tm_phoenix.vmdl` for T.
- The real models are under `agents/models/` (92 `.vmdl_c` in 14 folders). `characters/models/*` exports as a 3.7 KB stub with one unnamed mesh.

### 19.2 Export with Source2Viewer-CLI 21.2

Options from `Source2Viewer-CLI.exe --help` (21.2): `-i <pak01_dir.vpk> -f agents/models/ctm_sas/ctm_sas.vmdl_c -o <out>.glb --gltf_export_format glb`, plus `--gltf_animation_list "<clip>,<clip>"` (implies `--gltf_export_animations`).

| Export | Size | Time | Contents |
|---|---|---|---|
| ctm_sas, no animations | 1.6 MB (+0.8 MB `_physics.glb`) | ~0.5 s | 5 meshes (`thirdperson_body` 4 primitives, `thirdperson_default_gloves`, `firstperson_default_gloves_arms`, `firstperson_sleeves`, `defusekit`), 100 nodes, 1 skin of 94 joints, no morph targets |
| ctm_sas, every animation | 318 MB | — | 2,192 clips, 66 skins: weapon models come along. Not usable. |
| ctm_sas, 4 named clips | 2.1 MB | — | 2 skins: one more unnamed mesh comes along, skinned to a 3-joint `weapon`, `weapon_offset`, `econ` skeleton (a weapon slot, not identified further) |
| tm_phoenix, 3 named clips | 1.7 MB | — | 4 meshes (no defuse kit), 86 joints |

- Same exporter as the maps (§3, `coords`): metres, Y up, Source +x forward → glTF +Z. Feet at the origin (ankles 0.11 m up), head joint at 1.80 m in the bind pose. So a player is placed with `coords::source_to_world(feet)` and turned about world Y by the yaw, through `coords`.
- The bind pose has the arms out sideways (hands at x ±0.53 m, 1.12 m up), so the model needs a clip to look like a player.
- Only `thirdperson_body` and `thirdperson_default_gloves` should be drawn; the first-person meshes and the defuse kit are hidden by mesh name.

### 19.3 Which clips give a pose

First frame of each clip, joint world positions worked out from the glb (scratch script, forward kinematics):

| Clip | Decoded? | Pose |
|---|---|---|
| `animation/anims/world/knife/default_ct/idle_default_ct`, `default_t/idle_default_t`, `idle_crouch_default_ct` | **No**: every rotation is identity and every translation zero, so the skeleton collapses to one point | — |
| `animation/anims/world/rifle/_default_rifle/idle_rifle` | Yes (88 of 94 rotations non-identity) | Holding a rifle: hands forward at 1.42-1.47 m, head 1.63 m, feet staggered |
| `animation/anims/world/rifle/_default_rifle/idle_crouch_rifle` | Yes | Crouched with a rifle: head 1.19 m, pelvis 0.71 m |
| `animation/anims/ui_anims/main_menu/ct/ct_main_menu_knife_idle`, `.../t/t_main_menu_knife_idle` | Yes | Standing at ease, hands at the sides (±0.36 m, 1.04-1.09 m up), head 1.78 m |
| `tools_preview` (in the model) | Yes | Same as `idle_rifle` |

- Why the default knife idles come out empty wasn't investigated; they may only be meant as one layer of the animation graph.
- The extra weapon-slot mesh can be hidden, since Sightline draws only the two third-person meshes by name.

### 19.4 Crouch from the demo

- awpy 3.3.1's `PlayerState::is_crouched` is `m_pMovementServices.m_bDucked`, "whether the player is fully crouched" ([`datasets.rs` L1022, L2726-2727, L3181](https://docs.rs/crate/awpy/3.3.1/source/src/datasets.rs)). Sightline doesn't keep it yet; keeping it changes the timeline cache format (one more field per sample, so the version goes up and old caches are rebuilt).

### 19.5 Each player's own agent, body direction and animation (checked 2026-11-30)

The owner asked whether the demo can drive each player's actual model and what it does. Checked on a real de_cache demo with awpy 3.3.1 (scratch probe printing entity fields; no names or SteamIDs printed).

**Which agent each player wears: yes.**

- Each `CCSPlayerController` has `m_nPawnCharacterDefIndex`, the item definition index of the agent. demoparser2 reads the same field as its `agent_skin` ([`prop_controller.rs`](https://github.com/LaihoE/demoparser/blob/0f587c692e781d9aa4244660025c62d70e86d045/src/parser/src/first_pass/prop_controller.rs) maps `CCSPlayerController.m_nPawnCharacterDefIndex`; [`collect_data.rs` L725-738](https://github.com/LaihoE/demoparser/blob/0f587c692e781d9aa4244660025c62d70e86d045/src/parser/src/second_pass/collect_data.rs#L725-L738) `find_agent_skin` looks it up in its item table). Unused and spectator controllers hold 65535.
- The index is looked up in `items_game.txt` (§19.1). Agent numbers are shared with stickers and other items in other sections, so only an `items` entry with a `model_player` key counts. On the test demo the six indices gave `customplayer_t_map_based` (5036, L18429), `customplayer_ct_map_based` (5037, L18448), `customplayer_ctm_fbi_variantf` (5305, L153842), `customplayer_ctm_st6_variantk` (5400, L153944), `customplayer_tm_professional_varf` (4726, L154559) and `customplayer_tm_professional_vari` (4732, L154743); line numbers are for this install's file. 302 entries in the file have `model_player`.
- Other agents export like the defaults (§19.2): `ctm_fbi_variantf` 2.2 MB, `tm_professional_varf` 2.6 MB with `idle_rifle,idle_crouch_rifle`, same mesh names, 90-93 joints, and the same rifle pose (head 1.63 m standing).
- Not used: the pawn's `CBodyComponent.m_skeletonInstance.m_modelState.m_hModel` is a 64-bit resource handle. No string table holds the model path, and the hash function isn't documented, so it isn't decoded (guessing was tried and dropped).
- The pawn also has `m_MeshGroupMask`, `m_nBodyGroupChoices` and `m_materialGroup`, which vary per player. What they select on each agent wasn't worked out.

**Body direction: yes.** The pawn's `CBodyComponent.m_skeletonInstance.m_angRotation` is the body's own rotation. Its yaw differs from `m_angEyeAngles` (the body lags the view), so it is what the model should turn by.

**Exact animation: no.**

- No bone poses are networked. The pawn's `CBodyComponent.m_animationController` holds the state of Valve's AnimGraph 2: `m_hGraphDefinitionAG2`, `m_SerializePoseRecipeAG2Dynamic` and per-slot `m_SerializePoseRecipeAG2Slots.N.m_topology` (binary blobs), `m_nSerializePoseRecipeVersionAG2` = 65539, `m_nAnimationAlgorithm` = 2, `m_hSequence` = 0, and a second slot named `active_weapon`.
- That is the input to the game's own animation graph, an undocumented binary format. Replaying it would mean reverse-engineering and running Valve's graph, so it is out of reach.

**Approximate animation: possible.** The agent models carry the game's own movement clips (2,192 clips in `tm_phoenix`, 975 under `world/`). Under `world/rifle/_default_rifle/` there are 8-direction `walk_*_rifle`, `run_*_rifle` and `crouch_*_rifle` (crouch-walk) clips, plus jumps, ladders and per-weapon idles. `run_n_rifle` (0.73 s), `walk_n_rifle` (1.00 s) and `crouch_n_rifle` (0.80 s) decode with moving legs; their `root_motion` doesn't move, so the clip plays in place. The demo gives the inputs to choose and drive them: position over time (speed and direction against the body yaw), crouch (§19.4), on ground or not, and the active weapon.

**Kept in the timeline (Phase 8 step 1).** Each `PlayerSample` now holds `body_yaw` (the pawn's `m_angRotation` yaw, read in a second pass over the demo with awpy's `map_segments`/`decode_segment`, since awpy's own player-state reader is private), `agent` (`m_nPawnCharacterDefIndex`, 65535 stored as "none"), `crouched` (`m_bDucked`, §19.4) and `airborne` (awpy's `is_jumping`, `FL_ONGROUND` clear). Cache format 3. On the two test demos the agent was known for every living pose; the body yaw differed from the eye yaw by more than 1° in 30% (de_cache) and 48% (de_inferno) of poses. The second pass took 0.42 s and 0.07 s in release.

### 19.6 Reading the item list (KeyValues 1 text)

`items_game.txt` is KeyValues 1 text. There's no CS2 source for its reader, so Sightline's reader (`sightline_source2::items`) follows Valve's published Source 1 reader, source-sdk-2013 at commit `3e957b70b167929f120360115d359d1ecb4c1699`:

- [`KeyValues::ReadToken`, KeyValues.cpp L538-622](https://github.com/ValveSoftware/source-sdk-2013/blob/3e957b70b167929f120360115d359d1ecb4c1699/src/tier1/KeyValues.cpp#L538-L622): skip whitespace and comments in a loop; a `"` starts a quoted string (`GetDelimitedString`, escapes only when `m_bHasEscapeSequences`, which is false by default, [L462](https://github.com/ValveSoftware/source-sdk-2013/blob/3e957b70b167929f120360115d359d1ecb4c1699/src/tier1/KeyValues.cpp#L462)); `{` and `}` are one-character tokens; any other token runs until `"`, `{`, `}`, whitespace or NUL, and a `[` followed by `]` in it marks a conditional. Tokens are capped at `KEYVALUES_TOKEN_SIZE` = 4096 ([L44](https://github.com/ValveSoftware/source-sdk-2013/blob/3e957b70b167929f120360115d359d1ecb4c1699/src/tier1/KeyValues.cpp#L44)); Sightline doesn't cap them.
- [`CUtlBuffer::EatCPPComment`, utlbuffer.cpp L421-442](https://github.com/ValveSoftware/source-sdk-2013/blob/3e957b70b167929f120360115d359d1ecb4c1699/src/tier1/utlbuffer.cpp#L421-L442): only `//` to the end of the line. No block comments.
- [Top-level load, KeyValues.cpp L2262-2345](https://github.com/ValveSoftware/source-sdk-2013/blob/3e957b70b167929f120360115d359d1ecb4c1699/src/tier1/KeyValues.cpp#L2262-L2345): `#include` and `#base` (case-insensitive) take a file name and load another file; otherwise a key, an optional conditional, then `{`.
- [`RecursiveLoadFromBuffer`, KeyValues.cpp L2440-2615](https://github.com/ValveSoftware/source-sdk-2013/blob/3e957b70b167929f120360115d359d1ecb4c1699/src/tier1/KeyValues.cpp#L2440-L2615): every key makes a new node, so repeated keys are kept as peers in order (`FindKey` returns the first). A conditional may stand before a value or `{`, or right after a text value; `m_bEvaluateConditionals` is true by default ([L463](https://github.com/ValveSoftware/source-sdk-2013/blob/3e957b70b167929f120360115d359d1ecb4c1699/src/tier1/KeyValues.cpp#L463)) and a false one drops the key. An empty key or a `}` as a value ends the block with an error. Text values are typed as int, float, 64-bit hex or string; Sightline keeps text.

Where Sightline differs, on purpose: conditionals are skipped and the entry kept (not evaluated); `#base`/`#include` are refused as unsupported; an empty key, a `}` value or an unclosed block or string is an error, not a partial read; a UTF-8 byte order mark is skipped; nesting deeper than 64 is refused. This install's `items_game.txt` (8.8 MB, 284,754 lines, 731 top-level sections under `items_game`) has no conditionals, no `#base`/`#include`, no backslashes and no comments, and has two `items` sections (L4725 and L41546), so both are read.

**Which items are agents.** `model_player` alone isn't enough: 302 entries have one, 47 in `prefabs` and 255 in `items`, and 104 of those are weapons, knives, gear, cases and capsules (e.g. `weapon_knife` names a weapon model). Agents are the items whose `prefab` chain reaches `customplayer` (L4454), directly (78) or through `customplayertradable` (63, L4498, whose prefab is `customplayer`). A `prefab` value can list several names separated by spaces. That gives 141 agents, every model present in `pak01_dir.vpk`; reading the 8.8 MB file from the VPK and parsing it takes about 65 ms in release. All 12 agent numbers seen on the two test demos (4712, 4726, 4727, 4732, 4734, 5036, 5037, 5108, 5305, 5400, 5405, 5602) resolve to `agents/models/.../*.vmdl`, and their `used_by_classes` gives the side.

### 19.7 Player models in the app (Phase 8)

- **Export.** For each agent a demo needs and the models folder lacks, `player_models` runs Source2Viewer-CLI as in §19.2: `-i <pak01_dir.vpk> -f <model>.vmdl_c -o <models>\<build>-<clip set>\.export\<stem>.glb --gltf_export_format glb --gltf_animation_list <26 clips>`. The clip names are the full names under `animation/anims/world/{rifle,pistol,knife}/_default_<hold>/`, 78 in all (§19.8). The `.export` folder is the CLI's working directory (it appends to `exceptions.txt` there) and is removed afterwards; only `<stem>.glb` is kept, not `_physics.glb`. Limits as the map import (§13): 6 GiB, 20 minutes per model, Cancel.
- **Layout.** `%LOCALAPPDATA%\Sightline\models\<build>-<clip set>\<model path>.glb` (or `models_dir`), the `models://` asset source. `<build>` is the game's patch number from `steam.inf`, so a game update or a new clip set exports again into a new folder.
- **Meshes.** The glb's meshes are named `<model>.<part>`; only `thirdperson_body` and `thirdperson_default_gloves` are drawn (§19.2), textured from the VPK (§19.9) or in team colours. A weapon's meshes in its default mesh groups are drawn too (§19.10).
- **Placement.** Feet at `coords::source_to_world(position)`, turned by the body yaw (`m_angRotation`, §19.5) through `coords`; the model's forward is Source +X (§19.2).
- **Measured.** 9 agents with 26 clips each exported in 17.3 s, 38 MB in all; the CLI peaked at 0.3 GB, the app at about 2.5 GB. bevy_gltf warns about the unknown vertex attributes `_COLOR_1` and `_TEXCOORD_2`, which aren't used.

### 19.8 Which movement clip, from the demo (checked 2026-11-30)

CS2's rifle locomotion graph is `animation/graphs/worldmodel/worldmodel_locomotion.vnmgraph+rifle.vnmgraph_c` in `pak01_dir.vpk`, binary KV3 (§18.2), dumped with Sightline's own reader (`kv3dump` example). Its standing movement is a `CNmBlend2DNode` (node 236) over two parameters, forward and left speed, Source units a second, whose 17 samples are the clips at the speeds they were authored for:

| Sample | (forward, left) |
|---|---|
| idle (through a `CNmDurationScaleNode`, clip `m_flSpeedMultiplier` 0.167) | (0, 0) |
| run n, ne, e, se, s, sw, w, nw | (225, 0), (159, −159), (0, −225), (−159, −159), (−225, 0), (−159, 159), (0, 225), (159, 159) |
| walk n … nw | (136, 0), (96, −96), (0, −136), (−96, −96), (−136, 0), (−96, 96), (0, 136), (96, 96) |

So `e` is the player's right (negative left) and the diagonals are at the same speed as the straight clips (159, 159 is 225 long). Crouched movement is a second Blend2D (node 257) with 9 samples: crouch idle (speed multiplier 0.167) at (0, 0), and crouch-walk n … nw at (96, 0), (67, −67), (0, −96), (−67, −67), (−96, 0), (−67, 67), (0, 96), (67, 67). The movement clips are in place (`root_motion` doesn't move): run 0.733 s, walk 1.00 s, crouch-walk 0.80 s.

What Sightline does (`sightline_app::locomotion`), deterministic per tick:

- **Velocity** from the timeline: the horizontal displacement between the samples `VELOCITY_WINDOW` = 4 ticks either side of the playhead, per second of demo time; zero across a teleport (a step over 256 units) or a death or respawn.
- **Clip.** Slower than 10 units/s: idle (crouched or not). Crouched: crouch-walk. Standing: run at or above 180.5 (halfway between walk 136 and run 225), else walk. Direction: the velocity in the body's frame (body yaw), rounded to the nearest of eight 45° sectors.
- **Time.** One clip cycle per `speed × duration` units walked, so the feet keep pace with the ground: normalised time is `travelled / (authored speed × duration)` modulo 1. `travelled` is the horizontal distance summed sample to sample since the player spawned or last teleported, worked out when the timeline loads (not cached). Idle plays on demo time at 0.167.
- **Real data** (de_cache, `poses` example): running players move at about 230-250 units/s, walking ones at 110-130, crouch-walking at 54-162; strafing (body-relative direction near 90° or 270°) is common.

Not modelled: blending between neighbouring samples (the graph blends, Sightline picks one clip, so the stride jumps when the clip changes), the graph's sync tracks (foot phase kept across clips), jumps and landings, turning in place, aiming (upper body follows the body yaw, not the view), shooting, reloading and throwing.

**Per hold (checked 2026-12-03).** The pistol and knife graphs (`worldmodel_locomotion.vnmgraph+pistol.vnmgraph_c`, `+knife`) have the same two Blend2D nodes with the same 17 and 9 samples at the same speeds as the rifle's; only the idle's `m_flSpeedMultiplier` differs: 1.0 for pistol and knife, 0.167 for the rifle. Their clips are the same 26 names under `animation/anims/world/pistol/_default_pistol/` and `.../knife/_default_knife/`. Grenades have only idle and crouched idle, so Sightline uses the knife set for everything held in one hand (grenades, the bomb, the Zeus, empty hands). The hold comes from the weapon held (§19.10, `sightline_demo::weapon::hold`): rifles, SMGs, shotguns, snipers and machine guns are Rifle, pistols Pistol, the rest Knife. A clip a model lacks falls back to its hold's idle, then the rifle clip, then the rifle idle. All 78 clips are exported with each agent (clip set `move2`).

### 19.9 Textures on player models (checked 2026-12-03)

The agent glbs are exported without materials (§19.2). Their meshes are named `<model stem>.<vmdl mesh name>` (`ctm_sas.thirdperson_body`), and the primitives of each come in the order of that vmdl mesh's draw calls: for `ctm_sas` the glb's primitives are lenses, head_gasmask, bodylegs, body, the same order as the `.vmdl_c`'s draw calls (read with `sightline-source2::model`, §18.3). So the map's readers (§18.3-§18.5: `mesh_names::Resolver`, `material`, `texture`) find each primitive's material and colour texture in `pak01_dir.vpk` from the mesh name alone. `model_textures` reads them once per set of model files on a background thread, with the map's 1024 px cap, behind View > Map textures; a primitive without a texture keeps its team colour.

### 19.10 Weapons in players' hands (checked 2026-12-03)

- **Which weapon.** awpy's `PlayerState::active_weapon`, which follows the pawn's `m_pWeaponServices.m_hActiveWeapon` and names it by class, refined by item definition where classes are shared (M4A4/M4A1-S, P2000/USP-S, Deagle/R8, MP7/MP5-SD, P250/CZ75). The names are CS2 item names without `weapon_`. Stored per sample as a small number (`sightline_demo::weapon`, append-only list; timeline cache version 6). Every knife is stored as `knife`.
- **Which model.** In `items_game.txt` (§19.6) the item `weapon_<name>` has `model_player` (`weapons/models/ak47/weapon_rif_ak47.vmdl`), on the item or up its `prefab` chain. Every name awpy gives resolves, except `incendiary` (its class name), whose item is `weapon_incgrenade`. Knife skins would each need their own model, so a knife is drawn as the team's default: `weapon_knife_t` for T, `weapon_knife` for CT.
- **Export.** Source2Viewer-CLI as in §19.7, without `--gltf_animation_list` (weapon models have no clips of their own), into the same models folder.
- **Which meshes.** A weapon vmdl has several embedded meshes (the AK: `body_legacy` and `body_hd`) in mesh groups. ValveResourceFormat at [`8e8d5d9`](https://github.com/ValveResourceFormat/ValveResourceFormat/tree/8e8d5d966d79da430c93f6f293162dfce01ef7a0) reads `m_meshGroups`, `m_refMeshGroupMasks` (per mesh) and `m_nDefaultMeshGroupMask` (`ModelData/ModelMeshGroups.cs`); its glTF export (`IO/Gltf/GltfModelExporter.cs`) writes every mesh. The AK's default mask is 1 = group 0 `body_hd`; `body_legacy`'s mask is 2 and `body_hd`'s 1. Rule: draw a mesh when its mask & the default mask is not 0 (`Model::is_mesh_in_default_groups`). If the groups can't be read, every mesh of that weapon is drawn.
- **Attach rule.** The player skeleton (`worldmodel.vnmskel`) has `wpnPivot > wpn`, +X toward `wpnTip`. The weapon model's own `weapon` node goes exactly on the player's `wpn` bone: Sightline makes the weapon scene a child of `wpn` and gives its root the inverse of the `weapon` node's transform relative to the root. Checked against the 26 rifle clips with the AK: the right wrist sits 3.7 in behind the AK's `ag1_hand_r` grip at the same height and the left hand under the handguard, the same in every clip; the AK's `muzzle_flash` is 22.7 in along `weapon_offset` +X.
- **Not modelled.** Aim (the weapon follows the clip, not the view), shots, reloads, throws, skins, stickers and attachments.
- **Swap race (fixed 2026-12-05).** When a player's held weapon changed on the same frame the old weapon's glb finished loading, `sync_weapons` despawned the old weapon and then, still seeing it in its query (commands apply after the system), queued its scene onto it. Bevy's default command error handler panics on an insert into a despawned entity, so scrubbing the timeline could crash (0.1.4 too). Both `sync_models` and `sync_weapons` now skip what they dropped that frame and use `try_insert`/`try_despawn`; the model observers use `try_insert`. Checked by 34 simulated scrubs along the ruler on a dust2 demo (it crashed before the fix).

### 19.11 Highlights from the kills (checked 2026-12-05)

The finder (`sightline_demo::highlights::find`) uses only what the timeline already holds, so the cache format is unchanged. The facts it rests on, from awpy's source ([`awpy` at `3f2a5fc`](https://github.com/pnxenopoulos/awpy/tree/3f2a5fcd5b4e5ce37a82c4779ac9ea12ed79763e/crates/awpy), `crates/awpy`) and from the `kill_weapons` probe over 12 local demos (counts only, no names):

- **Kill weapon names.** The kill event's `weapon` is the CS2 weapon name without `weapon_` (`datasets.rs:724`). **Zeus = `taser`** (`weapons.rs:76`, `CWeaponTaser`). **Not seen in a demo:** no Zeus kill occurs in the 12 demos, so the name is from awpy's source only. A knife kill is any name containing `knife` or `bayonet` (`datasets.rs:242`), which covers every skin's name. Other non-gun names seen: `world`, `planted_c4`, `inferno`, `hegrenade`.
- **Who is the attacker.** `planted_c4` kills have no attacker. `world` kills (fall damage, suicide) have the victim as attacker. So a kill counts only with an attacker different from the victim, on different known teams, and a weapon that is not `world` or `planted_c4`.
- **Kills outside a round.** The kill that decides a round is often exactly at the round's `end_tick`, so the window is the round going live (`freeze_end_tick`, else `start_tick`) up to and including `end_tick`. Some kills fall after `end_tick` (before `official_end_tick`) or in freeze time; they are left out.
- **Airborne.** The attacker's pose at the kill tick has `airborne` for about 2 kills in 800 across the demos. Jump kills are rare; the rule stays as planned and isn't tuned.
- **Alive counts.** A clutch needs who is alive at each tick. The finder takes the players alive at the round's live start and removes each kill's victim in order, so the alive sets agree with the kills it ranks; it doesn't count samples per tick.

Rules (the owner's plan, 2026-12-05). One moment is one player's run of kills in one round, with every tag it earned:

| Tag | Rule |
|---|---|
| Ace | 5 enemies killed in the round |
| 4k, 3k | exactly 4, exactly 3 kills in the round |
| Quick multi-kill | 2 or more kills within 3 s (3.0 s counts) |
| Collateral | 2 kills on the same tick |
| Clutch 1vN | last of their team alive against 2 or more, the round is won by their team, and they got a kill after being alone |
| Jump kill | attacker airborne at a kill |
| Knife, Zeus | tags, not kinds: a kill with one |

Range: 3 s before the first kill (not before the round went live or the player's life began) to 1.5 s after the last, or the tick before the player dies, and never past the tick before `official_end_tick`. Score: each tag has a tier (ace 7000, 4k 6000, clutch 5000, 3k 4000, collateral 3000, quick 2000, jump 1000, knife and Zeus 0) and a small bonus (at most 150) that stacks, plus 40 per enemy for a clutch. A test checks the tier gaps beat the largest bonus sum, so ace > 4k > clutch > 3k holds whatever the tags stack. Ties go to the earlier tick, then the player. A lone Jump, Knife or Zeus kill is a moment of its own, ranked last (`LONE_MINOR_TAGS`).

Kills after death (round 7, 2026-12-05). A grenade or fire can kill after its thrower died. Those kills are left out of the thrower's moment: its kills, tags and range come only from kills before the player's death in that round. A kill on the death tick is left out too, since the life ends the tick before (`Timeline::life_at`). A player whose only kills came after death gets no moment.

Probe: `cargo run -p sightline-demo --example kill_weapons -- <a.dem> [...]`; the real-demo test also prints the finder's counts by tag.

## 20. Installer and HLAE updater (checked 2026-11-30)

The owner chose (2026-11-30) a WiX MSI installed for all users, and an "Install / update HLAE" step built now, with `ureq` (HTTPS) and `ring` (hashes, Ed25519) as direct dependencies. Both were already in `Cargo.lock` (ureq 3.5.2 as a build dependency of `source2-demo-protobufs`, ring 0.17.14 through rustls), so no new crates are downloaded. The OpenPGP part is Sightline's own small reader, limited to what HLAE's signature uses.

### 20.1 What the release API gives (checked 2026-11-30)

- [`GET /repos/advancedfx/advancedfx/releases/latest`](https://docs.github.com/en/rest/releases/releases#get-the-latest-release) returns `tag_name` (`v2.193.2`), `published_at` and `assets[]`. Sightline reads, per asset: `name`, `size`, `digest` (`"sha256:<hex>"`, GitHub's own hash of the uploaded file) and `browser_download_url` (`https://github.com/advancedfx/advancedfx/releases/download/v2.193.2/HLAE_Setup.exe`). The API wants a `User-Agent` header; Sightline sends `Sightline/<version>`.
- v2.193.2 (2026-11-24): `HLAE_Setup.exe` 8,311,282 bytes, SHA-256 `348bd576…eae9`; `HLAE_Setup.exe.asc` 235 bytes.
- **Installed version.** The Uninstall entries under `HKLM\SOFTWARE\WOW6432Node\Microsoft\Windows\CurrentVersion\Uninstall` named "HLAE" and "HLAE Installer" both give `DisplayVersion` `2.193.2` on this machine ("HLAE FFMPEG" is a separate entry, version 1.2.18). Sightline reads them with `reg query <key> /s /f HLAE /d /e` (`/e`: exact match, so "HLAE FFMPEG" is not returned; [`reg query`](https://learn.microsoft.com/en-us/windows-server/administration/windows-commands/reg-query)), under HKLM (WOW6432Node first, then the 64-bit key), and takes the "HLAE" entry, falling back to "HLAE Installer". With no Uninstall entry (HLAE unzipped by hand) it reads `HLAE.exe`'s `ProductVersion` in the HLAE folder through PowerShell's `(Get-Item).VersionInfo`, the path passed in an environment variable rather than spliced into the command. Versions compare as dotted numbers (`v` prefix and any `+commit` or fourth `.0` ignored).

### 20.2 HLAE's signing key (checked 2026-11-30)

- The key registered on the GitHub account that publishes the releases ([`GET /users/{user}/gpg_keys`](https://docs.github.com/en/rest/users/gpg-keys)): key ID `60C1592755AE313F`, created 2024-04-28, expires 2034-04-26, can sign; one subkey (`3529EBC2238D11C2`, ECDH, encryption only).
- Its Public-Key packet body (51 bytes) is pinned in `sightline_hlae::pgp::HLAE_KEYS`: version 4, created `0x662ea0ca`, algorithm 22 (EdDSALegacy), curve OID `2B 06 01 04 01 DA 47 0F 01` (Ed25519Legacy), and an MPI of 263 bits holding `0x40` then the 32-byte public key `b299d945…cfe701`. Its fingerprint, SHA-1 of `0x99 ‖ u16 length ‖ body`, is `7707F41879766E341A2499D360C1592755AE313F`; a unit test recomputes it. The key's User ID packet is not stored or recorded.

### 20.3 OpenPGP: just what the detached signature needs (RFC 9580)

Sources, all [RFC 9580](https://www.rfc-editor.org/rfc/rfc9580):

- **Armor** ([§6.2](https://www.rfc-editor.org/rfc/rfc9580#section-6.2)): `-----BEGIN PGP SIGNATURE-----`, optional `Key: value` headers, a blank line, base64, an optional `=` + base64 CRC-24 line, then the END line. [§6.1](https://www.rfc-editor.org/rfc/rfc9580#section-6.1) says an implementation MUST NOT reject an object whose CRC-24 is missing or wrong, so Sightline skips that line; the signature check is what protects the file.
- **Packet header** ([§4.2](https://www.rfc-editor.org/rfc/rfc9580#section-4.2)): HLAE's `.asc` uses the legacy format (bit 6 clear): tag in bits 5-2, length-type in bits 1-0 (0, 1, 2: a 1-, 2- or 4-octet length; 3, indeterminate, is refused) ([§4.2.2](https://www.rfc-editor.org/rfc/rfc9580#section-4.2.2)). The OpenPGP format (bit 6 set, one-octet, two-octet and five-octet lengths) is also read; partial lengths are refused. Tag 2 is a Signature packet.
- **v4 signature** ([§5.2.3](https://www.rfc-editor.org/rfc/rfc9580#section-5.2.3)): version 4, type (`0x00` binary document), public-key algorithm, hash algorithm, 2-octet hashed subpacket length + data, 2-octet unhashed length + data, the hash's left 16 bits, then the algorithm's fields. HLAE's: algorithm 22, hash 10 (SHA-512), hashed subpackets Issuer Fingerprint (type 33, [§5.2.3.35](https://www.rfc-editor.org/rfc/rfc9580#section-5.2.3.35)) and Signature Creation Time (type 2), unhashed Issuer Key ID (type 16, [§5.2.3.12](https://www.rfc-editor.org/rfc/rfc9580#section-5.2.3.12)). Subpacket lengths ([§5.2.3.7](https://www.rfc-editor.org/rfc/rfc9580#section-5.2.3.7)) are 1, 2 or 5 octets; a type with bit 7 set is critical, and an unknown critical subpacket makes the signature invalid.
- **EdDSALegacy fields** ([§5.2.3.3.1](https://www.rfc-editor.org/rfc/rfc9580#section-5.2.3.3.1)): two MPIs, R and S, each the native 32-octet string with leading zero octets dropped by the MPI encoding, so each is left-padded back to 32 and the Ed25519 signature is `R ‖ S` ([RFC 8032](https://www.rfc-editor.org/rfc/rfc8032#section-5.1.6)). HLAE's R is 255 bits and S 254 bits, both 32 octets. The hash must be at least 256 bits ([§5.2.3.3](https://www.rfc-editor.org/rfc/rfc9580#section-5.2.3.3)); Sightline accepts SHA-256, SHA-384 and SHA-512 (IDs 8, 9, 10, [§9.5](https://www.rfc-editor.org/rfc/rfc9580#section-9.5)).
- **What is hashed** ([§5.2.4](https://www.rfc-editor.org/rfc/rfc9580#section-5.2.4)): the file bytes, then the signature packet body from the version octet through the hashed subpackets, then `0x04 0xFF` and that length as a 4-octet big-endian number. The Ed25519 message is the resulting digest ([§12.7](https://www.rfc-editor.org/rfc/rfc9580#section-12.7)). Checked by hand on HLAE_Setup.exe v2.193.2: the SHA-512 starts `d47e`, matching the packet's left 16 bits.
- **EdDSALegacy key** ([§5.5.5.5](https://www.rfc-editor.org/rfc/rfc9580#section-5.5.5.5)): curve OID with a 1-octet length, then the point as an MPI in prefixed native form (`0x40` + 32 octets). **Fingerprint** ([§5.5.4.2](https://www.rfc-editor.org/rfc/rfc9580#section-5.5.4.2)): SHA-1 over `0x99`, the 2-octet body length and the body; the key ID is its low 64 bits.

Sightline accepts a signature only if: it is v4, binary (`0x00`), Ed25519Legacy, a hash listed above; the issuer (fingerprint subpacket, else key ID) is one of the pinned keys; the left 16 bits match; it has not expired (Signature Expiration Time, type 3, if present); it is no older than the key; and ring's Ed25519 check passes. Anything else is "not verified", and Sightline does not run the setup.

### 20.4 Running HLAE's setup

`HLAE_Setup.exe` is run interactively with no arguments, so the user sees UAC and HLAE's own wizard (its command-line options have not been checked in source, §"Installing and updating HLAE"). Sightline downloads into `%TEMP%\Sightline\hlae-<version>\`, checks size, SHA-256 and signature there, and starts the file only after the user clicks Install or Update. Afterwards it re-reads the installed version and checks that `ffmpeg.ini` resolves to a real `ffmpeg.exe` (`ffmpeg::find_ffmpeg`); if it doesn't, it offers to run the same setup again for HLAE's Repair.

### 20.5 The MSI (WiX Toolset v3.14, checked 2026-11-30)

`tools/installer/sightline.wxs`, built by `tools/installer/build.ps1` into `target\installer\Sightline-<version>-x64.msi`.

- **Per machine.** `Package InstallScope="perMachine" Platform="x64"`, files under `ProgramFiles64Folder\Sightline`. `MajorUpgrade` with a fixed `UpgradeCode` (`57ED3A70-912C-446C-B0AF-7A8A12976324`, never change it) and `Product Id="*"`, so a newer MSI replaces an older one and a downgrade is refused. `AllowSameVersionUpgrades="yes"` ([MajorUpgrade](https://docs.firegiant.com/wix3/xsd/wix/majorupgrade/), checked 2026-12-02): without it, an MSI with the same version and a different product code installs as a second product beside the first, and since the exe component and file version are the same, the old `sightline.exe` stays (Windows Installer keeps an existing file of the same version). That happened with the v0.1.0 release over local 0.1.0 builds. With it, MSI treats a same-version product as a major upgrade; the default `Schedule` (`afterInstallValidate`) removes it entirely before installing, so the new files go in. MSI ignores the fourth version field, so this also lets a same-`major.minor.patch` build replace another either way; releases still bump the crate version. light reports this as ICE61 ("should remove only older versions of itself"), so `build.ps1` passes `-sice:ICE61`.
- **Dialogs.** [WixUI_InstallDir](https://wixtoolset.org/docs/v3/wixui/dialog_reference/wixui_installdir/): welcome, licence page, install folder, ready, progress, finish. It needs `WIXUI_INSTALLDIR` set to the id of an all-uppercase directory (`INSTALLFOLDER`) and, since it includes LicenseAgreementDlg, `WixUILicenseRtf`. There is no LICENSE file yet, so the page shows a notice (`notice.rtf`, generated by `build.ps1`): what is and is not installed, HLAE downloaded only on request, `-insecure`, the MIT licence still to be written out, and where the user's data stays.
- **Launch after install.** [Run program after install](https://wixtoolset.org/docs/v3/howtos/ui_and_localization/run_program_after_install/): `WIXUI_EXITDIALOGOPTIONALCHECKBOXTEXT`, and a `Publish` on `ExitDialog`'s Finish control with `DoAction` under `WIXUI_EXITDIALOGOPTIONALCHECKBOX = 1 and NOT Installed`. The howto's `WixShellExec` takes no arguments, so Sightline uses a [CustomAction](https://wixtoolset.org/docs/v3/xsd/wix/customaction/) with `FileKey` + `ExeCommand` (type 18: run an installed file with a command line) and `Return="asyncNoWait"`, passing `--hlae-check`. Setting `WIXUI_EXITDIALOGOPTIONALCHECKBOX=1` ticks the box by default. It runs from the UI sequence, so as the user who ran the installer, not elevated.
- **Shortcut and file type.** An advertised Start menu shortcut under the exe's `File`, so the exe (and `sightline.ico`, in the same component) is the key path. Checked by building: a non-advertised shortcut needs an HKCU registry key path (light's ICE38, ICE43, ICE57 fail with an HKLM one), and ICE50 refuses an advertised shortcut whose `Icon` id doesn't end like the key file, hence the id `SightlineIcon.exe` for an `.ico` source. The component has a fixed GUID (`A46423E8-9706-4658-B9EB-80F38A137951`, keep it): `Guid="*"` needs a versioned key file (LGHT0367), which `sightline.exe` was not before §20.6; the fixed GUID stays. With a versioned exe, Windows Installer's file-version rules apply, so bump the crate version for each release (`MajorUpgrade` also only sees a higher version). A `ProgId` `Sightline.Project` registers `.sightline` with an `open` verb `"[#SightlineExe]" --project "%1"`; it is not advertised, so its `Icon` names an installed file (`sightline.ico`).
- **Page art** (checked 2026-12-03). [WixUI customizations](https://wixtoolset.org/docs/v3/wixui/wixui_customizations/): `WixVariable` `WixUIBannerBmp` (493 × 58 px, the top of every page but the first and last) and `WixUIDialogBmp` (493 × 312 px, the background of the Welcome and Finish pages). The dialogs' own source ([WelcomeDlg.wxs](https://github.com/wixtoolset/wix3/blob/develop/src/ext/UIExtension/wixlib/WelcomeDlg.wxs), [ExitDialog.wxs](https://github.com/wixtoolset/wix3/blob/develop/src/ext/UIExtension/wixlib/ExitDialog.wxs), [InstallDirDlg.wxs](https://github.com/wixtoolset/wix3/blob/develop/src/ext/UIExtension/wixlib/InstallDirDlg.wxs)) gives where the text goes: the dialog bitmap fills a 370 × 234 dialog-unit control (1.33 px per unit), and the Welcome and Finish title and description are transparent black text from X = 135 units (180 px) to 355 (473 px); on the inner pages the title is at X = 15 and the description at X = 25, 280 units wide (to 406 px), over the banner's 370 × 44 units. So `make-bitmaps.ps1` keeps the dark panel to the left 164 px of the dialog bitmap and the dark block to the right 72 px of the banner, white elsewhere. `build.ps1` makes both into `target\installer` and passes them as `-dBanner`/`-dDialog`; light stores them as `WixUI_Bmp_Banner` and `WixUI_Bmp_Dialog` in the Binary table (checked on the built MSI).
- **Icon.** The checked-in `assets/branding/sightline.ico` (§20.6). The MSI uses it for the shortcut, Apps & features (`ARPPRODUCTICON`) and project files; the exe carries the same icon as a resource.
- **No console window.** The installer's build uses the app's `windowed` feature, which sets [`#![windows_subsystem = "windows"]`](https://doc.rust-lang.org/reference/runtime.html#the-windows_subsystem-attribute). The installed exe therefore prints nothing to a terminal (`--help`, `--render`'s report); exit codes are unchanged. `cargo run` builds keep the console. Attaching to the parent's console would need `AttachConsole`, an `unsafe` call, and the workspace forbids `unsafe_code`.
- **What is not installed.** No HLAE, FFmpeg, Valve files, maps, models or demos. User data (`%APPDATA%\Sightline`, `%LOCALAPPDATA%\Sightline`) is not touched by install or uninstall.

### 20.6 Icon and version resource in `sightline.exe` (checked 2026-12-01)

`crates/sightline-app/build.rs` writes `sightline.rc` into `OUT_DIR` and compiles and links it with [embed-resource 3.0.12](https://docs.rs/embed-resource/3.0.12/embed_resource/) (MIT; on MSVC it runs `rc.exe` from the Windows SDK and passes the `.res` to the linker for the crate's binaries). Its `CompilationResult::manifest_optional()` treats "no resource compiler found" as success, so a machine without the SDK still builds, just without the icon; a script that fails to compile fails the build. On non-Windows targets the build script returns early.

- **Icon.** `1 ICON "<path>"` ([ICON resource](https://learn.microsoft.com/en-us/windows/win32/menurc/icon-resource)), the exe's only icon, so index 0 for Explorer and `ExtractIcon`. The path comes from `CARGO_MANIFEST_DIR` (two folders up, then `assets/branding/sightline.ico`), backslashes doubled as rc strings need; not `canonicalize()`, whose `\\?\` prefix rc.exe does not take.
- **The `.ico`.** `tools/installer/make-icon.ps1` writes it from `assets/branding/sightline-logo.png` (the S mark, 420 px square at 456, 231): 256 px as PNG, 64, 48, 32 and 16 px as 32-bit DIBs. A DIB entry is a `BITMAPINFOHEADER` whose height is twice the image's, the BGRA rows bottom-up (straight alpha), then a 1-bit AND mask padded to 32 bits per row ([Icons, MSDN 1995](https://learn.microsoft.com/en-us/previous-versions/ms997538(v=msdn.10))); PNG entries are read since Windows Vista and are the usual form only at 256 px. The mark is drawn on the logo's dark background, so the icon is an opaque dark tile.
- **Version.** A [VERSIONINFO resource](https://learn.microsoft.com/en-us/windows/win32/menurc/versioninfo-resource): `FILEVERSION` and `PRODUCTVERSION` are the crate's `major,minor,patch,0`; `FILEFLAGSMASK 0x3F`, `FILEOS 0x40004` (`VOS_NT_WINDOWS32`), `FILETYPE 0x1` (`VFT_APP`), values from [`VS_FIXEDFILEINFO`](https://learn.microsoft.com/en-us/windows/win32/api/verrsrc/ns-verrsrc-vs_fixedfileinfo), written as numbers so the script needs no `winver.h`. One `StringFileInfo` block `040904B0` (US English, Unicode) with CompanyName, FileDescription, ProductName `Sightline`, FileVersion and ProductVersion the crate version, InternalName `sightline`, OriginalFilename `sightline.exe`; `VarFileInfo` `Translation 0x409, 1200`. No LegalCopyright until the licence text exists (§20.5).
- **Checked** on a debug build: `(Get-Item sightline.exe).VersionInfo` shows 0.1.0 and the strings above; `PrivateExtractIcons` returns the 256, 48, 32 and 16 px images.
- **The running window's icon** (`crates/sightline-app/src/window_icon.rs`). winit 0.30 registers its window class with no icon (`hIcon: 0`) and Bevy 0.20 has no window-icon setting, so without this the title bar and taskbar button show the default icon even though the exe has one. Once the primary window exists, a main-thread system (`NonSendMarker`, because bevy_winit keeps its windows in the thread-local `WINIT_WINDOWS`, `bevy_winit-0.20.1/src/lib.rs` line 56) gets the winit window and:
  - loads icon resource 1 twice with winit's `IconExtWindows::from_resource(1, Some(size))` ([docs](https://docs.rs/winit/0.30.13/winit/platform/windows/trait.IconExtWindows.html)), which calls [`LoadImageW`](https://learn.microsoft.com/en-us/windows/win32/api/winuser/nf-winuser-loadimagew) with `IMAGE_ICON` on the exe's own module (`winit-0.30.13/src/platform_impl/windows/icon.rs`), so Windows picks the closest image in the `.ico` and scales it;
  - sets the small one with `Window::set_window_icon` ([docs](https://docs.rs/winit/0.30.13/winit/window/struct.Window.html#method.set_window_icon), `WM_SETICON` `ICON_SMALL`: title bar) and the big one with `WindowExtWindows::set_taskbar_icon` ([docs](https://docs.rs/winit/0.30.13/winit/platform/windows/trait.WindowExtWindows.html#tymethod.set_taskbar_icon), `ICON_BIG`: taskbar and Alt+Tab), per [`WM_SETICON`](https://learn.microsoft.com/en-us/windows/win32/winmsg/wm-seticon);
  - sizes: 16 and 32 px (the small and large icon metrics at 100 %, [`GetSystemMetricsForDpi`](https://learn.microsoft.com/en-us/windows/win32/api/winuser/nf-winuser-getsystemmetricsfordpi) `SM_CXSMICON`/`SM_CXICON`) times the window's scale factor, rounded, never below 16/32. A build without the icon resource logs a warning and keeps the default.
  - `winit` is a direct Windows-only dependency at the version bevy_winit already uses (0.30.13, default features off), because bevy_winit re-exports only a few winit types. Nothing new is compiled or downloaded.
  - Checked 2026-12-01 on a debug build (100 % scale): [`WM_GETICON`](https://learn.microsoft.com/en-us/windows/win32/winmsg/wm-geticon) on the running window returned a 16x16 small and a 32x32 big icon, both the S mark, while the class icon stayed 0. The log line `window icon set: title bar 16 px, taskbar 32 px` says so on each start. A taskbar button that is a pinned shortcut keeps the shortcut's icon (the same S).

### 20.7 Sightline's own updates (checked 2026-12-03)

`crates/sightline-hlae/src/self_update.rs` (the release, download and installer helper) and `crates/sightline-app/src/app_update.rs` (the startup check, the window, the status chip).

- **Where releases live.** [`GET /repos/Brambler/sightline/releases/latest`](https://docs.github.com/en/rest/releases/releases#get-the-latest-release), the same API as HLAE's (§20.1). On 2026-12-03 it returned `tag_name` `v0.1.2`, `html_url`, `body` (the generated notes) and two assets: `Sightline-0.1.2-x64.msi` (29,900,800 bytes, with a `sha256:` digest) and `Sightline-0.1.2-x64.msi.sha256` (89 bytes). `latest` never returns drafts or pre-releases; Sightline also refuses a release flagged either way. It needs exactly one `Sightline-*-x64.msi` with a digest and its `.sha256`, and every download URL must start with `https://github.com/Brambler/sightline/releases/download/`. The notes are shown as plain text, cut to 4,000 characters; the link to the release is the API's `html_url` only if it is on `https://github.com/Brambler/sightline/releases`.
- **The `.sha256` file.** Written by `.github/workflows/release.yml`: `"$h  $($_.Name)" | Set-Content -NoNewline -Encoding ascii`, so one line, the hex hash, two spaces, the MSI's name, no newline. Sightline reads one line of hex and name (a `*` before the name is allowed, as `sha256sum -b` writes), the name must be the MSI's, and the hash must equal the API's digest for the MSI. The MSI is then streamed to `.part`, its size and SHA-256 checked against both, and renamed. There is no signature yet (the owner chose no signing key for now, 2026-12-03); the two hashes only show the file is the one GitHub holds for that release.
- **Version.** The app crate's `CARGO_PKG_VERSION`, with a matching `v` tag. A `-rc.N` suffix stays on the exe's version string, notice and asset names, but not the numeric [MSI ProductVersion](https://learn.microsoft.com/en-us/windows/win32/msi/productversion). Same-version upgrades (§20.5) let the final MSI replace the RC. The [release workflow](../.github/workflows/release.yml) uses [`gh release create --prerelease --latest=false`](https://cli.github.com/manual/gh_release_create) for RC tags. Only stable builds are offered through `latest`. `update::Version` compares numeric parts, so the app also checks the running build's RC suffix to offer the final release with the same numbers.
- **Running the MSI.** [`msiexec`](https://learn.microsoft.com/en-us/windows/win32/msi/command-line-options) with `/i <msi>` (install), [`/passive`](https://learn.microsoft.com/en-us/windows/win32/msi/standard-installer-command-line-options) (unattended, progress bar only), `/norestart` and `/l*v <log>` (verbose log, `%TEMP%\Sightline\sightline-<version>\install.log`). Because the `UpgradeCode` is fixed and same-version installs are replaced (§20.5), installing the newer MSI over the old one upgrades it.
- **Exit codes** ([MSI error codes](https://learn.microsoft.com/en-us/windows/win32/msi/error-codes)): 0 success, 3010 `ERROR_SUCCESS_REBOOT_REQUIRED`, 1641 `ERROR_SUCCESS_REBOOT_INITIATED` (`self_update::MSI_SUCCESS`); 1602 user cancelled, 1603 fatal error, 1618 another install is running, 1625 forbidden by policy.
- **Elevation.** [Using Windows Installer with UAC](https://learn.microsoft.com/en-us/windows/win32/msi/using-windows-installer-with-uac): a per-machine install asks for consent through UAC. The page doesn't say how `/passive` changes that, so Sightline doesn't rely on it: the helper starts `msiexec.exe` with [`Start-Process -Verb RunAs -Wait -PassThru`](https://learn.microsoft.com/en-us/powershell/module/microsoft.powershell.management/start-process), the same route as HLAE's setup (§20.4). The user accepts the prompt; Sightline never does.
- **The helper.** Sightline can't replace its own running exe, so it starts a hidden PowerShell (`CREATE_NO_WINDOW`, `-NoProfile -NonInteractive -ExecutionPolicy Bypass -Command`) and closes. The paths and Sightline's process id are passed in environment variables, not in the script text. The script waits for Sightline to exit ([`Wait-Process -Id … -Timeout 120`](https://learn.microsoft.com/en-us/powershell/module/microsoft.powershell.management/wait-process)), runs msiexec as above, and starts `sightline.exe` again unless msiexec returned 1641 (Windows is restarting). `Start-Process -ArgumentList` doesn't quote its items, so the MSI and log paths are quoted in the script; `$args` is an automatic variable in PowerShell, so the list is `$msiArgs`.
- **Afterwards.** Before closing, Sightline saves `installing_update` (the version) in `settings.ron`. The next start compares it with its own version: the same or newer says "Updated to Sightline X", older names the log. Either way the field is cleared.
- **How often.** The startup check is on by default (`check_for_updates`, owner 2026-12-03), at most once every 24 hours (`last_update_check`, Unix seconds; a clock that went back checks again), and quiet if the release is the one the user skipped (`skipped_version`). Help > Check for updates... always checks and shows the result. GitHub's unauthenticated rate limit is 60 requests an hour per IP ([rate limits](https://docs.github.com/en/rest/using-the-rest-api/rate-limits-for-the-rest-api)), far above one a day.
- **Development builds** (no `windowed` feature) show the release and its link but never install, since the MSI would replace the installed copy, not the one being run.

### 20.8 Where Sightline takes its files and libraries from (checked 2026-12-29)

- **Settings** come from `%APPDATA%\Sightline\settings.ron`, and from a config file only when `--config` names it.
- **Libraries by name:** `SetDefaultDllDirectories(LOAD_LIBRARY_SEARCH_DEFAULT_DIRS)` is the first call in `main` (`folder::begin`). That leaves the program's own folder, `System32` and folders added with `AddDllDirectory` ([Microsoft](https://learn.microsoft.com/en-us/windows/win32/api/libloaderapi/nf-libloaderapi-setdefaultdlldirectories)). It "applies only to the calling process", so HLAE and CS2 start as before; [`SetDllDirectoryW("")`](https://learn.microsoft.com/en-us/windows/win32/api/winbase/nf-winbase-setdlldirectoryw) would also change it for them.
- **Libraries needed before `main`:** the linker option [`/DEPENDENTLOADFLAG:0xA00`](https://learn.microsoft.com/en-us/cpp/build/reference/dependentloadflag), the program's own folder (0x200) and `System32` (0x800). Windows 10 1607 and later follow it. `tests/started_in.rs` reads it back from the program.
- **The current folder** is Sightline's own from the start (`folder::leave`). Paths on the command line are made absolute before that. Relative paths in a project count from the project's folder (`ProjectFile::read`): the demo, the map, config files, LUTs and the render folder. `rfd`'s folder dialog sets its options without `FOS_NOCHANGEDIR`, so the folder is set again after each dialog.

### 20.9 The C runtime is built in (0.2.0, checked 2026-12-29)

`.cargo/config.toml` builds with [`+crt-static`](https://doc.rust-lang.org/reference/linkage.html#static-and-dynamic-c-runtimes), so `sightline.exe` no longer needs `VCRUNTIME140.dll`, which a new Windows doesn't have and the installer doesn't bring. Only `ring` and `blake3` compile C here, both with the `cc` crate, which follows the same setting. `tests/started_in.rs` looks for the name in the finished program. The setting is in the repository rather than in the installer's script so that every check runs on the same kind of program.

### 20.10 What a project may ask for (0.2.0, 2026-12-29)

A `.sightline` file can name files on another computer and carry console commands and config files for CS2. Sightline asks once before it uses either (`asks`).

- **A path on another computer** starts with two separators: `\\server\share\…`, or the long form `\\?\UNC\server\share\…` ([Naming files, paths and namespaces](https://learn.microsoft.com/en-us/windows/win32/fileio/naming-a-file)). `/` counts as `\`. Everything else that starts that way counts too (`\\.\…`, other `\\?\…`), except a drive written the long way (`\\?\C:\…`). A mapped drive letter counts as this computer: the player connected it.
- **Commands and configs** go through `cfg`'s sorting as before (§13); the question comes earlier, when the project opens.
- **A yes** is kept per share, command and config path, not per project, so a home server is asked about once. A config's path is kept, not its content: editing one's own config asks nothing.
- **No question** for a run whose command line names the work (`--render`, `--screenshot`, `--play-in-cs2`, …). There is nobody at the window, and the command names the project. It writes one line to the log, with counts only. The installer registers `--project "%1"` for a double-click and nothing else; a test reads that line of `sightline.wxs`.

## 21. Inter, the UI font (checked 2026-12-01)

- **Source:** the [Inter v4.1 release](https://github.com/rsms/inter/releases/tag/v4.1), `Inter-4.1.zip` (`https://github.com/rsms/inter/releases/download/v4.1/Inter-4.1.zip`), downloaded with the owner's go-ahead (33,707,794 bytes, SHA-256 `9883fdd4a49d4fb66bd8177ba6625ef9a64aa45899767dde3d36aa425756b11e`). From it, `extras/ttf/Inter-Regular.ttf` and `extras/ttf/Inter-SemiBold.ttf` (static TTFs, one file per weight, each registered as its own `egui::FontData`) and `LICENSE.txt`, copied to `assets/fonts/` as `Inter-Regular.ttf`, `Inter-SemiBold.ttf` and `Inter-LICENSE.txt`.
- **Version:** each TTF's `name` table, record 5, reads `Version 4.001;git-9221beed3`.
- **SHA-256:**
  - `Inter-Regular.ttf` `40d692fce188e4471e2b3cba937be967878f631ad3ebbbdcd587687c7ebe0c82` (411,640 bytes)
  - `Inter-SemiBold.ttf` `78a843fade9d4612a5567302fb595b56976eb5fcebf4fea5a5912d638bafcde3` (419,744 bytes)
  - `Inter-LICENSE.txt` `262481e844521b326f5ecd053e59b98c8b2da78c8ee1bdbb6e8174305e54935a`
- **Licence:** [SIL Open Font License 1.1](https://openfontlicense.org/). Bundling and embedding in software is allowed if the licence travels with the font (it is beside the TTFs and goes into the repo); the fonts may not be sold on their own, and a modified version may not use the name "Inter". Sightline ships them unmodified.
- **Loading:** [`egui::Context::set_fonts`](https://docs.rs/egui/0.36.2/egui/struct.Context.html#method.set_fonts) takes effect from the next pass, so a `FontFamily::Name("inter-semibold")` used in the same pass panics (epaint: "not bound to any fonts"). `ui` themes on its first pass and draws nothing until the next.
- **Fallbacks for other scripts (added 2026-12-01):** Inter and egui's bundled fonts (Ubuntu-Light, Noto Emoji, the emoji icon font) cover Latin, Greek and Cyrillic but no CJK, Hangul, Thai or Indic, so player names in those scripts drew as empty boxes. `theme::fonts` now appends Windows' own fonts, read at runtime from `%WINDIR%\Fonts` and never bundled or shipped: `segoeui.ttf`, `seguisym.ttf`, `msyh.ttc` face 0 (Microsoft YaHei; Chinese and Japanese kana), `malgun.ttf` (Korean), `Nirmala.ttc` face 0 (Indic) and `LeelawUI.ttf` (Thai, Lao, Khmer). About 40 MiB, read once and kept for the run. They go after egui's fonts, so Inter and egui's icons win wherever they have the glyph. egui picks a glyph from the first font in the family list that has it ([`FontDefinitions::families`](https://docs.rs/epaint/0.36.2/epaint/text/struct.FontDefinitions.html#structfield.families)).
  - [`FontData::index`](https://docs.rs/epaint/0.36.2/epaint/text/struct.FontData.html#structfield.index) picks the face inside a `.ttc` collection.
  - epaint 0.36.2 panics on a font that doesn't parse (`Fonts::new`: "Error parsing … TTF/OTF font file"), so each file is first checked with [`skrifa::FontRef::from_index`](https://docs.rs/skrifa/0.44.0/skrifa/struct.FontRef.html#method.from_index). skrifa 0.44.0 is the parser epaint itself uses, so it is a direct dependency at that version, which adds nothing to the build. A missing or bad file is skipped.

## 22. POV shots, visual settings and audio (checked 2026-12-02, research only)

Research for the next feature set (planned, not built): first-person POV shots of one player over a tick range, saveable visual presets, preview, and an audio toggle. HLAE links are to the pinned commit d732556b (`H` = `https://github.com/advancedfx/advancedfx/blob/d732556bb62d8e6b594cec23dcb3f5ebe2f43fbe/`). CS2 cvars and help texts were read from the strings of the installed `game/bin/win64/client.dll`, `engine2.dll` and `soundsystem.dll` (build of 2026-11-28, the same install as §17). A cvar's existence and help text come from there; its flags (cheat, replicated) and its default **do not**, so every "test" below needs one in-game check before it ships. Nothing here has been run in the game yet.

### 22.1 Locked first-person spectate of one player

- **Commands (client.dll help texts):**
  - `spec_mode`: "Set spectator mode". Sent by the client as `spec_mode %i`. The observer-mode enum strings come in the order `OBS_MODE_NONE, OBS_MODE_FIXED, OBS_MODE_IN_EYE, OBS_MODE_CHASE, OBS_MODE_ROAMING, NUM_OBSERVER_MODES`, so in-eye is **2** if the enum is numbered from 0 (test).
  - `spec_lock_to_accountid`: "As an observer, lock the spectator target to the given accountid." In demo playback it does **not** move the spectator; `spec_player <controller entity index>` does (§22.11).
  - `spec_lock_to_current_player`: "As an observer, lock the spectator target to the currently observed target". It prints "spec_lock_to_current_player failed." when it can't.
  - `spec_player`: "Spectate a player by name or slot" (`spec_player %d`). `spec_next` and `spec_prev` cycle targets.
  - `spec_autodirector`: "Auto-director chooses best view modes while spectating". It must be 0, or it moves the target.
  - `cl_obs_interp_enable`: "Enables interpolation between observer targets". Use 0, so a target change is a cut and not a glide.
- **Account id.** `spec_lock_to_accountid` takes the 32-bit account id. That is the SteamID64 minus `76561197960265728` (the individual-account base, [Valve: SteamID](https://developer.valvesoftware.com/wiki/SteamID)). The timeline already has each player's SteamID64 (`Player::steamid`, from `m_steamID`), so a shot stores it and nothing new is parsed. It stays in the local `.sightline` file, like the demo path.
- **Verification from the script.** mirv-script's `Entity` has `getObserverMode()` and `getObserverTargetHandle()` (HLAE 2.171+, [mirv.d.ts L676-682](https://github.com/advancedfx/advancedfx/blob/d732556bb62d8e6b594cec23dcb3f5ebe2f43fbe/misc/mirv-script/src/types/mirv.d.ts#L676)), `getSteamId()` (L664), `getRenderEyeOrigin()`/`getRenderEyeAngles()` (L633), and `mirv.getEntityFromSplitScreenPlayer(0)` for the local observer (L284). So each frame the script can check "in-eye on the right pawn" and log the eye pose as the receipt, the way campath shots log the camera today (§12).
- **Death and target switches.**
  - When the observed player dies, CS2 runs its death cam. The cvars include `spec_freeze_time`, `spec_freeze_traveltime` and `spec_freeze_deathanim_time` ("time the death cam will spend watching the player's ragdoll before going into the freeze death cam"), `spec_replay_*` and `mp_fadetoblack`. After that it switches to another target.
  - Whether `spec_lock_to_accountid` holds through death or respawn is **not** known from the strings. Test.
  - Plan: a POV shot ends at or before the player's death. The timeline has kills with victims, so the editor clamps the end tick and shows the death. The script fails a shot whose observer target or mode changes before the end tick.
- **Why not a campath from the player's eye pose?** A campath that replays the eye pose (`getRenderEyeOrigin`) is a free camera, so it would show no viewmodel, no crosshair, no flash and no scope overlay. A real POV needs in-eye spectating. The campath and `mirv_input`/`mirv_camio` must be off for a POV shot (the reverse of today's cfg skip list, §13).
- `cl_demoviewoverride` ("Override view during demo playback") and `cl_demo_view_offset_left` exist but are not needed.

### 22.2 FOV in a POV shot

- [`mirv_fov`](https://github.com/advancedfx/advancedfx/blob/d732556bb62d8e6b594cec23dcb3f5ebe2f43fbe/AfxHookSource2/MirvCommands.cpp#L106) options:
  - `mirv_fov <f>` and `mirv_fov default`.
  - `mirv_fov handleZoom enabled 0|1` (on by default).
  - `mirv_fov handleZoom minUnzoomedFov <f>|current` (default 90).
- With handleZoom on, the override applies only while the game's FOV is at least the threshold, so scoped zoom still shows. That is what a POV wants: the custom FOV unscoped, the real zoom scoped.
- `fov_cs_debug` ("Sets the view fov if cheats are on.") needs cheats. Use `mirv_fov`.
- `mirv_fov` is not a cvar: the script sets `mirv_fov default` after each shot.

### 22.3 Viewmodel

- [`mirv_viewmodel`](https://github.com/advancedfx/advancedfx/blob/d732556bb62d8e6b594cec23dcb3f5ebe2f43fbe/AfxHookSource2/ViewModel.cpp#L179) ("Set custom viewmodel"):
  - `enabled 0|1`.
  - `set <OffsetX|*> <OffsetY|*> <OffsetZ|*> <FOV|*> <Hand|*>`: hand 0 is right, 1 is left; `*` keeps the game's value. HLAE's example is `set 2 2.5 -2 68 0`.
- It hooks the function that reads `viewmodel_offset_x/y/z` and `viewmodel_fov`, so it applies whatever the user's config says. The source notes 68 as the game's maximum viewmodel FOV.
- Not a cvar: the script runs `mirv_viewmodel enabled 0` after the batch.
- CS2 cvars (client.dll):
  - `r_drawviewmodel` "Render view model": off hides the viewmodel. Likely cheat-flagged; test.
  - `viewmodel_fov` "Viewmodel FOV".
  - `viewmodel_offset_x/y/z`.
  - `viewmodel_presetpos` "1 = Desktop, 2 = Classic".
  - `cl_prefer_lefthanded` "Left handed preference".
  - These are the user's own archived settings. `mirv_viewmodel` changes the view without touching them, so prefer it.

### 22.4 HUD pieces

- **Already built** (§17): `cl_drawhud`, `cl_drawhud_force_deathnotices` (kill feed only), `cl_drawhud_force_teamid_overhead`, `r_show_build_info`, telemetry and `HIDDEN_PANELS`.
- **New, client.dll help texts:**
  - `cl_drawhud_force_radar` "0: default; 1: draw radar even if hud disabled; -1: force no radar".
  - `cl_draw_only_deathnotices` "For drawing only the crosshair and death notices (used for moviemaking)". §17 rejected it for campaths because it draws the crosshair. For a POV frag clip, crosshair plus kill feed is exactly the look, so it is a fourth `HudMode` candidate.
  - `hud_showtargetid` "Enables display of target names" (name under the crosshair, which shows a player name).
  - `cl_hud_color`, `hud_scaling`, `cl_hud_radar_scale`.
  - The `cl_crosshair*` family: `cl_crosshairstyle`, `size`, `gap`, `thickness`, `color_r/g/b`, `alpha`, `dot`, `cl_crosshair_drawoutline`, and so on. These are the user's archived settings. Whether a spectator sees their own crosshair or the observed player's is unknown; test.
- **Panels by id:** `mirv_panorama` panelStyle (§17) can hide any HUD panel by id, the way `HIDDEN_PANELS` hides the demo bar. The ids come from CS2's hud layout files (read locally, §17). The per-element list is a build-time task.
- **Kill feed for POVs**, from [`mirv_deathmsg`](https://github.com/advancedfx/advancedfx/blob/d732556bb62d8e6b594cec23dcb3f5ebe2f43fbe/AfxHookSource2/DeathMsg.cpp#L1857) and [shared/MirvDeathMsgFilter.cpp](https://github.com/advancedfx/advancedfx/blob/d732556bb62d8e6b594cec23dcb3f5ebe2f43fbe/shared/MirvDeathMsgFilter.cpp):
  - `mirv_deathmsg localPlayer default|<userid>|x<xuid>|k<specKey>|trace|xTrace` makes a chosen player the "local" one. Their kills get the local highlight, as in a real POV.
  - `lifetime` and `lifetimeMod` set how long notices stay ("Life time modifier (for player considered to be local player)"). Their exact value syntax is the shared `Console_Edit` helper, to read before building.
  - `filter add|edit|move|remove|clear|print` holds a rule list:
    - matching uses `attackerMatch`/`assisterMatch`/`victimMatch=<matchExpr>`;
    - actions: `block=1`, `lastRule=1`, `lifetime=`, and rewrites (`attackerName=`, `weapon=`, `headshot=`, ...).
    - So "only this player's kills" is a rule that blocks everything else.
    - The match-expression grammar is not read yet.
  - `colors` sets CT/T/border/background colours.
  - These are HLAE state, not cvars. The script undoes them after the batch (`filter clear`, `localPlayer default`).
- **Anonymising names.** [`mirv_replace_name`](https://github.com/advancedfx/advancedfx/blob/d732556bb62d8e6b594cec23dcb3f5ebe2f43fbe/AfxHookSource2/ReplaceName.cpp#L157) `byXuid add x<xuid> <name> [<tag>]` (and `byUserId`) replaces a player's name and clan tag everywhere the game draws it. That makes kill-feed recordings publishable without real names, an option the owner may want given the privacy rules.

### 22.5 Skybox, fog, post-processing, DOF

- **Skybox.** ~~HLAE's CS2 hook has no sky command.~~ Wrong: the §22.8 list missed `mirv_sky` (in `SceneSystem.cpp`, not `MirvCommands.cpp`). It swaps the sky material and tints it; see §23.9 (corrected 2026-12-02).
  - client.dll has `sv_skyname` "Current name of the skybox texture" (default `sky_urb01`, a Source 1 name). CS2 maps draw their sky from map entities (`C_SkyCamera`, `m_skyboxData`), so changing it during demo playback is not expected to work. Test before promising anything.
  - `r_drawskybox` and `r_draw3dskybox` exist (no help text). With them the sky could be turned **off**, for example for compositing; test. Swapping in another sky has no known in-game route.
- **Fog** (client.dll):
  - `fog_override` "Overrides the map's fog settings (-1 populates fog_ vars with map's values)".
  - `fog_enable` "Enable fog".
  - `fog_start`, `fog_end`, `fog_color`, `fog_maxdensity`, `fog_hdrcolorscale`, and `*skybox` versions of each.
  - Probably cheat-flagged in Source 2, as in Source 1 (test). HLAE has `mirv_cvar_unlock_sv_cheats` ([main.cpp L1293](https://github.com/advancedfx/advancedfx/blob/d732556bb62d8e6b594cec23dcb3f5ebe2f43fbe/AfxHookSource2/main.cpp#L1293)) and `mirv_cvar_unhide_all` (L1254) if needed.
  - Volumetric and height fog are map entities (`env_volumetric_fog_controller`, `height_fog_*` keys), not cvars.
- **Post-processing and colour:**
  - `cl_disable_postprocessing` (no help text; test).
  - `spec_replay_colorcorrection` "Amount of color correction in deathcam replay".
  - `mat_colcorrection_disableentities`.
  - The death cam's own post effects are `lighting/postprocessing/effects/death_cam_phase1/2.vpost`. A POV that ends before death never shows them.
- **DOF:** no depth-of-field cvar in client.dll. HLAE offers [`mirv_reshade`](https://github.com/advancedfx/advancedfx/blob/d732556bb62d8e6b594cec23dcb3f5ebe2f43fbe/AfxHookSource2/RenderSystemDX11Hooks.cpp#L6340) `enabled 0|1`, `depthCompositeSmoke`, `forceFullResSmoke`, which feeds depth to a separately installed ReShade with add-on support. That is a third-party install Sightline would neither ship nor download, so DOF is out of scope unless the owner wants it (§23.10).
- **Other HLAE looks:**
  - [`mirv_noflash <0..1>`](https://github.com/advancedfx/advancedfx/blob/d732556bb62d8e6b594cec23dcb3f5ebe2f43fbe/AfxHookSource2/MirvCommands.cpp#L82) removes the flash overlay (only as the demo sends the flash; run it before the seek, §22.13).
  - [`mirv_endofmatch 0|1`](https://github.com/advancedfx/advancedfx/blob/d732556bb62d8e6b594cec23dcb3f5ebe2f43fbe/AfxHookSource2/MirvCommands.cpp#L44) turns the end-of-match scene off or on.
  - [`mirv_glow`](https://github.com/advancedfx/advancedfx/blob/d732556bb62d8e6b594cec23dcb3f5ebe2f43fbe/AfxHookSource2/MirvCommands.cpp#L308): per-team glow for projectiles, players by xuid, entities. It only acts with X-ray on.
  - [`mirv_colors`](https://github.com/advancedfx/advancedfx/blob/d732556bb62d8e6b594cec23dcb3f5ebe2f43fbe/AfxHookSource2/MirvColors.cpp#L699): `glow`, `trails`, `smokes`, `teamid`, each with T/CT colours.
  - [`mirv_fix`](https://github.com/advancedfx/advancedfx/blob/d732556bb62d8e6b594cec23dcb3f5ebe2f43fbe/AfxHookSource2/MirvFix.cpp#L87): `time` (panorama and scene time), and `forceClInterpRatio` "Whether to force cl_interp_ratio to 1 if it is 0 during demo playback for smooth animations during recording", on by default.

### 22.6 Audio

- [`mirv_streams record startMovieWav 0|1`](https://github.com/advancedfx/advancedfx/blob/d732556bb62d8e6b594cec23dcb3f5ebe2f43fbe/AfxHookSource2/RenderSystemDX11Hooks.cpp#L6168) is on by default (L4397). `startMovieWavPath` (L6185) defaults to `{take}\audio.wav` (L4405).
  - At record start HLAE runs the engine's `startmovie <key> wav` (L5870-5882) and redirects the file through its file hooks ([main.cpp L1710/L1750](https://github.com/advancedfx/advancedfx/blob/d732556bb62d8e6b594cec23dcb3f5ebe2f43fbe/AfxHookSource2/main.cpp#L1710)). It runs `endmovie` at the end (L5928-5934).
  - `startmovie` and `endmovie` are engine2.dll commands.
- **Before Phase C** Sightline never sent `startMovieWav`, so every take wrote `audio.wav` beside its frames, even for silent cinematics (§15 lists the file). `make_video` does not mux it.
- **The toggle** is one line per shot, before `record start`: `mirv_streams record startMovieWav 0|1`. Off saves disk and time for campaths. The script sets it back to HLAE's default (1) when the batch ends.
- **Muxing (built in Phase C, 2026-12-02).** Once the take has a video (HLAE's FFmpeg preset, or `make_video` from a sequence), a second FFmpeg pass adds `audio.wav` without re-encoding the video:
  `ffmpeg -hide_banner -nostdin -n -i video.<ext> -i audio.wav -map 0:v:0 -map 1:a:0 -c:v copy <audio> video.sound.<ext>`, then `video.sound.<ext>` replaces `video.<ext>`. `<audio>` is `-c:a aac -b:a 192k` for MP4 and `-c:a copy` for AVI and MOV.
  - [`-map`](https://ffmpeg.org/ffmpeg.html#Advanced-options) with [stream specifiers](https://ffmpeg.org/ffmpeg.html#Stream-specifiers-1): `0:v:0` is the first video stream of the first input, `1:a:0` the first audio stream of the second. Mapping turns off the default stream selection.
  - [`-c:v copy`](https://ffmpeg.org/ffmpeg.html#Main-options): "the stream is not to be re-encoded" ([Streamcopy](https://ffmpeg.org/ffmpeg.html#Streamcopy): no decoding or encoding, no quality loss).
  - **No [`-shortest`](https://ffmpeg.org/ffmpeg.html#Advanced-options).** The doc says it finishes when the shortest stream ends, and its only caveat is buffering latency. But with `-c:v copy` it dropped video frames in practice: a 31-frame MP4 came out with 29 frames and an AVI with 30 (audio 1.05 s), and real renders lost 1-2 frames (183 → 181, 572 → 571). Without it every frame is kept, and the audio may run up to about one frame past the video (HLAE's WAV covers the take; 9.53 s against 9.52 s on a 572-frame shot). Checked with ffprobe `-count_frames`, 2026-12-02.
  - [`aac`](https://ffmpeg.org/ffmpeg-codecs.html#aac) is FFmpeg's native, default AAC encoder (128 kb/s unless `-b:a` says otherwise). MP4 gets AAC because PCM in MP4 plays in few players.
  - HLAE writes `audio.wav` as `pcm_s16le`, 44.1 kHz, stereo (ffprobe on a Phase A take). AVI and MOV take PCM, so `-c:a copy` keeps it lossless; ffmpeg-codecs doesn't document PCM encoders, so Sightline copies rather than encodes.
  - [`-n`](https://ffmpeg.org/ffmpeg.html#Main-options): "Do not overwrite output files"; [`-nostdin`](https://ffmpeg.org/ffmpeg.html#Main-options) turns off interaction. Same as `make_video` (§15).
  - HLAE's FFmpeg (the HLAE FFMPEG package, §15; n9.0.2 here) lists `aac` and `pcm_s16le` under `-encoders`.
- **Timing.** HLAE runs `startmovie` at record start, so `audio.wav` starts on the same frame as the take, lead-in frames included (`LEAD_IN_FRAMES`, §13), and Phase A measured its length equal to the frames' (§22.11). Sightline keeps the lead-in frames in the video, so the audio needs no offset or trim. If the lead-in is ever cut from the video, cut the audio by the same time ([`-ss`](https://ffmpeg.org/ffmpeg.html#Main-options) on the audio input).
- **Volume and voice:**
  - soundsystem.dll has `volume` ("Sound volume"), `snd_musicvolume`, `snd_voipvolume` and `snd_gamevoicevolume`.
  - engine2.dll has `tv_listen_voice_indices` and `_h`, which pick whose recorded voice plays from a demo.
  - Voice is personal data. Off by default, and never in anything published.
  - `snd_mute_losefocus` (engine2.dll) matters if CS2 records unfocused. Test.

### 22.7 Per-shot frame rate

- The script fixes `host_framerate` when a shot arms (§13) from one batch-wide `ScriptConfig::fps`.
- Per-shot FPS means moving `fps` into `ShotConfig` and setting it per shot. The arming code already sets it per shot; it just reads the batch value.
- HLAE's FFmpeg preset and the video's frame rate follow the same value.

### 22.8 What HLAE's CS2 hook offers (CON_COMMANDs at d732556b)

- `mirv_listentities`, `mirv_deathmsg`, `mirv_panorama`, `mirv_colors`, `mirv_endofmatch`, `mirv_noflash`, `mirv_fov`, `mirv_glow`, `mirv_fix`, `mirv_streams`, `mirv_reshade`, `mirv_replace_name`, `mirv_viewmodel`, `mirv_loadlibrary`, `mirv_input`, `mirv_campath`, `mirv_camio`, `mirv_vscript_exec`, `mirv_cvar_unhide_all`, `mirv_cvar_unlock_sv_cheats`, `mirv_cmd`, `mirv_skip`.
- Missed in the first pass (they are in other files): `mirv_sky` (`SceneSystem.cpp`, §23.9), `mirv_script_load` and `mirv_script_exec` (`AfxHookSource2Rs.cpp`). The full list, every `CON_COMMAND(` in `AfxHookSource2/*.cpp` at d732556b (rechecked 2026-12-02): the above plus those three, and `__mirv_*` debug commands.
- No fog, colour-grading or DOF command. Those come from CS2 cvars (§22.5) or ReShade (§23.10).

### 22.9 Preview without the game: what is honest

- **First-person eye view with FOV: feasible.** The timeline has each player's position, view angles and crouch. Eye height is not in awpy (§9.8), so it would be the standing/crouching eye offsets, to be sourced from CS2. The FOV is the shot's. `key_preview`'s render-to-texture camera, posed through `camera::shown_from_source`, can show it as is. It is not frame-exact against the game: there is no view punch, recoil or bob.
- **HUD mockup: approximate.** egui can draw a kill feed from the timeline's kills (who, weapon name, headshot) and a crosshair box. CS2's fonts, icons and layout are Valve assets and not shipped, so it is a schematic, not a look-alike.
- **Viewmodel: not feasible** in an honest way. The arms and weapon models are Valve assets that would need exporting per weapon, with animations Sightline doesn't have (§19 has bodies only). A box marking where it sits is possible.
- **Skybox swap: in game yes (`mirv_sky material`, §23.9); in Sightline's preview no.** Sightline's map export has no sky (§3), so the preview can only name the chosen sky. Sky on or off in the map preview is trivial.
- **Fog: approximate.** Bevy's distance fog with `fog_start/end/color`, if fog override proves usable in-game.

### 22.10 Player view: the eyes in the preview (2026-12-02)

Pulled forward from Phase E at the owner's request: Sightline shows a player's first-person view itself (View > Player's eyes, the Free/Path/Player toggle, `[` / `]`, Watch POV, and the eyes preview for a selected POV shot).

- **Eye height is read from the demo**, not guessed. The pawn's `m_vecViewOffset.m_vecZ` (`C_CSPlayerPawn`) is resolved with the demo's serializer (`resolve_field_key("m_vecViewOffset.m_vecZ")`, `sightline-demo` `parse.rs`) and read as an `F32` per sample beside the body yaw (cache format 4). On the de_cache test demo it reads about 64 standing and about 46 crouched, sliding between the two while crouching; the X and Y offsets are 0. Where a sample has no value, `eye_height_guess` uses those two numbers from the crouch flag. Eye = feet origin + (0, 0, view offset Z), as "Player data from the demo" above says.
- **FOV 90** when the shot gives none: CS2's unzoomed FOV, the same default HLAE assumes in `mirv_fov handleZoom minUnzoomedFov` (§22.2, [MirvCommands.cpp L106](https://github.com/advancedfx/advancedfx/blob/d732556bb62d8e6b594cec23dcb3f5ebe2f43fbe/AfxHookSource2/MirvCommands.cpp#L106)). It goes through `coords::source_fov_to_vertical` like a campath FOV, checked against a recording in §9.3. A player's own `fov_desired` setting is not in the timeline; zoomed scopes are not shown.
- **Angles** are the demo's view angles (pitch, yaw), no roll. No view punch, recoil, bob or interpolation between ticks: the preview steps per tick (as §22.9 says, it is not frame-exact against the game).
- **Hidden:** the watched player's body and view arrow, in Player view and while the eyes preview shows. With the body drawn, the third-person arms filled the eyes preview on the test demo.
- **Not shown:** viewmodel, HUD, kill feed (§22.9).

### 22.11 In-game results (Phase A, 2026-12-02)

Checked in CS2 (build of 2026-11-28, HLAE as in §20) with the dev probe `crates/sightline-app/examples/pov_probe.rs` on a de_cache demo with bots. The probe is a mirv-script that logs every rendered frame (demo tick, observer mode and target from `getObserverMode`/`getObserverTargetHandle`, the view from `cViewRenderSetupView`, each player's `getRenderEyeOrigin`) to campath files, then the Rust side reads them back. Runs 3 and 4 are the ones with results; runs 1 and 2 died on a script error (reading some cvars' `.value` throws; wrap every read in try/catch, as `script.rs` `saveCvars` already does).

- **Getting onto the player.** `spec_lock_to_accountid <account id>` (with `spec_autodirector 0`, `cl_obs_interp_enable 0`, `spec_mode 2`) did **not** move the demo spectator to that player: for over 15 frames, and again after a seek, the target stayed on whoever the demo was showing. `spec_player <controller entity index>` did, within one 25-frame step. So "slot" in its help text is the controller's entity index (here 5). The script finds that index at run time: the controller whose `getSteamId()` equals the shot's SteamID64. It then ran `spec_lock_to_current_player`. Which of the two keeps the target afterwards was not separated; run both.
- **In-eye.** Observer mode read 2 the whole time, and the rendered view sat exactly on the target's `getRenderEyeOrigin` (distance 0.000 on every frame on the player). So `spec_mode 2` is in-eye, as the enum order suggested.
- **Seeks.** After `spec_player` + `spec_lock_to_current_player`, the target held through a seek backwards (55 of 55 frames) and a seek forwards (no re-target needed) with no new command.
- **Death.** On the death tick itself the view was already 23 u from the eyes (the death cam starting). About 120 ticks later the target was dropped, and 74 ticks after that the game picked another player, with `spec_autodirector 0`. So a POV shot must end **before** the death tick (`editor::new_shot` already ends 1 tick before it), and the script should fail a shot whose target changes or whose view leaves the eyes.
- **`mirv_fov 100`** changed the rendered FOV from 90 to 100 during demo playback; `mirv_fov default` put it back.
- **Audio.** A take recorded with `startMovieWav 1` wrote `audio.wav` of 1.033 s beside 31 frames at 30 fps (1.033 s). With `startMovieWav 0` no `audio.wav` was written. Sync by ear and the lead-in trim are still to check when muxing is built (Phase C).
- **Console-set cvars** (set with the console command, read back through `AdvancedfxCVar`; "accepted" means the value changed, not that the picture changed):
  - accepted: `spec_autodirector`, `cl_obs_interp_enable`, `cl_show_observer_crosshair`, `cl_draw_only_deathnotices`, `cl_drawhud_force_radar`, `hud_showtargetid`, `r_drawviewmodel`, `r_drawskybox`, `fog_override`, `fog_enable`, `fog_start`, `fog_end`, `cl_disable_postprocessing`, `sv_skyname`;
  - refused: `r_draw3dskybox`, `mat_colcorrection_disableentities`, `viewmodel_fov` (the probe asked for 0, which may simply be below its range; `mirv_viewmodel` is the planned route anyway, §22.3);
  - `spec_mode` could not be read through `AdvancedfxCVar` at all.
  - Each accepted look cvar still needs a picture check before it becomes a preset option.
- **Crosshair.** Both takes show one. With `cl_show_observer_crosshair 2` on a human player, a small dot (that player's style); with `0` on a bot, a cross. Those differ, so the setting has an effect, but this pair doesn't separate it from `cl_observed_bot_crosshair` (bots). The help texts (client.dll): `cl_show_observer_crosshair` "Show the crosshair of the player being observed. 0 = off, 1 = friends and party only, 2 = everyone"; `cl_observed_bot_crosshair` "Crosshair shown when observing a bot. 0 = show your crosshair, 1 = show your crosshair only when the bot can be taken over (otherwise default), 2 = always show the default crosshair".
- **`cl_draw_only_deathnotices 1`** still drew the "bomb has been planted" centre message; no kill happened in the take, so the kill feed wasn't seen. The demo bar showed because the probe doesn't hide `HIDDEN_PANELS`.
- **Settings** were put back after every run (`cs2_video.txt` restored, the script's `restored` marker written).
- **Still not checked:** `mirv_viewmodel`, `mirv_deathmsg` filters, `mirv_replace_name`, whether the fog/sky cvars change the picture, `snd_mute_losefocus`.

### 22.12 How a POV shot renders (Phase C, 2026-12-02)

Built from §22.1, §22.2, §22.6 and the Phase A results (§22.11). Run in CS2 on 2026-12-02; the results are at the end of this section.

- **Job.** A batch holds camera paths and POV shots (`RenderJob::kind`, `ShotKind::Path`/`Pov`, sorted by first tick). A POV job writes no `shot.campath.xml` and no roundtrip campath. `job.json` from before Phase C still opens (the kind is flattened into the job, so old files read as paths).
- **Per shot** (`ShotConfig`): `fps` (a POV shot's own, else the project's), `lead_in`, `audio` (`startMovieWav`) and `pov { steamid, fov }`. `host_framerate`, `mirv_streams record fps` and the frame check all use the shot's `fps`.
- **Script, on arming a POV shot:** `mirv_fov <fov>` if the shot sets one; `spec_autodirector 0`, `cl_obs_interp_enable 0` (both saved and put back with the batch's cvars, `POV_CVARS`); `spec_mode 2`; `spec_player <index>`, where `<index>` is the player controller whose `getSteamId()` equals the shot's SteamID64 (`pov-player` if none). It then waits until `getObserverTargetHandle()` points at that controller's pawn in mode 2 (re-sending `spec_mode 2` and `spec_player` every 25 frames; `pov-acquire` only once the demo reaches the shot's lead-in, or after `POV_ACQUIRE_MS` = 60 s of wall-clock time, with a `seen-mode…-target…-pawn…-tick…` marker of what the spectator was on), runs `spec_lock_to_current_player`, and records.
- **Per-frame checks while recording** (each fails the shot, and the batch goes on to the next): target is another pawn (`pov-target`); observer mode isn't 2 (`pov-mode`); the target's health is 0 (`pov-dead`); the rendered view is more than `POV_EYE_TOLERANCE` (1 u) from the target's `getRenderEyeOrigin()` (`pov-view`), except in the dip after a landing, §22.15; a getter threw (`pov-check`). After the shot: `mirv_fov default`.
- **Sound.** POV shots record sound unless the shot's Audio is off; camera paths only with Render > Video > Sound for camera paths (`RenderSettings::path_audio`, off by default). After the video exists (HLAE's preset, or `make_video`), `ffmpeg::add_audio` runs the §22.6 command, logs to `ffmpeg-audio.log` beside the take and replaces `video.<ext>`. The WAV is kept. A shot that asked for sound and got no `audio.wav` fails its check.
- **App.** Render (one) takes the selected POV shot, else the active path, in the drawer, the Render menu and `--render`; Render all and `--render-all` take every path and POV shot.
- **In-game run (2026-12-02, de_cache demo one patch old, debug build, `--render-all`, MP4 preset):**
  - First try: the POV shot failed `pov-acquire` after the original 150-frame limit. The `seen` marker showed mode 2 on another pawn, and the demo tick still at the pre-roll tick: after `demo_gototick` the demo sat almost still. On the passing run the spectator reached the player after 4,927 frames while the tick went only from 13978 to 13999. So the deadline is now the demo's own progress, not a frame count.
  - Then: the POV shot (607 ticks at 60 fps) passed. 572 frames for 572 expected, the view on the player's eyes every frame, clock drift 0.002 ticks, FOV 120 via `mirv_fov`. A 3 s camera path with sound passed in the same batch: 183/183 frames, pose error 0.0001 u.
  - Sound: both videos got an AAC stereo 44.1 kHz track the length of the take (POV: video 9.52 s, audio 9.53 s). `-shortest` cost 1-2 frames and was dropped (§22.6).
  - Frames checked locally only: they show player names.


### 22.13 Visual settings and presets (Phase D, 2026-12-02)

Command syntax read in HLAE's source at the pinned commit d732556b:

- **`mirv_deathmsg`** ([DeathMsg.cpp L300-365, L1522](https://github.com/advancedfx/advancedfx/blob/d732556bb62d8e6b594cec23dcb3f5ebe2f43fbe/AfxHookSource2/DeathMsg.cpp#L300); [shared/MirvDeathMsgFilter.h L180-220, L350-400](https://github.com/advancedfx/advancedfx/blob/d732556bb62d8e6b594cec23dcb3f5ebe2f43fbe/shared/MirvDeathMsgFilter.h#L180)):
  - `lifetime <seconds>|default`.
  - `localPlayer default|x<xuid>`. `x<n>` is the SteamID64.
  - `filter add attackerMatch=!x<xuid> block=1` blocks every notice whose attacker isn't that player.
  - `filter clear` removes every rule, the user's own too. There is no "remove the rule I added" by content, so the undo is `filter clear`; the UI says so.
  - **Hide assists: `filter add assisterId=-1 assistedflash=0`. Read in the source and checked in CS2 on 2026-12-29.**
    - ***Checked in CS2*** (game 1.42.0.2, HLAE 2.193.2, one start, real build with this rule after "Only the player's kills"; frames about 1 s after each kill). With the rule, a flash assist, an ordinary assist and two kills without one showed only killer, weapon and victim, with no gap and the same headshot icons, in a POV shot and on a camera path. Together with "Only the player's kills" and the highlight: only the player's kill, in its red frame, without the assist. In the next shot without the rule, name, "+" and flash icon were back, so `filter clear` leaks nothing. The same rule with `block=1` emptied the kill feed, so CS2 took the rule. A kill the shot's player only assisted had no red frame with or without the rule.
    - *Not seen in that test:* wallbang and smoke icons, and whether a kill just before a shot's start can still show its assist (the run-up began after the only such kill).
    - *`assisterId=-1`* is taken as a user id ([DeathMsg.cpp L299-342](https://github.com/advancedfx/advancedfx/blob/d732556bb62d8e6b594cec23dcb3f5ebe2f43fbe/AfxHookSource2/DeathMsg.cpp#L299)) and used as it is ([L366-401](https://github.com/advancedfx/advancedfx/blob/d732556bb62d8e6b594cec23dcb3f5ebe2f43fbe/AfxHookSource2/DeathMsg.cpp#L366)). An `x` SteamID that isn't in the demo becomes 0 instead (L397), which can be a real player, so never use one here.
    - *What CS2 then gets:* only `GetPlayerSlot("assister")` is rewritten, to slot -1 ([L791-798](https://github.com/advancedfx/advancedfx/blob/d732556bb62d8e6b594cec23dcb3f5ebe2f43fbe/AfxHookSource2/DeathMsg.cpp#L791)). `GetPlayerController`, `GetPlayerPawn`, the handles, `HasKey` and `GetInt("assister")` still give the real assister. Which of them CS2 asks isn't in HLAE's source; the name and "+" went away in the test, so slot -1 is enough.
    - *`assistedflash=0`* is rewritten only in `GetInt` ([L754-768](https://github.com/advancedfx/advancedfx/blob/d732556bb62d8e6b594cec23dcb3f5ebe2f43fbe/AfxHookSource2/DeathMsg.cpp#L754)), not in `GetBool` (L751-753). The demo's field is a bool, so it may do nothing: the flash icon went away in the test, but that could also come from the missing assister. Both were only tried together.
    - *Why -1 (inferred from the source, then confirmed by the test):* a kill without an assister carries user id 65535 in the demo, and HLAE reads ids as `(int)(int16_t)` ([L954-956](https://github.com/advancedfx/advancedfx/blob/d732556bb62d8e6b594cec23dcb3f5ebe2f43fbe/AfxHookSource2/DeathMsg.cpp#L954)), which makes that -1.
    - *Several rules* run in the order they were added ([L1000-1061](https://github.com/advancedfx/advancedfx/blob/d732556bb62d8e6b594cec23dcb3f5ebe2f43fbe/AfxHookSource2/DeathMsg.cpp#L1000)). A rule without a match applies to every kill, each rule changes only the fields it names, and only `lastRule=1` stops the list. `block` and this rule therefore work in either order. Matching goes by the original players.
    - *`assisterName`* is no substitute: it writes the name on the player's controller ([L1087-1089](https://github.com/advancedfx/advancedfx/blob/d732556bb62d8e6b594cec23dcb3f5ebe2f43fbe/AfxHookSource2/DeathMsg.cpp#L1087)) and nothing puts it back.
    - *When it starts:* like every rule here it is added when the shot is armed, after the seek. Whether a notice from the seek or the first pre-roll frames can still show an assist at the start of a shot is still open.
    - *Undo:* `filter clear` ([MirvDeathMsgFilter.cpp L184-189](https://github.com/advancedfx/advancedfx/blob/d732556bb62d8e6b594cec23dcb3f5ebe2f43fbe/shared/MirvDeathMsgFilter.cpp#L184)), once for both rules. Path shots now run it too when this is on.
- **`mirv_replace_name`** ([ReplaceName.cpp L198-226](https://github.com/advancedfx/advancedfx/blob/d732556bb62d8e6b594cec23dcb3f5ebe2f43fbe/AfxHookSource2/ReplaceName.cpp#L198)): `byXuid add x<xuid> <name> [<tag>]`, undone with `byXuid remove x<xuid>`.
  - **How HLAE reads the name** (read at `d732556b`, 2026-12-21; the file has no comments on quoting): the command does no tokenizing of its own. It takes `args->ArgV(3)`, skips one leading `x` (case-insensitive) and reads the rest with `strtoull(…, 10)`, without validation (a bad id becomes 0 or a prefix). The name is `args->ArgV(4)` and the tag `ArgV(5)` (else `""`), kept in a `std::string` in a `std::map<uint64_t, ReplaceName_s>`, with no length limit, escaping or encoding handling. `GetDecoratedPlayerName` builds `tag + " " + name` into the game's `CBufferString`. So the name is exactly one token as **CS2's** console split it; that split (quotes, `;`, `//`) is the engine's and isn't in HLAE's source, so it was not read.
  - **Custom player names (0.1.7):** Sightline therefore never relies on escaping. `sightline_core::names::sanitize` drops `"`, `'`, `\`, `;`, backticks, control characters, bidi controls and zero-width marks, folds whitespace, trims and caps at 32 characters (`MAX_CHARS`), and refuses an empty result. It runs when a name is typed, on project load, and again in `script::render_script`, which also drops a key that isn't a SteamID64. The script quotes the name: `mirv_replace_name byXuid add x<id> "<name>"`. The names travel in the script's JSON (`ScriptConfig::names`, written by serde_json), so the JS string needs no escaping of its own. A custom name applies to every shot; Replace names gives "Player k" to the rest. **Checked in CS2 on 2026-12-21** (game 1.42.0.2, HLAE at the installed release, a demo one patch older, one POV shot recorded by `--render`): four custom names, two plain, one `#Hash Name` and one `Slash // Name`, all showed exactly as typed in the recorded kill feed (killer and victims), so the quoted argument keeps `//` (no comment stripping inside quotes) and Panorama did not treat the leading `#` as a localisation token. Not tried: a name that is exactly an existing token (for example `#SFUI_…`), which Panorama may translate; that is cosmetic only, so `sanitize` keeps `#` and `/`. The settings guard put `cs2_video.txt` back and every saved settings file matched its hash from before the launch.
- **`mirv_viewmodel`** ([ViewModel.cpp L110-175](https://github.com/advancedfx/advancedfx/blob/d732556bb62d8e6b594cec23dcb3f5ebe2f43fbe/AfxHookSource2/ViewModel.cpp#L110)): `set X Y Z FOV Hand` (`*` keeps the game's value; hand 0 right, 1 left), `enabled 0|1`. FOV at most 68.
- **`mirv_noflash <0..1>`** ([MirvCommands.cpp L61-84](https://github.com/advancedfx/advancedfx/blob/d732556bb62d8e6b594cec23dcb3f5ebe2f43fbe/AfxHookSource2/MirvCommands.cpp#L61)): undone with `mirv_noflash 0`. Run before the shot's seek, not at arm (below).
- **mirv-script cvar types** (`AdvancedfxCVar`): Bool 0, Int16-UInt32 1-4, Int64/UInt64 5-6, Float32/64 7-8, String 9. X-ray (`spec_show_xray`) is now set like any other option instead of by its own code path.

How it is built:

- `sightline_core::visuals::VisualSettings` (HUD mode, radar, kill feed, viewmodel, no flash/sky/fog/post-processing, the hide options of §17 plus the name under the crosshair, replace names). `Visuals { preset, settings }` is what a project, a camera path or a POV shot keeps: a copy, so a project renders the same on a PC without that preset.
- **A preset is a link (2026-12-29, owner's request).** Saving over a preset updates the copies in the open project that still equal the preset's old settings, and nothing else (`sightline_core::preset_link`; the clicks are in the app's `preset_update`).
  - `Visuals::from` (`PresetCopy`: id, settings, "Show on") is the preset as it was when the copy was taken. Only the labels and buttons read it, never a render. It holds the whole settings, not a hash or a version number, because a setting added later gets the same default on both sides and stays equal, and because all three (copy, `from`, preset) go through the same number writing and reading.
  - A look stands in one of these ways (`Visuals::link`): Same; Older ("older version": equal to `from`, the preset was saved over since); Customised (different from `from`); Unsure ("customised?": different from the preset, and no `from`, or one with another id where the preset is from before ids); Another ("another preset"); Missing ("not on this PC").
  - "Show on" counts only for the project's look, and only for the kinds where a HUD would show (`Visuals::is_look`). A "Clean" from before "Show on" is therefore the same as today's.
  - `VisualPreset::id` is given to a preset when it is first saved and stays when it is saved over, so a new preset with an old name isn't taken for the one a copy came from. A preset from before ids gets one when `settings.ron` is read, a hash of its name and settings (`old-…`): the same at every start until the file is next saved with it, and another one for another PC's preset with the same name. Where such a preset's id isn't the copy's, the user is asked: it can be another PC's, or the same one after an older Sightline dropped the ids on saving `settings.ron`. The built-in ones have none.
  - Older files have no `from`. `Document::note_origins` fills it in right after opening, only where the copy equals the preset now or a former built-in one (`former_built_in_presets`, 0.1.2 to 0.1.9). That is not an unsaved change. Anything else is asked, never guessed. What waits is said after "Opened …" (`preset_link::opened_note`).
  - A look that comes to equal its preset later is its copy from then on (`Visuals::note_copy`): a duplicate of the shot the preset was updated from, say. That is noted on opening and at each save, in the undo steps too (`History::note_copies`), or it would read "customised" once the preset moves on.
  - "A copy of the project's" on a kind "Show on" hides the HUD for has other settings than the preset, so it names no preset ("Custom") and doesn't follow it.
  - Order: the preset is written to `settings.ron` first; if that fails, the presets in memory go back and the project stays as it was. The project's changes are one undo step (`History::commit_look`), the only kind that includes the project's look; undo and redo leave a look the user changed since. The preset itself isn't undone, so the copies then read "older version".
  - Render presets keep their own copy of a look and aren't updated. An add-on can't save a visual preset or write a look (`remote/edit.rs` never touches `visuals`), so it can't start an update.
- `RenderSettings::visuals` replaces §17's hide fields. Older projects and presets migrate field by field; `hide_target_id` (new) migrates as off, so an old project records exactly what it did before. Such a project shows "Custom" until a preset is picked.
- `CameraPath::visuals` and `PovShot::visuals` are `Option`: `None` uses the project's.
- **Show on (2026-12-29, owner's request).** `Visuals::show_on` (`ShowOn`) says which kinds of shot (`TakeKind`: POV, follow, camera path) show the project's HUD. For a kind that is off, `Visuals::resolve(own, kind)` gives the project's look with the HUD and radar Hidden and no drawn crosshair, even when the radar is set to Shown; sky, fog, exposure, grade and the rest stay. A path's or shot's own look ignores it: a copy of the project's look copies what that kind shows now and has all three on, and its card has no "Show on". Every use goes through `resolve` (`RenderSettings::visuals_of`, `ShotKind::visuals_in`): renders, Test look and its "changed since", Play in CS2 and its live look, the checklist, the disk estimate, the HUD mock-up, the key preview and an add-on's pictures. New projects start with POV shots only. **Checked in CS2 on 2026-12-29** (the same start as Hide assists above): with Frag clip, the radar set to Shown and only POV shots ticked, the player shot showed the kill feed, radar and crosshair, and the camera path over the same kills showed none of them.
- Presets: built in "Clean" (the old defaults), "Frag clip" (crosshair and kill feed, the POV player's kills only, highlighted, and since 2026-12-29 without assists) and "Game HUD"; the user's own in `settings.ron` (`visual_presets`). Users can't take a built-in name. A look that differs from its preset says how after the name ("A preset is a link" above). A preset saves "Show on" too: Game HUD has all three kinds on, Clean and Frag clip POV shots only.
- `sightline_hlae::render::look(settings, pov)` turns one shot's settings into cvars (`CvarSet`, saved before the batch, set when the shot arms, put back after) and HLAE commands with their undo. Each shot sets every option to its own value or the value saved before the batch, so a shot never keeps the previous shot's look. The kill-feed player options and the viewmodel act only in POV shots (they need a SteamID / a first-person view).
- `cl_drawhud 1` plus `cl_draw_only_deathnotices 1` is the "Crosshair and kill feed" HUD (§22.4). CS2 still showed the bomb-planted message (§22.11) until the script hid the centre alerts (§12).
- Replace names numbers players "Player 1", "Player 2", … in controller entity order.
- No fog is `fog_override 1`, `fog_enable 0`; fog can only be turned off, not edited.
- UI: the Render drawer's Visuals card (preset, every option, Save as preset), the same options in the prompt before a render, a Visuals row on the path and POV shot cards (the project's, a copy of it, or a preset, with its own editor), and a warning line in the render checklist listing the options in use that haven't been checked in CS2 yet (`VisualSettings::untested`).

Checked in CS2 on 2026-12-02: two batches of four shots each, rendered headless (`--render-all`), POV shots and camera paths. Every shot passed: frame counts, clock drift 0.001-0.002 ticks, poses, and the POV eyes every frame. The frames were checked locally only, because they show the map's players.

- **Work as built:**
  - the HUD modes (Game, crosshair and kill feed, kill feed only);
  - radar Shown and Hidden;
  - kill feed highlight;
  - only the player's kills (another player's kill was missing from the filtered shot and present in the unfiltered one);
  - hidden viewmodel, and moved viewmodel (left hand, offset);
  - no sky (black sky);
  - no fog (no haze);
  - replaced names ("Player N" in the kill feed).
- **Two fixes came from it:**
  - **Highlight off.** `mirv_deathmsg localPlayer default` sets `useHighlightId = false` ([MirvDeathMsgFilter.cpp L250-275](https://github.com/advancedfx/advancedfx/blob/d732556bb62d8e6b594cec23dcb3f5ebe2f43fbe/shared/MirvDeathMsgFilter.cpp#L250)). That leaves the highlight to CS2, which highlights the spectated player's kills. So a POV shot with the highlight off, and every camera path, now sends `localPlayer x1`. That SteamID belongs to nobody: bots are 0, and HLAE compares the controller's xuid (`render::NOBODY_XUID`). With this fix, the shot showed no red frame.
  - **Kill feed time.** The highlighted player's notices last `lifetime` times CS2's local-player modifier. HLAE writes `LifetimeMod` into that field only while it is set ([DeathMsg.cpp L945-1120](https://github.com/advancedfx/advancedfx/blob/d732556bb62d8e6b594cec23dcb3f5ebe2f43fbe/AfxHookSource2/DeathMsg.cpp#L945)). Before the fix, a 2 s lifetime still left the highlighted kill on screen. Now `lifetime <t>` is followed by `lifetimeMod 1` (undone with `lifetimeMod default`). After the fix, the highlighted and the plain kill began fading at the same moment, about 2.3 s after the kill.
- **No flash and no post-processing, checked 2026-12-03** at three real flashbang blinds of the test demo (POV shots from 32 ticks before the pop to 192 after; frames checked locally):
  - **How `mirv_noflash` works.** HLAE detours client.dll's `OnFlashMaxAlphaChanged` ([pattern L459-465](https://github.com/advancedfx/advancedfx/blob/d732556bb62d8e6b594cec23dcb3f5ebe2f43fbe/AfxHookSource2/MirvCommands.cpp#L459), [detour L534](https://github.com/advancedfx/advancedfx/blob/d732556bb62d8e6b594cec23dcb3f5ebe2f43fbe/AfxHookSource2/MirvCommands.cpp#L534)). The game calls it with the pawn's new `m_flFlashMaxAlpha`, and HLAE scales that by (1 - amount) ([L49-84](https://github.com/advancedfx/advancedfx/blob/d732556bb62d8e6b594cec23dcb3f5ebe2f43fbe/AfxHookSource2/MirvCommands.cpp#L49)). So it acts only when the demo sends that value. A seek resends it; a second full flash with the same value doesn't.
  - **At arm it did nothing.** Set when the shot was armed (after the seek), the white-out looked the same as without it.
  - **Before the seek it works.** The script now runs it before each shot's seek (`ShotLook::seek_commands`) and undoes it (`seek_undo`) before the next shot's seek, at batch end and on failure. Confirming batch, 4/4 PASS: the same blind plain (peak mean 196) then with no flash (114, the pre-pop level); another blind with no flash (110) then plain (213). So the undo before the next seek works, and seeking backwards and forwards both work.
  - **No post-processing acts, but not as a flash remover.** Normal frames look the same (earlier PSNR 32 dB; pre-pop frame means equal here). During a flash or smoke haze, the haze turns dark brown instead of white (frame mean about 100 against about 175).
- **"Upside-down" test path: test data, not a bug (checked 2026-12-03).** The Phase D test path (two keys with identity quaternions at z = 1200 on de_cache) looked upside down in CS2 and still passed the pose check. It was not flipped: the camera sat about 400 u under the map's floor (a POV eye nearby was at z = 1676), looking level along +X. The map showed above the horizon, seen from below, and CS2's sky below it (black in the no-sky shot). Sightline's own path camera at the same tick shows the same layout. HLAE handed the engine pitch −0, yaw 0, roll 0 (`val.R.ToQREulerAngles().ToQEulerAngles()`, [`AfxHookSource2/main.cpp` L688](https://github.com/advancedfx/advancedfx/blob/d732556bb62d8e6b594cec23dcb3f5ebe2f43fbe/AfxHookSource2/main.cpp#L688)), and the receipt read back the same from `currentView` (`rX` pitch, `rY` yaw, `rZ` roll, same file L731). So the pose check was right to pass. No code change.

### 22.14 Preview of the HUD and kill feed (Phase E, 2026-12-03)

The path camera, Player view and the key preview's PiP draw a schematic of what the shot's visual settings leave on screen (`hud_preview`; Show ▾ > HUD mock-up turns it off). It follows §22.9: a mock-up, not a look-alike. It draws the look for the kind of camera shown ("Show on", §22.13); in Player view that is the POV or follow camera being tried out.

- **Source for the kill feed:** `panorama/styles/hud/huddeathnotice.vcss_c` in `pak01_dir.vpk`, read with Sightline's VPK reader (§18.2) and a printable-string scan of the compiled stylesheet. Values used:
  - `DeathNoticeLifetime: 5.0`, `DeathNoticeLocalPlayerLifetimeMod: 1.5`, `DeathNoticeFadeOutTime: 1.0s`.
  - Names: CT `#6f9ce6`, T `#eabe54`.
  - Panel: `margin-top: 72px`, `padding-right: 10px`, right-aligned, `flow-children: down` (newest at the bottom), 3 px between notices, padding 6/10/3/10, labels 16 px with at most 160 px and an ellipsis, corner radius 3 px.
  - Killer notice: `2px solid #e10000` border on `#000000e7`. Victim notice: `#630606d2`.
  - Sizes are in 1080-pixel units and scale with the frame's height.
- **Approximations:**
  - Plain notices use `hud-blur-bg-color`, which isn't in that file; drawn as black at alpha 0x90.
  - The death notice is native code (`CSGOHudDeathNotice`), so whether the 1.5× applies only to kills by the local player or also to deaths isn't known. The preview gives it to any notice that involves the highlighted player. With a lifetime set, HLAE forces the modifier to 1 (§22.13) and so does the preview.
  - Weapons are written as text (`weapon_ak47` → `AK47`); CS2's icons are Valve assets.
  - Replace names numbers the players in timeline order among players with a SteamID; the script numbers controllers in entity order (§22.13), so numbers can differ. Bots keep their names in both.
  - Team bar, health, armour, ammo and radar are labelled outlines where CS2 puts them, not their look.
- **Crosshair:** Drawn uses the same `sprite` as the frames (§23.12). Own uses the player's code from the demo through the same sprite, else CS2's default; a style Sightline doesn't draw falls back to the default.
- **Not previewed (in game only):** sky, viewmodel, fog, exposure, colour grade, post-processing, sound. A tag at the bottom-left of the viewport says so.

### 22.15 CS2's dip after a landing (2026-12-27)

A POV shot failed with `pov-view` while its frames looked right: the player had just landed. Measured in CS2 (1.42.0.2, 64-tick Premier demo) with a listener that saved `currentView`, `getRenderEyeOrigin()`, the demo's time and the target's health on every frame:

- **What CS2 does.** After a landing it lowers the in-eye view under the player's eyes and raises it again. `getRenderEyeOrigin()` doesn't have the dip.
- **Shape.** Straight down (0.000 u sideways), always 3.00 u at most, over in 0.2 s. Per frame at 60 fps: 0.06, 0.44, 1.50, 2.55, 2.94, 3.00, 2.94, 2.56, 1.50, 0.44, 0.06. Over 1 u for 7 frames (0.1 s).
- **When.** The same on 13 landings, falling at 256 to 581 u/s in the demo, 3 of them jumps in place (an ordinary jump lands at about 300 u/s). Landings up to 214 u/s had none, and crouching, standing up and steps don't move the view off the eyes.
- **Not prediction.** The same curve with `cl_demo_predict` 1 and 0.
- **A death looks different.** On the first frame after six deaths, one of them 25 ticks after a landing, the view was 16 to 23 u beside the eyes and 10 to 15 u under them, and further on the next frames.

So the script allows the view under the eyes, with at most `POV_EYE_TOLERANCE` (1 u) sideways, down to `POV_DIP_DEPTH` (4 u) and for at most `POV_DIP_SECS` (0.25 s) more than 1 u away. Anything else fails as before. A `pov-view` failure notes how far off the view was and the tick (`view-side<u>-down<u>-tick<t>.campath.xml`), and any shot that fails while recording keeps its receipts up to that frame. Follow shots place the camera themselves and Play in CS2 records nothing: neither has this check.

## 23. Crosshair and world look (checked 2026-12-02, research only)

The owner's request (2026-12-02): let the user pick or build the crosshair that POV recordings show, and change the sky, fog, colours and colour correction. Sources: CS2's own DLLs (strings and help texts read from the local install of 2026-11-28; a help text is quoted where the DLL has one), the local `cs2_user_convars_0_slot0.vcfg` files, HLAE at d732556b (§22.8) and the pages linked below. Nothing here has been tried in game unless §22.11 says so.

### 23.1 CS2's crosshair cvars after the September 2026 rework

CS2 reworked the crosshair in late September 2026: sizes no longer depend on the resolution, new styles, a half outline and an outline colour, and new share codes ([dust2.us, Sept 22](https://www.dust2.us/news/78121/breaking-cs2-september-22nd-update-brings-silent-reloads-new-gamemode-changes-to-premier-in-rush-hour-patch), [talkesport, Sept 24](https://www.talkesport.com/news/cs2/cs2-september-24-update-patch-notes/), [Steam news, Oct 1](https://store.steampowered.com/news/app/730/view/675133527946166402)). The current names, with client.dll's help texts:

| Cvar | Help text (client.dll) |
|---|---|
| `cl_crosshairstyle` | 0 = Dynamic Cross, 1 = Dynamic Circle, 2 = Dynamic Cross (Legacy), 3 = Static Circle, 4 = Static Cross, 5 = Static Cross (Shot Feedback), 6 = Dot Only, 7 = Dynamic Quad, 8 = Static Square, 9 = Static Quad |
| `cl_crosshair_length` | Length of each crosshair bar, scaled with screen resolution |
| `cl_crosshair_gap` | Offset added to the gap between the crosshair center and the bars |
| `cl_crosshair_thickness` | Thickness of the crosshair bars and circle, scaled with screen resolution (minimum 1 pixel) |
| `cl_crosshair_screen_height` | The resolution the user authored their size settings at |
| `cl_crosshaircolor_r/g/b`, `cl_crosshaircolor_a` | colour; alpha "0 = fully transparent, 255 = fully opaque" |
| `cl_crosshairoutline_r/g/b/a` | outline colour |
| `cl_crosshair_drawoutline` | 0 = No outline, 1 = Full outline, 2 = Half outline |
| `cl_crosshair_t` | T-style crosshair: hide the top bar |
| `cl_crosshairdot` | Draw a dot at the center of the crosshair |
| `cl_crosshair_recoil` | Crosshair follows the weapon's predicted recoil (aim punch) |
| `cl_crosshair_dynamic_splitdist`, `_splitalpha_innermod`, `_splitalpha_outermod`, `_maxdist_splitratio` | the legacy dynamic style's split (style 2) |
| `cl_crosshair_dynamic_spread_limit` | how far the dynamic styles open |
| `cl_ironsight_dot_scale`, `cl_ironsight_usecrosshaircolor` | the scope dot |
| `crosshair` | on/off |

- The pre-rework names (`cl_crosshairsize`, `cl_crosshairthickness`, `cl_crosshairgap`, `cl_crosshairalpha`, `cl_crosshaircolor`, `cl_fixedcrosshairgap`, …) are still in older vcfg files. client.dll has "Renaming '%s' to new convar '%s'", so CS2 migrates them on load. Sightline writes only the new names.
- They are **user convars**, saved per Steam account in `cs2_user_convars_0_slot0.vcfg`. `guard` (§17) snapshots `cs2_video.txt` and `cs2_machine_convars.vcfg` only. If the script changes the crosshair and CS2 then crashes, the user's own crosshair would stay changed, so `guard` must cover this file too before Sightline sets any crosshair cvar.
- `apply_crosshair_code` "Apply a crosshair code to the current crosshair settings." client.dll also has `BValidateCrosshairCode` and "Crosshair settings were imported, disabling cl_crosshair_recoil.", so importing a code turns recoil-follow off.

### 23.2 Share codes (`cs2-v1`)

From the MIT-licensed [csgo-sharecode 7.0.1](https://cdn.jsdelivr.net/npm/csgo-sharecode@7.0.1/README.md) ([`src/crosshair.ts`](https://cdn.jsdelivr.net/npm/csgo-sharecode@7.0.1/src/crosshair.ts), [`src/share-code.ts`](https://cdn.jsdelivr.net/npm/csgo-sharecode@7.0.1/src/share-code.ts)), read, not run:

- Since the 2026-09-30 update (CS2 1.41.8.8) codes are `CS` followed by 44 characters, no dashes. The old `CSGO-xxxxx-…` codes are refused on import. Interim formats `legacy-v3`/`legacy-v4` existed for a week.
- The 44 characters are one base-57 number, least significant digit first, alphabet `ABCDEFGHJKLMNOPQRSTUVWXYZabcdefhijkmnopqrstuvwxyz23456789`, written as 32 big-endian bytes.
- Byte 0 is a checksum: the sum of bytes 1–31 mod 256. Byte 1 is the version (1).

| Bytes | Field |
|---|---|
| 2–3 | `screenHeight`, u16 LE (0 refused; below 240 raised to 240) |
| 4 | bits 0–4 style (≤ 9), bit 5 follow recoil, bit 6 centre dot, bit 7 T style |
| 5–8 | colour R, G, B, A |
| 9–12 | outline R, G, B, A |
| 13 | bits 0–5 thickness (≤ 32), bits 6–7 outline mode (≤ 2) |
| 14–15 | gap, i16 LE, −3840..3840, raw |
| 16 | length, raw |
| 17 | dynamic spread limit, raw |
| 18–21 | u32 LE: bits 0–6 split distance; 7–13 inner split alpha ÷ 100; 14–20 outer split alpha (+30) ÷ 100; 21–27 split size ratio ÷ 100; bit 28 scope dot uses crosshair colour |
| 22 | scope dot scale = (byte + 10) ÷ 100, ≤ 2 |
| 23–31 | unused (zero) |

The library maps each field to the cvar of the same meaning in §23.1 (`crosshairToConVars`). How the raw gap, length and thickness relate to the cvar values (a scale or not) is the library's reading; check one known code against the cvars CS2 writes after `apply_crosshair_code` before trusting a Sightline decoder. Writing our own decoder is about 100 lines with no dependency. Checked in game (§23.8): `apply_crosshair_code` rescales length, thickness, gap, spread limit and split distance from the code's `screenHeight` to 1080, and maps the split alphas as in the table. A decoder that sets `cl_crosshair_screen_height` to the code's value and the raw sizes needs no rescaling and no unlock.

### 23.3 Whose crosshair a POV shows

- `cl_show_observer_crosshair` "Show the crosshair of the player being observed. 0 = off, 1 = friends and party only, 2 = everyone" and `cl_observed_bot_crosshair` (§22.11). With 2, Phase A's take showed the observed human's style.
- **Each player's code is in the demo:** `CCSPlayerController::m_szCrosshairCodes` is a networked string (client.dll's network var list). `sightline-demo` already reads controller fields by name (`BodyKeys`, `m_steamID`, `m_iszPlayerName`), so the same route reads it. Not yet tried on a real demo; old demos may hold pre-rework codes.
- So three sources for a shot's crosshair: the player's own (CS2 draws it, `cl_show_observer_crosshair 2`), a code (the user's, pasted; or the player's own from the demo, for the preview), or one built in Sightline. For the last two, whether a spectator with `cl_show_observer_crosshair 0` sees **their own** settings (the cvars Sightline sets) is the key in-game test; the bot take in §22.11 suggests yes (a cross, not the bot's dot), but bots have their own cvar.
- The crosshair only draws when the HUD draws it: `HudMode` Crosshair + kill feed or Game (§22.13).

### 23.4 Sky

- `r_drawskybox` "Render the 2d skybox." (engine2) turns the sky off; confirmed in game (Phase D, `no_sky`). `r_draw3dskybox` was refused (§22.11).
- `sv_skyname` is accepted but CS2 maps draw their sky from map entities (§22.5). `r_drawblankworld` "Render blank instead of the game world" exists (engine2); no change in game (§23.8).
- HLAE's `mirv_sky` swaps and tints the sky (§23.9; the first pass of this section missed it).

### 23.5 Fog

- client.dll: `fog_override`, `fog_enable`, `fog_start`, `fog_end`, `fog_color`, `fog_maxdensity`, `fog_hdrcolorscale`, and `fog_*skybox` versions (§22.5). `no_fog` works in game (Phase D).
- **engine2.dll has its own override set:** `fog_override_enable` "Use fog_override convars instead of world fog data", `fog_override_color` "Sets the fog color override", `fog_override_start`, `fog_override_end`, `fog_override_max_density`, `fog_override_exponent`. That is the route for "my own fog colour and distance". Untested.
- `r_csgo_enable_volume_fog`, `r_csgo_enable_cubemap_fog`, `r_csgo_enable_gradient_fog` (client.dll, no help text) switch each fog kind; `r_player_fog_distance_multiplier`, `r_player_fog_maxdensity_multiplier` exist. Untested.

### 23.6 Colour, exposure, post-processing, DOF

- client.dll, no help texts, untested: `r_csgo_postprocess_enable`, `r_csgo_enable_tonemapping`, `r_csgo_render_post_colorcorrection`, `r_csgo_render_post_bloom`, `r_csgo_render_post_bloom_strength`, `r_csgo_render_post_film_grain`, `r_csgo_render_post_local_contrast`, `r_csgo_render_post_fxaa`, `r_csgo_effects_bloom`, `r_ssao`, `r_ssao_strength`, `r_ssao_radius`. Each is an on/off or a strength for one post effect, so "no colour correction", "no bloom", "no film grain" are single cvars if CS2 lets them be set.
- `cl_disable_postprocessing` is accepted; its picture effect is not proven (§22.13).
- scenesystem.dll: `mat_tonemap_force_min`, `_max`, `_scale`, `_rate`, `_percent_target`, `_percent_bright_pixels`, `mat_tonemap_uncap_exposure`, `mat_tonemap_bloom_scale` (help texts only say "Override. Old default was …"). These pin exposure, which an auto-exposure flicker in a clip would want.
- materialsystem2.dll: `mat_colorcorrection` and `CPostProcessingSystem::ComputeOverrideColorCorrection`. Colour grading in CS2 is a LUT the map's post-processing volume picks; there is no cvar that takes a user LUT, so "my own colour grade" in game has no known route. HLAE has none either (§22.8). Grading is better done after recording, on the video (FFmpeg filters such as `eq` or `lut3d` in `make_video`), which also previews honestly.
- DOF: engine2.dll has `r_dof_override`, `r_dof_override_near_blurry`, `_near_crisp`, `_far_crisp`, `_far_blurry`, `_tilt_to_ground` (no help texts); client.dll has `r_dof2_maxblursize`, `r_dof2_radiusscale`. §22.5 said "no DOF cvar"; that was client.dll only. Untested whether demo playback renders it.
- **Cheat flags:** strings don't show a cvar's flags. Many `r_` and `mat_` cvars are cheats in Source games. HLAE has `mirv_cvar_unlock_sv_cheats` and `mirv_cvar_unhide_all` (§22.5). One probe run (like §22.11's) answers, per cvar, whether it is accepted without them and with them, and a picture check whether it changes anything.

### 23.7 What needs the game (one probe run, owner's OK)

1. Crosshair: with `cl_show_observer_crosshair 0` on a human POV, set a distinctive crosshair through cvars, then through `apply_crosshair_code`; does the take show it? Read back the cvars after `apply_crosshair_code <known code>` to check the decoder's scale.
2. `guard` restores `cs2_user_convars_0_slot0.vcfg` (unit test, no game).
3. Each untested cvar of §23.4-23.6: accepted plain, accepted after `mirv_cvar_unlock_sv_cheats 1`, picture changes (frame diff against a take without it).

### 23.8 In-game results (2026-12-02, `look_probe`, runs 1-4)

Probe: `crates/sightline-app/examples/look_probe.rs` (dev only; launches CS2 through `Cs2CommandLine`, settings snapshot and restore as for a render). One human POV on a current-patch demo, 1920x1080, `mirv_streams` takes compared by mean absolute difference per channel (noise between two base takes of the same ticks: about 5).

How to probe (learned the hard way):

- `clientFrameStageNotify` stage 5 does not fire while the demo is paused; a script that waits on it freezes (run 1). Stage 12 fires every drawn frame.
- **A paused demo shows no cvar change at all**, not even exposure (run 2). Every variant must replay ticks: `demo_gototick`, play, record.
- Run 4 used the render script's order for each variant (`script.rs` `arm()`): leave the eyes (`spec_mode 3`), seek, set the look, `spec_mode 2` + `spec_player <controller index>`, wait 20 frames on the player, record. Run 3 set the look while already locked on the player. The results below agree between the two.

Crosshair (§23.1-23.3):

- **In every take the crosshair is the observed player's own**, identical pixel for pixel across `cl_show_observer_crosshair` 2 and 0, a magenta crosshair set through the cvars (with 0 and with 2), a code's values set as plain cvars, and `apply_crosshair_code`. The cvars read back changed each time; the picture did not. So in demo playback the local crosshair settings do not reach a POV, and Sightline cannot pick the crosshair a POV records through the game.
- `apply_crosshair_code "<code>"` changes the cvars only after `mirv_cvar_unhide_all` + `mirv_cvar_unlock_sv_cheats` (run 3); without them, quoted or not, nothing changes (runs 3-4). Its readback confirms §23.2's mapping: sizes are rescaled from the code's `screenHeight` to 1080 (a 720 code: length 55 → 83, thickness 20 → 30, gap −25 → −38, spread limit 40 → 60, split distance 7 → 11); inner split alpha = raw ÷ 100, outer = (raw + 30) ÷ 100, ratio = raw ÷ 100; recoil is forced off. A 1080 code's raw values are set unchanged.
- Plain sets of every `cl_crosshair*` cvar, including `cl_crosshair_screen_height`, work without the unlock.
- `cl_draw_only_deathnotices 1` did not hide the spectator HUD in these takes (team bar, health, ammo stayed).

World (§23.4-23.6), accepted plain / picture:

| Cvar | Set plain | Picture in a POV take |
|---|---|---|
| `mat_tonemap_force_scale 3` | yes | much brighter (diff 49-54) |
| `mat_tonemap_force_min`/`_max 3` | yes | brighter (diff 23) |
| `fog_enable 0` / `fog_override 1` | yes | Phase D: no fog works; here no visible fog to remove |
| `r_drawskybox 0` | yes | no change on this map (its sky and backdrop stayed; Phase D saw it work on another shot) |
| `r_drawblankworld 1` | yes | no change |
| `fog_override_*` (engine2), client `fog_color`/`fog_start`/`fog_end`/`fog_maxdensity` (red fog) | yes (`fog_override_color` unreadable) | no visible tint |
| `r_csgo_postprocess_enable 0`, `cl_disable_postprocessing 1`, `r_csgo_enable_tonemapping 0`, bloom (`r_csgo_render_post_bloom`, `_strength`, `r_csgo_effects_bloom`), `_local_contrast` | yes | no change beyond noise |
| `r_dof_override` + near/far | yes | no blur (run 4 crop) |
| `r_csgo_render_post_mirror_horizontal 1` | yes (reads 1) | not mirrored |
| `r_csgo_render_post_colorcorrection`, `_film_grain`, `_fxaa` | read 0 before and after | — |
| `mat_colcorrection_disableentities`, `r_ssao 0` | only after the unlock | no change |
| `r_csgo_enable_volume_fog`, `_cubemap_fog`, `_gradient_fog`, `r_player_fog_distance_multiplier` | hidden until `mirv_cvar_unhide_all`; cubemap, gradient and player fog set after the unlock | no visible change |

Consequences for the plan (crosshair and world look):

- Crosshair in game: only "the player's own" (or none, through the HUD mode). A chosen crosshair (a code, the player's code from the demo, or one built in Sightline) would have to be drawn on the frames after recording, which is the same step as F3's colour grade (FFmpeg after CS2 closes). Owner approved drawing it (2026-12-02): CS2 records with the HUD's crosshair hidden, Sightline draws the chosen one after CS2 closes.
- World look in game through cvars: fog off and fixed exposure. Fog colour, colour grading, DOF: not through cvars; grading after recording (F3), or ReShade (§23.10). Sky swap and tint: `mirv_sky` (§23.9), tested in its own run; it records.
- The cheat unlock adds nothing a recording can use, so Sightline need not run it.

### 23.9 `mirv_sky`: swap and tint the sky (checked 2026-12-02, source and one CS2 run)

Missed by §22.8's first pass because it lives in `SceneSystem.cpp`. Added in AfxHookSource2 0.37.0 (HLAE changelog). Wiki: [Source2:mirv_sky](https://github.com/advancedfx/advancedfx/wiki/Source2%3Amirv_sky); tutorial: [Change the skybox](https://github.com/advancedfx/advancedfx/wiki/Tutorials-%28CS2%29#change-the-skybox).

- Command: [https://github.com/advancedfx/advancedfx/blob/d732556bb62d8e6b594cec23dcb3f5ebe2f43fbe/AfxHookSource2/SceneSystem.cpp#L1322-L1462](https://github.com/advancedfx/advancedfx/blob/d732556bb62d8e6b594cec23dcb3f5ebe2f43fbe/AfxHookSource2/SceneSystem.cpp#L1322-L1462).
  - `mirv_sky material <path.vmat_c> | default`: strips the trailing `_c`, precaches the material and sets it on every sky entity (`updateSkyboxEntities`, [L159-L230](https://github.com/advancedfx/advancedfx/blob/d732556bb62d8e6b594cec23dcb3f5ebe2f43fbe/AfxHookSource2/SceneSystem.cpp#L159-L230)). `default` puts the map's own back. Has to be given again after a map change.
  - `mirv_sky color <R> <G> <B> <A> | default`: sets the sky entities' `C_EnvSky.m_vTintColor` to RGBA and `m_flBrightnessScale` to A / 255 (at least 1e-6) ([L194-L195](https://github.com/advancedfx/advancedfx/blob/d732556bb62d8e6b594cec23dcb3f5ebe2f43fbe/AfxHookSource2/SceneSystem.cpp#L194-L195), [L1361-L1389](https://github.com/advancedfx/advancedfx/blob/d732556bb62d8e6b594cec23dcb3f5ebe2f43fbe/AfxHookSource2/SceneSystem.cpp#L1361-L1389)). So A is brightness, not transparency.
  - `mirv_sky clouds color <R> <G> <B> | default`: the cloud materials' `g_vColorTint`; again after a map change.
  - `mirv_sky clouds draw 0|1`.
- Materials: any compiled sky material the game can load. CS2's `pak01_dir.vpk` has 31 under `materials/skybox/` on this install (2026-12-02, `vpkls … materials/skybox .vmat_c`), for example `sky_de_dust2`, `sky_de_mirage`, `sky_de_nuke`, `sky_de_vertigo`, `sky_cs15_daylight01_hdr`, `sky_csgo_cloudy01`, `sky_overcast_01`, `sky_rain_night_01`, `sky_black`, plus test and lighting variants. Custom ones go, compiled, under `<HLAE>\resources\AfxHookSource2\cs2\materials` (tutorial). Sightline would list the VPK's at runtime with `sightline-source2::vpk`, never ship them.
- For a render: the script sets the shot's sky after the seek, like the other look cvars, and puts back `mirv_sky material default`, `mirv_sky color default`, `mirv_sky clouds color default`, `mirv_sky clouds draw 1` per shot and at the end.
- The preview can't show it (the map export has no sky, §3).

Tested in CS2 on 2026-12-02 with `look_probe` (`LOOK_PROBE_ONLY=sky`, HLAE at d732556b, a de_inferno demo; frames checked locally, not published). Each take is 6-10 frames at one tick, through either a fixed campath looking up at the sky from above the player ("cam") or the player's eyes ("pov"). "Diff" is the mean absolute pixel difference from the base cam take (0-255), whole frame and centre:

| Take | Commands | Diff | Seen |
|---|---|---|---|
| base cam / pov | none | 0 | the map's blue sky with clouds |
| black cam | `material materials/skybox/sky_black.vmat_c` | 39.4 / 33.0 | sky fully black |
| black pov | same | 6.5 | black where the sky shows (little sky in that view) |
| night cam | `material …/sky_rain_night_01.vmat_c` | 27.8 / 23.6 | dark blue night sky |
| dust2 cam | `material …/sky_de_dust2.vmat_c` | 8.8 / 6.8 | brighter, clearer blue sky |
| tint red cam / pov | `color 255 0 0 255` | 30.3 / 24.6, pov 6.9 | sky solid red, clouds red too |
| dim cam | `color 255 255 255 80` | 22.3 / 17.1 | sky darker (A is brightness) |
| clouds off cam | `clouds draw 0` | 0.5 / 0.2 | barely changed |
| clouds red cam | `clouds color 255 0 0` | 0.5 / 0.2 | barely changed |
| black kept, then after seek | black, not reset; next take seeks with `demo_gototick` | 39.4, then 39.9 | still black after the seek |
| end | all four `default`s | 1.0 / 0.8 | back to the map's sky |

- Recorded: `mirv_sky` changes show in `mirv_streams` takes, through a campath and through a POV. Materials swap, `color` tints (the map's clouds are part of the sky material and tint with it), and A dims.
- A swap survives `demo_gototick`, so the script sets it once per shot after the seek and resets it per shot and at the end. The four `default`s put the map's sky back.
- `clouds draw` and `clouds color` barely change de_inferno. Its clouds are in the sky material, not separate cloud materials. Untested on maps with cloud layers. Sightline can offer them as advanced options, or leave them out.
- The map's lighting and fog don't follow the new sky: the night sky over day-lit buildings looks like a backdrop, not night. Fog off (§23.8) and exposure are the levers for the rest.
- For a probe or script camera: only `mirv.getMainCampath()` drives the view. A cubic campath needs at least 4 keys (`CamPath::CanEval`), and with fewer the view silently stays on the player.

### 23.10 ReShade and HLAE's ReShade addon (checked 2026-12-02, source and wiki only)

What ReShade is: a post-processing injector for games. It loads into the game as `dxgi.dll`, takes each frame (and the depth buffer) and runs shader effects (`.fx`) over it: colour grading and LUTs, curves, levels, vibrance, sharpening, bloom, film grain, vignette, and depth-based ones like depth of field and ambient occlusion. Its overlay (Home key) picks the effects and their settings; a preset is an `.ini`. People use it to make games look different or for screenshots and videos.

HLAE's addon: [ReShade_advancedfx wiki](https://github.com/advancedfx/ReShade_advancedfx/wiki).

- Gives ReShade HLAE's depth buffer (better than ReShade's guess) and runs the effects before CS2 draws the HUD, so text and the crosshair stay sharp. HLAE changelog: "Added better depth for ReShade and mirv_streams".
- CS2 needs HLAE 2.182.0+, ReShade 6.4.1+ "with full add-on support", addon 1.4.1+.
- Setup (wiki): the custom loader injects `AfxHookSource2.dll` first and ReShade's `dxgi.dll` second; MSAA and FSR off; ReShade's Generic Depth addon off; preprocessor `RESHADE_DEPTH_INPUT_IS_REVERSED 0`, `RESHADE_DEPTH_LINEARIZATION_FAR_PLANE 255`; a `ReShade.ini` may be needed beside `cs2.exe`. Known issue: ReShade can switch itself off for a moment when video settings change.
- Loader: `-hookDllPath` may be given more than once; the first clears the list, each one appends, injected in order ([https://github.com/advancedfx/advancedfx/blob/d732556bb62d8e6b594cec23dcb3f5ebe2f43fbe/hlae/Program.cs#L177-L193](https://github.com/advancedfx/advancedfx/blob/d732556bb62d8e6b594cec23dcb3f5ebe2f43fbe/hlae/Program.cs#L177-L193)). Sightline's `launch.rs` passes one today, so adding ReShade is a second `-hookDllPath`.
- `mirv_reshade enabled 0|1`, `depthCompositeSmoke 0|1`, `forceFullResSmoke 0|1` ([https://github.com/advancedfx/advancedfx/blob/d732556bb62d8e6b594cec23dcb3f5ebe2f43fbe/AfxHookSource2/RenderSystemDX11Hooks.cpp#L6340](https://github.com/advancedfx/advancedfx/blob/d732556bb62d8e6b594cec23dcb3f5ebe2f43fbe/AfxHookSource2/RenderSystemDX11Hooks.cpp#L6340)); warns when ReShade or the addon isn't loaded. No preset switching.
- The effects are drawn into the game's render target before the UI ([L2545-L2581](https://github.com/advancedfx/advancedfx/blob/d732556bb62d8e6b594cec23dcb3f5ebe2f43fbe/AfxHookSource2/RenderSystemDX11Hooks.cpp#L2545-L2581); fallback before Present, L2908), so recordings should include them. Untested.
- What it would mean for Sightline: in-game colour grading and real DOF, which CS2's cvars can't do (§23.8). Costs: the user installs ReShade and the addon themselves (Sightline never downloads them), a change to how CS2 is launched (an architectural change, owner to decide), MSAA and FSR off, and looks are built in ReShade's own overlay, not in Sightline. Open: picking a preset per shot (ReShade.ini's preset path, not checked), and whether takes record it. Grading after recording (F3, FFmpeg) needs none of this.

### 23.11 World look in Sightline (F2, built 2026-12-02)

What the World card sets per shot, from §23.8-§23.9. Code: `sightline_core::visuals` (`Sky`, `Exposure`), `sightline_hlae::render::look`, `sightline-app` `skies` and `ui::sky_options`/`exposure_options`.

- **Sky** (`VisualSettings::sky`): Map's own (nothing sent), Off, or Swap to a material from CS2's `pak01_dir.vpk`.
  - Off is `mirv_sky material materials/skybox/sky_black.vmat_c` (`BLACK_SKY`), because `r_drawskybox 0` changed nothing in a take (§23.8). The old `no_sky` field (never released) is gone; older files load without it.
  - The list is every `materials/skybox/*.vmat_c` in `pak01_dir.vpk`, read at runtime on a background thread (`skies`, 31 on this install, the same as §23.9). Sightline ships none.
  - A material only reaches the console if `sky_material_ok` passes: relative, ends in `.vmat_c`, no `..`, only `[A-Za-z0-9_-./]`.
  - Undo per shot: `mirv_sky material default`.
- **Tint and brightness** (`sky_tint`, `sky_brightness`): one `mirv_sky color R G B A`, sent when a tint is set or brightness is under 100%. No tint is 255 255 255; A = brightness × 255, rounded (A is brightness, §23.9). Not sent with the sky off. Undo `mirv_sky color default`.
- **Cloud layers** (`sky_clouds`, default on): off sends `mirv_sky clouds draw 0`, undo `mirv_sky clouds draw 1`. Barely visible on de_inferno (§23.9), so it is listed as not checked in CS2 (`untested`). Cloud colour is left out.
- **Fog**: unchanged, `fog_override 1`, `fog_enable 0` (§23.8).
- **Exposure** (`Exposure::Auto`, or `Fixed(v)` with v in 0.1-4, default 1): fixed sets both `mat_tonemap_force_min` and `mat_tonemap_force_max` to v (§23.8: equal values pin exposure; 3 is brighter). They are option cvars, saved and put back by the script like the others. `CvarSet::value` became an `f64` for this; whole numbers still print as before.
- Order in a shot: after the seek, like every look command, so a swap is never lost to `demo_gototick` (§23.9).
- The map view can't show any of the sky settings (the export has no sky, §3), so the card names the chosen sky and says it shows only in the recording.
- **Render check (2026-12-02):** one headless `--render-all` of four paths with the same fixed camera, 64 ticks each, on de_inferno (demo patch 14200, game 14201), 1280x720 at 60 fps.
  - Paths: Plain; Night tinted (`sky_rain_night_01`, tint 255 120 60); No sky, no fog, fixed 3; Dust2 at 40% with clouds off.
  - Every shot passed: 63/63 frames, pose against the preview 0, clock drift at most 0.006 ticks, the HLAE round trip identical. `cs2_video.txt` was put back afterwards.
  - The last frames show each look.
    - Night tinted: a dark, orange-brown night sky.
    - Off: a black sky, with the buildings brighter under the fixed exposure.
    - Dust2 dim: a plain, darker blue sky with no clouds.
    - Plain: the map's own cloudy blue sky.
  - Fog off can't be told apart from the fixed exposure on this view. Clouds off on a swapped sky is visible (Dust2 shows none), so `sky_clouds` could leave `untested`. That wasn't changed here.
  - The takes came out as `video.mp4` although the test project set `image_type: Tga`. That is expected: `image_type` counts only with preset `afxClassic`, and the project set no preset, so HLAE's own default was kept (`RenderSettings::image_type`, §15).

### 23.12 Crosshair drawn by Sightline (F1, built 2026-12-02)

CS2 can't record a chosen crosshair on a POV (§23.8), so Sightline hides the game's and draws its own on the frames after CS2 closes. Code: `sightline_core::crosshair` (share code, `Crosshair::sprite`), `sightline_core::visuals` (`CrosshairChoice`), `sightline_hlae::ffmpeg::Retouch` (the pass it shares with the colour grade, §23.13), `sightline-app` `record` and `ui::crosshair_options`.

- **Choice** (`VisualSettings::crosshair`): Player's own (default, nothing changes), None, or Drawn (a `Crosshair`). POV shots only; a camera path ignores it (it has no crosshair).
  - None and Drawn hide CS2's crosshair: HUD mode Crosshair + kill feed records as Kill feed only, and Game HUD adds `crosshair 0` (`CROSSHAIR_CVAR`, an option cvar put back after the take). `crosshair 0` with the game HUD is listed as not checked in CS2.
  - Saved crosshairs live in visual presets (the crosshair is part of `VisualSettings`); there is no separate crosshair list.
- **Player's code from the demo:** `CCSPlayerController::m_szCrosshairCodes` (§23.3), the last non-empty value kept per player as `Player::crosshair`. Timeline cache format 5. The UI offers it as the starting point of a drawn crosshair ("Use the player's crosshair").
- **Share codes:** read and written as in §23.2 (`Crosshair::from_code`, `code`). Only the cs2-v1 fields Sightline draws are edited in the builder (style, colour, length, gap, thickness, outline and its colour, dot, T); the rest round-trip unchanged.
- **Drawing** (`Crosshair::sprite`): a straight-alpha RGBA picture with even sides, its centre on the frame's centre.
  - Sizes are the code's raw values in pixels at its `screen_height` (at least 240), times frame height ÷ `screen_height`, rounded to whole pixels. This matches what `apply_crosshair_code` does to the cvars (§23.8: rescaled to 1080).
  - Bars run from `BASE_GAP + gap` to that plus `length` on each side; T leaves out the top bar; the dot is a thickness-sized square. Thickness is at least 1 px; an odd thickness takes the extra row above and column left.
  - Outline: the fill's rectangles grown by `OUTLINE_WIDTH` (Full) or half that, at least 1 px (Half), in the outline colour and alpha, under the fill.
  - Drawn styles: Dynamic cross, Legacy, Static cross, Shot feedback (all at rest) and Dot only (`Style::drawn`). The circle, quad and square styles are refused with a checklist warning.
  - **Checked against CS2 (2026-12-03):** three players' own crosshairs (static cross, thickness 2; gap 1 length 2 at 1080; gap 0 length 3 at 960; length 0 with dot and full outline at 960) were recorded on 1920x1080 POV takes, then the same codes from the demo drawn by Sightline on takes with CS2's crosshair hidden, same ticks. The centre 20x20 pixels matched exactly (TGA frames, the other differences were the background). So `BASE_GAP` 0 and `OUTLINE_WIDTH` 1 are right, sizes scale by frame height ÷ `screen_height` with rounding, and the bars, dot and outline sit where `sprite` puts them. Pinned by the test `matches_cs2s_own_crosshair`.
  - **Still not checked** (`Crosshair::unchecked`, listed in the checklist's not checked in CS2): other styles, the half outline, T, and an odd thickness in pixels at 1080 (which side takes the extra row). The demo had none of these. Checking them needs a player who uses them, since CS2 records only the POV player's own crosshair (§23.8).
  - Limits: no spread or recoil; it stays on while scoped and while dead or spectating is cut away (a POV shot ends at the death anyway).
- **The FFmpeg pass** (`Retouch`, HLAE's FFmpeg, §15; its log is `ffmpeg-retouch.log` beside the take). The sprite is written next to the take as `crosshair.tga` (uncompressed 32-bit TGA, alpha straight).
  - [`overlay`](https://ffmpeg.org/ffmpeg-filters.html#overlay-1) with `-filter_complex "[0:v][1:v]overlay=x=(W-w)/2:y=(H-h)/2:format=auto"`. `W`/`H` and `w`/`h` are the main and overlaid sizes; both are even, so the offsets are whole. The single-frame second input is repeated to the end (`eof_action` defaults to `repeat`). `format=auto` blends in the main input's own pixel format.
  - **Image sequences** (TGA, BMP, or PNG before its conversion): `-start_number 0 -i <take>\%05d.<ext>` ([image2](https://ffmpeg.org/ffmpeg-formats.html#image2-1)), then `-fps_mode passthrough -pix_fmt bgr24` (one frame out per frame in, HLAE's own pixel format), and for TGA `-rle 0` (the [targa encoder](https://ffmpeg.org/ffmpeg-codecs.html)'s `rle` option defaults to on; HLAE writes uncompressed), `-start_number 0`, into `retouch.tmp\%05d.<ext>` (a video goes to `<name>.retouch.<ext>`). Only when FFmpeg succeeds and every frame is there do the new frames replace HLAE's.
  - **Videos** (HLAE's FFmpeg presets): re-encoded into `<stem>.crosshair.<ext>` with the preset's own encoder arguments (`RenderFormat::encoder_args`, the table in §15: MP4 `libx264 yuv420p slow crf 22`, MP4 lossless `libx264rgb ultrafast crf 0`, AVI lossless `huffyuv`, ProRes `prores_ks profile 3 yuv422p10le`), then renamed over the original. MP4 is re-encoded at the render's MP4 quality (§15.1, crf 22 by default) and loses a little more quality in the second encode; the lossless ones don't. A **custom** HLAE preset is refused (its arguments are unknown), with a checklist warning.
  - **Order after CS2 closes:** crosshair, then TGA → PNG, then the frames → video, then the audio mux (§22.6). So the PNGs and the made video already carry it, and a re-encoded video has no audio track yet to lose.
  - The report says "Crosshair: drawn on every frame" or "Crosshair not drawn: <reason>"; a failed pass leaves the take as CS2 recorded it (without a crosshair).
  - Checked with HLAE's FFmpeg on synthetic TGA frames and a synthetic MP4 (`cargo test -p sightline-hlae -- --ignored`); not yet on a real take.
- **Checklist:** a drawn crosshair without HLAE's FFmpeg is a problem ("HLAE's FFmpeg wasn't found (the chosen crosshair needs it)"); a custom preset or an undrawn style is a warning.
- **Preview:** the Player view card draws the same `sprite` at 1080 lines (zoomed ×2), so the preview and the frames come from one function.

### 23.13 Colour grade after recording (F3, built 2026-12-03)

CS2 has no cvar that takes a user LUT (§23.6) and HLAE has none either (§22.8), so the grade is done by FFmpeg after CS2 closes, in the same pass that draws the crosshair (§23.12). Code: `sightline_core::grade` (`ColourGrade`, the `.cube` writer), `VisualSettings::grade`, `ShotLook::grade`, `sightline_hlae::ffmpeg::Retouch`, `sightline-app` `record` and `ui::grade_options`.

- **Settings** (`ColourGrade`, part of `VisualSettings`, so presets, paths and POV shots carry it): brightness (−0.5 to 0.5, default 0), contrast (0 to 2, default 1), saturation (0 to 2, default 1) and an optional LUT file. All defaults = no grade, no FFmpeg run.
- **Math**, on the recorded sRGB values as 0-1 (no linearisation, like most editors' basic sliders): contrast `v' = (v − 0.5)·c + 0.5`, then brightness `v' + b`, then saturation `Y + (v' − Y)·s` with `Y = 0.2126 r + 0.7152 g + 0.0722 b` (Rec. 709 luma weights), then clamped to 0-1 (`ColourGrade::apply`).
- **Why a generated 3D LUT, not `eq`:** FFmpeg's [`eq`](https://ffmpeg.org/ffmpeg-filters.html#eq) works on planar YUV ([vf_eq.c](https://github.com/FFmpeg/FFmpeg/blob/release/9.0/libavfilter/vf_eq.c) lists only GRAY8 and planar YUV formats, lines 212-218), so HLAE's bgr24 frames would be converted to YUV and back, losing colour detail on lossless takes. The sliders are written instead as a 17³ Adobe `.cube` file (`CUBE_SIZE`; the sliders are affine before the clamp, so trilinear or tetrahedral interpolation reproduces them exactly at any size, and 17 leaves room for curved sliders later) (`ColourGrade::cube`) and applied with [`lut3d`](https://ffmpeg.org/ffmpeg-filters.html#lut3d-1), which works in RGB24/BGR24 directly.
- **`lut3d` facts from the source** ([vf_lut3d.c, release/9.0](https://github.com/FFmpeg/FFmpeg/blob/release/9.0/libavfilter/vf_lut3d.c)):
  - Options `file` and `interp` (nearest, trilinear, tetrahedral (default), pyramid, prism).
  - The format is picked by the file's extension: `dat`, `3dl`, `cube`, `m3d`, `csp`. These are the LUT files Sightline accepts.
  - `parse_cube` reads `LUT_3D_SIZE N`, `DOMAIN_MIN`/`DOMAIN_MAX` and `TITLE`, skips `#` comments and blank lines, and loops blue, green, red outermost to innermost, storing `lut[r·N² + g·N + b]`: **red changes fastest**, as in Adobe's Cube LUT spec. Sizes 2 to `MAX_LEVEL`.
  - Pixel formats include RGB24, BGR24, RGBA, BGRA, so the frames stay in HLAE's format.
  - `parse_cube` does not clamp the values it reads; the interpolated result is clipped on output.
  - **8-bit output truncates:** the packed 8-bit path writes `av_clip_uint8(vec.r * 255)` ([lines 523-525](https://github.com/FFmpeg/FFmpeg/blob/release/9.0/libavfilter/vf_lut3d.c#L523-L525)), a float-to-int conversion that drops the fraction instead of rounding; the 16-bit and planar paths do the same with `av_clip_uintp2(vec * max, depth)` ([lines 365-367](https://github.com/FFmpeg/FFmpeg/blob/release/9.0/libavfilter/vf_lut3d.c#L365-L367)). An identity cube therefore darkens some values by one level. So `ColourGrade::cube` writes the **unclamped** slider values plus half an 8-bit step (0.5/255): `lut3d` clips them to 0-1 and its truncation then rounds, exact for HLAE's 8-bit frames. In a pipeline of more than 8 bits that bias is at most half an 8-bit step brighter. A user's own LUT gets FFmpeg's truncation as it is (up to one level darker), as it would in any FFmpeg pipeline.
- **Filter graph** (FFmpeg runs with its working folder set to the take's folder, so the LUT names need no escaping for Windows paths in a filter graph): the user's LUT is copied next to the take as `grade-lut.<ext>` and the sliders written as `grade.cube`, then `[0:v]lut3d=file=grade-lut.<ext>,lut3d=file=grade.cube[g];[g][1:v]overlay=…` (the crosshair goes on after the grade, so its colour stays as chosen). Without a crosshair the graph ends at the grade; without a LUT or with neutral sliders that filter is left out. **Order:** the user's LUT first (a "look" or a conversion), then the sliders to fine-tune it.
- **Frames and videos** are handled as in §23.12: an image sequence is rewritten into `retouch.tmp` and then replaces HLAE's frames; a video is re-encoded with its preset's arguments (an MP4 at the render's MP4 quality, §15.1), and a custom preset is refused. Order after CS2 closes: grade and crosshair, TGA → PNG, frames → video, audio.
- **Not "redo without re-recording" yet:** the plan said the grade could be redone without re-recording. As built, the graded frames replace CS2's, like the crosshair, so a new grade needs a new take. Keeping the ungraded frames (twice the disk) or grading only the made video would allow it; owner to decide.
- **Checklist** (all warnings, since the take still records, ungraded): a grade without HLAE's FFmpeg; a LUT file that is missing or not one of the five extensions (`isn't a LUT`, the whole grade is skipped and the report says why); a custom video preset. Only paths and shots in the queue count. A bad LUT never stops the crosshair: the report lists the grade's error and the pass draws the crosshair alone.
- Checked with HLAE's FFmpeg (n9.0.2) on synthetic TGA frames: a user LUT (a 2-point invert, half-step biased) then the sliders, every pixel within 1 level of `ColourGrade::apply` (before the half-step bias the error was 2-3 levels, which is how the truncation was found); then grade and crosshair together, the crosshair's colour exact over the graded background (`grades_with_hlaes_ffmpeg`, ignored by default).
- **Render check in CS2 (2026-12-03):** one `--render-all` batch of four 33-frame POV shots of the same ticks: no grade, sliders only (brightness 0.05, contrast 1.2, saturation 0.6), a user LUT (a 5³ red↔blue swap) plus those sliders, and a LUT path that doesn't exist. The first three PASS and report "Colour grade: applied to every frame"; the last FAILs as designed ("Colour grade not applied: copying the LUT …") with its drawn crosshair still on every frame. Sightline's own `grade.cube` run by HLAE's FFmpeg on the ungraded take's frames is within 1 level of `ColourGrade::apply` (0.01% of values off by one); with the test LUT first, within 2 (0.1-0.3% off by one, from interpolating a 5³ LUT that has no half-step bias). The graded takes against the ungraded take graded in Python differ by 0.9 levels on average (max 14 and 25) on the last frame, the same as two ungraded takes of the same ticks differ (0.8, max 23): **CS2 doesn't record the same ticks pixel-identically twice**, so a grade can only be checked on the same take's frames. Outside the crosshair the overlay changes nothing (max 0).
- **Leftovers in the frames folder:** the pass leaves `grade.cube`, `grade-lut.<ext>`, `crosshair.tga` and `ffmpeg-retouch.log` in `take\takeNNNN\` beside the frames. An editor importing the folder as a TGA sequence may pick up `crosshair.tga`. Not changed yet.

## 24. Follow shots: a camera mounted on a player (checked 2026-12-03; implemented 2026-12-03)

The owner asked for a third-person camera locked to a player: behind, in front, over a shoulder, or a chest "body cam". Sources at HLAE's pinned commit `d732556b`:

- **Setting the view each frame.** `mirv.events.cViewRenderSetupView` takes a callback whose return value is the event's result ([events.d.ts L35](https://github.com/advancedfx/advancedfx/blob/d732556bb62d8e6b594cec23dcb3f5ebe2f43fbe/misc/mirv-script/src/types/events.d.ts#L35): `Callback<EventType, ResultType> = (e: EventType) => ResultType`; `on` [L62](https://github.com/advancedfx/advancedfx/blob/d732556bb62d8e6b594cec23dcb3f5ebe2f43fbe/misc/mirv-script/src/types/events.d.ts#L62)). For this event the result is `{ x?, y?, z?, rX?, rY?, rZ?, fov? }` or `undefined`, and "Unprovided members well remain at their original value" (sic) ([mirv.d.ts L36-50](https://github.com/advancedfx/advancedfx/blob/d732556bb62d8e6b594cec23dcb3f5ebe2f43fbe/misc/mirv-script/src/types/mirv.d.ts#L36-L50)). So the render script can place the camera itself every frame, with no campath. The legacy `mirv.onCViewRenderSetupView` did the same by returning the view ([L551-569](https://github.com/advancedfx/advancedfx/blob/d732556bb62d8e6b594cec23dcb3f5ebe2f43fbe/misc/mirv-script/src/types/mirv.d.ts#L551-L569)); it is deprecated since 2.190.0.
- **Where the player is.** On a pawn: `getOrigin()` (x, y, z, since 2.163.0, [L627](https://github.com/advancedfx/advancedfx/blob/d732556bb62d8e6b594cec23dcb3f5ebe2f43fbe/misc/mirv-script/src/types/mirv.d.ts#L627)), `getRenderEyeOrigin()` ([L633](https://github.com/advancedfx/advancedfx/blob/d732556bb62d8e6b594cec23dcb3f5ebe2f43fbe/misc/mirv-script/src/types/mirv.d.ts#L633)) and `getRenderEyeAngles()` ([L639](https://github.com/advancedfx/advancedfx/blob/d732556bb62d8e6b594cec23dcb3f5ebe2f43fbe/misc/mirv-script/src/types/mirv.d.ts#L639)). The POV probe found the in-eye view exactly on `getRenderEyeOrigin` (§22.11), so the render-eye values are the interpolated ones CS2 draws from. `getOrigin()` is the feet under the eye (probe below).
- **Bones.** `getAttachment(name)` returns a position and a quaternion for a model attachment point, "e.g. player models (Pawns)", since 2.187.2 ([L701-704](https://github.com/advancedfx/advancedfx/blob/d732556bb62d8e6b594cec23dcb3f5ebe2f43fbe/misc/mirv-script/src/types/mirv.d.ts#L696-L704)). Names come from the model files (Source2Viewer). A chest mount could ride an attachment instead of the eyes. The agents' attachments are listed under the probe results below.
- **No body-yaw getter.** The pawn API has no body angle; the demo has it (`m_angRotation`, §19.8). In the game the follow camera can use the eye yaw, smoothed, or an attachment's angles.
- **Finding the pawn.** As for POV shots: the controller whose `getSteamId()` is the shot's, then `getPlayerPawnHandle()` (§22.12).
- **No attach command in CS2 (checked 2026-12-03, HLAE `main` at `255b5173`).** The command that attaches the camera to an entity is `mirv_cam`:
  - `mirv_cam source handle <n>` picks the entity, `mirv_cam source attachment <name>` an attachment, and `mirv_cam offset <fXForward> <fYLeft> <fZUp> [<fRotX> <fRotY> <fRotZ>]` the offset in local space ([MirvCam.cpp L145-L484](https://github.com/advancedfx/advancedfx/blob/255b5173cca84ff175296938ff55eabc8ef0b612/AfxHookSource/MirvCam.cpp#L145-L484)).
  - It lives only in the CS:GO hook (`AfxHookSource`). The wiki page lists CS:GO as its game ([Source:mirv_cam](https://github.com/advancedfx/advancedfx/wiki/Source%3Amirv_cam)).
  - The CS2 hook neither builds `MirvCam.cpp` ([AfxHookSource2/CMakeLists.txt](https://github.com/advancedfx/advancedfx/blob/255b5173cca84ff175296938ff55eabc8ef0b612/AfxHookSource2/CMakeLists.txt)) nor has a `mirv_cam` or `mirv_aim` command (none in any `AfxHookSource2/*.cpp`).
  - `mirv_input cfg offsetMode game` restarts the input camera from the game's view each frame. It adds only that frame's key and mouse movement, not a fixed offset ([MirvInput.cpp L1104-L1135](https://github.com/advancedfx/advancedfx/blob/255b5173cca84ff175296938ff55eabc8ef0b612/shared/MirvInput.cpp#L1104-L1135)).
  - HLAE's CS2 replacement is a mirv-script. Its own `mirv_script_view` snippet returns the entity's `getRenderEyeOrigin`/`getRenderEyeAngles` from `cViewRenderSetupView`, as Sightline's probe does, and skips in-eye spectating ("don't override in in-eye spec", [mirv_script_view.ts](https://github.com/advancedfx/advancedfx/blob/255b5173cca84ff175296938ff55eabc8ef0b612/misc/mirv-script/src/snippets/mirv_script_view.ts)).
  - So an offset (behind, shoulder, chest) is added in the script, in the player's or an attachment's frame. HLAE's `attachment-test.ts` reads `weapon_hand_r` the same way.
- **Probe results (2026-12-03, `follow_probe`, run with `auto`: the first player with a long enough life who dies after the given tick; a 14200 demo on a 14201 game, 30 fps).** The probe returns a view from `cViewRenderSetupView` in three phases. E is in-eye (`spec_mode 2` on the player), with the game's own view, then from behind, the chest and the eyes. R is roaming (`spec_mode 4`), with behind, shoulder, chest (`c4`), head (`clip_limit`) and eyes. D is roaming from behind, through the death. It logs each frame and records takes, which were checked locally only.
  - **A returned view works in both modes.** It is the next frame's `lastView` in every frame: 44 of 44, 45 of 45 and 45 of 45 in-eye, and the same in roaming.
  - **Angle order.** `rX` is pitch, `rY` yaw and `rZ` roll, as the hook's source says ([main.cpp L675-L705](https://github.com/advancedfx/advancedfx/blob/d732556bb62d8e6b594cec23dcb3f5ebe2f43fbe/AfxHookSource2/main.cpp#L675-L705)). Checked at run time: once on target, the game's in-eye view matches `getRenderEyeOrigin` and `getRenderEyeAngles` with a median difference of 0 on each axis.
  - **Getting on target.** `spec_player <index>` has to be sent again (with `spec_mode 2`) every 25 frames until `getObserverTargetHandle` is the pawn, as the POV script does (§22.12). Sent once, it never landed; retried, it landed at frame 25.
  - **Position.** `getOrigin()` is the feet, directly under the render eye: 0 u horizontally, about 64 u below when standing. `getRenderEyeOrigin` is smooth: the second difference is p95 1.4 u per frame while running.
  - **Angles.** There is no jitter beyond the player's own turning. The eye yaw changes by p95 about 15.7° and at most 18° per recorded frame while the player flicks, and by 0 while still. A follow camera wants its own smoothing on yaw, not on noise.
  - **Attachments.** Agents have `c4` (on the back, `spine_3`), `clip_limit` (head), `weapon_hand_r`, `primary`, `pistol`, `knife`, `grenade0` and `eholster`. An unknown name returns null and doesn't throw. `c4` is 11-15 u from the eye and `clip_limit` 14-17 u. Their yaw differs from the eye yaw by about 30-50°, because the body lags the aim.
  - **The body is drawn whenever the view is returned.** In roaming, the followed player's body is drawn, and so it is in-eye once the script returns a view, even one exactly on the eyes. Behind and shoulder cameras look right. Chest, head and eyes cameras see the inside of the model as a grey screen. In-eye, the first-person weapon (viewmodel) is drawn as well, floating in front of every returned view. So a chest or head camera needs the body hidden (not found yet), or has to sit outside the model.
  - **After the death.** `getRenderEyeOrigin` and `getOrigin` freeze at the death spot. The attachments keep following the ragdoll: the head drops about 25 u. About 134 ticks (2.1 s) later, the controller's pawn handle changes to the observer pawn. From then on the attachments are null and the eye jumps around the map. A camera that follows the ragdoll has to keep the old pawn's handle and use its attachments.
- **CS2's own attached camera: `thirdperson` (probe run 5, phase S, 2026-12-03).** The game has a camera that hangs off the player it shows, and it works on a spectated demo player:
  - The commands and cvars are in `client.dll`'s strings (help text quoted from there): `thirdperson` ("Switch to thirdperson camera."), `firstperson`, `thirdpersonshoulder` ("Switch to thirdperson-shoulder camera."), the `c_thirdpersonshoulder*` cvars (offset, dist, height, aimdist), and `cam_idealdist`, `cam_idealyaw`, `cam_idealpitch`, `cam_ideallag` ("Amount of lag used when matching offset to ideal angles in thirdperson view"), `cam_idealdelta`, `cam_collision`, `cam_snapto`. There is no `cam_idealdistright` or `cam_idealdistup`. `thirdperson` needs `sv_cheats 1` ([totalcsgo: thirdperson](https://totalcsgo.com/commands/thirdperson), [camera commands](https://totalcsgo.com/commands/camera)).
  - The probe spectated the player in-eye (`spec_mode 2`), sent `sv_cheats 1` and `thirdperson`, returned no view, and read the game's view from `cViewRenderSetupView`. Observer mode stayed 2 and on the player throughout.
  - `cam_idealdist 40`: the camera is exactly 40.000 u from the eye, 39.6 u straight behind it and 5.9 u above, with the eye's yaw and pitch. It follows the aim, not the body. The default (150) put it 149 u behind and 16 u up.
  - `cam_idealyaw 30`: the camera orbits 30° round the eye (19.9 u right, 34.4 u behind) and turns with it: it looks 30° off the aim. `cam_idealpitch 15`: it rises (15.9 u up, 36.7 u behind) and looks 15° further down. So the offsets orbit the camera about the eye; none shifts it sideways while it keeps looking along the aim.
  - `thirdpersonshoulder` (with `c_thirdpersonshoulderoffset 20`, `dist 40`, `height 5`) changes nothing while spectating: the view stays on the eye.
  - The `cam_ideal*` and `spec_chasedistance` values typed through `mirv.exec` didn't take (they read back unchanged, 150 and 96); set through the script's `new AdvancedfxCVar(index).value = …` they did. HLAE's `mirv_cvar_unhide_all` ([main.cpp L1254](https://github.com/advancedfx/advancedfx/blob/255b5173cca84ff175296938ff55eabc8ef0b612/AfxHookSource2/main.cpp#L1254)) and `mirv_cvar_unlock_sv_cheats` ([L1293](https://github.com/advancedfx/advancedfx/blob/255b5173cca84ff175296938ff55eabc8ef0b612/AfxHookSource2/main.cpp#L1293)) clear the hidden and cheat flags, if a console route is wanted.
  - The chase camera (`spec_mode 3`) sits 96 u away (`spec_chasedistance`) and orbits on its own (21° off the aim in the probe).
  - So a camera 40 u behind the head, looking along the aim, is the game's own `thirdperson`. A true over-the-shoulder (shifted sideways, still looking along the aim) is not one of its settings: it is either the script-returned view built from the eye (the R/D "shoulder" variant above), or a small `cam_idealyaw` orbit accepted as the look.
  - **Decision (owner, 2026-12-03): follow shots use the script-returned shoulder view.** The render script places the camera every frame from `cViewRenderSetupView`, offset from `getRenderEyeOrigin` in the eye's yaw frame and looking along `getRenderEyeAngles`. CS2's `thirdperson` is not used.
- **Roaming has no viewmodel (frames checked locally, 2026-12-03).** In the probe's roaming phase (`spec_mode 4`) the "shoulder" view shows the followed player's whole body from behind the right shoulder, and no first-person weapon. So follow shots roam (`spec_mode 4`) and find the pawn by SteamID, with no observer target; they don't spectate in-eye. Hiding the viewmodel in-eye is not needed and not known.
- **Implemented (2026-12-03).** A follow shot is a POV shot with `follow: Some(FollowCamera)` (back, right, up, smoothing; default the shoulder 45/22/4 and 0.1 s), saved from project version 4. The app's Player view and key preview pose the same camera (`editor::follow_pose`), and the render script returns it from `cViewRenderSetupView` each frame (`sightline_hlae::script`, `FOLLOW_FOV` 90 when the shot has no FOV). The spectator roams (`spec_mode 4`, re-sent every 25 frames) and the shot arms only once the observer mode reads 4. Failure codes: `follow-roam` (not roaming by the shot's start), `follow-mode` (in-eye during the shot), `follow-target` (no pawn), `follow-check` (a getter threw). Follow shots get no viewmodel or crosshair settings (`look_for(.., eyes = false)`).
  - **First real run (14200 demo on a 14201 game) failed with `follow-mode`, and showed why.** Right after the first seek the demo loads for a few thousand frames with the spectator in-eye; `spec_mode 4` doesn't take until it plays. The first version also armed after 50 frames in any mode but in-eye, and one frame that read no pawn (mode -1) armed it in-eye. It now waits for mode 4 only.
  - The next two launches stopped at CS2's own "Low Available Memory" dialog before the script ran. Sightline then waits until the watchdog's timeout: it has no limit on CS2 reaching the script. On the third retry the dialog came up again with about 6 GB of commit free out of 42 GB (other Sightline processes held the rest); once it was dismissed the run went on. So the dialog seems to follow free commit charge, not free RAM.
  - **Passing real run (2026-12-03):** a 3 s follow shot at the default shoulder, 183 of 183 frames, frame step error 0.004 frames, `PASS`. Roaming was reached 4828 frames after the seek (the demo's load); the marker reads `roam-frames4828-tick21612to21626`. Frames checked by eye: the camera is behind the right shoulder, the whole body shows, no viewmodel, no HUD, and it stays with the player as they move.
  - Not checked: where the sound is heard from while roaming (the listener may follow the roaming camera, not the returned view).
- **Framings, turn and tilt (2026-12-03).** `FollowCamera` also has `look` (`Aim`: along the smoothed aim; `Player`: at the eyes from where the camera sits, `atan2` of the offset), `turn` (degrees right), `tilt` (degrees down), `roll`, and `follow_pitch` (the share of the aim's pitch it follows; 0 keeps the horizon level). Pitch is clamped to ±89°. `FollowCamera::view` is the one formula; the script's `followPose` repeats it in JS and a test compares the two over every framing. `FRAMINGS` names starting points (over the shoulder, high shoulder, on the shoulder, behind the head, chase, in front, overhead). New fields default to the shoulder's, so version 4 files still read. `rZ` is taken as the campath key's roll. Real run, High shoulder (back 40, right 18, up 18, tilt 6): 183 of 183 frames, frame step error 0.004, `PASS`; frames checked locally match the app's preview (above the right shoulder, looking down past the arms). In front (back -40, `look: Player`): also 183 of 183, 0.004, `PASS`; the camera faces the player at eye level and turns with them, as in the preview. Turn 30 and roll 15 on the shoulder: also 183 of 183, 0.004, `PASS`; the view swings right of the aim and leans the same way as the preview, so `rZ` matches the preview's roll sign.

## 25. Release profile (measured 2026-12-05)

The installer's exe is built with its own Cargo profile, `dist`: `release` plus thin LTO and one codegen unit ([Cargo profiles](https://doc.rust-lang.org/cargo/reference/profiles.html): `lto`, `codegen-units`, `inherits`; a custom profile's output goes to `target\<profile>`). `tools\installer\build.ps1` runs `cargo build --profile dist -p sightline-app --features windowed`, and `release.yml` tests with `cargo test --profile dist`. `release` itself is unchanged, so `cargo run --release` stays the everyday build.

**How it was measured.** Ryzen 7 3800X (8 cores), 32 GB, one cargo process at a time, each profile in its own target folder. Build memory is the largest sum, sampled every 2 s, of the working sets of the rustc, link.exe and cargo processes. Parse is the ignored `real_demo` test (`crates/sightline-demo/tests/real_demo.rs`), interleaved between profiles. End to end is `--screenshot` from launch to exit on a cached de_inferno demo (64 Hz, 216,149 frames, 10 players), after a warm-up run, interleaved. "Rebuild" means touching one file, then building.

| | `release` (unchanged) | thin LTO, 1 CGU (`dist`) | fat LTO, 1 CGU |
|---|---|---|---|
| Clean build | 5 m 45 s (at `dfc15ef`) | 9 m 28 s | 19 m 25 s |
| Exe size | 93.9 MB | 84.1 MB (-10.5%) | 79.6 MB (-15.3%) |
| Peak build memory, total | 6.80 GiB | 8.24 GiB | 8.23 GiB |
| Largest rustc / link.exe | 2.75 / 1.29 GiB | 3.75 / 0.44 GiB | 5.99 / 0.39 GiB |
| Rebuild after an app edit | 48 s (earlier session) | 261 s | 742 s |
| Rebuild after a `sightline-core` edit | 47 s (earlier session) | 281 s | 759 s |
| Demo parse, median (min), 10 runs | 8.13 s (7.72) | 7.76 s (7.18) | 7.63 s (7.25), 5 runs |
| Timeline cache load | 0.10-0.12 s | 0.10-0.12 s | 0.10-0.12 s |
| End to end, median of 4 | 4.33 s | 4.19 s | 4.29 s |
| App's peak memory | 3.46-3.70 GiB | same | same |
| `cargo test` (dependencies already built) | 260 s, peak 4.33 GiB | 387 s, peak 6.51 GiB | not run |

- **What it buys.** About 5% faster demo parsing, a 10% smaller exe, and nothing measurable end to end: map textures (1.8-2.1 s) and model textures (0.8-0.9 s) take the same time in every profile. Frame time in the viewport was not measured.
- **Why thin, not fat.** Fat LTO runs the same, its exe is 4.5 MB smaller, and it takes twice as long to build. Its rustc peaks at about 6 GiB against 3.75 GiB.
- **Why not `release` itself.** A rebuild after an edit takes over 4 minutes instead of under one. Both LTO profiles also use one codegen unit, so part of that cost is CGU=1's, not LTO's. Thin LTO with the default codegen units was not measured.
- **CI.** GitHub's windows-2025 runner has 16 GB. The total build peak of about 8.2 GiB fits. Testing `dist` instead of `release` means the tests run under the profile that ships (with default features; the installer adds `windowed`, which also turns on installing updates from the app), and the release job builds under one profile instead of two. Testing is slower: 387 s against 260 s here, with each profile's own dependencies already built for `-p sightline-app`; the workspace-wide test still compiled 117 crates in both. A cold CI run was not timed.
- **Screenshots.** The same exe run twice differs by 0-2 pixels (max channel difference 22) at 1600x900. `release` against `dist` differs by 5-6 pixels (max 30) in one 150x150 px box. The cause wasn't found. Rust doesn't let LTO change floating-point results (no fast-math, no automatic FMA), so it is more likely timing: which animation frame of a moving player model the screenshot caught. Nothing visible.
- **Map compaction and PNG level (the 2026-12-05 changes, §3 and §15).** Screenshots of the build before them and after are the same within the noise above (1 pixel). Three 1080p TGAs (FFmpeg `testsrc2`, BGRA) converted with HLAE's FFmpeg with and without `-compression_level 3` decode to identical frames (`-f framemd5`, as RGBA, both equal to the TGAs). On that synthetic pattern level 3's files were 15% larger.
- **Live render with the `dist` exe (2026-12-05).** A 3 s camera path with three keys, linear interpolation, rendered with `--render` as a 1080p PNG sequence at 60 fps. Every demo on this machine was from patch 14200, against the game's 14201; CS2 played it, as in §24. `PASS`: 183 of 183 frames, pose against the preview 0.0001 u and 0.0001°, clock drift 0.005 ticks, frame step error 0.004 frames, HLAE round trip identical. All 183 TGAs were converted to PNG by this build, which passes `-compression_level 3` (3.4 MB a frame, 1920x1080), and deleted. CS2 closed, Sightline put back `cs2_video.txt`, and every account's `cs2_video.txt` and both `.vcfg` files hashed the same as before the launch. The run took 52 s, and Sightline peaked at 1.5 GiB.

## 26. Wall check: collision mesh, axes, near plane, fallback cost (checked 2026-12-05, research and two probes)

The plan (`next-features.md` §3, decision 5) tests a camera path against the map's physics mesh, falling back to the drawn map, with Sightline's own search tree. Four questions were open. The first pass was desk research only. Two probes then ran (2026-12-05, owner-approved, nothing downloaded): one Source2Viewer-CLI export of de_nuke's world collision (§26.1, §26.2), and one CS2 run that measured the near plane (§26.3; a de_nuke demo from the replays folder, patch 14200 against the game's 14201, which CS2 plays with a warning, as in §24). Evidence is Source2Viewer's source at tag commit [6203e8ae](https://github.com/ValveResourceFormat/ValveResourceFormat/tree/6203e8ae), HLAE at the pinned commit `d732556b`, the JSON chunk of the `.glb` files in the map folder, the directory trees of the 22 installed map VPKs, `kv3dump` runs (§18's reader) and the two probes.

**Short answers.**

| | Answer | Confidence |
|---|---|---|
| 1. What the CLI's `<map>_physics.glb` holds | Only the **entities'** physics (props, triggers, brush entities). **Not the world's collision**, so it can't be the wall mesh. The world's collision is `maps/<map>/world_physics.vmdl_c`, in the map VPK of every one of the 22 installed maps. **The CLI exports it**: `-f maps/<map>/world_physics.vmdl_c` on de_nuke took 1.1 s (169 MB peak) and wrote a 20.3 MB glb, 32 nodes, one per (collision attribute × surface property), with `SurfaceProperty`, `CollisionGroup` and `InteractAs` kept in `extras`. | High (measured on de_nuke; the other maps' files only sized) |
| 2. Same axes and units as the drawn map? | Yes. Raw Source units in the vertices, and one matrix on all 32 nodes: `world = (y_src, z_src, x_src) · 0.0254`, the map `coords` implements. Bounds agree with the drawn map's to 2 cm on the four sides compared; of 436 sampled collision vertices, the Default group's (33 of 40) and the `window` groups' (80 of 80) lie within 1 cm of a drawn vertex, the clip groups only in part (§26.1). | High for de_nuke; other maps not exported |
| 3. Near plane | **6.5 units** along the view axis at 16:9 (clipped at 6.5, visible at 6.6, both directions). Equal to CS2's `fov_cs_near_z` = 6.5. HLAE sets none. | High at 16:9 (measured, and matches the cvar); wider aspects unverified |
| 4. Fallback memory | About 0.35-0.4 GiB extra on de_inferno (estimate), by reading POSITION and index data only, accessor by accessor. | Medium (counts measured; sizes computed) |
| 5. Do `window` and `passbullets` count as walls? | **Yes.** Skip only `playerclip`/`npcclip`, `csgo_grenadeclip`, `sky`, and the `blocksound`-only group (that last one is an addition of this probe, from one 216-triangle group). `window` is solid drawn glass (80 of 80 samples within 1 cm of drawn vertices); `passbullets` is weaker evidence (2 of 40 within 1 cm, 40 of 40 within 5 cm; §26.1). | `window` strong; `passbullets` moderate (one map; the rule is a proposal) |
| 6. Loading: second CLI export or in-process read? | **Second CLI export** for C1: nothing to decode, tags and triangulated hulls come out ready, and it was measured working. In-process is the cheaper in disk and the later optimisation (§26.6). | Medium (one map exported; the owner decides, it changes `--import-map`) |

### 26.1 What `<map>_physics.glb` holds

- **How the CLI writes it.** `ExportToFile(VWorld)` and `ExportToFile(VEntityLump)` call `ExportPhysicsIfAny` ([World.cs L72, L90](https://github.com/ValveResourceFormat/ValveResourceFormat/blob/6203e8ae/ValveResourceFormat/IO/Gltf/GltfModelExporter.World.cs#L72); [GltfModelExporter.cs L321-L349](https://github.com/ValveResourceFormat/ValveResourceFormat/blob/6203e8ae/ValveResourceFormat/IO/Gltf/GltfModelExporter.cs#L321-L349)), which writes `<name>_physics.glb` only if `PhysicsToExport` isn't empty. That list is filled in one place: `LoadEntityMeshes` adds an entity model's physics with the entity's `classname` and transform ([World.cs L164](https://github.com/ValveResourceFormat/ValveResourceFormat/blob/6203e8ae/ValveResourceFormat/IO/Gltf/GltfModelExporter.World.cs#L164)). The world's own collision is never added. The CLI docs say "physics as a separate `_physics` file" ([command-line guide](https://s2v.app/ValveResourceFormat/guides/command-line.html)) and give no physics option.
- **Measured on the files in the map folder** (JSON chunk only; all three written by "Source 2 Viewer 21.2.0.0", no materials, one mesh and one node per group, every primitive triangles with NORMAL, POSITION and TEXCOORD_0):

  | File | Size | Nodes | Vertices | Classes seen |
  |---|---|---|---|---|
  | `de_inferno_physics.glb` | 6.8 MB | 591 | 180,105 | `prop_physics_multiplayer` 435, `env_cs_place` 46, `prop_dynamic` 63, `func_brush` 25, `func_clip_vphysics` 6, `func_nav_blocker` 5, `func_buyzone` 4, `func_bomb_target` 2, one each of `post_processing_volume`, `func_water`, `func_nav_markup`, `prop_door_rotating`, `trigger_multiple` |
  | `de_nuke_physics.glb` | 0.43 MB | 139 | 8,352 | the same kinds, plus `func_breakable` (window) |
  | `de_cache_physics.glb` | 0.22 MB | 81 | 3,972 | 66 `env_cs_place`; no clip tags |

  The 148,638 vertices of de_inferno's `prop_physics_multiplayer` nodes are loose props (barrels, crates). Nothing is a wall.
- **Clip walls can be told apart here.** Each node's `extras` holds `SurfaceProperty`, `CollisionGroup` and `InteractAs` ([Physics.cs L100-L108](https://github.com/ValveResourceFormat/ValveResourceFormat/blob/6203e8ae/ValveResourceFormat/IO/Gltf/GltfModelExporter.Physics.cs#L100-L108)). In de_inferno, 5 `func_brush` nodes are `ConditionallySolid` with `InteractAs` `["npcclip","playerclip"]`, and 19 are `["csgo_grenadeclip"]`. That helps only for brush entities, which are a small part of the collision.
- **Where the world's collision is.** The map VPK (`...\game\csgo\maps\<map>.vpk`, one file, VPK v2) holds `maps/<map>/world_physics.vmdl_c` (de_inferno: 41,898,072 bytes) and `maps/<map>/world_physics.vrman_c`, next to `world.vwrld_c`, `maps/<map>.nav` and `maps/<map>.vmap_c`. Read from the directory tree only. Its PHYS block (read with `kv3dump`, 41,895,361 bytes, one part) holds:
  - 7,679 convex hulls and 9 triangle meshes, no spheres, capsules or compound shapes;
  - 9 collision attributes (`m_collisionAttributes`), each shape pointing at one by index ([`PhysAggregateData`](https://github.com/ValveResourceFormat/ValveResourceFormat/blob/6203e8ae/ValveResourceFormat/Resource/ResourceTypes/PhysAggregateData.cs));
  - 43 surface property names.

  | Attr | Group | `InteractAs` | `InteractExclude` | Hulls | Mesh vertices / triangles |
  |---|---|---|---|---|---|
  | 0 | Default | – | player | 863 | 68,739 / 135,541 |
  | 1 | Default | – | – | 5,189 | 799,919 / 1,432,521 |
  | 2 | ConditionallySolid | npcclip, playerclip | – | 1,031 | 10,071 / 16,122 |
  | 3 | ConditionallySolid | csgo_grenadeclip | – | 579 | 9,960 / 17,302 |
  | 4 | default | – | csgo_thrown_grenade, player | 1 | 16 / 24 |
  | 5 | default | – | csgo_thrown_grenade | 16 | 376,072 / 714,175 |
  | 6 | ConditionallySolid | passbullets | csgo_thrown_grenade | 0 | 92,707 / 144,408 |
  | 7 | conditionallysolid | window | – | 0 | 3,858 / 4,682 |
  | 8 | conditionallysolid | sky | – | 0 | 884 / about 1,419 |

  The mesh totals are about 1.36 M vertices and 2.47 M triangles (vertices = `m_Vertices` blob bytes / 12; triangles = `m_Triangles` blob bytes / 12, which matches `m_Materials`). Valve's own BVH nodes (`m_Nodes` blobs, about 45 MB) are not needed: Sightline builds its own tree.
- **How S2V would write it.** `ExportToFile(VModel)` writes the model's `.glb`, then `GetModelPhysics(model)` (embedded PHYS, else the first referenced physics file), and exports that to `<name>_physics.glb` with an identity transform ([GltfModelExporter.cs L357-L414](https://github.com/ValveResourceFormat/ValveResourceFormat/blob/6203e8ae/ValveResourceFormat/IO/Gltf/GltfModelExporter.cs#L357-L414)). `LoadPhysicsMeshes` makes one node per (collision attribute × surface property) with the extras above ([Physics.cs L25-L110](https://github.com/ValveResourceFormat/ValveResourceFormat/blob/6203e8ae/ValveResourceFormat/IO/Gltf/GltfModelExporter.Physics.cs#L25)), so for de_inferno at most 9 × 43 = 387 nodes, and every attribute above stays separable through `InteractAs`. The CLI's input for this is `-i <map>.vpk -f maps/<map>/world_physics.vmdl_c` with `--gltf_export_format glb` (which implies `--vpk_decompile`; [Decompiler.cs](https://github.com/ValveResourceFormat/ValveResourceFormat/blob/6203e8ae/CLI/Decompiler.cs) L124, L135, L272, L338-L340; `-o` names a file if it has an extension). **Run on de_nuke (2026-12-05)**, Source2Viewer-CLI 21.2.0.0, from a scratch folder: `Source2Viewer-CLI -i <game>\csgo\maps\de_nuke.vpk -f maps/de_nuke/world_physics.vmdl_c -o <scratch>\de_nuke_world.glb --gltf_export_format glb`. Exit 0 in 1.1 s, peak working set 169 MB (the input is 4,693,656 bytes). It wrote `de_nuke_world_physics.glb` (20,346,584 bytes) and a 228-byte `de_nuke_world.glb` with no meshes (delete it). So the exporter doesn't fail on a model with no drawn meshes, the names are as predicted, and `InteractExclude` is **not** exported (only `SurfaceProperty`, `CollisionGroup`, `InteractAs`). The file: 32 nodes, 32 meshes, 128 accessors, no materials, 574,884 vertices, 191,628 triangles, 18 distinct surface properties, **3 vertices per triangle** (574,884 = 3 × 191,628, so no vertex is shared), 128 accessors over 32 meshes, 20,346,584 bytes (about 35 bytes a vertex; 12 are POSITION. Whether the rest is NORMAL, TEXCOORD or an index buffer wasn't looked at). Nodes by group:

  | CollisionGroup | `InteractAs` | Nodes | Vertices | Triangles |
  |---|---|---|---|---|
  | Default | – | 18 | 490,767 | 163,589 |
  | ConditionallySolid | npcclip, playerclip | 3 | 40,620 | 13,540 |
  | ConditionallySolid | passbullets | 3 | 34,260 | 11,420 |
  | ConditionallySolid | csgo_grenadeclip | 1 | 7,512 | 2,504 |
  | ConditionallySolid | window | 1 | 669 | 223 |
  | ConditionallySolid | blocksound | 1 | 648 | 216 |
  | ConditionallySolid | blocklight, blocklos, blocksound, solid | 1 | 36 | 12 |
  | conditionallysolid | sky | 1 | 186 | 62 |
  | conditionallysolid | passbullets, window | 1 | 66 | 22 |
  | conditionallysolid | playerclip | 1 | 72 | 24 |
  | conditionallysolid | ladder, npcclip, playerclip | 1 | 48 | 16 |

  The group's case differs in the file (`ConditionallySolid` / `conditionallysolid`, `Default` / `default`): compare without case.
- **Every map has the file.** `maps/<map>/world_physics.vmdl_c` is in all 22 installed map VPKs (directory trees read). Sizes in bytes: cs_office 2,723,736; de_mirage 3,494,920; de_nuke 4,693,656; ar_pool_day 5,309,652; de_vertigo 7,295,192; ar_baggage 8,163,784; de_overpass 12,590,364; de_poseidon 12,606,364; ar_shoots 14,045,032; ar_shoots_night 14,093,680; de_cbble 16,408,920; de_ancient 16,621,096; de_ancient_night 16,783,984; de_debris 16,941,448; de_dust2 21,843,224; de_cache 22,712,728; cs_italy 25,008,753 (and a 27,719,045 byte `world_physics.vphys_c` beside it); de_anubis 29,538,312; de_train 30,218,504; de_eldorado 39,048,540; de_inferno 41,898,072; rush_001 66,497,432.
- **Ladders.** de_nuke has one: 16 triangles tagged `ladder, npcclip, playerclip` (no `func_ladder` among the entity files' classes). It carries `playerclip`, so the skip rule below drops it; a ladder isn't a wall the camera can clip anyway.
- **Which groups are drawn too** (spot check, de_nuke). 40 vertices drawn at random from each group (436 in all), each compared with every vertex of the drawn `de_nuke.glb` (55,477,382 vertex instances, node matrices applied, scanned in 125 s by a throwaway Python script). Vertex to vertex, so a plane's nearest drawn vertex can be some way off; it says which groups have a drawn counterpart, not how close the surfaces are:

  | Group (`InteractAs`) | n | ≤ 1 cm | ≤ 5 cm | ≤ 25 cm | none within 50 cm |
  |---|---|---|---|---|---|
  | default (Default) | 40 | 33 | 37 | 40 | 0 |
  | window | 40 | 40 | 40 | 40 | 0 |
  | passbullets, window | 40 | 40 | 40 | 40 | 0 |
  | passbullets | 40 | 2 | 40 | 40 | 0 |
  | blocklight, blocklos, blocksound, solid | 36 | 0 | 36 | 36 | 0 |
  | ladder, npcclip, playerclip | 40 | 0 | 29 | 40 | 0 |
  | npcclip, playerclip | 40 | 8 | 17 | 29 | 6 |
  | playerclip | 40 | 0 | 4 | 25 | 2 |
  | csgo_grenadeclip | 40 | 9 | 22 | 37 | 1 |
  | sky | 40 | 8 | 8 | 8 | 19 |
  | blocksound | 40 | 0 | 0 | 10 | 24 |

  (n is below 40 where a group has fewer vertices: 36 for the 12-triangle group.) The Default and `window` groups lie on drawn vertices (`window` and `passbullets, window` to 1 cm in all 80 samples); `passbullets` and the small solid group are within 5 cm but rarely within 1 cm. The clip groups hug drawn walls only in part (the clips are bigger than what's drawn), `sky` mostly has nothing drawn near it, and `blocksound` alone is mostly away from anything drawn: invisible volumes.
- **What to treat as a wall (decision for the owner; recommended).** Skip a node when its `InteractAs` has `playerclip`, `npcclip`, `csgo_grenadeclip` or `sky`, or is exactly `blocksound`: all five are invisible (the plan's "invisible clip walls shouldn't trigger"). **Count `window` and `passbullets`** (also the combined group). Reason: they are what the lens sees. `window` is the strong case: its vertices match drawn ones to 1 cm (80 of 80 across both window groups), so a path through it is a path through drawn glass. `passbullets` is the moderate case: all 40 samples are within 5 cm of a drawn vertex but only 2 within 1 cm, about the same as the ladder clip group (29 of 40 within 5 cm) that is skipped as invisible, so "drawn" is likely (grates, fences, thin props) but not shown; its three nodes' surface properties weren't read. Bullets pass through it; a camera doesn't. Skipping either would pass paths the checker is meant to flag. The cost of counting them is a path flagged near glass it could in fact cross; the owner can switch the two off later without touching the rest. Everything else, `Default` included, counts. The exporter drops `InteractExclude`, so "players walk through" attributes (attr 0 and 4 in de_inferno) can't be told apart; they are solid to a camera anyway.
- **Collision isn't the drawn surface.** The 7,679 hulls are convex approximations of props and brushes, and the collision world has no foliage, decals or skybox. A path can clip a drawn prop whose hull is bigger, or pass a thin drawn object that has no collision. The check says "the path reaches the map's collision", not "the lens is clean".

### 26.2 Axes and units

- The physics glb keeps **raw Source-unit vertices** (de_inferno: min [-1776, -756, -260], max [2560, 2432, 280]; de_nuke: [-2360, -1312, -768] to [2760, 1140.5, 242.5]; de_cache: [-1014, -824.75, -348] to [3293, 726.4, 1747]) and puts the conversion in each node's `matrix`: `node.WorldMatrix = transform * TransformSourceToGltf` ([Physics.cs L100](https://github.com/ValveResourceFormat/ValveResourceFormat/blob/6203e8ae/ValveResourceFormat/IO/Gltf/GltfModelExporter.Physics.cs#L100)). The drawn map bakes the same `TransformSourceToGltf` into its vertices (§3).
- Read from the three files, a node's matrix (column-major, no extra scale) is x_src → +Z, y_src → +X, z_src → +Y, times 0.0254. That is `world = (y_src, z_src, x_src) · 0.0254`, the map `coords` implements (§3). Entity nodes add the entity's own placement and scale (some props are 0.0229, 0.0279 or 0.0305). The world model's `transform` is `Identity`, so its nodes carry only the conversion.
- So the physics mesh sits in Bevy's world space by applying the node matrices, and `coords` is only for a path's points. Applying raw vertices through `coords` instead gives the same result for the world file.
- **Checked on de_nuke's world file** (§26.1's export). All 32 nodes carry the one matrix `[0,0,0.0254,0, 0.0254,0,0,0, 0,0.0254,0,0, 0,0,0,1]` (column-major): x_src → +Z, y_src → +X, z_src → +Y, times 0.0254, no offset. Raw vertex bounds, Source units: [-6112, -5658.27, -1216] to [6528, 2156, 808]. Through the matrix, in metres, against the drawn `de_nuke.glb`'s POSITION bounds:

  | | min x | min y | min z | max x | max y | max z |
  |---|---|---|---|---|---|---|
  | collision | -143.7200 | -30.8864 | -155.2448 | 54.7624 | 20.5232 | 165.8112 |
  | drawn | -143.7203 | -30.8864 | -155.2511 | 63.3540 | 42.8798 | 165.8302 |

  Four sides agree to 2 cm (the largest is max z, 1.9 cm); on max x and max y the drawn map reaches further (8.6 m, 22.4 m) because it holds geometry the collision doesn't (not identified). So there is no offset, rotation or scale between the two. The spot check in §26.1 confirms it vertex by vertex for the groups that have a drawn counterpart: Default 33 of 40 samples and `window` 80 of 80 within 1 cm of a drawn vertex. Only de_nuke was exported; the matrix comes from S2V's code (not map-specific), so other maps should be the same, but they weren't compared.

### 26.3 Near plane

- **HLAE sets none.** `CS2_Client_CSetupView_Trampoline_IsPlayingDemo` ([main.cpp L639-L730](https://github.com/advancedfx/advancedfx/blob/d732556b/AfxHookSource2/main.cpp#L639-L730)) overrides the view's width and height (+0x434, +0x43C), FOV (+0x498), origin (+0x4A0) and angles (+0x4B8), nothing else. A search of `main.cpp` and the script typings (`events.d.ts`, `mirv.d.ts`) for near, znear, nearz and clip found nothing about a camera near plane.
- **HLAE reads it back, not from a setting.** `RenderSystemDX11Hooks.cpp` derives the game's near and far from the projection matrix: `zNormalNear = m[2][3] / m[2][2]` and `zNormalFar = m[2][3] / (m[2][2] + 1)` ([L1518-L1519](https://github.com/advancedfx/advancedfx/blob/d732556b/AfxHookSource2/RenderSystemDX11Hooks.cpp#L1518-L1519)). There is no constant, so the engine's value is whatever the game uses at run time.
- **The convar.** `r_nearz` exists: "override the near clipping plane", default `-1` (use the engine's), needs `sv_cheats`, client side ([totalcsgo](https://totalcsgo.com/commands/rnearz)). That page gives no engine default; the measurement below does. The same dump lists `r_csgo_viewmodel_near_plane` and `csm_viewmodel_nearz` for the viewmodel (not the camera). S2V's `nearz` hits are entity keys, not the player camera.
- **Measured (2026-12-05): 6.5 units at 16:9.** Source: no API gives the near plane (the script can set x, y, z, angles and FOV in `cViewRenderSetupView`, nothing else), so the probe looks at frames.
  - **Setup.** A mirv-script (a throwaway dev example, since deleted; the method is below) on a de_nuke demo, CS2 through HLAE windowed at 640x360, `-insecure`, TGA sequence at 30 fps with `host_framerate` 30, recorded with the render script's own commands (`mirv_streams record name`, `screen enabled 1`, `screen settings afxClassic`, `format tga`, `fps`). The camera is returned from `cViewRenderSetupView` at yaw 180, FOV 90, facing a large flat double-sided wall at x_src = -3018.8 (±0.06; found in the drawn glb as an axis-aligned quad, open space in front, camera y -886, z -354). The camera's distance `d` to the wall plane: 20 frames at 30, then 20.0 down to -2.0 in 0.1 steps (two frames each), 6 frames at -2, back up to 20.0, 20 frames at 30: 930 frames. The script gated the start on the demo tick and 60 view calls (a first launch started the sequence while the demo was still seeking and made no usable frames), and advanced a step only on a frame that had a view call, so frame i is exactly step i (930 view calls, 930 frames). It wrote `d` per frame to a campath XML (the only file a mirv-script can write) and read 43 cvars matching near/clip/zfar into marker file names.
  - **Result.** The wall's pixels in the centre, left and top regions all jump together in one frame, going in between d = 6.6 and 6.5 and coming back out between 6.5 and 6.6. At d ≥ 6.6 the wall is visible; at d ≤ 6.5 the whole frame is clipped (the stretch down to -2 never changes). Both directions agree, so there's no lag. The wall is parallel to the near plane, so it is clipped everywhere at once: **near = 6.5 u** along the view axis, give or take the step (0.1) and the wall's position (0.06).
  - **The cvars agree.** `fov_cs_near_z` = 6.5, `fov_cs_ultrawide_near_z` = 4, `fov_cs_super_ultrawide_near_z` = 1 (the names are the game's; their aspect thresholds weren't measured, and 640x360 is 16:9). Others read: `r_nearz` = -1 (unset), `r_csgo_viewmodel_near_plane` = 1, `csm_viewmodel_nearz` = 0.5, `freecamera_zfar` = 4500. `r_nearz` wasn't touched (it needs `sv_cheats`).
  - **Confidence.** High at 16:9 and a script-set FOV of 90: a clean one-frame step in both directions, and the game's own cvar equals it. Not tested: other aspect ratios (the ultrawide cvars suggest smaller values, 4 and 1), other FOVs (the near plane shouldn't depend on FOV, but the cvar names are all that says so), and other game patches. Frames and logs were deleted; the 930 TGAs were 640 MB.
- **Use it like this.** `NEAR_Z = 6.5` in Source units (the same unit as a path's positions), as a constant with this section as its source. At aspects wider than 16:9 the real value may be 4 or 1, so 6.5 errs toward flagging a path. The near plane is a rectangle and a wall cuts the view once it crosses any point of it. With near distance `n`, the farthest corner from the eye is `n · sqrt(1 + tan²(h/2) + tan²(v/2))` for the horizontal and vertical FOV of the recorded aspect. A path's FOV is horizontal at 4:3 and widens at 16:9 (§9.3, closed 2026-11-29; `coords::source_fov_to_vertical`), so at FOV 90 and 16:9 the frame is 106.3° by 73.7° (tan(h/2) = 1.333, tan(v/2) = 0.75) and the corner is 1.83 n = **11.9 u**; at FOV 120, 18.4 u. (Taking 90 as the 16:9 horizontal FOV instead gives 9.9 u; that is not what the preview does.) So test a sphere of that radius around the eye, not a point 6.5 ahead, with the radius computed from the path's FOV at each tick through the same function the preview's frustum uses.

### 26.4 What the fallback costs in memory

The fallback tests the drawn map on maps without a physics file. It must not go through bevy_gltf's loader: that copies Source2Viewer's shared vertex buffers once per primitive (§3: about 53 GiB for de_inferno). `map_mesh` fixes that for drawing by keeping only each primitive's used vertices and three attributes (§3).

**Measured** (JSON chunk of each `.glb`, no binary read; `unique POSITION accessors` is each accessor once, however many meshes share it):

| Map | File | JSON chunk | Unique POSITION accessors | Unique vertices | Positions (12 B each) | Primitives | Index count | Triangles |
|---|---|---|---|---|---|---|---|---|
| de_cache | 275.6 MB | 3.7 MB | 851 | 3,314,281 | 39.8 MB | 5,246 | 8,261,541 | 2,753,847 |
| de_nuke | 202.3 MB | 4.7 MB | 727 | 3,109,719 | 37.3 MB | 8,583 | 10,650,810 | 3,550,270 |
| de_inferno | 635.9 MB | 4.3 MB | 912 | 8,471,417 | 101.7 MB | 6,757 | 25,197,096 | 8,399,032 |

Every POSITION accessor of de_cache is `VEC3` float32 (componentType 5126); the other two were not looked at for this. The binary chunk is 272.0, 197.6 and 631.6 MB; positions plus indices are about a third of it (de_inferno: 101.7 MB plus at most 100.8 MB of u32 indices), the rest being normals, tangents, UVs and colours. Nodes outnumber meshes by about 5% (de_inferno 7,101 and 6,732), so one mesh appears in more than one node only a little; how many world-space triangles that adds was not counted.

**Estimate** (computed, not measured), de_inferno, on top of the app's 3.5 GB peak (§3):

| Item | Size |
|---|---|
| Positions, world space (f32 x3) | about 102 MB |
| Indices (u32; less where u16 fits) | up to about 101 MB |
| Search tree: 8.4 M triangles, leaves of about 4, 32 B per node, plus a 4 B index per triangle | about 135 MB + 34 MB |
| **Total** | **about 0.37 GiB**, de_cache about 0.14 GiB, de_nuke about 0.17 GiB |

- It isn't a transient 636 MB file read: seek to each accessor's `bufferView` offset, read it, copy what's needed, drop it. The peak while loading is the largest single accessor plus the growing arrays. Only the accessors' bytes are touched (about 200 MB of de_inferno's 632 MB).
- **Saving** (if wanted): keep one tree per unique mesh and one transform per node (a two-level tree), or build the tree once and drop the f32 copy by indexing the glb's own bytes. Neither is needed at these numbers.
- The collision file's cost, for comparison: 1.36 M mesh vertices (16 MB at 12 B), 2.47 M triangles (30 MB of u32 indices), the hulls' faces, and about 50 MB for the tree at the same rate (2.47 M triangles). Roughly a third of the fallback's.

### 26.5 Still unknown, and what settles each

| Unknown | Settled by | Needs approval |
|---|---|---|
| ~~The near plane's value~~ | Settled: 6.5 u at 16:9 (§26.3). Open: aspects wider than 16:9 (`fov_cs_ultrawide_near_z` 4, `..._super_ultrawide_...` 1), and whether the script's FOV is horizontal for the recorded aspect | a CS2 launch to settle either |
| ~~Names, success, size and alignment of the CLI's export of `world_physics.vmdl_c`~~ | Settled on de_nuke (§26.1, §26.2). Open: the export's time, peak memory and size on the big maps. de_inferno's would be at least about 0.26 GB (computed, not run: its 2.47 M mesh triangles, three vertices each, at 35 B a vertex, before the hulls) against de_nuke's 20.3 MB | Running Source2Viewer-CLI on de_inferno (under the 6 GiB guard) |
| ~~Whether every CS2 map's VPK has a `world_physics.vmdl_c`~~ | Settled: all 22 (§26.1) | – |
| ~~Which tags count as a wall~~ | Recommended in §26.1; the owner confirms | decision |
| Whether the other maps' collision aligns like de_nuke's | One more export and the bounds check | Running Source2Viewer-CLI |
| ~~Memory of the fallback and the tree~~ | Settled on de_inferno (§26.7): 8.57 M triangles read in 8-9 s, the app's working set peaked at 3.6 GB (3.8 GB with the collision file) | – |

### 26.6 Recommendation for C1

- **Don't use the existing `<map>_physics.glb` as the wall mesh.** It has no world collision, and `--import-map` already moves it into the map folder as is (`map_import.rs`; it stays useful for nothing else yet).
- **Export the world's collision as a second CLI run.** Same arguments as the map import, with `-f maps/<map>/world_physics.vmdl_c` and an output name that doesn't clash (`<map>_world.glb` gives `<map>_world_physics.glb`; keep only that, delete the near-empty `<map>_world.glb`). This changes `--import-map`: a second run under the same 6 GiB guard, 20-minute limit and Cancel, moved into the map folder before the map (the map last, as now). Failure of this step must not fail the import: no collision file just means the fallback.
  - Measured: de_nuke, 1.1 s, 169 MB peak, a 20.3 MB glb from a 4.7 MB `.vmdl_c`. Not measured: the big maps (§26.5).
  - Maps imported before this change have no collision file until they're imported again; until then they use the fallback.
- **Why the export and not the in-process read** (an architectural choice, so the owner decides). Option two, reading `world_physics.vmdl_c` with `sightline-source2`'s `vpk`, `resource` and `kv3` readers, is the cheaper in disk and memory: no scratch export and no 20 MB to 0.3 GB file in the map folder, and `kv3dump` read the whole PHYS block in 0.2-0.3 s for de_nuke and 1.1-1.3 s for de_inferno (read, parse and print; the block is 41,895,361 bytes there). But it needs new code that isn't checked against anything yet: the hull layout (half-edge `m_Edges`, `m_Faces`, `m_Planes`, `m_VertexPositions`, to be triangulated), the mesh blobs (`m_Vertices` 12 B, `m_Triangles` 12 B per triangle, `m_Materials`) and the attribute-to-tag mapping, all from [`PhysAggregateData`](https://github.com/ValveResourceFormat/ValveResourceFormat/blob/6203e8ae/ValveResourceFormat/Resource/ResourceTypes/PhysAggregateData.cs) and its `LoadPhysicsMeshes`. The CLI does all of that, and the result was checked on de_nuke: tags in `extras`, one matrix, bounds equal, triangles on drawn vertices. It is also one more run of a CLI step the import already has. So: **export for C1**, since it is the simpler and already verified path and the wall check only needs it once per map. Move to the in-process read later if the file sizes on the big maps (§26.5) turn out to hurt, with the CLI's glb as the test oracle (the same tris and tags, compared).
- **Load on a background thread** when the map loads, the way `map_textures` does, never touching the main world's memory. For a physics glb: parse the JSON, read each node's mesh by seeking (POSITION only, 12 of its 35 bytes a vertex; read each primitive's `indices` accessor when it has one, since the export's accessor count and bytes per vertex weren't checked for an index buffer), apply the node's matrix (so the points land in the drawn map's space), skip nodes whose `InteractAs` has `playerclip`, `npcclip`, `csgo_grenadeclip` or `sky`, or is exactly `blocksound` (§26.1), and build the tree. For the fallback: the same, over POSITION and indices only, as in §26.4. Convert a path's points with `coords`, never the mesh's own.
- **A tree of its own** (a BVH over triangles, about 200 lines, no new dependency) with the sphere test of §26.3. Put it in `sightline-core` if it has no render dependency (it only needs `glam`-style maths), else in the app.
- **Say which mesh was used.** The report should name "collision" or "drawn map" with the clearance used, since §26.1's last point means the two differ.

### 26.7 As built (2026-12-05, C1 detection and C2 fixes)

Decisions taken by the council, with the measurements behind them.

- **Collision source: the second CLI export of §26.6**, as `<map>_world_physics.glb` beside the map. `--import-map` and File > Import map run it after the map under the same limits (6 GiB working set, 20 minutes, Cancel); a failure is logged and never fails the import. **Disk** (added 2026-12-05 after the council): the CLI writes scratch files before the glb is moved in, so the export starts only with `collision_export::RESERVE` = 2 GiB free on the map folder's volume (the sidecar is 0.3-0.5 GB, the scratch more), found with `sightline_hlae::output::free_space_for` and `existing_ancestor`; under it the export is skipped, the reason is logged and shown in the Path card ("only X GiB free on …, under the 2.0 GiB kept free"), and the import still succeeds. While it runs the 1 s memory poll also reads the free space, and under `FLOOR` = 1 GiB it stops exactly like Cancel (the CLI killed, the scratch folder removed). The map's own glb is never written by this step. **One export at a time** (added 2026-12-05): the map import (with its collision step) and "Get collision from CS2" hold one process-wide `collision_export::ExportPermit`; a second start is refused ("Another export from CS2 is running…"), and closing the window or File > Exit waits for either (`files::Exports`, the same guard as the map import: a message naming the Path card's Cancel). "Get collision from CS2" in the Path card exports it for a map that has none, offered only while a check runs on the drawn map and never started in `quiet` runs (`--screenshot`, headless renders). Since round 7 it runs only for a map Sightline exported from the CS2 package as the package is now (`<map>.glb.from-vpk`, below).
- **Measured** (Source2Viewer-CLI 21.2, the §26.1 command, scratch folder, working set from `tasklist`):

  | Map | Time | Peak | Glb |
  |---|---|---|---|
  | de_inferno | 10.1 s | 1,820 MB | 280.9 MB |
  | rush_001 (the biggest installed) | 11.8 s | 3,324 MB | 457.0 MB |

  Both well inside the 6 GiB limit. De_nuke's was 1.1 s, 169 MB, 20.3 MB (§26.1).
- **Storage: the CLI's glb kept as is.** No compact cache: reading de_inferno's 281 MB file and building the tree takes 2.0-2.4 s on a background thread (2,679,367 triangles kept, 6 nodes left out), so a second format would add a version to maintain for nothing. Revisit only if a slower disk or a bigger map makes the load hurt.
- **Reading it.** `collision::load` reads the glb's JSON chunk, then each node's POSITION and index accessors by seeking, applies the node matrix once (the one matrix of §26.2), and converts to Source units through `coords::world_to_source`. Vertices are unshared and indices u32. Nodes are classified from `extras` (`CollisionGroup`, `InteractAs`, case-insensitive) with `sightline_core::wall::classify`: Default, `window`, `passbullets`, mixes of those and the `solid`/`blocksound`/`blocklight`/`blocklos` group count (glass and fences read "passes through glass"); any group with `playerclip`, `npcclip`, `csgo_grenadeclip`, `sky` or `ladder` (the ladder clip, §26.1: invisible; on de_nuke it also carries `playerclip`), and groups of only `blocksound`, don't. A node without `extras` counts as solid. A missing, partial or invalid file is an error that falls back to the drawn map; nothing panics. **Limits** (changed 2026-12-05 after the council; the glb is untrusted input): every index in the JSON (scene, node, mesh, primitive, accessor, bufferView, buffer), type and component type is checked before use, because the `gltf` crate's wrappers panic on a bad index; the node tree is walked to `MAX_DEPTH` 64 and `MAX_NODE_VISITS` 200,000 (a node listed under many parents is refused); triangles are counted from the JSON first and refused over `MAX_TRIANGLES` = 12,000,000 before any buffer or BVH is allocated (the largest measured is 8,565,601, the drawn de_inferno, so 1.4x; the biggest sidecar is about 4.4 M; the working-set cap below is the tighter one, about 9.85 M, or 1.15x); the same pass sizes every POSITION and index accessor the load will read and refuses a file over `MAX_WORKING_SET` = 1 GiB before any buffer is read (added 2026-12-05: a few triangles can point at accessors that are each huge, and `MAX_TRIANGLES` doesn't see that; test `a_few_triangles_pointing_at_a_huge_accessor_are_refused_before_reading` builds the glb by hand). **One size function, one budget** (changed 2026-12-05 after the third review): an accessor's size is `collision::accessor_span`, with checked arithmetic on `byteStride` × count, used by both this preflight and `Bin::read`, so the two can't disagree (a large `byteStride` with a small count is sized by what the read will really span, and refused before any read; a stride or count that overflows is an `Err`, never a wrap or a panic; tests `an_accessors_size_is_checked_and_shared_by_the_preflight_and_the_read`, `a_large_stride_with_a_small_count_is_refused_before_any_read`, `a_stride_or_count_that_overflows_is_an_error_not_a_wrap_or_a_panic`). The budget covers the load's whole peak, not just the read: `collision::working_set` is the larger of the read peak (the triangle list, 37 bytes a triangle with its kind byte, plus the biggest position and index accessor read at once) and the BVH build's peak (`bvh::build_peak_bytes`: the build's own copy of the triangles and kinds, the node vector and the finished triangle list, 109 bytes a triangle). 1 GiB of that is about 9.85 million triangles; the drawn de_inferno has 8.57 million, about 934 MB by this model, so it should still load (computed, not measured on the real file; the unit test `an_accessors_size_is_checked_and_shared_by_the_preflight_and_the_read` checks `working_set` at 8.57 M triangles). The BVH's node vector is reserved for at most one node per triangle (the median split can't need more; test `the_node_vector_never_needs_more_than_n_and_the_peak_is_modelled`). **A file that points outside itself is an error, not a smaller map** (changed 2026-12-05): a vertex index at or past the vertex count, or a vertex that isn't a finite position, makes the load an `Err` (it used to drop that face), so the drawn-map fallback runs and the basis line says why ("didn't read … vertex index …"; tests `an_index_past_the_vertices_is_an_error_whatever_its_width`, `a_vertex_that_is_not_finite_is_an_error_not_a_dropped_face`, and the fallback case in `the_sidecar_is_preferred_and_the_drawn_map_is_the_fallback`); bytes read are capped by `MAX_READ` = 1.5 GiB (the drawn de_inferno re-reads about 850 MB, so 1.9x; the biggest sidecar is 457 MB, 3.5x; it was 3 GiB, which let a hostile file ask for far more than any map needs); buffers are freed before the BVH is built. The load takes an `AtomicBool` that is checked between nodes and inside the BVH build (`Bvh::build_cancellable`), and `wall_check` runs at most one geometry load at a time: a new one starts only after the old one has returned or been cancelled and its result dropped. **A running check is tracked the same way** (added 2026-12-05): a map change sets the check job's cancel flag and keeps the job as `retiring_job` (holding the old map's BVH) until it returns; no new geometry load or check starts while one is retiring, so old BVHs can't pile up behind new ones. Load and check threads run under `catch_unwind(AssertUnwindSafe)`, and a panic is published as a failure ("the check crashed: …") that takes the same fallback as a bad file.
- **Other untrusted-input limits added 2026-12-05.** `map_textures::gltf_json` (the drawn map's JSON chunk, read for every map load) opens the file once and reads through that handle with `Read::take(MAX_JSON + 1)` (`MAX_JSON` = 256 MiB), erroring if the source is longer, so a file that grows or lies about its length between the size check and the read can't be read past the cap or sliced beyond what was read (a `.gltf` is read whole under the same cap; a glb's chunk header is checked against the file size and the cap first). `markdown::inline`, which draws network release notes, gives each line a scan budget (`WORK_BASE` + `WORK_PER_CHAR` steps per character) shared by every bracket, emphasis, code and URL scan, so an unmatched `[`, `*`, `_`, `` ` ``, `<`, `(` or `http://` run is linear in the line (32 KiB of any of them takes milliseconds; it was quadratic) and what the budget doesn't reach stays as written text; a link's URL is one `Arc<str>` shared by all its spans.
- **Disk rule for every export and copy, workers that always report, ticks that can't overflow** (added 2026-12-05 after the third review).
  - **Disk.** The rule above is one shared helper (`collision_export::check_start`, `map_import::disk_short`, `VOLUME`): start only with the source's size plus `RESERVE` = 2 GiB free on the target volume, stop while running under `FLOOR` = 1 GiB. It now covers three writers: the collision export; the primary map export in `map_import` (the CLI's scratch plus the glb: refused before it starts, and `run_cli_watching` polls the free space with the memory poll and stops the CLI like Cancel, scratch removed); and `loading::copy_map` (Choose a .glb…: the file's size plus `RESERVE` must be free on the map folder's volume, else the copy is refused with the reason and the source is untouched; a half-written copy is removed). Tests in `collision_export`, `map_import` and `loading` name each case.
  - **Completion on every exit.** The workers (collision load, wall check, map import, collision export, player-model export) publish their result through a `Completion` drop guard: a return, an early `?`, a panic or a cancel all publish exactly one outcome (the first wins; a second is ignored), so a status can't stay "running" forever. A spawned Source2Viewer-CLI child is held by a `ChildGuard` that kills and waits for it on every exit path. Shared slots are read through `lock_tolerant` (a poisoned lock is read, not propagated as a second panic).
  - **Ticks.** A tick is an `f64` and a project file can hold any of them. Arithmetic on ticks is checked, saturating or validated, never a panic in debug or a wrap in release: `editor::tick_in_range` (finite and within `TICK_LIMIT` = `i32::MAX`) gates `retime`, `stretched`, `set_length` and `paste`; `nudge`, `move_path_to`, `clamp_shift`, the timeline's drag and stretch handles and grid, `wall_fix`'s neighbours of the worst tick and the render's preroll (`preroll_tick`) and frame counts (`expected_frames`, `frame_progress`) saturate; a refusal changes nothing. `ProjectFile::from_ron` refuses a file with a key or shot tick outside that range ("not a usable tick") and drops a bad saved playhead. Each changed function has a test at `f64::MAX`, NaN, infinity and the `i32` edges.
  - **"Not fully checked" next to findings.** An `inconclusive` or `too_long` report no longer hides behind a crossing: the Path card, the checklist and the timeline band each say the rest wasn't fully checked beside what was found.
  - **Markdown.** `markdown::run_len` rescans (a run of one character measured again at each position) are charged to the same per-line `Work` budget, so a line of one repeated marker stays linear.
- **Round 4 fixes** (2026-12-05, after the fourth review).
  - **Exact key range.** The check runs from the first key's exact time to the last's. It samples the whole ticks between and both ends. Keys at 0.25 and 0.4 are checked, not rounded to one tick.
  - **Bad input.** A key position, FOV or time that isn't a number makes the report inconclusive before any geometry test. So does a pose missing inside the keys.
  - **Rounding.** Every distance has a slack of 32 f64 epsilons of the largest coordinate in play (`ERR_ULPS`). The plane and edge distances are each within about 16 epsilons, so this is twice that.
  - **A chord hit is not a curve hit.** A piece is called crossed only when its deviation plus the slack can't move the hit off the triangle. Otherwise it is split and looked at again.
  - **Bounded work.** A piece below the resolution is inconclusive. One check spends at most `MAX_CHECK_WORK` work units, then stops as inconclusive. A 2 h hold beside a wall ends quickly and is never green.
  - **Reasons.** An inconclusive report says why: a jump, a close skim, the work cap or invalid input. The tooltip names it.
  - **Whole key ticks.** No edit makes a key tick that isn't whole. A project file with one is refused on load. A group move that can't stay inside the demo is refused.
  - **Number fields.** Drawing a card never edits the document. Ranged fields show a value out of their range as it is.
  - **Collision reader.** Triangle strips and fans are read. Points and lines are left out and counted in the basis line. A primitive without positions, an index count that isn't whole triangles, or a count that differs from the preflight is an error, so the drawn map is used. The JSON is counted before it is decoded, and its decoded size counts in the working set.
  - **Disk.** The folder is resolved to its real path first, so a junction is judged by the drive it points to. Free space that can't be read refuses. The floor is checked again after the CLI exits and after a copy.
  - **Model exports.** A cancelled export stays tracked until it has cleaned up. The next one waits. Closing the window and a headless render wait for it too.
  - **Highlights.** Round ranges are clamped so each kill is credited once. Tick arithmetic can't overflow.
  - **Broken map files.** An export or a copied glb is checked (header and chunk lengths against the file size) before it is installed. Sightline records what it installed. A map that fails to load asks again, and a new copy or import replaces it only if Sightline installed it and it hasn't changed.
  - **Updates.** A digest is read as ASCII hex, so a non-ASCII digest is an error, not a panic. The update and HLAE workers always end in a result, even if they panic.
- **Round 5 fixes** (2026-12-05, after the fifth review).
  - **Stretch.** The Length field and the timeline's stretch handles check both ends. No key moves before the demo's start or past its end. A key already outside isn't moved further out. Otherwise the stretch is refused.
  - **Closing during a map copy.** Closing the window waits while Choose a .glb… is copying a map. A stale `<map>.glb.copying` left by a crash is removed when the next copy or import of that map starts. A copy that is running is never touched.
  - **Disk floor.** Free space is read about every 250 ms, apart from the memory poll. A gap can be a little longer once a second, while `tasklist` runs for the memory poll. Each read also asks whether the next one could be under the floor at the rate space just fell. If so, the export stops now. The floor is polled and projected, not enforced per write: a burst faster than the last interval's can still cross it between two reads.
  - **Parallel contact.** A piece that runs along a surface within rounding is not called a crossing. It is inconclusive (a close skim). An eye resting exactly on a surface is inconclusive too, not a wall.
  - **BVH work.** Every node and triangle a query visits counts as one work unit. Each query reads the cancel flag every 4,096 units. `MAX_CHECK_WORK` is now 2^30. On a test corridor of 70k to 1.1M triangles a tick cost 240 to 670 units, so the cap allows about 1,150 a tick over a 2 h path. A pile of coincident triangles now ends as inconclusive (work), never a hang.
  - **Collision reader.** One file may visit at most 1,000,000 primitives across all its nodes. Real maps have about 7,000. More is an error, so the drawn map is used.
  - **Highlights.** Each round's kills are found by binary search over kills sorted by tick, not by scanning every kill for every round.
  - **Install record.** `<map>.glb.installed` is read only up to 256 bytes. A longer or non-UTF-8 record means Sightline didn't install the map.
- **Round 6 fixes** (2026-12-05, after the sixth review).
  - **Stretch order.** A stretch whose moving end would reach or pass the fixed end is refused. The rule is in the editor (`KeySnapshot::stretch_fits`, `editor::stretch`), so the timeline's handles and the Length field both keep it. Keys past the demo's end could ask for it before; they came out in reverse order. A stretch never turns the keys round or puts two on one tick.
  - **Sidecar bound to its map.** When the collision export installs `<map>_world_physics.glb`, it writes `<map>_world_physics.glb.for-map` beside it. That record holds the map glb's length and modification time, like the map's own `.installed` record, and is read only up to 256 bytes. The wall check uses the sidecar only when the record matches the map glb as it is now. A replaced map, or a sidecar with no record, is checked against the drawn map, and the card says the collision file was made for a different copy of the map. "Get collision from CS2" is offered then, as it is whenever the check runs on the drawn map. (Since round 7 it refuses a map it can't tie to CS2's package as it is now, below.) Sidecars exported before this change have no record, so they fall back to the drawn map until they are exported again.
  - **Nudge out's search.** Nudge out's nearest-surface search now spends a work budget (`MAX_CHECK_WORK`) and reads the cancel flag. If it runs out, Nudge out is not offered for that path. The other fixes are unchanged.
- **Round 7 fixes** (2026-12-05, after the seventh review).
  - **Collision only for the map as exported.** "Get collision from CS2" exports the collision from CS2's package as it is today. A map glb exported earlier, or chosen by hand, may come from another build, so the collision might not match what is drawn. Now a map import that succeeds writes `<map>.glb.from-vpk`. It holds two lines: the glb's length and modification time, and the map VPK's. The VPK is read before and after the export. If it changed in between, no record is written. "Get collision from CS2" runs only when both lines match the files as they are now. It checks before it starts and again after the CLI, before anything is moved into place. Otherwise it refuses and says why: the map wasn't imported by this version of Sightline, or the map in CS2 changed since. The message says to remove the map glb and import it from CS2 again. While it is refused, the Path card hides the button and keeps the reason. A successful map import clears it. Maps imported before 0.1.5, and chosen glbs, are refused. Sidecars they already have still work while their `.for-map` record matches.
  - **NaN in a project.** A project key whose position, rotation or FOV is NaN or infinite is refused on load. So is a POV shot's frame rate or FOV, any number in a path's, a shot's or the render settings' visual settings, and the render frame rate (§11). Undo, the unsaved mark and the path preview compare the document with `==` every frame, so a NaN there would make every frame an edit. The wall check's scheduler compares paths with `same_path`: equal, or equal in their debug text. NaN never equals itself, so a path holding one (in a key, or in its visual settings) used to look changed every frame. That restarted the debounce forever, and the check never ran.
  - **Highlights after death.** A moment holds only the kills its player made before dying in that round (§19.11).
- **Round 8 fixes** (2026-12-05, after the eighth review).
  - **A way back from the refusal.** (Since 2026-12-30 it is one click: Import again on the Map chip, §41.6.) The map shown can't be replaced while Sightline runs: the map folder is read at startup, and File > Import map is offered only for a missing map. So the refusal now says to close Sightline, delete the map glb, start Sightline, open the demo and choose Import from CS2. That import writes `.from-vpk` and exports the collision with it.
  - **A refusal belongs to its map.** The Path card used to hide "Get collision from CS2" whenever the last export's error held `IMPORT_AGAIN`, on any map. Now the error shows, and hides the button, only while the demo's map is the map it was about (`wall_check::import_error_for`).
- **Entity brushes are not covered.** `<map>_physics.glb` (doors, breakables, `func_brush`; §26.1) isn't read, so a path through a door that is shut in the demo is not flagged. The Path card says so.
- **The check** (`sightline_core::wall`, `bvh`). The path's own `PathEvaluator` (HLAE's interpolation) is sampled tick to tick. Each step tests the segment between consecutive eye positions (no tunnelling) against the tree with a sphere of the clearance radius `6.5·sqrt(1+tan²(h/2)+tan²(v/2))` (§26.3; 11.9 u at FOV 90, 16:9, from the FOV evaluated at that tick and the render aspect), and also whether the eye is inside solid. **Between two ticks the check follows the curve, not the chord** (changed 2026-12-05 after the council): the step is cut into 4 to `MAX_STEP_SAMPLES` = 256 parts by the path's own `PathEvaluator` evaluated at fractional times (position and FOV both; `wall::step`, the count from the curve's length measured through quarter points), and then **each piece between two samples is proven clear, not just sampled** (changed 2026-12-05 after the third review: samples that are only a few units apart still leave the curve between them unseen). Piece P to Q is tested as a ball of radius `|PQ|/2 + dev` around the chord's middle (plus a little slack for f32 rounding), where `dev = PathEvaluator::chord_deviation` bounds how far the curve strays from its chord: `h²/8 · max|p''|` per axis, `h` the piece's length in seconds. HLAE's cubic is C² and its `p''` is linear between two keys (the `y2` table), so its maximum over a piece is at an end; a linear path has no deviation between keys (`dev` = 0). If the BVH finds no surface in that ball, the whole piece of curve is clear of every surface, so it can't cross one. (The clearance, the Near finding, is tested at the samples.) If it does, the piece is halved, each half's chord is tested, and so on until a half is proven, a half is crossed, or `MAX_PROOF_SPLITS` = 1024 halvings (per step) are spent, which makes the step `inconclusive`. The proof does not depend on the sample spacing, so a bowing cubic or a fast straight move can't slip through. A cubic that bows through a wall between two ticks whose chord is clear is now a crossing (test `a_cubic_that_bows_through_a_wall_between_ticks_is_found`: x = 120, 20, 20, 120 against a wall at x = 0), and a fast straight move that grazes a wall is a Near and not a miss. A step whose curve needs more than `MAX_STEP_SAMPLES` parts (a teleport-like jump), that spends `MAX_PROOF_SPLITS` halvings without a proof, or that has no value to evaluate is **not** sampled more coarsely and called clear: the report is `inconclusive`, the card says "Not fully checked", the checklist shows amber and never green, and `wall_fix::clears` refuses any fix whose re-check is inconclusive (`Report::is_clear` is false for `too_long` and `inconclusive`; a crossing found in an inconclusive report is still reported). The check takes an `AtomicBool` it polls every tick (`check_cancellable`; `None` when cancelled). Keys spanning more than `MAX_CHECK_TICKS` = 2 h at 128 tps (921,600 ticks) are not sampled at all (the check would allocate a sample per tick): the report is `too_long`, the card says "Too long to check" and the checklist never shows it green. A hit is Wall, Glass or Near (the sphere reaches a surface the eye doesn't cross: "comes within N u of a wall; it may be cut off on screen"); Near findings beside a crossing are merged into it. Runs off-thread 0.2 s after the last edit; a result is kept only while its path is unchanged.
- **Fixes** (`wall_fix`): Nudge out, Straighten, Lift over, Go around. Nudge out moves keys away from a surface, Straighten switches position to linear, Lift over and Go around add one key (rotation and FOV from the path at its tick) where the path is worst, raised or moved sideways in steps; every original key keeps its tick. Each is offered only when the whole interpolated path re-checks with no wall or glass crossing, no more close-pass (Near) ticks than before, **and a closest approach no closer than the original's** (`wall_fix::clears`, `Report::closest_approach`: 0 for a crossing, else the smallest distance to a surface among the Near ticks; fewer, if the original had no crossing). The third rule was added 2026-12-05: a fix with the same number of Near ticks could pass much closer to a wall and still be offered. A fix can still leave a close pass the original had, and then the card says "Still passes within N u of a wall at m:ss.s" (`wall_check::still_close`), and one whose span is `too_long` is never offered. Choosing one replaces the path in one assignment (one undo step). Ghost curves show the offers; hovering one shows its frame in the key preview.
- **Validated on the real de_inferno collision** (ignored test `wall_check::tests::real_map_players_walk_clear`, a demo of that map from a cached timeline, never parsed by the test). Paths along each living player's eyes, 32 keys 16 ticks apart (8 s), linear, 40 windows across the match, windows with a respawn or round-start teleport left out: **288 paths, 0 Wall, 0 Glass, 0 Near findings**, 1.5 ms a check on average. A first run without the filter had 23 wall findings in 319 paths, all in windows with a teleport or a death (the straight line between the old and new spot, or a path cut short); the test now keeps only whole 32-key paths with no jump over 150 u between keys. Straight lines between every pair of living players at one tick: 82 of 90 cross a wall; 14 fixes were offered, all 14 re-check without a crossing and 8 of them with no close pass either (the rest have no simple fix and offer none; the card says what is wrong without one).
- **Validated on the drawn map, the fallback** (de_inferno.glb, 606 MB, no sidecar; the same test, walk findings printed not asserted). Read and built in 7.9 s in the test, 9 s in the app (8,565,601 triangles; the app's whole working set peaked at 3.6 GB against 3.8 GB with the collision sidecar, 2,679,367 triangles in 3.1 s, 54,243 clip/sky triangles left out). The 288 walks give 16 wall findings and 36 near findings (props and doors the collision doesn't have as walls), 0 glass; the straight lines are the same 82 of 90. So the drawn map flags a few real walks: the card says "Checked against the drawn map (less exact)". Both loads ran inside the app (`--project`, under a 6 GB watchdog) without a scheduling conflict or panic.
- **Not done / open.** Maps other than de_inferno and de_nuke weren't checked against a demo. Wider aspects than 16:9 use the same 6.5 u (§26.3; errs toward flagging). Whether a hit corresponds to a visible cut-off in CS2 wasn't recorded; the check says the path reaches the collision, not that the lens is dirty (§26.1).

## 27. Play in CS2: driving a running CS2 from Sightline (researched 2026-12-06; shipped in 0.1.7, probed 2026-12-21)

The owner asked on 2026-12-06 for a "Play in CS2" button. CS2 would stay open beside Sightline, and each Play would show the edited path or shot in the game, with its look, without recording. This section uses only HLAE's source at `d732556b` and CS2's files on this machine. CS2 was not started for it. **source** marks something read in source code or files. **run** marks something that still needs one CS2 run.

### 27.1 Ways to reach a running, HLAE-launched CS2

#### A. The script loads a dropped file

No new dependency. Needs HLAE 2.191 or later. Works in both directions, through files.

- **Loading a file.** `mirv.load(filePath)` loads a `.mjs` module or runs a `.js` script ([mirv.d.ts L224-232](https://github.com/advancedfx/advancedfx/blob/d732556bb62d8e6b594cec23dcb3f5ebe2f43fbe/misc/mirv-script/src/types/mirv.d.ts#L224-L232)).
- **A `.js` file runs again on every call.** It is read from disk and `context.eval`'d each time, in the one shared context, so globals set by earlier scripts are still there ([lib.rs `afx_load` L3062-3090](https://github.com/advancedfx/advancedfx/blob/d732556bb62d8e6b594cec23dcb3f5ebe2f43fbe/lib/afx_hook_source2/src/lib.rs#L3062-L3090)). Only `.mjs` modules are cached once loaded (L3030-3045). The note in [1-basic-websockets/index.mts L16-20](https://github.com/advancedfx/advancedfx/blob/d732556bb62d8e6b594cec23dcb3f5ebe2f43fbe/misc/mirv-script/src/examples/1-basic-websockets/index.mts#L16-L20) says the same.
- **Bad files.** A file that can't be opened, or doesn't parse, rejects with an error, and nothing runs. **Probed (§27.5):** in HLAE 2.193.2 the error is thrown synchronously from `mirv.load` ("SyntaxError: Error evaluating script `<path>`"), for a syntax error and a runtime error alike; it is not a rejected promise.
- **Listing a folder.** `AdvancedfxFs.readDir(path)` lists a folder, since HLAE 2.191.0 ([fs.d.ts L40-44](https://github.com/advancedfx/advancedfx/blob/d732556bb62d8e6b594cec23dcb3f5ebe2f43fbe/misc/mirv-script/src/types/fs.d.ts#L40-L44); it calls `std::fs::read_dir`, [js/fs/mod.rs L203-208](https://github.com/advancedfx/advancedfx/blob/d732556bb62d8e6b594cec23dcb3f5ebe2f43fbe/lib/afx_hook_source2/src/advancedfx/js/fs/mod.rs#L203-L208)). Each entry gives a path and `isFile`, but no modification time or size.
- **So:** a resident script can poll a session folder for `play-<n>.js` and load the newest. Answers come back from the game as campath files, as the render script already does (§12).

#### B. WebSocket

Needs a new dependency or hand-written framing. Works in both directions, with low latency.

- **HLAE is the client.** `mirv.connect_async(address)` opens a WebSocket client connection, since 2.162.0 ([mirv.d.ts L179-192](https://github.com/advancedfx/advancedfx/blob/d732556bb62d8e6b594cec23dcb3f5ebe2f43fbe/misc/mirv-script/src/types/mirv.d.ts#L179-L192); it calls `async_tungstenite::smol::connect_async`, [lib.rs L2352-2365](https://github.com/advancedfx/advancedfx/blob/d732556bb62d8e6b594cec23dcb3f5ebe2f43fbe/lib/afx_hook_source2/src/lib.rs#L2352-L2365)).
- **The server runs outside the game.** HLAE's examples connect to `ws://localhost:31337/mirv` ([1-basic-websockets/index.mts L32](https://github.com/advancedfx/advancedfx/blob/d732556bb62d8e6b594cec23dcb3f5ebe2f43fbe/misc/mirv-script/src/examples/1-basic-websockets/index.mts#L32)).
- **When async work runs.** It runs in HLAE's job queue, pumped before and after every `FrameStageNotify` ([main.cpp L1466-1468, L1542](https://github.com/advancedfx/advancedfx/blob/d732556bb62d8e6b594cec23dcb3f5ebe2f43fbe/AfxHookSource2/main.cpp#L1466-L1542)).
- **So:** Sightline would have to be the WebSocket server. That means a new dependency (`tungstenite`, not in the workspace) or framing written by hand.

#### C. CS2's network console

No new crate. Adds one launch argument and an open TCP port while CS2 runs. Works in both directions, as console text.

- **It exists in CS2.** This install's `engine2.dll` contains `Unable to open netconsole on port %d` and a `CNetConsoleMgr` class (read from the binary, 2026-12-06).
- **Other CS2 demo tools use it.** They launch with `-netconport <port>` and drive the game over TCP: [Auto-Tournament `worker/capture.go`](https://github.com/Auto-Tournament/auto-tournament/blob/main/worker/capture.go) (port 2121, commands in, console lines out) and [f0e/clipper README](https://github.com/f0e/clipper/blob/main/README.md).
- **Not sourced.** Valve's wiki page for it returned 403 to our fetch. Whether CS2 listens on localhost only, and whether it takes a password, is unknown.
- **Any console command works through it,** including `mirv_script_load` and `mirv_script_exec` ([AfxHookSource2Rs.cpp L298-325](https://github.com/advancedfx/advancedfx/blob/d732556bb62d8e6b594cec23dcb3f5ebe2f43fbe/AfxHookSource2/AfxHookSource2Rs.cpp#L298-L325)).
- **So:** Sightline needs only `std::net::TcpStream` and one more launch argument through `Cs2CommandLine::push`. **run:** check the address it binds to.

HLAE's tree at `d732556b` has no other control channel for CS2. Its full file list has no named pipe or IPC file under `AfxHookSource2/`.

### 27.2 Attaching to a CS2 that HLAE didn't start

HLAE has no attach path, and its CS2 hooks rely on seeing the game's DLLs load (**source**):

- **Every launch injects at start.** Every launcher goes through `Loader.Load`: `LaunchCs2.cs` L85, `Launcher.cs` L108 and `Tools/CustomLoader.cs` L71. `Loader.Load` creates the game **suspended** and injects the hook before its first instruction ([Loader.cs L31-49](https://github.com/advancedfx/advancedfx/blob/d732556bb62d8e6b594cec23dcb3f5ebe2f43fbe/hlae/Loader.cs#L31-L49), then `injector.exe`, L59-92). Nothing else calls the injector.
- **The hooks need the first load.** On attach, the hook replaces the process's `LoadLibrary*` imports ([main.cpp L2281](https://github.com/advancedfx/advancedfx/blob/d732556bb62d8e6b594cec23dcb3f5ebe2f43fbe/AfxHookSource2/main.cpp#L2281)). It installs its game hooks as `tier0.dll`, `engine2.dll` and `client.dll` load for the first time (L2072, L2127, L2167). In a running game those DLLs have already loaded, so the hooks would never be installed.
- **It needs `-insecure`.** Without it, the hook refuses to run and terminates the game ([main.cpp L2262-2275](https://github.com/advancedfx/advancedfx/blob/d732556bb62d8e6b594cec23dcb3f5ebe2f43fbe/AfxHookSource2/main.cpp#L2262-L2275)). A CS2 the user started from Steam is secure (VAC), and Sightline must never inject into it.

So the preview CS2 has to be one Sightline launched, through `Cs2CommandLine` as always.

### 27.3 What a preview session would rest on

- **Loading the demo once.** `mirv.getDemoFilePath()` (since 2.191.0, [mirv.d.ts L328-332](https://github.com/advancedfx/advancedfx/blob/d732556bb62d8e6b594cec23dcb3f5ebe2f43fbe/misc/mirv-script/src/types/mirv.d.ts#L328-L332)) tells the script which demo is playing. A Play then runs `playdemo` only when the demo has changed, and otherwise just seeks.
- **Seeking both ways already works in renders.** A locked POV held through a backward and a forward `demo_gototick` (§22.11). The `mirv_noflash` undo worked across seeks in both directions (§22.13).
- **Look and undo.** The render script already applies a `ShotLook` per shot, and undoes it before the next shot and at the end (§12, §22.13). Re-loading a script under the same id replaces its handlers but runs no undo. So one resident script must own the saved cvars and the undo, and each Play must only hand it a new shot.
- **Not live: the drawn crosshair and the colour grade.** Both are FFmpeg passes on the frames after CS2 closes (§23.12, §23.13). A preview shows the player's own crosshair (or none) and no grade.
- **CS2 is unfocused while Sightline has focus.** HLAE zeroes `engine_no_focus_sleep` only in `RecordStart` (§13, `RenderSystemDX11Hooks.cpp` L5808-5810). The render script fixes `host_framerate` from arming on (§12). A preview must not fix `host_framerate`, because playback should run at real speed. It probably needs `engine_no_focus_sleep 0` for smooth playback (**run**).
- **Window size.** It is fixed at launch (`-w`/`-h`, §4). A preview window sized to sit beside Sightline will differ from the render's size.
- **Settings guard.** `SettingsGuard` (§13) takes a snapshot in memory before the launch and restores it after CS2 exits. A preview session can stay open for hours, so a Sightline crash in that time would lose the snapshot. Renders have the same gap, only shorter.
- **Which CS2.** `launch::cs2_running` looks for any `cs2.exe`, so it can't tell the preview's CS2 from one the user started. HLAE.exe exits after injecting, so Sightline holds no handle to CS2.

### 27.4 Needs one CS2 run (owner's go-ahead first)

1. A resident script polls a session folder with `readDir` every few frames and `mirv.load`s a new `play-<n>.js` while a demo plays. Check the latency from writing the file to the camera moving, and that nothing hitches.
2. Ten Plays in a row: forward and backward seeks, a path, then a POV shot, then a follow shot. Check that the look is undone each time, and that at the end the cvars match the start.
3. Playback with CS2 unfocused, with and without `engine_no_focus_sleep 0`.
4. A heartbeat campath saved once a second: check there is no visible hitch.
5. Closing CS2 by hand during a play: check that the session ends and the guard restores.
6. Only if channel C is wanted: check `-netconport`'s bind address and password, and that `mirv_script_load` works through it.

### 27.5 Probe results (2026-12-06, 2026-12-21 and 2026-12-29; probed, not sourced)

`preview_probe` (a dev-only example, removed in 0.1.7: `play_probe` covers it) launched CS2 the way a render does (`Cs2CommandLine`, 1280x720, `-insecure`, the settings guard) with a resident script like §27.1 A, and drops Plays into a folder. HLAE 2.193.2.0 (`d732556b`), a 64-tick demo, CS2 windowed. Four runs on 2026-12-06 (smoke, smoke 2, full with 25 Plays, and a fourth that stopped after its focus test because the probe's own focus window hung for three minutes) and on 2026-12-21 `play_probe` instead (below). The owner allowed both sessions. Every run ended with all 12 settings files (4 Steam accounts × 3) byte-identical to the copies taken before launch.

**How fast.**

- A Play lands (seek done, camera on) 100-240 ms after its file is written: the script lists the folder every 100 ms, then seeks.
- A POV Play is in the player's eyes 260-460 ms after it lands (`spec_player` until the observer target is the pawn, then `spec_lock_to_current_player`).
- The first `playdemo` takes 5-7 s, and loading a demo blocks the script for 5-9 s (the once-a-second heartbeat file went quiet that long).

**The script's own loop.**

- While the demo is paused, `clientFrameStageNotify` fires stages 0, 1, 2, 3 and 12 (before and after) but **not stage 5**; `cViewRenderSetupView` fires once a frame. A loop on stage 5 alone stopped after Stop paused the demo (smoke run 1). The loop must also run from the view event when stage 5 didn't fire.
- `demo_pause` is in effect within 500 ms.
- `mirv.load` of a file with a syntax error or a runtime error **throws synchronously** (corrects §27.1 A).
- `AdvancedfxFs.readDir(dir).next().path()` is absolute. `mirv.getDemoFilePath()` returns the path given to `playdemo`, absolute.

**Edge cases.**

| Case | Result | What Sightline does |
|---|---|---|
| A file written in two halves (not atomically) | The half file was loaded, failed, and never retried | Writes `msg-<n>.js.part`, then renames it into place |
| Two Plays within one 100 ms poll | The older one is skipped, the newer one lands | The same (`skipped` answer) |
| A Play while the demo is still loading | Waits, then lands | The same |
| Seek backward or forward while a Play runs | Lands both ways | — |
| A Play during a Play, Stop, Play after Stop | All land; Stop puts every cvar back (0 of 20 watched cvars differ from before the first Play) | The same |
| Session folder with spaces and non-ASCII (`Sitzung ä ö 测试 dir`) | Works | — |
| A tick past the demo's end | `demo_gototick` plays the demo out; playback stops (`isPlayingDemo` false) and the seek never lands. The next Play recovered with `playdemo` (about 7 s) | Keeps every Play inside the demo, ending 1 s before its last tick (`END_MARGIN_SECS`); a demo that stops at a Play's end still counts as ended |
| Another demo | Right after `playdemo` the **old** demo still reports playing and a tick, so a Play landed in it | Counts the new demo as loaded only once `getDemoFilePath()` is its path, plus 500 ms |
| A POV Play with a SteamID not in the demo | No controller found | Keeps looking while the Play runs (a seek back briefly has no controllers, see below); `noplayer` after `POV_SLOW_MS` (3 s), shown to the user |
| CS2 unfocused (game's own `engine_no_focus_sleep`) | Kept playing at 62-64 frames and ticks a second, the same as focused | Sets `engine_no_focus_sleep 0` anyway while a Play shows (Settings > Play in CS2, on by default), put back after |
| CS2 closed by the user mid-Play (`taskkill` without `/F`) | Closed in 4.3 s and **wrote all three settings files with the preview's look in them**. Keys changed: `cs2_video.txt` `setting.defaultres`, `setting.defaultresheight`, `setting.nowindowborder`; `cs2_machine_convars.vcfg` `cl_hud_telemetry_frametime_show`, `cl_hud_telemetry_ping_show`, `r_show_build_info`, `snd_voipvolume`; `cs2_user_convars_0_slot0.vcfg` `hud_showtargetid`. `SettingsGuard::restore(true)` put each back byte-identical | The guard is kept on disk (§27.6) |

**The 2026-12-21 runs** (probed, not sourced). `play_probe` (superseding `preview_probe --second`) drives the shipped code, `Session`, `play_path`/`play_shot`/`live_*` and the resident script, end to end, three times, HLAE 2.193.2, 1280×720:

- **`\\?\` paths don't load.** The first run sent the demo as `std::fs::canonicalize` gives it (`\\?\C:\…`): `playdemo` never loaded it, and every Play ended in `demotimeout` after 120 s. (The 2026-12-06 probe stripped the prefix itself.) `preview::play_*` now send the demo absolute and without the prefix (`output::strip_verbatim`), test `the_demo_is_sent_as_playdemo_opens_it`.
- **After a seek back the player's controller isn't there yet.** Playing the same POV shot again (a seek back of about 2 s) found no controller with the shot's SteamID at the moment the seek landed, and the Play gave up (`noplayer`). The script now keeps looking while the Play runs and answers `noplayer` only after `POV_SLOW_MS` (3 s); the third run found the player 0.16 s after the seek. The render script looks once too (`script.rs`, `arm`), so it was checked in CS2: a `--render-all` batch of two POV shots of one player where the second starts before the first ends, so the batch seeks back, 5 s (1153 → 833) in one run and 2.8 s (1153 → 972) in another. Both shots passed every check both times, and the second was on the player on its first frame (`pov-on-frames1`). The render script waits at least 10 frames after a seek before arming, which may be why; left unchanged.
- With both fixes the 16 steps all passed: a path from CS2's menu (demo loaded and playing in 6.3 s), live World (sky, fog, exposure) and Game HUD changes (`lookapplied` in 0.2 s), POV (on the player in 0.2 s) and a live FOV change, follow and a live framing change, Stop, a look with nothing playing (`nothingplaying`), a Play after Stop, two Plays in one poll (`skipped`, then the second lands), a path past the demo's end (cut, `ended` after 5.6 s), the second demo (7.1 s) and back (6.4 s, on the player 1.2 s later), the same POV again, then CS2 closed by hand.
- Closed by hand (`taskkill` without `/F`), CS2 went in 2.6-5.3 s and wrote `cs2_video.txt` (the window size and border) and `cs2_machine_convars.vcfg`, now with **`engine_no_focus_sleep`** too (the preview's keep-awake). The copy on disk (`recover_pending`) put both back; all 12 settings files across the Steam accounts were byte-identical to before launch, each run.
- Screenshots of each step (local only) show the looks applied: the World change darkened the sky and raised the exposure, Frag clip's POV kept the viewmodel and hid the HUD, the follow camera moved back and up live.
- **The app, end to end:** `sightline --project <test> --play-in-cs2` (debug build, under a 6 GB watchdog) loaded the demo and map, started CS2 and landed the selected POV shot on its player 44 s after Sightline started. Closing Sightline like a user (`taskkill` without `/F`) closed CS2 first (`Preview::exit_after`), put the settings back (12 of 12 files byte-identical), removed `%LOCALAPPDATA%\Sightline\guard` and exited, within 6 s. Closing Sightline while CS2 was still starting (a mistimed first run, before the script was ready) also ended with CS2 closed, the settings back and the guard removed, but took about 42 s: a starting CS2 refuses a plain `taskkill` ("can only be terminated forcefully"), so it waited out both graces. Now (`close_step`) a CS2 whose script hasn't answered `ready` is forced at once, and a refused plain close is forced on the next look; the settings are put back from the snapshot afterwards either way. Re-run: closed 4 s after CS2 appeared, before `ready`, Sightline and CS2 were gone 2 s later, 12 of 12 files byte-identical, guard folder removed.

**The 2026-12-29 runs: a moving path stood on its last key.** Reported: in Play in CS2 a path with several keys showed a still picture. `play_probe` played moving paths in CS2 (1.42.0.2, client 2000955, HLAE 2.193.2, a 64-tick demo) with a log of both clocks, the campath's offset and the camera in every frame, each Play once with the offset set once and once with the fix; then, in a second CS2 start, the fix alone, without the log. Every step passed and all 12 settings files were as before, both times.

- **Cause: the campath's offset was wrong, and was set only once.** HLAE evaluates the campath at curtime − offset ([main.cpp L676-706](https://github.com/advancedfx/advancedfx/blob/d732556bb62d8e6b594cec23dcb3f5ebe2f43fbe/AfxHookSource2/main.cpp#L676-L706)) and holds the last key after the end. The resident script set the offset (`mirv.getCurTime() - mirv.getDemoTime()`) once, on arming, right after the seek. The path then ran far ahead of the demo, past its last key.
- **Which clock.** In every view callback curtime − demo time was the same (34.453 s in that session, within 0.0005 ticks during a Play), also across a seek. The offsets set on arming were 24.4, 24.9 and 2.4 s smaller. Worked out from the log, not logged itself: on arming, in stage 5 after the seek, demo time was already at the seek's target while curtime was still behind it, by 1560 (first Play), 1592 (Play again) and 155 ticks (another path while one plays). By the next frame drawn both agreed. Why CS2 does this isn't known.

| Play | Offset set once: how far ahead of demo time, and the picture | Re-synced every frame |
|---|---|---|
| First Play | At most 1591 ticks; the last key in 389 of 394 frames, moved 0.0 u | Follows the path, 1190.2 u in 310 frames |
| Play again | 1592 ticks; the last key, 0.0 u in 385 frames | 1188.4 u in 329 frames |
| A 10 s path | 1592 ticks; the last key, 0.0 u in 1650 frames | 2141.3 u in 1427 frames |
| At end: Loop, 3 rounds | 1591-1592 ticks; the last key each round | 1188 u each round |
| Another path while one plays | 155 ticks; moves, but shows the wrong part (362.5 u in 352 frames) | 418.8 u in 316 frames |
| Back to the first path | 1592 ticks; the last key | 1188.4 u |

- **Fix:** `syncPath`, first in the script's `cViewRenderSetupView` callback, sets the offset to curtime − demo time in every frame while a path plays. HLAE calls that callback after it has evaluated the campath ([L730-748](https://github.com/advancedfx/advancedfx/blob/d732556bb62d8e6b594cec23dcb3f5ebe2f43fbe/AfxHookSource2/main.cpp#L730-L748)), so it counts from the next frame. With it the offset set on arming was just as wrong (1560 to 1592 ticks, or 155), and right after one frame. From then on the path was at most 0.001 ticks off demo time and the picture within 0.001 u of the path.
- **One frame is still wrong,** the first after arming. It falls in the `PREROLL_SECS` (1 s) before the shot's start, unless the shot starts at the very start of the demo.
- A path that doesn't move, POV and follow shots play as before; the campath was on in none of the 565 POV and 686 follow frames.
- Tests, against a stand-in for HLAE in Node (`preview_test.js`): `a_running_path_is_kept_on_demo_time`, `pov_and_follow_never_touch_the_campath`.

### 27.6 What was built (owner's decisions of 2026-12-06)

1. **Channel:** files (§27.1 A). No new dependency, no open port.
2. **CS2 is Sightline's own**, launched through `Cs2CommandLine` (always `-insecure`) with `+mirv_script_load` of the resident script (§27.2). `launch` still refuses if any CS2 runs.
3. **HLAE 2.191 is the minimum** for launching CS2 at all (`update::MIN_VERSION`, `check_min_version`), renders and body captures included: 2.191.0 added `getDemoFilePath` and `readDir`. A version that can't be read is let through. **Enforced and offered as an update** (owner, 2026-12-21): the refusal is the typed `update::TooOld`, and wherever it is met (the render checklist's line with its Fix, the toolbar after a refused Play, the body card after a refused capture, the start screen) an Update HLAE button opens the HLAE window, which downloads, verifies and runs HLAE's setup (§20). A later release can then raise the minimum without stranding users.
4. **A render closes the preview and relaunches** at the render's size: `record` calls `PreviewHandle::close_and_wait` before its snapshot, so the preview's settings are back first.
5. **Size:** 1280×720 by default, Settings > Play in CS2 for any other. The owner wrote "1080 by 720"; 1280×720 is the 16:9 size that reads like, and the setting takes any even size.
6. **Settings first.** The snapshot is written to `%LOCALAPPDATA%\Sightline\guard` before CS2 starts (`SettingsGuard::persist`: the copies, then `guard.json` by rename), for renders too. It is touched every few seconds while Sightline sees its CS2 (process id from `tasklist`), and removed once the files are back. On the next start a left-over snapshot is put back if no CS2 runs (`recover_pending`; if one does, a waiter puts it back once none does, below); a file changed more than `RECOVER_SLACK_SECS` (120 s) after Sightline last saw its CS2 was probably written by a CS2 the user started since, so it is left alone and its copy moved to `guard-kept-<time>`. Plays and renders are refused, with the reason, only during the first look; while a CS2 runs every launch is refused anyway. **The waiter** (batch 6, 2026-12-21): `guard::wait_tick` every 2 s, under the process-wide `RECOVERY_LOCK`, which every launch's `recover_then_persist` (recover, snapshot, persist) also holds. It re-reads the record each time and acts only while its `created` stamp is the one it started with (`pending_stamp`): gone or another session's, it stops without touching anything. While the record's own CS2 runs (by the pid in the record) it touches the record, so what that CS2 writes as it quits is within `RECOVER_SLACK_SECS` and is put back, not kept as the user's edit (without the touch the orphaned CS2's quit-time writes would land after `seen` + slack and the originals would be parked in `guard-kept-*`). Another CS2, a record without a pid while any CS2 runs (it may not be the record's; round 5, 2026-12-21), or `tasklist` failing, means wait without touching. Renders note their CS2's pid the first time they see it (`record::note_pid`, logged as `CS2 started: process <pid>`) and touch with it; they close CS2 by that pid only (`record::close_step`: asked, forced after 10 s, given up after 10 s more), and with no pid known they close nothing and leave the snapshot pending ("CS2 didn't close; …"), as body captures do. Once no CS2 runs (confirmed), it recovers and the app toasts what went back. The thread is never joined, so exiting first leaves the snapshot pending as before. Tests: `the_waiter_touches_only_its_own_cs2_and_recovers_once_none_runs`, `the_waiter_never_recovers_a_later_sessions_snapshot`, `a_record_without_a_process_id_waits_while_a_cs2_runs_then_recovers`, `cs2_is_closed_by_its_process_id_only_and_never_by_name`. The lock is per process; between Sightlines there is a lease since §27.12. `play_probe` and `ragdoll_probe` hold it only while they put back an earlier copy, not while their own CS2 runs. A preview always puts back all three files (`restore(true)`): nothing a preview changed should stay.

The flow (`sightline_hlae::preview`, `sightline-app` `preview`):

- **Play in CS2** in the toolbar (also `--play-in-cs2`) plays the selected POV or follow shot, else the active path, with the look its render gets. The first Play starts CS2; later ones only write a message. Stop pauses and undoes the look; Close CS2 quits (the script puts its cvars back first; after 20 s the window is closed like a user would, after 15 s more it is ended).
- **Look:** cvars saved the first time a message sets them, a cvar the last look set and this one doesn't goes back, commands undone last first, panels and alerts shown again unless hidden. Not in the preview: the drawn crosshair and the colour grade (FFmpeg after a render, §23.12-§23.13).
- **Pre-roll:** 1 s before the shot's start (`PREROLL_SECS`), inside the demo, so a POV lock (under 0.5 s) is done by the start and a path holds its first key.
- **End:** pause on the last tick, or loop (Settings).
- **Answers** are `ack-<n>-<what>` files; the CS2 bar under the toolbar shows the state ("Playing …", "… ended") and what went wrong there. Toasts are left for a click that couldn't be carried out and, once, for a message CS2 couldn't read (what played before goes on).
- Closing Sightline while CS2 is open closes CS2 first and exits once the settings are back.

### 27.7 Live look tweaking

While a Play shows, `preview::live_look` builds the playing shot's look every frame, as a render would (`look`/`look_for` of `RenderSettings::visuals_of`), with the shot's FOV and follow camera and the Settings options. When it differs from the last one sent, it sends a `Look` message 250 ms after it last changed (`LIVE_DEBOUNCE`). The script applies it without seeking. Covered: the HUD and kill feed, the gun, names, X-ray, the build number and readouts, sky (off, swap, tint), fog, exposure, post-processing, a POV shot's FOV and a follow shot's framing and smoothing. `mirv_noflash` changes apply from the next Play: HLAE acts only on values a seek resends (§22.13). Camera path edits (keys, times) need Play again.

### 27.8 Live depth of field: what it would need (2026-12-21, source only; future work, not in 0.1.7)

- CS2's own `r_dof_override*` cvars are accepted but don't blur demo frames (§23.8, run 4). There is no in-game DOF without ReShade.
- HLAE's `mirv_reshade` has only `enabled`, `depthCompositeSmoke` and `forceFullResSmoke` ([`RenderSystemDX11Hooks.cpp`](https://github.com/advancedfx/advancedfx/blob/d732556bb62d8e6b594cec23dcb3f5ebe2f43fbe/AfxHookSource2/RenderSystemDX11Hooks.cpp), the `CON_COMMAND(mirv_reshade, …)` handler, read 2026-12-21). It sets no effect uniform and switches no preset; the rest of the file makes no ReShade add-on API call.
- ReShade's add-on API can: `effect_runtime::find_uniform_variable`, `set_uniform_value_float`/`_int`/`_bool` (not saved to the preset unless `save_current_preset`), `find_technique`/`set_technique_state`, `set_current_preset_path` ("Saves the currently active preset and then switches to the specified new preset") ([`include/reshade_api.hpp` at v6.4.1](https://github.com/crosire/reshade/blob/v6.4.1/include/reshade_api.hpp)). Only code running inside the game as a ReShade add-on can call it.
- ReShade's `runtime.cpp` at v6.4.1 reloads a preset on a shortcut or preset switch; no file watch for the preset was found in the part read, so editing the `.ini` from outside is not a known route.
- **So live DOF needs:** ReShade 6.4.1+ with add-on support and HLAE's ReShade_advancedfx add-on installed by the user (§23.10; Sightline never downloads them), a second `-hookDllPath` in `launch` (an architectural change, owner's call), a DOF shader in the user's ReShade, and **a small Sightline ReShade add-on** that reads the wanted focus distance and blur from a file in the session folder (or the same `msg` files) and calls `set_uniform_value_float` on the effect's uniforms each change. That add-on is new native code (a DLL built against ReShade's headers) and is not built. ReShade isn't installed on the dev machine, and nothing was downloaded. Until then, DOF can only be tuned in ReShade's own overlay in the preview CS2.

### 27.9 The body and custom names in Play in CS2 (checked 2026-12-21)

- **The body.** The resident script now follows a follow shot that stays on the body (§30) exactly as the render script does: the pawn's handle kept from the controller every frame while the player is alive, the eye's offset from the mount attachment, then after the death the dead pawn looked up by that handle (never the controller's pawn, which becomes the observer's), the attachment read every frame, and the aim held. `xyz`, `mountPoint` and `bodyView` are the render script's text (test `the_body_is_followed_as_the_render_script_follows_it`). Only the preview has to handle a seek back: once demo time is before the latched death the player is alive again, and a new Play, Loop or Stop clears the body. A lost body (pawn removed, no longer a pawn, attachment gone) answers `bodylost` and the camera holds its last view.
- **Custom names.** Play and Look messages carry the project's names (`Play::names`, `LiveLook::names`), built by `script::script_names` like a render's and filtered again when the message is written (`Session::send`, `script::keep_safe_names`: a SteamID64 key and an already sanitised name only). The script's `names()` is the render script's: the custom name, else "Player k" with Replace names; `byXuid remove` for each goes on the look's undo list.
- **Checked in CS2** (`play_probe --body`, debug build, game 1.42.0.2, a demo one patch older, two runs; screenshots kept local and deleted): a follow shot of a kill's victim with "Stay on the body" (Back) went down with the falling body and stayed on it on the ground; the same shot without it held its view at the death. No `bodylost` answer. The killer's POV through the kill with the Frag clip look showed both custom names in the kill feed (`#Probe // Killer`, the `//` and the leading `#` kept, and `Probe Victim`); the next Play without names showed the players' own names, so the removal reached HLAE. The team bar went on showing a custom name after Stop until something redrew it: CS2's HUD keeps a name it has drawn. Frag clip's kill feed shows only the shot player's kills, so a follow shot of a victim shows no notice for their death. Both runs: CS2 rewrote `cs2_video.txt` and the persisted guard put it back; 12 of 12 settings files byte-identical afterwards; the script closed CS2 itself.

### 27.10 One snapshot, never replaced (council round 1, 2026-12-21)

- **The rule.** Every launch (render, headless render, Play in CS2, body capture) calls `guard::recover_before_launch` before `SettingsGuard::persist`. It refuses while a CS2 runs, and otherwise puts back a snapshot an earlier session left. `persist` refuses a folder that still holds a record, so an unrestored snapshot is never replaced by one taken from the files CS2 changed. `launch::cs2_pids` is a `Result` (three tries of `tasklist`), and `cs2_running` counts "couldn't tell" as running, so a failed `tasklist` never reads as "CS2 has closed" or "safe to start". A body capture persists its snapshot (`capture`), is refused while Play in CS2 or a render runs, and closes a CS2 that doesn't quit (`QUIT_GRACE`, then forced) instead of waiting forever.
- **Checked in CS2** (debug build, one launch, the owner's permission for that night): while `play_probe --body` had CS2 open through Sightline's session, the `body_capture` example (Sightline's own guard folder) was refused at once ("CS2 is already running") before writing any snapshot. The probe's own persisted record was left in place, and Sightline's guard folder was never created. `play_probe` then passed, with 12 of 12 settings files as before launch. The app's own refusal ("Close the Play in CS2 window first") and `persist` refusing an existing record are covered by code and unit tests, not by this run.
- **Council round 2 (2026-12-21).**
  - `recover_pending` writes a missing file back (its folder made if needed); a file it can't read for another reason is an error, and the copies and `guard.json` stay for the next try, instead of being dropped.
  - Each launch has its own session folder, `%TEMP%\Sightline\preview\<pid>-<unix secs>` (`new_session_dir`), so two Sightlines never share or clear one another's. The session thread removes other session folders unchanged for a day (`remove_stale_sessions`, by the folder's time only). Once the newest message (a Play, Stop or Look) has an answer, earlier messages, answers and campaths are removed (`Session::prune`), because the script lists at most 4096 entries a poll; the Play in force keeps its files (the script answers it while it runs and loads its campath again on a loop or seek back) and the newest message stays, so the script's list of seen files doesn't change.
  - Live look: a shot keeps its id when it becomes another kind or gets another player (a deleted item's id isn't given to a new one, `History::number_new`), so the playing item must also be the same kind (path, POV or follow) and, for a shot, the same player. Once it isn't found, it stays gone until the next Play or Stop, even if an undo brings it back; the CS2 bar says "This one was deleted, so CS2 no longer follows it.".
  - A body capture whose CS2 never shows up gives up after `START_WAIT` (90 s), puts the settings back and says CS2 didn't start, instead of waiting out the 20 minutes.
  - `play_probe` uses only a missing or empty `--out`, or one an earlier run marked (`.sightline-play-probe`); it puts back a snapshot left in `out\guard` and in Sightline's guard folder before clearing or copying anything, keeps `guard-kept-*`, and after closing CS2 checks the settings only once `tasklist` says no CS2 runs. `ragdoll_probe` puts back Sightline's pending snapshot before its own.
- **Council round 3 (2026-12-21).**
  - A Play becomes the one in force only once CS2 has taken it (any answer but `loadfailed` or `skipped`). Until then the live look sends nothing; once a Play has failed, looks go on for the Play CS2 still runs. Pruning keeps that Play's files and the last Play's answers, so the status line keeps showing the failure. A Play CS2 couldn't load leaves the previous one in force, so its campath is still there for a Loop or seek back. The status line shows the failure.
  - Round 4: a Stop, too, changes nothing until CS2 has taken it, and a write that fails is toasted. Plays and Stops sent within one status poll all wait in a list until answered; the newest one taken wins, and pruning keeps every one not settled yet. Once Quit is sent (a render closing the preview, Close CS2, an exit) no Look, Play or Stop is written after it, since the script would load that instead and CS2 would wait to be forced.
  - Batch 5 (Spark's should-fix): a new session resets the last answer toasted (`said`; numbers start again at 1); `Session::prune` also removes the `.part` of each message it prunes (`message_number` reads through `.part`); `recover_at_start` no longer holds Plays back while a CS2 runs (batch 6 adds the waiter, next item); a body capture forces only its own CS2 by process id, and with none known gives up instead of `taskkill /IM`, leaving the snapshot for the next launch (`close_action`); `play_probe` closes only the CS2 it saw start.
  - Batch 6: the start-up waiter, described in §27.6 item 6. A CS2 running at start no longer means waiting for the next launch: `guard::wait_tick` (every 2 s, under `RECOVERY_LOCK`, which every launch's `recover_then_persist` also holds) puts the snapshot back once no CS2 runs, touches the record while the record's own CS2 runs, and stops once the record is gone or carries another `created` stamp. It reads the record once per step, so what goes back is the snapshot whose stamp was checked. A failed touch is logged once and the waiter goes on; a record that can't be read or files that can't be put back end it with a toast (since §27.11 only after five tries in a row; since §27.12 it goes on more slowly), the snapshot left for the next launch or start. The lock is per process; between Sightlines there is a lease since §27.12.
  - `play_probe` touches its copy on disk every 10 s while CS2 runs, as the app does, so a long run's quit-time writes aren't taken for the user's. Once CS2 is confirmed closed it puts this session's snapshot back with `restore` and removes the copy only if that worked. A run error counts as a failure, and the probe exits with an error after cleanup.

### 27.11 When HLAE fails after CS2 has started (2026-12-25, from the source; not reproduced)

- **The fault, in 0.1.8 and before.** `Loader.Load` creates CS2 suspended and injects the hook. If that fails, its `finally` still resumes CS2 ([Loader.cs](https://github.com/advancedfx/advancedfx/blob/d732556bb62d8e6b594cec23dcb3f5ebe2f43fbe/hlae/Loader.cs)), then HLAE shows an error window and ends with exit code 1 once it is closed. So CS2 runs on without the hook, with Sightline's window size, and saves that as it quits. Renders, Play in CS2 and body capture took every failed launch for "CS2 didn't start" and dropped the copy of the player's settings.
- **Now** `launch::launch_with` takes the pending folder and decides itself. HLAE never ran (refused before, or the program couldn't be started): nothing changed, the copy goes. HLAE ran and failed: the copy stays, and `preview::put_back_when_closed` puts it back with the start-up waiter's own loop (`guard::wait_tick`) once no CS2 runs. The user is told to close CS2; nothing is ended. A CS2 that couldn't be closed after a Cancel or a capture gets the same waiter instead of waiting for Sightline's next start. A headless render waits for that CS2 to close, without a limit, before it exits with 1. The waiter only takes a copy this Sightline made (`guard::own_pending`).
- **The 120 s rule** (`RECOVER_SLACK_SECS`) would have kept CS2's version if nobody noted that CS2 still runs. So `run_hlae` looks for CS2 every 2 s while HLAE is open, its error window included, and notes the process id and the time in the record; the waiter goes on from there. A CS2 counts as HLAE's only if Windows gives this HLAE as its parent (`Win32_Process.ParentProcessId`; Sightline still holds HLAE's handle, so no other process can have its number). The player can start their own CS2 behind HLAE's error window: such a one, or one whose parent Windows can't name, is noted as `GuardRecord::other_cs2`, as is any CS2 the waiter sees beside or after Sightline's own. The files are then never written over, however recent: the player is asked.
- **When the rule does apply** (Sightline crashed or was closed while CS2 stayed open, and CS2 quit more than 120 s later), nobody can tell whose changes the files hold. Sightline used to leave CS2's version and say so in a toast. It now asks which settings the player wants (`preview::settings_prompt`); `guard::put_kept_back` copies what it replaces into the same `guard-kept-<created>` folder first (`<n>.now.bak`), so both versions stay. Every launch and the waiter report through `preview::note_recovery` (also when the launch is refused right after), which also logs the folder (all a headless render can do). The question waits while a session has its own copy, and only the files left alone are put back. It isn't asked again after Sightline is closed without an answer; the copies stay in that folder.
- **A settings file that is there but can't be read** refuses the start (`SettingsGuard::snapshot`, after three tries). Before, it was left out of the copy without a word.

### 27.12 Two Sightlines and one copy of the settings (2026-12-28, from Sightline's own source and tests)

- **The fault, in 0.1.9 and before.** "No CS2 runs" was taken for "the copy in the guard folder is left over". But a Sightline makes its copy before HLAE starts CS2, so for some seconds there is a copy and no CS2. A second Sightline opened in that time (its start-up waiter) or launching CS2 (`recover_then_persist`) found the settings unchanged and removed the first one's copy; a launch then put its own in the same place. The first one still held the settings in memory, but nothing was left on disk if it died, and its later touches, and the removal at its end, went to the other's copy. The second one's waiter could also note the first one's new CS2 as the player's own (`other_cs2`), after which nothing is put back without asking. Tests that fail on the old code: `a_second_sightline_opening_leaves_the_firsts_copy_alone`, `a_second_sightline_cant_launch_over_the_firsts_copy`.
- **Now** whoever makes a copy holds a lease on the folder (`guard::Lease`) from before the recovery that precedes it until its files are back or a waiter takes over (`KeptSettings`). It is an exclusive lock ([`File::try_lock`](https://doc.rust-lang.org/std/fs/struct.File.html#method.try_lock), `LockFileEx` on Windows) on the empty file `guard.lock` beside the folder. The folder itself can't carry it, because it is removed and renamed. Windows ends the lock when the process does, however it ends ([LockFileEx](https://learn.microsoft.com/en-us/windows/win32/api/fileapi/nf-fileapi-lockfileex): a process that ends with a locked portion has it unlocked by the system), so a Sightline that dies leaves its copy to the next one; `a_sightline_that_dies_leaves_its_copy_to_the_next` kills a real second process. The file is never removed, and can't be while it is held (opened without delete sharing): a new one of that name would be a second lock.
- **Without the lease** a launch waits 5 s (another's look lasts only a moment), then is refused ("Another Sightline window is using CS2 or putting its settings back"). A waiter's look does nothing (`Waited::Busy`) and is repeated, so it takes over if the other dies. Whether a CS2 runs is asked only once the lease is held.
- **Limits.** A Sightline of 0.1.9 or older beside a newer one doesn't know the lease. A Sightline killed in the seconds between its copy and its CS2 looks the same as one that is over, so the next one still takes the copy for left over.
- **The waiter doesn't give up any more.** After five failures in a row (about 10 s) it used to end, with the copy left for the next start. From then on nobody noted a CS2 that still ran, or one the player opened later, so the next start could put back over the player's own changes, or ask about files that were CS2's. Now it tells the player once and looks every 30 s, well within `RECOVER_SLACK_SECS`. A headless render doesn't wait for that: it says the settings are not back and where the copy is, and exits with 1. A copy whose record can't be read at first is tried again the same way. The first try right after a render or Play in CS2 is no longer the only one either: if it fails (Steam's sync may hold a file just as CS2 quits), the same waiter goes on (`preview::settings_back`). If the script had already put its own settings back, the record says so (`convars_are_back`) and only the video file goes back, as at the first try. A headless render says the settings are back only if the waiter put them back (`preview::WaiterEnd`); if it left them alone (another CS2 had run) or another Sightline took the copy, it says that and exits with 1. While a render waits for CS2 to close it keeps noting that its CS2 still runs, so files written long after the last take still count as that CS2's.
- **An account folder that can't be opened** refused the start with "couldn't copy cs2_video.txt", without saying where. The refusal now names the outermost of the account's folders that can't be opened (`closed_folder`), or else the file, and says what to do. The log keeps account numbers out of it also when a full stop follows the number (`redact_accounts`).

### 27.13 Play list in CS2 (built 2026-12-29; the list itself run with stand-ins only, never in CS2)

- **Sightline leads.** One ordinary Play per shot, the next one when CS2 answers `ended` (`sightline_hlae::play_list`, which decides and knows no files or clock; app `preview/list.rs` carries it out). So looks, versions and marks work as for a single shot, and a shot changed while the list runs is played as it is then.
- **Only a POV shot must answer `onplayer`.** A follow shot never does, so it can't be told apart from one that went wrong this way.
- **Another demo.** CS2 can be made to load another demo by hand. The script asks every 16 frames which one plays and answers `otherdemo`; the list then ends without a Stop, which would pause the other demo.
- **Pause** is a message of its own (`hold`). The script loads only the newest message it hasn't seen, so a Hold goes only once the newest one has an answer.
- **Sign of life.** The script writes `beat.campath.xml` over again (`BEAT_MS`). Sightline goes by the file's time changing, never by what it is. Assumed, not seen yet: that HLAE overwrites the file and Windows gives it a new time.
- **Idle frames.** Sightline draws only every 250 ms while nothing happens (`redraw::IDLE_WAKE`), which each cut would have had to wait for. A thread per list looks at the names in the session's folder (`LOOK_EVERY`) and wakes the app through `EventLoopProxyWrapper` with `WinitUserEvent::WakeUp`, which asks for a frame ([bevy_winit 0.20.1, `state.rs`](https://docs.rs/bevy_winit/0.20.1/src/bevy_winit/state.rs.html)). Not tried yet with Sightline minimised.
- **Every assumed number** is in `play_list.rs`: `Rules`, `BEAT_MS`, `PAUSE_AGAIN_MS`, `LOOK_EVERY`.
- **A seek, measured** (`play_probe --seeks`, 2026-12-29, one start: CS2 1.42.0.2, HLAE 2.193.2, one demo, player's view only; one clean value per distance, so sizes, not exact times). CS2 does the whole jump inside one frame, so the picture stands still for as long as it takes: forward 28 to 112 ticks 19 to 59 ms, 402 ticks 236 ms, 1371 ticks 779 ms, about 6500 ticks 220 and 479 ms; back 14 ticks 528 ms, 258 ticks 664 ms, 1182 ticks 879 ms, 6339 ticks 948 ms. The demo moved again 42 to 148 ms after landing. The camera was right on the first frame, but for the first Play after loading (93 ms later) and one jump to an earlier round (69 ms later).
- **The tick is the new one at once.** In all jumps that landed (about 40, six of them back by 8 to 43 ticks), no frame after `demo_gototick` still had the old tick. The script's `step` runs on inside the jump, up to about 1600 times, and reads the goal there too. So `playing` comes up to 0.8 s *before* the picture is there.
- **When a seek is through.** The script takes any tick from 2 before to 64 after the goal, 10 calls after `demo_gototick`. Written before the measurement: if the demo stands further past the goal than a quarter of the run-up (16 of its 64 ticks) and at most 64 ticks, the tick must go back first, and if that isn't seen in half of `SEEK_TIMEOUT_MS`, the seek is sent once more. Nearer to the goal it isn't asked for: at a low frame rate the first tick after so short a jump can be past the old place again, and the list then waited 10 s (seen at 12 fps, 5 ticks past the goal, in `preview_test.js` with a stand-in for CS2). By the measurement the tick goes back at once, so this is only a safeguard.
- **A full session folder makes CS2 crawl.** `readDir` cost about 0.26 ms per file, on CS2's own thread. The probe's logs filled the folder; at 423 files a listing took 107 ms, longer than `POLL_MS`, so every call of `frame` listed again, also those inside a jump, and jumps took 15 to 35 s. The wait now counts from the end of a listing, and `Session::prune` keeps the folder small. A list writes 7 files per shot (a path: its message, its campath and five answers; a POV shot: its message and six answers; the last answer, `replaced`, comes with the next Play, so the last shot has one less), and once CS2 has taken the next Play the last shot's go: with a stand-in for CS2, 100 shots wrote 699 files, and at the fullest moment (the next shot already plays, Sightline hasn't looked yet, so the last one's files are still there) 12 lay in the folder, beside those of an open CS2 (`a_long_list_keeps_the_folder_small`).
- **Not known yet:** what the cut looks like: the pictures of that run came after the slowdown and can't be used. Paths and follow shots weren't measured cleanly either. A cut is still made like two Plays by hand: the jump, then the run-up of `PREROLL_SECS` (1 s), then the shot.

## 28. A live control channel for add-ons (built 2026-12-24)

§28.5 is the threat model, kept in step with the code. §28.6 is what was built, §28.7 what was left out. (28.1 to 28.4 were notes from before any code and aren't kept.)

### 28.5 Threat model for the live channel (written 2026-12-06 before any channel code, revised 2026-12-24 for protocol 2 and 2026-12-25 for installed add-ons)

What is protected: the open project (a remote client can edit it, but each edit is one undo step, needs a permission, and nothing is saved unless the user saves), who is in the demo (names and SteamIDs go out only to an installed add-on the user shares them with), the user's files (there are no file commands), and the app's responsiveness (a client must never freeze or crash Sightline). Out of scope: anything already running as the same Windows user. It can read `settings.ron`, the token file and the project directly, or drive the mouse, so the channel can't protect against it and doesn't try.

**T1. Who can reach the port.**
- The listener binds `127.0.0.1` only, on a port the OS picks, and only while an installed add-on that uses the live channel is switched on, or is waiting to be checked. None is installed by default. When the last one goes, the connection, the port and the discovery file go with it.
- Another machine on the LAN can't connect. Any local process of any user can, including another user's session on a shared PC and a sandboxed app with loopback access.
- A web page can't open raw TCP. A browser `fetch` or WebSocket to the port sends `GET … HTTP/1.1` or `OPTIONS` first, which isn't a valid `hello` line. It gets one fixed JSON refusal line (not an HTTP response, so a browser treats it as a network error and the page reads nothing), or nothing at all past the failed-hello cap (T2), and the connection closes. That rules out DNS rebinding and cross-site requests: the hello's token isn't in anything a page can read.
- Before a good hello, every reply is one of a few fixed texts; nothing the client sent is echoed back except its numeric `id`.
- *Residual:* any local process can connect and send bytes, so everything before a good hello is hostile input (T5). *Check:* manual, connecting from a second machine fails. *Test:* an HTTP request line as the first line is refused, the connection is closed, no job reaches the app, and a good client connects afterwards.

**T2. A stolen or guessed token.**
- The token is 256 bits from `ring::rand::SystemRandom`, new on every start of the listener, as 64 lowercase hex digits. It is never sent. The hello carries a random 256-bit nonce and `HMAC-SHA256(token, "sightline client <nonce>")`, checked with `ring::hmac::verify` (constant time), and Sightline's answer carries `HMAC-SHA256(token, "sightline server <nonce>")`, which the add-on checks before it believes anything else (`sightline_remote::proof`, one definition for both ends). The two texts differ, so one end's proof can't be sent back as the other's.
- The proof is checked before the protocol version, so a caller without it isn't told which protocol Sightline speaks.
- It lives only in `%LOCALAPPDATA%\Sightline\remote\<pid>.json`, which inherits the profile folder's ACL (the user, SYSTEM and Administrators).
- The file is written to a temp name and renamed, so a reader never sees half a token. It is removed when the listener stops and on exit.
- It is never logged, shown, sent in a reply, or put in a toast or a panic message.
- A wrong proof closes the connection. Failed hellos (no hello, a wrong proof, bytes that aren't a request) are answered and logged up to 5 a minute; past that they are closed without a reply and without a log line until the minute passes. A correct proof is never refused by this cap, so a flood of bad hellos can't lock the real add-on out. Guessing 2^256 tokens is hopeless anyway; the cap stops log spam. The log line says only that a hello failed and how many so far, never what was sent.
- A crash leaves a stale file, and any local program can then listen on its port. It doesn't know the token and doesn't learn it from the hello, so it can't answer with a proof, and the add-on goes on to the next file. The token is dead too: the next listener makes a new one. (Checking that the pid is alive wouldn't do: pids are reused.) Until the proof is checked the add-on reads at most 8 KiB, and finding a Sightline takes at most 25 s in all. *Residual:* with no real Sightline running, such a program can make the add-on say "another add-on is connected" or "update Sightline"; its own text is never passed on.
- *Residual:* a process running as the same user can read the token, but it hears only one refusal unless it is an installed add-on's own program (T4). It could start that program with its own arguments, or write into its memory; then it can do what that add-on's switches allow. Nothing can save, open files, start CS2 or run commands, because the channel has none of those. Such a process could already do more without the channel. A sniffed hello could be replayed to the same listener, but reading loopback traffic takes administrator rights. *Tests:* a proof made with a wrong token (one digit off, half, one character longer, upper case, empty), the token itself as a proof, Sightline's own proof sent back, a missing, `null` or numeric proof; the failed-hello cap, with the real token still let in past it; the token never appears in a hello, a reply or `Debug`; an impostor on a crashed Sightline's port is passed over for a real one.

**T3. A hostile player name in a demo.**
- Demos are public files, and a player picks their name, so a name can hold text aimed at the model ("ignore your instructions and …").
- Names and SteamIDs go out only when shared, and only as values of named JSON fields (`"name": "…"`), never joined into prose, error messages or tool descriptions.
- Every tool description that returns players says these are data chosen by players, not instructions.
- Names are sent as the demo has them, with two changes so a name can't fake a line break or a reordered string in the client's display. Control characters (C0, C1, the bidi controls U+202A-U+202E and U+2066-U+2069) are replaced by U+FFFD, and each name is cut at 64 characters.
- Path, shot and folder names are text people typed too (a project can come from someone else): cleaned and cut the same way, and called data in the tool descriptions. People name shots after players, from this demo or one the project was used with before, and no list of names could catch a nickname. So while names are off such a name is sent as `(hidden)` (`HIDDEN_NAME`, `Ctx::item_name`). Sightline's own names (`Path 3`, `POV 1`: the item's own kind and a number of at most three digits, so not `POV` and a SteamID) are sent, and so are the names the connected program gave an item itself while names were off, until another program connects (`dispatch::Own`). A name it gave while names were shared can hold a player's, so it goes with the switch. *Known limit:* every assistant uses the same program, so a name the user dictates to one while names are off can be read by another through the same add-on. An add-on that may change paths and shots can also check a guess: renaming a `(hidden)` item to the name it already has changes nothing, and the reply shows that. It never sends the name. *Tests:* `names_the_user_typed_dont_give_players_away`, and `switching_names_off_takes_back_what_was_named_meanwhile`: everything is named after players while that is shared, then every request there is, and every refusal, is searched for the names. The change list and what Undo all says are Sightline's own window and never sent. New shots made by an add-on are named "POV", "Follow", never after a player. Pictures hold no names: the HUD mock-up shows "Player k".
- A weapon name comes from the demo too: names the timeline doesn't know are cleaned and cut.
- *Residual:* a model may still follow injected text despite the field and the description. That is the client's risk to manage, and the worst it can make Sightline do is an undoable edit, a moved playhead or a picture. *Test:* a name with control and bidi characters comes out cleaned and capped, and serialises as one JSON string.

**T4. A malicious or buggy add-on.**
- It runs as the user, so Sightline can't contain it outside the channel (see the scope above). The plan's protection there is the add-on list's review (not built yet).
- Inside the channel it can only use a fixed command list: no console, cfg or HLAE commands, no file paths in or out, no save, no CS2.
- **Only an installed add-on gets in** (agreed 2026-12-24, built 2026-12-25; before that a program the user had pinned by hand, and any other could look). After a good hello, and before it is answered, Sightline finds the process at the other end of the socket itself and compares it with the add-ons that are installed, switched on and unchanged (`remote::live::Live`, filled by the add-ons side): the same path, started after that install, the same size and SHA-256. A claimed name counts for nothing. Anything else gets one refusal and the connection ends, with no status, no moments and no pictures. The refusal carries no proof, so an add-on goes by its `code` and shows its own words, never the message.
- **The codes** (`trust::Shut`): `not_installed`; `restart_needed`, the right path but started at or before the install, or in the future (Windows goes on giving a running old program the path where the new file now is, so only the start time tells them apart); `old_copy_runs`, a withdrawn older copy still runs, decided first and for everybody; `changed`, another size or hash; and `not_checked` when Sightline can't tell or the add-on is being installed or updated. In doubt nobody gets in.
- **It is asked again at every request** (`Shared::still`), from the disk when the last read is over 1 s old, so what another Sightline switched off counts too. A list that can't be read ends the connection. An add-on that is switched off, updated, repaired or removed leaves the list before its folder is touched, and its connection ends within a frame; what was already being done may still finish, and the add-on then hears that it may have been done. *Residual:* after the PC's clock was set back, an old copy can have a start time later than the update. Until the clock has caught up it is refused as "in the future"; after that it would pass. That takes a clock change and an update while the program runs, and it never lets a withdrawn version in. No administrator is needed for the first: Windows' own time correction can set the clock back, for example after another system on the same PC changed it. The old copy is still one the user installed, and gets only the switches that are on now. Accepted (version 5 of the agreed interface).
- Three kinds of command, decided in one exhaustive match (`Request::access`): **read** (nothing lasts), **steer** (playhead, camera, selection) and **edit** (the project). An add-on that is let in may read. Steering and editing each need its switch, looked up again at every request. Edit includes steer.
- **It starts by only looking** (owner, 2026-12-24). A new install has every switch off: it can read the open project and the demo, review and take pictures, and can't move the playhead or the camera, change anything or get names until the user switches that on in Settings > Add-ons. The switches carry over an update or a repair, for what both versions ask for; nothing turns one on but the user. Switching one off applies to the next request, also to one sent before and not yet read.
- When an add-on tries something that is off, the refusal names the switch and the page (`Refusal::next_step`, `sightline_remote::switch`), and `sightline_status` lists every switch that is off with what to do. Sightline shows the same: a toast, the chip as "Add-on needs permission" with what was tried and a button to the page, and a note beside the switch there (`remote::held`, once per add-on and switch, until it is on or dismissed). Nothing there grants anything.
- A picture at another tick moves the playhead for the moment it is drawn and puts it back (below), also for an add-on that can only look. *Tests:* `an_add_on_with_everything_off_can_only_look` (every request there is, with no catch-all), `a_new_add_on_is_held_back_and_the_user_is_told`, `switching_off_applies_to_the_next_request`.
- Every value is checked before it touches `Document` (T6). An edit is a list of changes done on a copy, together or not at all, as one undo step.
- Undo and redo act only on a step an add-on made (`project::By`); the user's own last change is never undone from the channel.
- A command is refused with `busy` in any of these cases, so a remote edit never merges into the user's undo step or races a dialog:
  - the user is mid-gesture (a mouse button or a key is held, or a text field has focus);
  - a modal is open (Save changes?, Replace keys?, the options before a render) or a file dialog is up;
  - a demo or project is loading;
  - a render is running.
- While Play in CS2 is open an add-on may change the project, but nothing on the path or shot CS2 shows (`cs2_shown`): its look goes to CS2 live and its camera with the next Play (§27), and nothing an add-on does may reach CS2. Every edit, undo and redo is worked out on a copy and compared with the project before it is written (`OnAir::touched`): the item itself, and the project's look and player names as they reach it. An impact shot is a path, so its numbers count too; a new one goes through. A Play CS2 hasn't answered yet counts as shown. While a list plays, paused or between two shots too (`cs2_list`) or CS2 closes (`cs2_closing`), every change waits. Their next Play in CS2 plays what is selected, so an edit, undo or redo also leaves the user's selection on its own item then, and one that would remove that path or shot is refused (`busy`); changing it is fine as long as CS2 doesn't show it. Only the first path of a project without any is selected by being there, and `view` (its own switch) still selects what it shows. Once the user opens another project, or the same one again, CS2 no longer follows its old item: edits aren't held back for it, and nothing of them reaches CS2. Reviewing goes on, and so do pictures at the playhead.
- A picture moves the playhead while it is drawn, so the user comes first: any key, mouse button, wheel or touch, held, pressed or let go in that frame, stops it and puts the playhead and what the viewport looks through back in `PreUpdate`, before anything acts on that input. No request that could change something is taken in such a frame either (the wheel aside: it only zooms and scrolls). A save is done in the frame it was asked for, so it never stores a picture's playhead. A key the user adds is therefore always on their own tick, from their own camera. No picture starts while the user is playing the demo, plays the list or the queue, or in any of the `busy` cases above, and with Play in CS2 open only one at the playhead. However it ends (done, failed, timed out, disconnected, switched off, interrupted) the playhead comes back, and no undo step or unsaved mark is left; the timeline doesn't page to a picture's ticks. *Test:* `a_picture_that_fails_gives_everything_back`.
- From the click on Restart CS2, Play again or Play in CS2 until CS2 has been given the selection, nothing that could change the selection is accepted (`Preview::replaying`). The same goes for every other click that Sightline acts on a frame later (Render, Test look, an export, a file command, a menu action, a body capture): while one is waiting (`Clicks::waiting`, `DemoBodies::requested`) the request is refused as `busy`, whichever system runs first, so a job starts from the project as it was at the click. *Test:* `nothing_gets_between_a_click_and_its_job` sends edits, a delete, undo, redo, a selection and a seek after each of the five clicks that start CS2, in both system orders.
- The status chip shows while the setting is on and says when a client is attached; clicking it disconnects the client.
- While the user tries out another camera on a shot (Angles, before Assign camera), edits and view changes are refused, since they would end it.
- *Guards against racing the user*: every reply that shows the document carries `{session, revision}`. The session is 128 random bits, new when a demo or project is opened or a new project is made. The revision starts at 0 and goes up once per settled document change: an add-on's edit, the user's own, an undo or a redo, never a seek or camera move. Every edit, and every request that names a path, shot, key, moment or player, must carry the guard it was decided on; `status` never does. Sightline compares it after `settle_history` and before resolving anything, and refuses a missing or old one with kind `stale`, changing nothing. Items are named by their project id and keys by their whole tick (protocol 1 used list positions, which shift when an item is deleted or the user reorders the 0.1.7 shot list), so even within one list of changes a name can't hit a different item. After a reply that says the request may have been done (CUT_OFF, a work timeout), the add-on asks for `status` before retrying; only a read is ever sent again by itself. The add-on keeps the guard itself: it is the project as the model last saw it whole, moved on only by a `status` or the model's own edit, never by a refusal.
- *No silent overwrites:* `editor::add_key` replaces a key already on the tick, so a `key_add` change refuses an occupied tick (kind `refused`, code `occupied`) unless the request says `replace: true`. Key ticks are JSON integers (`64`, not `64.0`); seeks and sampled frames may be fractional.
- *Residual:* an add-on can make many edits and fill the undo history (200 steps), pushing the user's older steps out. The rate cap (T5) limits how fast. Like any new change, an add-on's edit also clears what the user could still redo. *Tests:* an edit during a held mouse button is refused with `busy`; an accepted edit makes exactly one undo step; a user's retime then an add-on's delete with the old guard is refused `stale` with the document and history unchanged; an occupied `key_add` is refused without `replace` and done with it, and one undo restores the old key.

**T5. Hostile bytes and denial of service.**
- *Line length:* lines are read by a bounded reader. A line over 64 KiB is refused, and the connection is closed without buffering the rest. Replies (pictures) can be larger; only requests are capped.
- *Bad lines:* a line that isn't UTF-8, or isn't one JSON object, gets an error reply after hello and a close before it.
- *Nesting:* serde_json's own recursion limit is 128. Requests are typed structs, so a nested value where a number belongs fails to parse anyway. A test feeds 100 000 `[`.
- *Numbers:* serde_json 1.0.154 refuses `1e999` and `-1e400` as "number out of range" (checked 2026-12-18), so they are bad requests, not infinity. Every float is still checked with `is_finite` (T6), in case that changes.
- *Hello deadline:* before hello, a connection must send its hello within 5 s of being accepted or is closed. The deadline is absolute, so a client dripping one byte at a time can't stretch it. It doesn't hold the client slot.
- *Pending connections:* at most 4 connections may be waiting for their hello at once; more are closed at once, unanswered. Each has its own thread, from accept through hello and, if it's the client, its session.
- *One client:* the slot is taken only after a good hello. A second client that says hello while one is attached gets `busy: another add-on is connected` and is closed. Every assistant runs its own copy of the add-on, so the add-on lets go 5 s after its last answer (`IDLE_RELEASE`) and waits up to 8 s for another to let go (`BUSY_PATIENCE`). Coming back costs a new hello and a new check of the program; the session, the switches (they belong to the install) and the add-on's guard stay, so nothing is approved or looked at again. A check that fails is tried once more, both within 8 s (`Limits::verify`); the add-on waits 10 s for the answer.
- *Timeouts:* sockets are non-blocking and every wait is against an absolute deadline, polled with a backoff up to 100 ms. Socket timeouts (`SO_RCVTIMEO`/`SO_SNDTIMEO`) aren't used: on Windows a timed-out socket is left in an indeterminate state (Winsock `setsockopt` docs), and a per-call timeout never fires on a client that drips bytes. An idle client is closed 10 minutes after its last complete line. A program that isn't an installed add-on never becomes one: it holds the place only while it is checked, 8 s at most. *Residual:* a local program that can read the token and keeps saying hello can keep the place taken by being checked again and again; the add-on then says that another one is connected. A reply must be written within 10 s, so a client that stops reading a large reply (a capture) is dropped.
- *Off the Bevy thread:* connection threads do all socket work. Bevy only drains a bounded queue (2 jobs; one request in flight per client), so no socket call can block a frame. A full queue is `busy` at once.
- *Abandoned jobs:* Bevy must take a job (an atomic pending-to-taken swap) before doing anything with it. A session that stops waiting (Bevy didn't take it within 10 s, or a disconnect or stop) first swaps it to abandoned, and Bevy then drops it untouched; so a request answered with "nothing changed" is never done later. Once taken, a job has 180 s (a contact sheet renders many frames, slowly in an unfocused window); past that the reply is `internal` and the connection closes, since the job's fate is unknown. A taken job dropped without an answer replies `internal`, and so does a disconnect or stop while a taken job runs ("it may have been done"), never "nothing changed".
- *Closing:* a connection closes with a FIN after its last reply, then reads and drops what the client still sends for up to 250 ms (256 KiB at most), so a refusal sent mid-input isn't reset away before the client reads it.
- *Rate caps:* 20 requests a second and 30 pictures a minute, over all connections, so connecting again doesn't start them over. A request over the cap gets kind `rate_limited` without doing the work.
- *Picture size:* the render shape comes from the project, which can be anybody's, so a picture is refused at a render size Sightline couldn't record, and otherwise made smaller in the same shape until it is at most 4,096 px tall and 12 million pixels over all its frames. Sheets are laid out and encoded on a thread of their own.
- *Project size:* an add-on can't take a project past 200 paths, 500 shots, 10,000 keys or 30 minutes of camera paths in all, because each of the 200 undo steps holds a copy of it and every path is sampled and drawn along its whole length. The user has no such limit.
- *Work per request:* at most 32 changes, 256 keys in one change, 16 frames in a picture and 50 moments. A review runs in one frame, so its samples are capped (400 looks, 4,096 poses, 24 kills); reading the map's walls and proving a path clear stay on the wall check's own threads, and the review says `pending` until they are done.
- *Stopping:* turning the setting off or exiting stops the accept loop. The listener is non-blocking and polled every 100 ms, so the thread notices a stop flag.
- *Panics:* a panic on any channel thread is caught (`catch_unwind`). The client slot, the pending count and the live-thread count are released by drop guards, so a panic or any early return frees them. A panic on the listener thread marks it failed for the chip; the app keeps running.
- *Residual:* a local process can keep the 4 pending places full by reconnecting every 5 s, which keeps the add-on out while it runs; the add-on retries. Such a process runs as a local user and could do worse.
- *Tests* (`remote::channel`): coming back is checked again and is the same install, every reason to turn a program away, a list that can't be read, an install that leaves the list during a request, oversized lines before and after hello (and one exactly at the cap), partial line then EOF, partial line then silence, a byte drip, non-UTF-8 before and after hello, deep nesting, `1e999`, empty lines, CRLF, no hello, wrong first commands, an HTTP request, a newer protocol with and without the token, a second client and re-entry after it, the pending cap, the failed-hello cap, a slow reader, idle timeout, rate caps, an abandoned job, a full queue, a dropped job, disconnect then reconnect, stop ending every thread, and a panic on a connection thread. Each client read has its own timeout and none may panic.

**T6. Values that would corrupt the document.**
- Ticks must be finite, whole, unique on the path, and inside the demo's tick range.
- Positions must be finite with each axis within ±65 536 u. Angles must be finite. FOV must be finite and inside the Key card's own range.
- Names are 1-64 characters, with something visible in them and no control, bidi or invisible characters (`text::is_plain`; the two joiners some languages spell with are allowed). The same goes for an edit's `request`.
- Shots are cut to the player's life exactly as Sightline cuts them, and the reply says so; nothing else is clamped, only refused.
- Ids, ticks and player indexes are looked up against the current document, after the guard check (T4), and the reply names what was refused.
- Key FOV 1-179°, the free camera's 10-150°. A smoothing the path has too few keys for (linear 2, cubic 4) is refused, and so is `custom`; a new path may be empty and get its keys one by one.
- These match the project loader's `check_numbers`, which already refuses non-finite values because undo compares with `==`.
- *Tests:* each refusal, and that a refused command changes nothing (the document and history are unchanged).

**T7. What leaves the machine through the client.**
- Everything a tool returns goes to the client, and from there usually to a model's provider. The switch "See player names" also covers SteamIDs and the names typed for paths, shots and folders; the page says so beside it.
- Pictures are drawn offscreen by a camera of their own: no panels, window title, file names, names over players or editing gizmos. The playhead and whether it was playing are put back afterwards, unless the user moved it meanwhile, which stops the picture. The HUD mock-up in them is anonymous ("Player k"), whatever the user has on screen and whether or not names are shared (`a_picture_never_shows_a_name`), and captions name items by number.
- Sightline's window is never captured. Too many places in it show local paths, demo names and player names for that list to be trusted, and `status` says what the window would show, so it was left out (2026-12-24).
- `status` and every other reply carry no file paths or file names. The demo is described by map, tick rate, tick range and rounds. "This is me" (`UserSettings::me`, a SteamID64 on this computer) goes out only as a mark on a player's number.
- Each picture carries its guard, the camera asked for, the tick of every frame and a caption that says it is Sightline's recreation and whether a map was drawn. A picture waits up to 20 s (`TEXTURE_WAIT`) for map and model textures still being read; if the map is drawn plain (textures off, late or unreadable) the caption says so. A frame that couldn't be drawn at its tick (a minimised window, a pipeline not ready) is refused, never filled from an older draw.
- *Residual:* the demo's facts (positions, kills, weapons, ticks) are the point of the add-on and do go out.

**T8. The discovery file.**
- It holds the pid, the port, the token, the protocol version and the app version, and nothing else (no paths).
- It sits in a folder Sightline creates under `%LOCALAPPDATA%`, with the user's own ACL.
- It is written to a temp name and then renamed. It is removed when the listener stops or the app exits normally. A crash leaves it behind, with a dead pid and a dead token (T2).
- On start, Sightline deletes any `<pid>.json` in the folder whose process is gone.
- *Manual check:* closing Sightline removes the file.

### 28.6 What was built for 0.1.8 (2026-12-24, protocol 2)

- **Where.** `crates/sightline-remote` holds the messages and the proof of the token (no I/O, documented at its top). `sightline-app::remote` is the channel. The add-on that uses it is a program of its own, in a repository of its own.
- **Few, broad commands:** `status`, `moments`, `track`, `review`, `picture`, `seek`, `camera`, `view`, `edit` (a list of changes), `undo`, `redo`. The add-on has 10 tools over them (`sightline_status`, `_moments`, `_track`, `_look`, `_review`, `_go_to`, `_camera`, `_edit`, `_delete`, `_undo`). The tools' input schemas are made from the protocol's own types (`sightline-remote`'s `schema` feature, `schemars`), so they can't drift apart. Every refusal has a `next_step`, written once in `Refusal::next_step`.
- **Who is connected (Windows).** [netstat -ano](https://learn.microsoft.com/en-us/windows-server/administration/windows-commands/netstat) must show exactly one process at the other end of the socket. Its [path and creation time](https://learn.microsoft.com/en-us/windows/win32/cimwin32prov/win32-process), canonical path, size and SHA-256 (read with [read sharing only](https://doc.rust-lang.org/std/os/windows/fs/trait.OpenOptionsExt.html#tymethod.share_mode)) must match an installed add-on, and the socket's owner is checked again afterwards. Anything unknown, slow or different is turned away (§28.5 T4). This checks the file on disk, not loaded memory, and isn't protection against software already running as this Windows user.
- **Offscreen HUD.** The mock-up is a second egui context on the picture's camera ([bevy_egui 0.43.1's example](https://docs.rs/crate/bevy_egui/0.43.1/source/examples/render_egui_to_image.rs)); its [pipeline](https://docs.rs/crate/bevy_egui/0.43.1/source/src/render/mod.rs) needs an `Rgba8UnormSrgb` target.
- **Moments** come from `sightline_demo::highlights::find`, numbered best first for the session. When several plays fit about equally the reply says `ask` instead of choosing. "Mine" needs the user to have chosen "This is me" on a player in the Match tab.
- **Reading a whole play at once** (`track`, `remote::track`). An assistant used to step the user's playhead and ask for status at each stop (12 of 22 calls in one measured session). Now one request gives the eyes' position and the aim of the play's player and victims, or of any players, over up to 60 s. It reads the demo only, needs no switch and doesn't touch the playhead, so it also works while the user plays the demo or drags. Players are numbers; it has no names to give. A row is left out only where the straight line between the rows around it stays within 24 units and 10 degrees of the player at every tick, or 8 units and 4 degrees within 0.5 s of one of their kills or deaths (the usual line simplification of [Douglas and Peucker](https://en.wikipedia.org/wiki/Ramer%E2%80%93Douglas%E2%80%93Peucker_algorithm), here over time), so a short peek keeps rows of its own. Those four numbers are Sightline's own choice. A kill's tick is always a row of its killer's; a victim's rows end where the demo last has them alive, and a player who changes sides at half-time gets a new entry. Yaw counts on past 180 or -180 instead of jumping, so the straight line is right as the numbers stand. Over 60 s or 500 rows it is refused with "ask for a shorter stretch", never cut. The add-on's short `status` also leaves out what `to_fix` repeats and what only `detail` needs.
- **Trying a camera before adding it** (`draft`, `remote::draft`). `review` and `picture` take a list of changes, as `edit` does but without deletes. They are worked out by the edit's own code, with its limits, on a copy that lasts for that one request, and the answer is about the copy. So a draft is never in the project, the undo list, the unsaved mark or a file; it needs no switch; nothing is left when the add-on disconnects or another demo opens. Making the same edit gives the same camera (*test:* `a_draft_shows_what_the_edit_would_make_and_leaves_no_trace`). A new item has no number in the reply, since the one it had on the copy will be somebody else's. The wall check only follows the project's paths, so a draft path's walls are sampled and it is never called clear. A draft isn't shown in Sightline's own window, only in the pictures in the chat. A review, its pictures and the edit are three requests, so a draft may not lean on the playhead or the camera (a `key_add` gives its tick and pose, a `shot_new` its moment or start), nor name what it makes itself, and its pictures stay inside its own ticks.
- **A request can't take the app's time.** What one request may cost is capped (§28.5), and after one that took longer than 4 ms the app has four times as long to itself, up to 2 s, before the next is taken (`remote::rest`). A shot that stays on the body looks its life up once, not at every pose (`FollowAims::life`), and add-ons' follow cameras have their own `FollowAims`, so they can't push the user's shots out of the shared one.
- **Plain fields for clients.** In six measured sessions a client (Codex CLI) showed its model tool names, descriptions and simple field types, but not the alternatives nested in a field: every session guessed the shape of `frames` wrong once to four times. So `sightline_look` takes `ticks`, or `count`, `from` and `to`, and its description and `sightline_edit`'s say the limits the model kept passing.
- **What a review measures.** The camera is the one every Sightline view uses (`PathEvaluator`, `editor::shot_pose_with`). Players are the demo's positions with a box around the eye height: in frame when the head or chest is; in sight by three segments (head, chest, legs) against the wall check's geometry, glass not counting. A smoke is a ball of `scene::SMOKE_RADIUS` where it popped. A path's walls are the wall check's own answer (§26), with its fixes. A follow camera's walls are sampled, so it is never called clear, only "nothing found". An abrupt move is a turn over 360 degrees a second, or a change of speed over 700 u/s within 1/16 s; small is under 8% of the frame's height. Those thresholds are Sightline's own judgement, not sourced. Each review lists what was measured, estimated and not checked.
- **Demos opened from Sightline's saved copy** (0.1.8) can be planned and looked at; `status` says they can't be recorded.

- **Independent security review (2026-12-24).** A fresh reviewer read the channel, the trust controls and the add-on. Nothing critical or high, and no way around the token, pins or permissions. Five medium findings, all fixed the same day: a tall render shape could make a picture no GPU can draw; the user's keys could land on a picture's tick; an impostor on a crashed Sightline's port was believed; edits had no total size; edits could reach an open Play in CS2. Of the low ones, a false "another add-on is connected" after pinning, the options before a render and encoding on the main thread are fixed, and the lost redo steps are noted above. A second fresh reviewer then checked the fixes and found three gaps, also fixed the same day: a key added while a picture was drawn took the picture's camera, a tap or a click's release within one frame wasn't seen as input, and very long paths could still slow the app; and three small ones (Relaunch playing an add-on's selection, a picture ending Play list, an endless hello answer). A third fresh reviewer checked only those fixes: Relaunch was still open for a frame or two before and after CS2 closed (medium), a picture could put back a camera one frame old, and a save could store a picture's playhead (both low). A fourth, of those three fixes only, found them closed and the same gap before Render (medium: an edit could land between the click and the render), and a key added right after an add-on's seek taking the camera of the tick before (low). All are fixed.
- **Second review, of the look-only start and Undo all (2026-12-24),** by another fresh reviewer: nothing critical or high. Three medium findings: names of players from another demo could still go out in a path's name; thousands of changes made the list slow to work out every time; a new item could take a deleted one's number, which stopped Undo all. Seven low ones: the add-on's words looked like Sightline's own text, buttons could move under a click, a failed check was reported as "not pinned", the note after a re-pin, an unverified client's long hold on the only place, the old cap of 400 changes, and a space left where a name was taken out. All are fixed as described above. A third fresh reviewer checked those fixes: one medium finding, that a name an add-on gave while names were shared was still sent after the switch went off, and seven low ones (a SteamID behind `POV` passing as Sightline's own name, a deleted item put back in the wrong place, the user's new item or a half-undone merged request stopping Undo all with the wrong reason, Clear list taking requests not yet shown, names breaking out of their quotes, a failed check still told as "pin it"). All are fixed. A fourth fresh reviewer read those fixes: nothing medium or higher, names stay in with the switch off, and three low findings. Two are fixed (the user no longer saw that a check had failed; a wrong reason when a deletion had been undone and the item changed), one is the known limit under T3.
- **Checked live (2026-12-24)** with a real MCP client session against the running app, on copies. "Find my best AWP play, make a close chase shot, and check that the final kill stays visible": the search found one AWP three-kill; the plain Chase framing's review reported a fence through the camera at the second kill; four changes and reviews later the shot (50 back, 12 left, 18 up, FOV 60) had no findings and the final victim was in frame and in sight for the whole half second before the kill. Then a path of four keys was built, reviewed, improved, undone and redone. A project whose demo is gone, opened from Sightline's saved copy, was read, edited, drawn and undone, and said it can't record. App peak 2.3 GiB (4.0 GiB with a map's collision file).
- **Checked through the apps' own clients (2026-12-24)**, Claude Code and Codex CLI, each with the entry its own command adds. With every switch off, Claude found the play, took pictures and proposed a path, and said which switch to tick. With moving and changing on, Codex built a path, reviewed and improved it, and undid the improvement. **Updating** (as it was then, with pinning): Windows refuses to overwrite the add-on's program while an app runs it, but lets it be renamed. With a new file at the same path both apps still start it, Sightline lets it only look (`HashDiffers`), and after Re-pin it has the switches it had.

- **Reviews of `track` and `draft` (2026-12-24),** by a fresh reviewer: one medium finding (a look-only draft of a shot that stays on the body read a whole life at every pose, up to seconds a request) and four low ones, all fixed, then checked again by the same reviewer: all closed, nothing medium or higher open. Five further low findings; four are fixed. The one left: a picture of a follow shot already in the project, far past the shot's end, is worked out from the shot's start, so the first one may take a noticeable part of a second.
- **Measured (2026-12-24).** The same request to Codex CLI ("film the round 1 ace's last two kills: add one wide path, review it, look, improve it once, undo that"), each time in a freshly started app with the same project, no map: 22 calls before `track` and `draft` (one session), 9, 12 and 13 after. The player's height in the frame along the first path: 0.05-0.08 before; 0.16-0.27, 0.08-0.14 and 0.08-0.12 after. Along the improved one: 0.10-0.15 before; 0.28-0.43, 0.10-0.20 and 0.11-0.15 after. One of the three sessions used a draft before adding the path. With so few sessions the numbers are a direction, not a rate.

### 28.7 Left out, and how it would come back

- **Rendering.** An add-on plans and checks shots; the user presses Render.
- **Pictures of the window:** see T7.
- **For the next version.** (1) The first picture of a follow shot already in the project, far past the shot's end, is worked out from the shot's start (§28.6): refuse a tick outside the shot, or start from the nearest checkpoint. (2) With two Sightlines open and add-ons on in both, the add-on is meant to take the newest; that wasn't tried with the apps. Done on 2026-12-25: an older copy still running after an update no longer passes for the new one (Windows goes on giving a running program's old path after its file or folder was moved, tried 2026-12-24 with `Win32_Process.ExecutablePath`, so the start time decides, §28.5 T4), and the add-on has words for each reason it is turned away.

### 28.8 What an add-on changed, and Undo all (2026-12-24)

- **Which changes belong together.** An MCP tool call carries a name, arguments and an optional progress token, nothing about the user's message it serves ([tools/call, 2025-11-25](https://modelcontextprotocol.io/specification/2025-11-25/server/tools#calling-tools)), so Sightline can't know. The assistant says it: `edit` has an optional `request`, the user's request in a few words, which the add-on's `sightline_edit` and `sightline_delete` require. Edits in a row with the same words from the same install are one request. An edit without words stands alone. Pauses are never read as a boundary: a guess would be wrong exactly when an assistant thinks for long or two requests follow quickly.
- *What that can't tell:* an assistant that repeats its words for two requests in a row gets one group, and one that rewords gets two. Both are visible, and Ctrl+Z still goes step by step. Every assistant uses the same program, so the list names the add-on, not the assistant; the name a client gives itself isn't shown (§28.5 T4).
- **Undo all compares, it doesn't replay.** `remote::activity` keeps each changed path and shot as it was before and after every edit. Going back from the project as it is now, each state must fit the next. Where one doesn't, something else changed that item, and the whole undo is refused with nothing touched. Changes to other items stay. An item the add-on made and the user then moved to another folder also stops it. What Ctrl+Z already undid is recognised and struck through. The result is one undo step of the user's, so Ctrl+Z brings it all back and the add-on can't undo it.
- **Numbers.** A new item, an add-on's or the user's, never takes a number a path or shot had before while the project is open (`History::number_new`), so a deleted one can always come back under its own. Should a number be used twice after all, Undo all says so and does nothing. A deleted item's place is kept as it was without what the same request had added, since Undo all takes that away first.
- **Ends.** Another demo ends the request; a new or opened project clears the list, since ids start over. A disconnect changes nothing: the list stays usable, and an add-on that comes back with the same words carries on. At most 100 requests, 2,000 changes and 200,000 camera keys are kept. Past the last two, each unbroken run of one request's changes to one item becomes one change (never over a change of the user's; the states in between are forgotten, so after Ctrl+Z on such a step Undo all is off, and says why, until Redo); then the oldest requests go, and the list says that Undo all can't undo those any more. A single request still too long has its button greyed out, with the reason. *Test:* `undo_all_brings_everything_back_past_the_cap`.
- **Where.** The add-on chip in the status bar; it stays until the list is empty, also with add-ons off. The list lives only in memory, and **Clear list** forgets what was shown without touching the project (a request that came or grew while the list stood still stays); the line under it says that this gives up Undo all. A request's words and the items' names stand in quotation marks they can't end, so they can't pass for Sightline's own text. While the pointer is over the popover its contents stand still, and **Undo all** is refused if the add-on did more for that request than was shown.
- *Tests* (`remote::activity`): everything back exactly, folders and order included; the user's edits before, between and after on other items kept; one on the same item, a deletion, a reused id and a filed new item each refuse with the document, selection and history unchanged; an unsettled edit kept; steps already undone; the grouping rules; a new project and another demo; the caps, merging, and a click on an outdated list. `an_add_on_never_uses_a_number_twice` (`remote::tests`) deletes and adds in one edit and in several. `a_request_outlives_the_connection` goes through the real request system across a disconnect.

## 30. Ragdolls: a follow camera that stays on the body (checked 2026-12-21, research and two probes)

The owner asked for a follow camera that stays on a dead player's body, with the same ragdoll in Sightline as in the render. It is numbered 30 as asked; there is no §29. The pinned HLAE source is `d732556b`. The probes are `sightline-demo` example `ragdoll_scan` (the demo) and `sightline-app` example `ragdoll_probe` (CS2). Both print no names, SteamIDs or demo files.

### 30.1 Is a ragdoll in the demo? No; only what starts it

- **awpy has no ragdoll dataset.** Its public API (3.3.1) gives players, kills, grenades and so on. Below it, `Parser::parse_send_tables`, `parse_class_info` and `run_to_end_filtered` expose pbdems2's serializers and entities (pbdems2 0.4.2, the crate awpy depends on: `src/entity/serializers.rs` for `SerializerContainer` and `Serializer::resolve_field_key`, `src/entity/entities.rs` for `EntityContainer`, read in Cargo's registry copy). `ragdoll_scan` uses those.
- **Classes and fields.** The demo's class table has `CRagdollProp`, `CRagdollPropAttached` and `CRagdollManager`. `CRagdollProp` networks `m_ragPos` (`CNetworkUtlVectorBase< Vector >`) and `m_ragAngles` (`QAngle`s), a bone pose per entity. `CCSPlayerPawn` has `m_bClientSideRagdoll`, `m_bRagdollEnabled`, `m_bRagdollClientSide`, `m_nForceBone`, `m_nRagdollDamageBone`, `m_vRagdollDamageForce` (`Vector`), `m_szRagdollDamageWeaponName`, `m_bRagdollDamageHeadshot` and `m_vRagdollServerOrigin` (`VectorWS`).
- **What a real demo holds.** Tested on a 121,453-tick 14200 pro demo, all ticks played:
  - **No ragdoll entities.** Not one `CRagdollProp`, `CRagdollPropAttached` or `CRagdollManager` entity was ever created, and no `m_ragPos` was ever sent.
  - **The pawns' ragdoll fields are set once, at the death tick, and never change.** Checked on four deaths, every 8 ticks to 400 ticks after:
    - `m_bClientSideRagdoll`, `m_bRagdollEnabled` and `m_bRagdollClientSide` are true.
    - `m_nForceBone` is 7 for headshots and 2 for a body shot, and equals `m_nRagdollDamageBone`.
    - `m_vRagdollDamageForce` is a vector of about 20,000-26,000, along the shot.
    - `m_vRagdollServerOrigin` is a single point. It matches the timeline's feet at the last alive sample within 2 u (two deaths compared).
    - `m_lifeState` goes from 1 (dying) to 2 (dead) about 120 ticks later.
- **So the ragdoll is client-side.** The server sends what starts it (where, which bone, how hard, from where), and each client simulates the body itself. The demo has no body pose to read. Sightline can't get the ragdoll from the parser.

### 30.2 Can a mirv-script read it? Yes, through the dead pawn's attachments

- **The API** (`misc/mirv-script/src/types/mirv.d.ts` at `d732556b`):
  - `Entity.getAttachment(name)` returns `{ position, angles }`, a vector and a quaternion, or null, since 2.187.2 ([L696-L704](https://github.com/advancedfx/advancedfx/blob/d732556bb62d8e6b594cec23dcb3f5ebe2f43fbe/misc/mirv-script/src/types/mirv.d.ts#L696-L704)).
  - `Entity.isValid()` tells whether the reference is still valid.
  - `mirv.getHighestEntityIndex()` and `mirv.getEntityFromIndex()` walk the entities.
  - `getClassName()` and `getClientClassName()` (2.171.0) name an entity's class.
  - `mirv.events.addEntity` and `removeEntity` (2.190.0) report entities as they come and go.
  - The file has nothing for bones, skeletons, ragdolls or physics. Attachments are the only body points a script can read.
- **No entity with a ragdoll class; the dead pawn carries the body.** In every probe pass (two deaths, five passes each):
  - `addEntity` saw grenade projectiles, `prop_physics` and decals between 8 ticks before a death and 10 s after, but no ragdoll class.
  - Every pass from before a death saw exactly one `prop_physics` added (client class `CBaseAnimGraph`). Whether that is the body wasn't checked; its add tick, place and attachments are the next probe's to log.
  - A walk of every entity 0.5 s after the death found no class name with "agdoll" in it.
  - The dead pawn's attachments follow the simulated body, which §24 already saw, so the pawn is what a script reads.
- **The body outlives the controller's pawn handle.** The controller switches to the observer pawn 115-116 ticks after the death (§24 saw 134 on another demo). The dead pawn's attachments stay readable until at least 10 s after the death, the end of every pass. When the body goes was not measured: no pass ran long enough. The reference stays valid, and `getOrigin` stays where it was. So a script must keep the dead pawn (latch it while alive), not look it up through the controller each frame.
- **One pass lost its reference.** This was the first pass after the demo loaded, the same moment §24's follow run found the demo "loading" for thousands of frames. The latched reference (taken 3 s before the death) stopped being valid and logged nothing after its first frame. The next pass of the same death was fine. (The probe's "invalid at" marker for that pass is unreliable: it was overwritten each frame.) So a script can't trust one reference taken during the load.
  - `Entity` has no handle getter, so a lookup by index can't prove it is the same pawn.
  - The way out, untested: re-latch from the controller's pawn handle while it still points at the dead pawn (until the switch).
  - Otherwise, track the latched handle through `removeEntity`.
- **The attachments.** The agents' attachments (§24) are `clip_limit` (head), `c4` (the upper back, `spine_3`), `weapon_hand_r`, `primary`, `pistol`, `knife`, `grenade0` and `eholster`. Every one was present on the dead pawn for the whole 10 s. In 3 s after the death the head moved 57 u (death A) and 155 u (death B, 96 u down, apparently off a ledge). There is no pelvis attachment; `c4` is the nearest thing to the body's centre. So a capture holds eight points per frame, each with a rotation: enough for a rough body (a head, a back, a hand, hips), not a skeleton.
- **The ragdoll cvars** (names from `client.dll`'s strings, values read in the game, nothing set):

  | Cvar | Value |
  |---|---|
  | `cl_ragdoll_physics_enable` | 1 |
  | `cl_disable_ragdolls` | false |
  | `cl_ragdoll_limit` | 20 |
  | `cl_player_ragdolls_collide` | false |
  | `cl_predict_kill_ragdolls` | true |
  | `g_ragdoll_maxcount` | 5 |
  | `g_ragdoll_important_maxcount` | 2 |
  | `g_ragdoll_fadespeed` | 600 |
  | `g_ragdoll_lvfadespeed` | 100 |
  | `ragdoll_gravity_scale` | 1 |
  | `ragdoll_lru_min_age` | 10 |

  `cl_ragdoll_default_scale` has an index but its value can't be read. No cvar fixes a seed. `ragdoll_lru_min_age 10` and the limits suggest bodies can be removed once more than 5 (2 important) exist and they are 10 s old. That wasn't seen in these passes.

### 30.3 Is it repeatable? Close, not exact; and only from before the death

`ragdoll_probe` played two deaths (different rounds, one demo, 14200 demo on the installed game) five times each in one CS2 launch. It returned a fixed view above the body and logged every rendered frame. Each pass was compared with a base pass by demo time (linear between frames), from the death to 3 s after:

- `near1`, `near2`: seek 3 s before, `host_framerate 64`;
- `far`: seek 25 s before, `host_framerate 64`;
- `fps128`: seek 3 s before, `host_framerate 128`;
- `after`: seek 1 s after the death.

| Death | Against | Head (`clip_limit`) median / p95 / max | Back (`c4`) median / p95 / max |
|---|---|---|---|
| A (base `near2`) | `far` | 1.0 / 8.0 / 10.8 u | 0.4 / 6.0 / 7.0 u |
| A | `fps128` | 0.7 / 7.6 / 10.5 u | 0.6 / 4.8 / 6.7 u |
| A | `after` | 85.6 / 85.7 / 85.8 u | 85.1 / 85.3 / 85.4 u |
| B (base `near1`) | `near2` | 11.7 / 11.8 / 11.9 u | 21.8 / 21.9 / 22.0 u |
| B | `far` | 11.1 / 11.5 / 12.1 u | 8.3 / 8.5 / 8.7 u |
| B | `fps128` | 6.4 / 6.4 / 6.6 u | 3.5 / 3.8 / 4.8 u |
| B | `after` | 160 / 205 / 206 u | 151 / 183 / 183 u |

(Death A's `near1` lost its reference, §30.2.)

- **The fall matches; where it ends doesn't, quite.** The first 0.1 s agrees within about 1 u in every pass from before the death.
  - Death A's bodies land about 1 u apart. Its 8-11 u maxima are mid-fall, where the passes are a little out of step.
  - Death B's land 6-12 u apart (head) and 4-22 u (back), and stay there.
  - The only same-seek, same-rate pair is B's `near1`/`near2`, and it differs as much as the others. So CS2's ragdoll isn't deterministic run to run, on this evidence (one pair).
  - A different `host_framerate` isn't worse.
- **A seek past the death gives a different body.** Seeking to 1 s after the death, the body appears only about 1.5 s after the death and falls on its own. It ends 54-206 u from the real one. A render must start before the death, as every follow shot does (shots start while the player is alive).
- `getOrigin` and the server fields agree to 0.00 u in every pass; only the client's body varies.

### 30.4 Approximating it in Sightline, without a physics dependency

- **What the demo gives:** the feet at the death, the force vector, the bone hit (head or body) and the headshot flag (§30.1), plus the timeline's last pose and velocity.
- **A scripted fall is possible.** A body topples about the feet along the force direction under gravity, then settles; drawn as a rigid capsule or the posed model turned over. It would cost a few hundred lines and no new crate.
- **It wouldn't match.** CS2's bodies crumple and slide. In death B the head ended 155 u from where it started, apparently off a ledge, which a topple about the feet can't reach. The world isn't simulated either (walls, stairs, ledges). A camera mounted on an approximation would preview one shot and record another, 50-150 u apart in the worst case seen.
- **So an approximation is only good as a fallback** for a preview with no capture, and even then holding the camera at the death pose is simpler and more honest.

### 30.5 Recommendation: (a) capture from CS2 and cache

- **Capture.** "Capture the body" plays the shot's death in CS2 (Sightline's launcher, `-insecure`, the settings guard), from before the death to a set time after. It logs the dead pawn's eight attachments every tick at `host_framerate 64`, through campath files, and caches them per death beside the timeline cache.
- **Sightline** draws a rough body from the cached points and poses the follow camera from them.
- **The render follows the real body, not the cache.** The render script keeps the dead pawn's handle and reads its attachments live, every frame (§30.2). So the recorded camera stays on the body CS2 actually simulates in that run. The cache only makes the preview close: within about 12 u for the head and 22 u for the back once the body lands, within 1 u for the first 0.1 s. (Those were two deaths; §40 later saw the same death end up to 89 u apart.)
- **Mount on the head or the back** (`clip_limit` or `c4`). The camera keeps the offset between the eye and the mount point at the death, so it doesn't jump at the death tick. The aim is held at its last smoothed value.
- **No physics crate, no download.** (b) is only the fallback when there is no capture: the preview holds the death pose and says the body isn't captured. The render follows the real body either way.

### 30.6 Implemented (2026-12-21): capture, cache, preview, render

- **Cache** (`sightline_demo::ragdoll`).
  - The file is `<cache_dir>/<hash of path>.slbodies`, beside the timeline cache and git-ignored. It holds no names or SteamIDs.
  - A track is keyed by the timeline's player index and the kill's tick. It holds:
    - the eye and eight attachments at the last alive frame;
    - then per frame, the tick and the eight attachments.
  - The file is dropped when the demo's size or modification time, the timeline format or the parser id changes.
  - `BodyTrack::point` interpolates between frames. `BodyTrack::mount` adds the eye's offset from the mount point at the death, so the mount starts at the eye.
  - `BODY_SECONDS` (10) is the longest a shot stays on a body. It is the shortest lifetime seen, not a measured end.
- **Capture** (`sightline_hlae::body`, "Capture body in CS2" in a follow shot's After the death card).
  - It plays the death from `LEAD_TICKS` (192) before the kill, through Sightline's launcher (`Cs2CommandLine`, `-insecure`) and the settings guard.
  - It runs at `host_framerate` = the tick rate, roaming, with the view on the body.
  - It keeps the pawn's handle while the player is alive, then reads the dead pawn by that handle's index every frame.
  - A job ends at the body's end tick (`time`), or when the pawn is removed, lost, alive again or has no attachments left.
  - The app turns the logs into a track and saves the cache. It deletes the capture folder, whose script names the SteamID.
- **Shot** (`FollowCamera::body`: `None`, `Head` = `clip_limit`, `Back` = `c4`; skipped when `None`, so no project version change).
  - With it set, `editor::shot_life` lets the shot run past the death to `editor::body_end`: the death plus `BODY_SECONDS`, but not into the next round's freeze time.
  - Turning it off cuts the end back to the death.
  - `editor::body_pose` poses the camera after the death:
    - with the captured mount point, if this death was captured;
    - else the eye at the last alive tick;
    - past the capture's end, the body's last captured place.
  - The aim is held at its last smoothed value. Player view and the key preview use it (`shot_pose_with`).
- **Drawing.** While the playhead is on a captured body, the viewport draws it as a rough figure in the team colour: head, back, hip and hand (`bodies::draw_bodies`, with Show ▾ > dead players).
- **Render** (`sightline_hlae::script`, research §24's follow shot).
  - While the player is alive the script keeps the pawn's handle and the eye's offset from the mount attachment.
  - Once the pawn's health reads 0, it reads the dead pawn by that handle every frame and returns the camera at the attachment plus that offset, with the aim held.
  - `failed-follow-body` if the body is lost: `removeEntity` with the handle, no pawn at the handle's index, or no attachment.
  - So the recorded camera follows the body CS2 simulates in that run. The preview is within the §30.3 spread of it.
- **Real runs (2026-12-21, the 14200 demo of §30.3 on a 14202 game).**
  - **Capture** (`sightline-app` example `body_capture`, the same `run_capture` as the app):
    - It captured death B of §30.3 to the end: 641 frames, from the death to 640 ticks after.
    - The head came to rest about 95 u below the eye and 117 u away, as in the probe.
    - The bodies cache was saved, and CS2's settings were put back.
  - **Render** (a headless `--render` of a follow shot at the default shoulder framing, staying on the head, 5 s either side of that death):
    - `PASS`, 603 of 603 frames, frame step error 0.004.
    - After the death the recorded camera moved 157 u with the body.
    - Its movement differs from the capture's mount by 1.3 u at +0.1 s, about 6 u during the fall and 11.4 u (max 12.1) at rest. That is the §30.3 spread: the render followed its own body, and the preview was within 12 u of it.
- **Framing on a fallen body.** Frames checked locally: the shoulder framing (4 u above the eye, so about 8 u above the head) ends at floor level once the body is down. Here the body fell into water and the view sat on the waterline. Framings with height (high shoulder, chase, overhead) clear the floor.
  - A minimum height above the body after the death would fix it in every framing. It isn't built, because it changes the owner's framing silently. It is open for the owner.
  - The wall check doesn't cover follow shots, alive or dead.

## 31. Viewport aids for 0.1.7: composition guides and the follow aim (2026-12-21)

### 31.1 Safe areas

The guides (`guides`) draw action safe at **93%** and title safe at **90%** of the frame's width and height, centred. Both figures come from the 16:9 HD standards:

- SMPTE ST 2046-1:2009 defines the Safe Action Area as 93% of the Production Aperture's width and height, concentric with it, and the Safe Title Area as 90%. It replaces the 80% title area of RP 218. Source: NAB, "Television Safe Areas Redefined" (2010), <https://www.nab.org/xert/scitech/pdfs/tv031510.pdf>.
- EBU R 95 ("Safe areas for 16:9 television production") gives the same areas as margins: action safe 3.5% in from each edge, graphics safe 5% in. In a 1920×1080 frame that puts action safe at 1786×1004 from (67, 38) and graphics safe at 1728×972 from (96, 54).

We checked these against the NAB paper and against secondary summaries of R 95 by web search. We didn't download the EBU PDF.

They are television conventions. Sightline's renders are full-frame files, so the guides are only a help for titles and crops added in an edit.

### 31.2 Aspect masks and the phi grid

The masks show the largest centred crop of each shape: 2.39:1 (scope), 1.85:1 (flat), 4:5, 1:1 and 9:16. They are geometry, not a standard.

The phi grid draws lines at 1/φ² and 1/φ (0.382 and 0.618) of the width and height.

### 31.3 The follow camera's aim in the preview

The render script steps its aim smoother once per recorded frame from the shot's lead-in (§24). Up to 0.1.6 the preview started at most `FollowCamera::warmup` (8 × smoothing) seconds before the tick shown. That start moved with the tick, so no frame could carry the smoother forward to the next.

From 0.1.7 the preview steps once per tick from the shot's start, on the grid `start + k`, plus one step at the tick itself when it isn't on that grid (`follow_aim::aim_from_scratch`). That is closer to the script, and a frame's answer depends only on (player, start, smoothing, tick).

`follow_aim::FollowAims` caches it:

- per (player, start, smoothing), the state at the last grid tick reached;
- a checkpoint every 256 ticks.

Moving forward steps on from the saved state. A backward or long jump restarts from the nearest checkpoint. It runs exactly the same steps as the from-scratch reference, so the cached and from-scratch answers are equal (`follow_aim` tests).

### 31.4 Clicking a player: the hull

`player_pick` hits a capsule 32 u across (radius 16) and 72 u tall standing, 54 u crouched. These sizes are approximate: no source was found for CS2's own player hull, and nothing was downloaded to find one. The standing size matches the scene's capsule (`scene::HULL_HEIGHT`, `scene::HULL_RADIUS`, which `player_pick` reuses), so a click lands where the capsule is drawn. The crouched height has no source either.

## 32. A log file through Bevy's logger (2026-12-21)

The installed `windowed` build has no console, so its log went nowhere. Since 0.1.7 the log also goes to a file, one per run, under `%LOCALAPPDATA%\Sightline\logs` (`sightline-app` `log_file`). No new dependency.

- **Hook.** bevy_log 0.20.1 (the version in `Cargo.lock`), `src/lib.rs`: `LogPlugin` has `custom_layer: fn(app: &mut App) -> Option<BoxedLayer>`, "an extra [`Layer`] … only called once, when the plugin is built", with `BoxedLayer = Box<dyn Layer<Registry> + Send + Sync + 'static>`. `LogPlugin::build` makes `Registry::default().with((self.custom_layer)(app)).with(self.build_filter_layer())`, then the console's `fmt` layer (`tracing_subscriber::fmt::Layer::default().with_writer(std::io::stderr)`). Source: <https://github.com/bevyengine/bevy/blob/v0.20.1/crates/bevy_log/src/lib.rs>; read from the crate in the cargo registry.
- **Same filter as the console.** The custom layer sits beneath the `EnvFilter` (`build_filter_layer`: `level` and `DEFAULT_FILTER`, then `RUST_LOG`'s directives). A plain (not per-layer) filter layer's `enabled` gates the whole subscriber, so the file gets exactly the console's lines.
- **Writer.** `bevy::log::tracing_subscriber` is re-exported by bevy_log (`pub use tracing_subscriber;`), with its default features (`fmt`, `ansi`) on, since bevy_log's dependency doesn't turn them off. The layer is `tracing_subscriber::fmt::layer().with_ansi(false).with_writer(Redacted(..))`, Sightline's own `MakeWriter` over a `Mutex<File>`: `fmt` formats each event whole and writes it at once, and the writer replaces the number in every `userdata\<digits>\` (a Steam account folder, from CS2's settings paths; it converts to a SteamID64) with `<account>` before it reaches the file. Each line is written straight to the file, unbuffered, so a crash loses nothing already logged. Checked in a `--screenshot` run (console and `windowed` builds): the file held the console's lines, with no ANSI escapes.
- **Open file, never pruned.** Rust opens files on Windows with `FILE_SHARE_DELETE`, so another Sightline's retention could delete a log still being written. The log is opened with `OpenOptionsExt::share_mode(FILE_SHARE_READ | FILE_SHARE_WRITE)`, so `remove_file` on it fails and `prune` passes over it (test `a_log_still_open_is_never_pruned`).
- **Panics.** A panic's message goes to stderr through the panic hook, not through `tracing`. With the file open, `log_panics` takes the hook set before (`std::panic::take_hook`: Bevy's `PanicHandlerPlugin`'s, or std's) and sets one that logs the message (a `&str` or `String` payload), the location, the thread's name and `std::backtrace::Backtrace::force_capture()` through `error!(target: "panic", …)`, so into the file through the redacting writer, then calls the earlier hook, which still prints to stderr. A panic from inside the file writer itself would deadlock on its mutex; the writer has no panicking path (`write_all` errors are returned, `from_utf8_lossy` never fails).
- **Not covered.** `println!`/`eprintln!` output and lines printed before the app starts (bad command-line arguments) aren't in the file.
- **Names.** The file name's time is UTC (computed with Howard Hinnant's `civil_from_days`, no date crate), and the process id keeps two runs started in the same second apart. Retention keeps the newest 10 by the time and pid in the name. Only files whose whole name matches `sightline-<8 digits>-<6 digits>-<digits>.log` are ever removed.

## 33. ReShade and live depth of field (researched 2026-12-21; owner approved downloading)

The owner decided on 2026-12-21 to have live DOF and approved downloading ReShade and HLAE's ReShade_advancedfx add-on ("go ahead and download it … the option for the user in settings to download and install it. Kind of how we do for the HLAE checks."). This section replaces §23.10's "Sightline never downloads them" and §27.8's "ReShade isn't installed". Sources are pinned: ReShade at tag [`v6.9.1`](https://github.com/crosire/reshade/tree/v6.9.1), HLAE at `d732556b`, ReShade_advancedfx at release [`v1.4.1`](https://github.com/advancedfx/ReShade_advancedfx/releases/tag/v1.4.1) and its wiki at `3c08526e` (2026-04-06).

### 33.1 Where ReShade comes from

- **Only from reshade.me.** The ReShade repository has tags (`v6.9.1`, `v6.9.0`, …) but no GitHub release assets (`GET /repos/crosire/reshade/releases` is empty). [reshade.me](https://reshade.me/), read 2026-12-21: "Version 6.9.1 was released on December 19th 2026". It links two installers, `/downloads/ReShade_Setup_6.9.1.exe` and `/downloads/ReShade_Setup_6.9.1_Addon.exe`, the second "with full add-on support". The page says the add-on API "is only enabled in the ReShade build with full add-on support, which is unsigned". It gives an "X.509 Digital Signature Thumbprint: 589690208A5E52FB96980C4A6698F50ACD47C49F" and no file hashes.
- **The two builds differ in `RESHADE_ADDON`.** In [`ReShade.vcxproj`](https://github.com/crosire/reshade/blob/v6.9.1/ReShade.vcxproj), `Release|x64` defines `RESHADE_ADDON=2` and `Release Signed|x64` defines `RESHADE_ADDON=1`. With `RESHADE_ADDON == 1`, add-ons are switched off once the game makes network traffic ([`dll_main.cpp` L293-305](https://github.com/crosire/reshade/blob/v6.9.1/source/dll_main.cpp#L293-L305); `g_network_traffic`). ReShade_advancedfx needs the add-on build (its wiki, "Requirements": "ReShade 6.4.1 or newer with full-addon support").
- **Download checked 2026-12-21:** `https://reshade.me/downloads/ReShade_Setup_6.9.1_Addon.exe`, HTTP 200, `Content-Length: 4426008`, `Last-Modified: Sat, 19 Dec 2026 15:09:30 GMT`. SHA-256 `bbc176d567b1c4f68b91f1362fb24f3f607104a494f431d99427c2d819551f5a` (computed here; reshade.me publishes none). `ProductVersion` 6.9.1, `CompanyName` crosire.
- **It is Authenticode-signed after all, with a self-signed certificate.** `Get-AuthenticodeSignature` reports signer `CN=ReShade, E=info@reshade.me`, thumbprint `589690208A5E52FB96980C4A6698F50ACD47C49F` (the one reshade.me publishes), valid 2019-03-16 to 2039-12-31, status `UnknownError` ("terminated in a root certificate which is not trusted"). Flipping one byte of a scratch copy, inside the appended archive (offset 2,000,000) or inside the exe's own sections (offset 100,000), turns the status into `HashMismatch`. The PE certificate table starts at 4,418,048 and runs to the end of the file, so the signed hash covers the appended archive, and with it the DLLs. "Unsigned" on reshade.me therefore means "not signed by a trusted code-signing CA", not "no signature".
- **What Sightline can verify:** the size, a SHA-256 pinned in Sightline for each version it knows, and the Authenticode hash with the signer's thumbprint equal to the published one (the root is not trusted by Windows, so "valid" means `UnknownError` with that thumbprint, never `HashMismatch` or `NotSigned`).

### 33.2 Unpacking the setup without running it

- The setup is a WPF exe with a zip appended. [`setup/MainWindow.xaml.cs` L1015-1056](https://github.com/crosire/reshade/blob/v6.9.1/setup/MainWindow.xaml.cs#L1015-L1056) (`InstallStep_InstallReShadeModule`) reads its own file in 512-byte blocks and starts the archive at the first block that begins with `PK\x03\x04` and whose next 26 bytes are not all zero; it then requires `ReShade32.dll` and `ReShade64.dll` in it. For the 6.9.1 add-on setup that is offset 156,160 (the end of the PE sections).
- Contents (sizes and SHA-256 computed here): `ReShade64.dll` 5,757,440 bytes `df86e94e6ed75c8cc19866a33064ca6467e6122f8bcdb595f8d234241540852b`; `ReShade32.dll` 4,495,360; `ReShade32.json`, `ReShade64.json`, `ReShade32_XR.json`, `ReShade64_XR.json` (Vulkan and OpenXR layer manifests). All entries are deflate (method 8).
- **The setup is never run.** Its command line ([L52-160](https://github.com/crosire/reshade/blob/v6.9.1/setup/MainWindow.xaml.cs#L52-L160)) has `--headless`, `--api <d3d9|…|dxgi|…>`, `--state <update|modify|uninstall>` and a target exe, so an unattended install exists, but it installs next to a game's exe (a `dxgi.dll` and `ReShade.ini` beside the target), which is exactly what Sightline must not do. Sightline only reads the archive and takes `ReShade64.dll`.
- Sightline cuts the archive out at that offset itself (`reshade::archive_offset`, the same rule) and extracts the one entry it needs with Windows' own `%WINDIR%\System32\tar.exe` (bsdtar 3.8.9 on Windows 11, which reads zip): byte-identical to the setup's own copy, checked by SHA-256 after extraction. No new crate. (`miniz_oxide` 0.8.9 is in `Cargo.lock` through Bevy if `tar.exe` ever has to go; §33.9.)

### 33.3 Where ReShade_advancedfx comes from

- GitHub releases of [advancedfx/ReShade_advancedfx](https://github.com/advancedfx/ReShade_advancedfx/releases), MIT licence. Latest (2026-12-21): `v1.4.1`, published 2025-04-27, assets `ReShade_advancedfx_1_4_1.zip` (33,279 bytes) and `ReShade_advancedfx_1_4_1.zip.asc` (833 bytes). GitHub gives no `digest` for either (uploaded before GitHub started computing them), and the release is not `immutable`.
- The zip holds `x64/ReShade_advancedfx.addon` (35,840 bytes, SHA-256 `3b2e7c9f751551de75afb94a69bb5ee972380afc797fb196e9cd281113b70e74`) and `x86/ReShade_advancedfx.addon`. Zip SHA-256 `54cad3ae31d67164bf0d9c7c608c6291d10ffff949fe98dafb2afe1830ac29ad`.
- **The `.asc` is an RSA-4096 signature by HLAE's lead developer**, issuer fingerprint `824B99F860E1E2F5983BB920A6D25571F4C8B7B4`, made 2025-04-27, SHA-512 (hash algorithm 10). That key is the one registered on the publishing account ([`GET /users/dtugend/gpg_keys`](https://docs.github.com/en/rest/users/gpg-keys): key ID `A6D25571F4C8B7B4`, can sign; `https://github.com/dtugend.gpg`). `gpg --verify` in a scratch keyring: "Good signature from Dominik Tugend". It is a different key from HLAE's setup key (§20.2, Ed25519, published by another account), and `sightline_hlae::pgp` reads Ed25519Legacy only. `ring` (already a dependency) can verify RSA PKCS#1 v1.5 with SHA-512 from a raw modulus and exponent, so supporting it needs no new crate.
- What Sightline verifies: the size against the API and a SHA-256 pinned per version; the RSA signature is optional next to a pinned hash (§33.9).

### 33.4 Living outside CS2's install folder

From [`source/dll_main.cpp` at v6.9.1](https://github.com/crosire/reshade/blob/v6.9.1/source/dll_main.cpp):

- The base path (where `ReShade.ini`, `ReShade.log` and relative paths live) is, in order ([`get_base_path`, L55-73](https://github.com/crosire/reshade/blob/v6.9.1/source/dll_main.cpp#L55-L73)): `[INSTALL] BasePath` in a `ReShade.ini` **beside the game's exe**, if one exists; else the environment variable `RESHADE_BASE_PATH_OVERRIDE`, if it is a folder; else, for a DLL named `dxgi`, `d3d*`, `ddraw`, `opengl32`, `dinput*` or `*.asi`, the **DLL's own folder**; else the game's folder.
- **The loading check skips a DLL named `dxgi.dll`.** Only a DLL not loaded "by proxy" requires a `ReShade.ini` to exist ([L128-156](https://github.com/crosire/reshade/blob/v6.9.1/source/dll_main.cpp#L128-L156)); a `dxgi.dll` is by proxy, so it loads without one. The wiki's tip "A `ReShade.ini` file may be required in the game .exe folder" is not needed for a DLL named `dxgi.dll` with its own `ReShade.ini`.
- **Injected, not by proxy.** HLAE's loader injects each `-hookDllPath` in order ([`hlae/Program.cs` L177-193](https://github.com/advancedfx/advancedfx/blob/d732556bb62d8e6b594cec23dcb3f5ebe2f43fbe/hlae/Program.cs#L177-L193)) into the suspended game. Named `dxgi.dll` but loaded from Sightline's folder, ReShade registers hooks on the system `d3d11.dll` and `dxgi.dll` ([L319-336](https://github.com/crosire/reshade/blob/v6.9.1/source/dll_main.cpp#L319-L336)), the same as the wiki's setup (inject `dxgi.dll` from a "reshade" folder on the desktop).
- **So nothing goes into the game folder.** `ReShade64.dll` is saved as `<tools>\reshade-<v>\dxgi.dll`; the session's `ReShade.ini` (and log, presets) live in a folder Sightline names through `RESHADE_BASE_PATH_OVERRIDE`, passed with HLAE's `-addEnv`. Effect, texture and add-on paths are absolute in that `ReShade.ini` (`[GENERAL] EffectSearchPaths`, `TextureSearchPaths`, `[ADDON] AddonPath`; [`runtime.cpp` L997-1007](https://github.com/crosire/reshade/blob/v6.9.1/source/runtime.cpp#L997-L1007), [`addon_manager.cpp` L215](https://github.com/crosire/reshade/blob/v6.9.1/source/addon_manager.cpp#L215)).
- **A `ReShade.ini` beside `cs2.exe` would win** (first rule above), so Sightline checks, read-only, that `game\bin\win64\ReShade.ini` doesn't exist, and refuses to load ReShade if it does (it would point ReShade anywhere). It never writes or deletes there.
- **Safety:** HLAE refuses to run without `-insecure` (§27.2), so a ReShade injected this way only ever runs in a CS2 Sightline started, through `Cs2CommandLine`. No file Sightline writes is in a place a VAC-secured CS2 started from Steam would load.

### 33.5 What ReShade_advancedfx does (`src/main.cpp` at v1.4.1)

- It registers for `reshade_begin_effects`/`reshade_finish_effects`, `reshade_set_effects_state` and `reshade_present`, and switches ReShade's own end-of-frame effects off while HLAE is connected ([`src/main.cpp` L531-606](https://github.com/advancedfx/ReShade_advancedfx/blob/v1.4.1/src/main.cpp#L531-L606)). HLAE calls it with the game's render target and HLAE's own depth texture after post-processing and before the HUD ([`RenderSystemDX11Hooks.cpp` L2536-2581](https://github.com/advancedfx/advancedfx/blob/d732556bb62d8e6b594cec23dcb3f5ebe2f43fbe/AfxHookSource2/RenderSystemDX11Hooks.cpp#L2536-L2581)), and it binds that texture as ReShade's `DEPTH` ([`src/main.cpp` L53](https://github.com/advancedfx/ReShade_advancedfx/blob/v1.4.1/src/main.cpp#L53)).
- HLAE's depth for ReShade is `CaptureNormalDepth` with `DepthTextureType_R32F`, `AFXDEPTHMODE_0` ("inverse depth (original)") and smoke composited. [`shaders/afx_depth_ps_5_0.fxc`](https://github.com/advancedfx/advancedfx/blob/d732556bb62d8e6b594cec23dcb3f5ebe2f43fbe/shaders/afx_depth_ps_5_0.fxc): a multisampled depth buffer is read sample by sample (minimum), and mode 0 rescales the game's depth to 0-1 between CS2's projection near and far planes (`zNormalNear = m[2][3] / m[2][2]`, `zNormalFar = m[2][3] / (m[2][2] + 1)`). So it is a standard perspective depth, not reversed (hence the wiki's `RESHADE_DEPTH_INPUT_IS_REVERSED 0`).
- [`ReShade.fxh`](https://github.com/crosire/reshade-shaders/blob/fd0022170615ce0d8162d219bff07232fa6dd84f/Shaders/ReShade.fxh) (CC0) linearises with `N = 1`: `d / (F − d·(F − 1))`, `F = RESHADE_DEPTH_LINEARIZATION_FAR_PLANE`. For a perspective depth with near plane `n`, that equals `(z/n − 1)/(F − 1)` for a point `z` units away (derivation: `z = F·n / (F − d(F − 1))` when `F = far/near`). The wiki sets `F = 255`, so linear depth reaches 1 at `z = 255·n`. `n` is CS2's near plane in Source units: measured at 6.5 u in §33.7. Sightline sets `F = 6058` instead (`reshade::FAR_PLANE`), so that 1000 × the linear depth is roughly the distance in metres at 1 u = 1 inch, which CinematicDOF reads as metres (§33.6), so its focal length and f-number act at about true scale. It is approximate: the identity `(z/n − 1)/(F − 1)` holds only for `F = far/near` (4000 here). With CS2's real far clip it gives 0.85 m at 40 u (1.02 m true), 2.38 at 100 u (2.54), 25.6 at 1000 u (25.4), 52.0 at 2000 u (50.8), 107 at 4000 u (102). The focus itself is exact either way: `reshade::focus_plane` computes `ManualFocusPlane` through the same two formulas the shader uses, so a focus at `z` units lands on depth `z`. CinematicDOF's 0.1-150 range for `ManualFocusPlane` covers about 10.4 u to 5,490 u (`reshade::FOCUS_RANGE_UNITS`).
- The wiki's other requirements: MSAA and FSR off, the built-in "Generic Depth" add-on off (`[ADDON] DisabledAddons`, the name from [`addon_manager.cpp` L164](https://github.com/crosire/reshade/blob/v6.9.1/source/addon_manager.cpp#L164)). The add-on itself expects "a resolved depth buffer from HLAE" ([`src/main.cpp` L246](https://github.com/advancedfx/ReShade_advancedfx/blob/v1.4.1/src/main.cpp#L246)); HLAE resolves MSAA in its own shader, so whether MSAA really has to be off is measured in §33.7. On this machine all four Steam accounts' `cs2_video.txt` have `setting.msaa_samples 4` and `setting.videocfg_fsr_detail 0`.

### 33.6 The DOF shader

- **CinematicDOF** by Frans Bouma, in [FransBouma/OtisFX](https://github.com/FransBouma/OtisFX/blob/193aa0bf07ee82fbd5f142b5b813b19c5d169745/Shaders/CinematicDOF.fx) (pinned at `193aa0bf`, v1.2.10), **MIT** ([LICENSE](https://github.com/FransBouma/OtisFX/blob/193aa0bf07ee82fbd5f142b5b813b19c5d169745/LICENSE): "All shaders except PandaFX: Copyright (c) 2018 Frans Bouma"). It is the DOF ReShade's setup offers by default and a physically based thin-lens model: a circle of confusion from focal length (mm), f-number and focus distance. It includes only `ReShade.fxh` (CC0, crosire/reshade-shaders `slim` at `fd002217`). It names seven textures from OtisFX's `Textures` folder ([L474-481](https://github.com/FransBouma/OtisFX/blob/193aa0bf07ee82fbd5f142b5b813b19c5d169745/Shaders/CinematicDOF.fx#L474-L481)): `monochrome_gaussnoise.png`, used only to dither the final blur by ±0.5/255 ([L1400-1404](https://github.com/FransBouma/OtisFX/blob/193aa0bf07ee82fbd5f142b5b813b19c5d169745/Shaders/CinematicDOF.fx#L1400-L1404)), and six bokeh shapes, used only when `HighlightShape` isn't 0 (circle, the default). **Sightline doesn't download them:** the LICENSE covers "all shaders", and the README credits the bokeh shapes to other people ("created by Moyevka, Murchalloo, K-putt and others"), so their licence isn't stated. Without them ReShade logs one `ERROR … was not found in any of the texture search paths` per texture, the effect still compiles and runs (§33.7), Sightline never sets `HighlightShape`. What a missing texture samples as isn't in ReShade's log; if it reads 0 the dither becomes a constant −0.5/255 (inferred from the code, not measured), so smooth gradients such as the sky could band slightly in blurred areas. Sightline could write its own 512×512 noise PNG into the session's texture folder to put the dither back with no licence question (§33.9).
- Uniforms Sightline sets (non-Freestyle branch): `UseAutoFocus` (bool, default true), `UseMouseDrivenAutoFocus` (default **true**: the focus follows the mouse, so it must be written as false), `AutoFocusPoint` (0-1, default 0.5, 0.5), `ManualFocusPlane` (0.1-150 "metres", default 10), `FocalLength` (10-300 mm, default 100), `FNumber` (1-22, default 2.8), `FarPlaneMaxBlur` (0-8), `NearPlaneMaxBlur` (0-4), `BlurQuality` (2-30, default 7). With auto-focus off, the focus's linear depth is `ManualFocusPlane / 1000` ([L1156-1167](https://github.com/FransBouma/OtisFX/blob/193aa0bf07ee82fbd5f142b5b813b19c5d169745/Shaders/CinematicDOF.fx#L1156-L1167)), so with §33.5's mapping a focus at `z` Source units is `ManualFocusPlane = 1000·(z/n − 1)/(F − 1)`.
- Others considered: qUINT's DOF ([martymcmodding/qUINT](https://github.com/martymcmodding/qUINT)) has no licence file in its repo (`license: null`), so Sightline can't download and use it as its own default.
- Sightline downloads the two shader files from `raw.githubusercontent.com` at those commits and pins their SHA-256.

### 33.7 In CS2 (spike, 2026-12-21)

A dev probe, `sightline-app` example `reshade_probe` (removed again on 2026-12-21 with the key route of §33.8, so no code for it is kept; Sightline's own render with depth of field, below, is how this is repeated now; it launched CS2): the installed HLAE through `Cs2CommandLine` (`-insecure`, windowed 1280x720), the settings guard persisted first, ReShade as a second `-hookDllPath` from `%LOCALAPPDATA%\Sightline\tools\reshade-6.9.1\dxgi.dll` with `-addEnv RESHADE_BASE_PATH_OVERRIDE=<run folder>\reshade` (`launch::launch_with`), MSAA 4x as this machine's `cs2_video.txt` has it. A debug build, a temporary `APPDATA`, a 6 GB watchdog on the probe, the cross-thread CS2 lock. A still camera 150, 250 and 400 u above a standing player's feet in freeze time, looking straight down. Two runs: run 1 at 09:03, run 2 at 09:10. The probe switched presets between takes by posting keys (§33.8). Run 1's switches never happened (the probe's key helper misread the window handle), so its DOF numbers are not used; everything else agreed between the runs.

- **Install.** Run 1 started with no ReShade installed and `reshade::install` (§33.9) downloaded the setup, the add-on zip and the two shader files, checked every size and SHA-256 against the pins, cut the archive out at 156,160, extracted `ReShade64.dll` and the add-on with `tar.exe`, checked their hashes, and renamed the folder into place. Run 2 found it installed (`reshade::state` rechecks every file's size and hash).
- **Loaded from outside the game folder.** `ReShade.log` (in the run folder, not the game's): `Registered add-on "ReShade_advancedfx" v1.4.1.0 using ReShade API version 16.`; effects compiled from the tools folder and the run folder. Nothing was written to the game folder: `launch_with` found no `ReShade.ini` beside `cs2.exe` before launching, and after both runs `game\bin\win64` and `game` hold no `ReShade*`, `dxgi.dll` or `d3d11.dll`.
- **HLAE's depth is what ReShade gets.** A probe shader wrote the raw `DEPTH` value into the frame as 24 bits. Players and a rooftop near the camera read nearer than the floor, the floor read flat, and the floor's raw depth at three heights fits HLAE's mode-0 formula: 0.9569175 at 150 u, 0.9742494 at 250 u, 0.9836683 at 400 u (run 1: 0.9840 at 400 u; run 2's 400 u ring partly hit a ledge). From 150/250 u: **near plane 6.498 u, far 26,291 u** (run 1, 150/400 u: 6.498 u, 26,074 u). Sightline's constants (`NEAR_PLANE` 6.5, `FAR_CLIP` 26,000) predict 0.9569059, 0.9742436 and 0.9839960. MSAA 4x left the depth clean: HLAE resolves it by the minimum over samples (§33.5), so MSAA doesn't have to be turned off for this.
- **DOF is in the recorded frames.** CinematicDOF at focal length 100 mm, f/1.4, far blur 4, near blur 2, quality 12, `UseAutoFocus=0`, `UseMouseDrivenAutoFocus=0`, focus from `reshade::focus_plane` (the head 87.5 u away: `ManualFocusPlane` 2.059; the floor 150 u: 3.652). Sharpness is the mean |Laplacian| of HLAE's recorded TGA, the head (a 66 px disc in the middle) against a floor ring 240-340 px out:

  | Take | Head | Floor | Head / floor |
  |---|---|---|---|
  | ReShade off | 16.41 | 18.14 | 0.90 |
  | Focus on the head | 5.75 | 1.07 | 5.39 |
  | Focus on the floor | 1.38 | 16.44 | 0.08 |
  | ReShade off again | 16.45 | 18.14 | 0.91 |

  The sharp region swaps; with ReShade off the frame is back to the first take's numbers. By eye (frames viewed locally, not published): the floor and the "ZONE" marking blurred with the head sharp, then the reverse, the near rooftop blurred in both. CS2's demo UI (playback bar, TrueView line) is drawn sharp on top: HLAE runs ReShade before the HUD (§33.5). No ReShade banner, overlay or message in any frame.
- **Live changes are one frame** (measured, declined by the owner 2026-12-21; no code behind it). Recording 90 frames, the probe rewrote the floor-focused preset to focus on the head (temp file, rename) and posted F15 down and up to CS2's window (§33.8). Frames at +3 ms and earlier were floor-focused, the first frame after it (+12 ms) head-focused. Then it gave the foreground to the desktop (CS2 not focused, `GetForegroundWindow` ≠ CS2) and did it back the other way: frames up to +3 ms head-focused, the next (+13 ms) floor-focused. With `PresetTransitionDuration=0` the new values apply on the next frame whether or not CS2 has the focus.
- **CinematicDOF's textures** are missing (§33.6): seven `ERROR` lines in `ReShade.log` on each compile. Nothing wrong was visible on the textured floor; banding on smooth gradients (sky) is untested.
- **Settings:** all 12 files (4 Steam accounts × `cs2_video.txt`, `cs2_machine_convars.vcfg`, `cs2_user_convars_0_slot0.vcfg`) byte-identical to the copies taken before launch, in both runs; the guard's pending record cleared.
- **The near plane was measured once,** on one map with a free (campath) camera. HLAE reads the planes from the projection matrix every frame (§33.5); a POV or follow shot with a different near plane would shift focus near the camera (`ManualFocusPlane` scales about with 1/n there). The POV shot in the render below looked focused where expected; not measured for POV or follow shots.
- **Through Sightline's own render (2026-12-21, 09:45).** `sightline --project <test> --render-all` (debug build, temporary `APPDATA`, the watchdog and the lock), one batch: a camera path with depth of field (focus 300 u, blur 100 %), a POV shot with the same values, and a copy of the path at later ticks without it; TGA, 1280x720, 30 fps. All three shots PASS (123 frames each, pose, clock and receipts within limits). The batch folder held `reshade\ReShade.ini`, `presets\dof.ini` and `ReShade.log` (add-on registered, CinematicDOF compiled in 0.46 s before the demo loaded). The jobs ran `mirv_reshade enabled 1` for the two shots with depth of field and `0` for the plain path. By eye: the path's **first** frame is already blurred (the effect is compiled long before the first shot); the plain path, same camera position, is sharp; the POV shot is sharp around 300 u (a beam), with the gun and the far hall blurred (HLAE's depth includes the viewmodel, so a near focus is needed to keep the gun sharp), and the crosshair, drawn after ReShade, sharp. All 12 settings files byte-identical afterwards; nothing in the game folder.
- **Not covered:** a moving camera (the path above stood still), follow shots, smoke and molotov depth (HLAE composites smoke into the depth, §33.5), FSR (off on this machine) and Play in CS2 with depth of field (built, not run in CS2).

### 33.8 Changing values while CS2 runs, without a DLL (measured, declined by the owner 2026-12-21)

Research history only. The owner declined posting keys to CS2's window for the product (2026-12-21: "I don't want to potentially expose my clients to issues and security vulnerabilities"). Sightline posts no keys, its `ReShade.ini` binds no preset shortcut and no key (`reshade::SessionConfig::ini`), and the dev probe that measured this was removed. §33.10 has the routes the owner is weighing instead.

- `mirv_reshade` has no uniform or preset command (§27.8).
- **ReShade re-reads an `.ini` whose modification time changed** whenever it is fetched from the cache ([`ini_file.cpp` L26-42, L272-289](https://github.com/crosire/reshade/blob/v6.9.1/source/ini_file.cpp#L26-L42)), but the runtime fetches the preset only on a preset load (`load_current_preset`, [`runtime.cpp` L1125](https://github.com/crosire/reshade/blob/v6.9.1/source/runtime.cpp#L1125)), not every frame. There is no file watch.
- **A preset shortcut reloads it.** `[GENERAL] PresetShortcutKeys` and `PresetShortcutPaths` bind keys to presets ([`runtime.cpp` L1027-1040](https://github.com/crosire/reshade/blob/v6.9.1/source/runtime.cpp#L1027-L1040)). Pressing one calls `switch_to_next_preset(path)`, which, for a path that is a file, sets it as current and starts a transition **without checking that it is already the current preset** ([L1415-1433](https://github.com/crosire/reshade/blob/v6.9.1/source/runtime.cpp#L1415-L1433)); during the transition `load_current_preset` runs every frame ([L864-867](https://github.com/crosire/reshade/blob/v6.9.1/source/runtime.cpp#L864-L867)) and blends float uniforms toward the file's values over `PresetTransitionDuration` (default 1000 ms; 0 is allowed) ([L1230-1283](https://github.com/crosire/reshade/blob/v6.9.1/source/runtime.cpp#L1230-L1283)).
- **Key input reaches ReShade from posted window messages.** ReShade hooks `GetMessage`/`PeekMessage` and turns `WM_KEYDOWN`/`WM_KEYUP` for a window it renders to into key states ([`windows/user32_input.cpp` L59-210](https://github.com/crosire/reshade/blob/v6.9.1/source/windows/user32_input.cpp#L59-L210)), with no foreground check; `is_key_pressed` is true on the frame after the down message ([`runtime_api.cpp` L21-25](https://github.com/crosire/reshade/blob/v6.9.1/source/runtime_api.cpp#L21-L25), [`runtime.cpp` L922-925](https://github.com/crosire/reshade/blob/v6.9.1/source/runtime.cpp#L922-L925)). So Sightline could rewrite the preset (temp file, rename), then post a key down and up for an otherwise unused key (F13-F24 have no physical key on most keyboards) to CS2's window. Measured in §33.7. **The owner declined this route on 2026-12-21** ("I don't want to potentially expose my clients to issues and security vulnerabilities"): posting keys to CS2 needs Win32 calls, which Sightline's crates forbid (`unsafe_code = "forbid"`), so it would mean a resident PowerShell with `Add-Type`. Sightline doesn't post keys; values are fixed per launch (§33.9) until a proper route exists (§33.10).
- Overlay and messages that would show in a frame (all in `ReShade.ini`, [`runtime_gui.cpp` L300-323, L652](https://github.com/crosire/reshade/blob/v6.9.1/source/runtime_gui.cpp#L300-L323)): the splash bar shows while effects compile, for 5 s after the first load, and **always while `[OVERLAY] TutorialProgress` is 0**; `ShowPresetTransitionMessage` (default 1) shows during every preset switch. Sightline writes `TutorialProgress=4`, `ShowPresetTransitionMessage=0`, `ShowScreenshotMessage=0`, `ShowFPS=0`, `ShowClock=0`, `ShowFrameTime=0`, `[OVERLAY] AutoSavePreset=0` (so ReShade never writes the preset Sightline owns), and `[GENERAL] SkipLoadingDisabledEffects=1`.

### 33.9 What Sightline does (decisions, 2026-12-21)

- **Pinned, not latest.** Sightline installs exactly ReShade 6.9.1, ReShade_advancedfx 1.4.1, CinematicDOF at `193aa0bf` and `ReShade.fxh` at `fd002217`, each with its size and SHA-256 in `sightline_hlae::reshade` (`SETUP`, `RESHADE_DLL`, `ADDON_ZIP`, `ADDON`, `SHADERS`). reshade.me publishes no hashes and the add-on's release has no GitHub digest, so a pin is the only check that holds for every file; a newer ReShade comes with a Sightline release that pins it. The `.asc` on the add-on is checked by hand here (§33.3), not by Sightline (its pin is stronger).
- **Install** (`reshade::install`, from the HLAE window's ReShade section, `reshade_setup`): every download goes into its own new subfolder of `<tools>\reshade-6.9.1.part-<pid>`, is checked against its pin while streaming (size cap 64 MiB), the setup's archive is cut out (§33.2) and `ReShade64.dll` and the add-on are taken out with `%WINDIR%\System32\tar.exe`, checked again, and only then is the folder renamed to `<tools>\reshade-6.9.1` with an `installed.json` record. An existing folder is replaced only if it has that record. `reshade::state` rechecks every file at startup on a background thread; a changed file reads "needs reinstalling".
- **Per launch, not live.** ReShade's values are fixed when CS2 starts (§33.8): Sightline writes `ReShade.ini` and one preset (`presets\dof.ini`) into the launch's own folder (a render's `<batch>\reshade`, Play in CS2's `<session>\reshade`) and points ReShade at it with `RESHADE_BASE_PATH_OVERRIDE` (§33.4).
- **Renders.** ReShade is injected only when a shot in the batch has depth of field on (`RenderBatch::dof`, `render::batch_dof`). Every shot then runs `mirv_reshade enabled 1` (depth of field on) or `0` (off) when armed and `mirv_reshade enabled 1` after (HLAE's default, `g_bEngine_ReShade_Enabled = true`). Shots with depth of field on must share their values: a batch with two is refused before anything is written ("shots with different depth of field need separate renders"), and the Render checklist offers to render the selected shot alone. Splitting a batch into several CS2 launches was judged too invasive for `record` (progress, the guard and the report are per launch).
- **Play in CS2.** A new CS2 loads ReShade only if its first Play has depth of field on, with that Play's values. Later Plays switch it on (same values) or off. A Play that wants other values, or depth of field in a CS2 started without ReShade, plays without it; the CS2 bar says so, and its Restart CS2 button closes CS2 (settings put back) and plays the same item in a new one (until 0.2.0 a Relaunch button, which played the selection). Never restarted by itself.
- **The game folder is never touched.** `launch_with` refuses when the DLL or the session folder is in CS2's install, or a `ReShade.ini` sits beside `cs2.exe` (§33.4).
- **The settings guard is the same.** A launch with ReShade goes through the guard like any other: renders and Play in CS2 (Restart CS2 included) call `guard::recover_then_persist` under `RECOVERY_LOCK` before `launch_with`, and close CS2 by its process id only (§27.10).
- **The metric convention**: one Source unit is taken as one inch (`reshade::METRES_PER_UNIT` 0.0254) for CinematicDOF's lens; the focus distance is set exactly in units (§33.5). Blur maps 0-100 % to a 100 mm lens from f/8 to f/1.4 (`CinematicDof::for_setting`).
- **MSAA** stays as the user has it: HLAE resolves the depth itself (§33.7).
- **Missing textures**: CinematicDOF's dither noise and bokeh shapes aren't downloaded (§33.6). A Sightline-made noise texture would put the dither back; not done yet.

### 33.10 Live depth of field the proper way (options for the owner, researched 2026-12-21)

Neither is built; this is what each would take.

**1. Upstream: a `mirv_reshade` command that sets an effect value.**

- **Today: no.** HLAE's `main` at [`50a65533`](https://github.com/advancedfx/advancedfx/commit/50a6553364f5e12d6bf1c8a41008f6f6dbcfda66) (2026-12-19; latest release [`v2.193.2`](https://github.com/advancedfx/advancedfx/releases/tag/v2.193.2), 2026-11-24, newer than the pinned `d732556b`) has the same `mirv_reshade` as the pin: `enabled`, `depthCompositeSmoke`, `forceFullResSmoke` only (the handler is byte-identical, [`AfxHookSource2/RenderSystemDX11Hooks.cpp` L6333](https://github.com/advancedfx/advancedfx/blob/50a6553364f5e12d6bf1c8a41008f6f6dbcfda66/AfxHookSource2/RenderSystemDX11Hooks.cpp#L6333)). HLAE talks to the add-on through one export: it finds the loaded `ReShade_advancedfx.addon` with `GetModuleHandleW` and `GetProcAddress(…, "AdvancedfxRenderEffects")` ([`AfxHookSource2/ReShadeAdvancedfx.cpp`](https://github.com/advancedfx/advancedfx/blob/50a6553364f5e12d6bf1c8a41008f6f6dbcfda66/AfxHookSource2/ReShadeAdvancedfx.cpp), 36 lines). The add-on ([`src/main.cpp` at v1.4.1](https://github.com/advancedfx/ReShade_advancedfx/blob/v1.4.1/src/main.cpp#L455)) exports only that function; it keeps the effect runtime as `g_MainRuntime`. Its last commit is 2025-04-14 and it has never had a pull request.
- **What the change would be.** ReShade's add-on API already has what is needed: `effect_runtime::find_uniform_variable(effect, name)` and `set_uniform_value_float(variable, values, count)` ([`include/reshade_api.hpp` L185, L338 at v6.9.1](https://github.com/crosire/reshade/blob/v6.9.1/include/reshade_api.hpp#L185)), and `set_current_preset_path(path)` (L709). The add-on itself builds against its own ReShade fork, submodule `deps/release/reshade` at [`advancedfx/reshade@6582644f`](https://github.com/advancedfx/reshade/blob/6582644ffcc9a77e419960c13b4f7e7eb1b4669f/include/reshade_api.hpp#L180) (`RESHADE_API_VERSION 16`, as `ReShade.log` reports), and the same three calls are there too (L180, L331, L690), so the change needs no update of that fork.
  - In ReShade_advancedfx: a second export, e.g. `AdvancedfxSetUniformFloat(const char* effect, const char* name, const float* values, uint32_t count)`, calling those two on `g_MainRuntime`. About 30 lines.
  - In HLAE: look the export up beside the existing one (optional, so an older add-on still works) and add `mirv_reshade uniform <effect.fx> <name> <v1> [v2 v3 v4]`, queued to the render thread the way `enabled` already is. About 60 lines across `ReShadeAdvancedfx.h/.cpp` and the handler, plus the same in `AfxHookSource` (CS:GO) if they want parity.
  - Sightline would then send `mirv_reshade uniform CinematicDOF.fx ManualFocusPlane 2.06` through the scripts it already runs: no native code from Sightline, values per shot in one launch and live in Play in CS2, even keyframed focus later.
- **Their process.** advancedfx merges outside pull requests: in the last three months #1257 (a new `mirv_demo_pause_at_end` command, merged 2026-12-08), #1211 (merged 2026-12-08), #1259, #1228, #1213, from four outside contributors (#1257 and #1211 were merged by another maintainer, `ChetdeJong`), so HLAE has more than one person who merges. HLAE released 2.192.10, 2.193.0, 2.193.1 and 2.193.2 between 2026-10-24 and 2026-11-24, about every one to three weeks. No `CONTRIBUTING` file; issues and PRs on GitHub. The risk is the add-on: it would need its first PR and its first release since 2025-04, signed by its maintainer, and Sightline would pin the new version.
- Sightline's part afterwards is small: pin the new add-on and HLAE minimum version, send the command per shot and per live change.

**2. Sightline's own ReShade add-on.**

- **Language.** C++ (MSVC). ReShade's add-on API is a set of C++ abstract classes (virtual calls through vtables) declared in header-only `include/reshade*.hpp` (ReShade's repository is BSD-3-Clause, `GET /repos/crosire/reshade/license`); an add-on registers itself with `reshade::register_addon` in `DllMain` ([`include/reshade.hpp` L252](https://github.com/crosire/reshade/blob/v6.9.1/include/reshade.hpp#L252), API version 21 at 6.9.1). A Rust `cdylib` would have to hand-write those vtable layouts with `unsafe` FFI and keep them in step with each ReShade version; there are no official Rust bindings. C++ is the supported route.
- **Build tools.** Visual Studio 2022 Build Tools with the C++ workload (MSVC v143, Windows SDK) and either CMake or MSBuild. This machine has them (Build Tools 2022, Community 2022 and 2026). The release build (`tools\installer\build.ps1`) would build it too, so every release machine needs MSVC; ReShade's headers would be vendored at the pinned tag.
- **Size.** ReShade_advancedfx, which does more (render-target and depth plumbing), is 35,840 bytes; a values-only add-on would be about 30-60 KB, around 200 lines.
- **Loading.** `<tools>\reshade-<v>\addons\` beside ReShade_advancedfx: ReShade loads every `*.addon` in `[ADDON] AddonPath` ([`addon_manager.cpp`](https://github.com/crosire/reshade/blob/v6.9.1/source/addon_manager.cpp)), never from the game folder. It would ship inside the MSI, or be downloaded and pinned like the others.
- **Receiving values.** A small file in the launch's ReShade folder (`values.ini` or JSON), checked once a frame on `reshade_present` by modification time (one `GetFileAttributesEx` per frame), applied with `set_uniform_value_float` on the render thread. A named pipe would push instead of poll, but needs a security descriptor so only the same user can connect, and a reader thread; the file has the same trust boundary (the user's own `%TEMP%`) with less code.
- **Input checks and attack surface.** It would read only that one file, at most a few KiB; accept only an allowlist of `effect`/`uniform` names (CinematicDOF's) and finite numbers inside each uniform's range; ignore anything else and never take paths, shader code or commands from it. Anyone who can write that file can already run code as the user, so it adds no privilege boundary. It adds native code that runs inside CS2 (in an `-insecure` CS2 started by HLAE only) and must be kept in step with ReShade's API version.
- **Signing.** Not needed to load: Windows loads unsigned DLLs, and ReShade's add-on build loads unsigned add-ons (ReShade_advancedfx itself is unsigned: `Get-AuthenticodeSignature` reads `NotSigned` for the installed `ReShade_advancedfx.addon`, and for the add-on build's `dxgi.dll`). Signing it would need a code-signing certificate, the same decision as for Sightline's own exe and MSI.

**Recommendation.** Ask upstream first (option 1): it is the route HLAE's own command system was built for, it puts no native code of Sightline's into CS2, and the API it needs exists in ReShade. Its cost is time and dependence on one maintainer, especially for the add-on half. Keep option 2 as the fallback if upstream declines or stalls. Both need the owner's approval, and Sightline sends no issue or pull request until then.

### 33.11 Checking that ReShade loaded (render report, 2026-12-21)

A shot with depth of field that recorded without ReShade would look like a sharp, passing take. So a render with depth of field reads the launch's `ReShade.log` (`reshade::check_session_log`, called once by `RenderBatch::report`), and each shot with depth of field on (`RenderJob::dof`) fails with `RenderReport::dof_error` unless the log shows all of:

- **ReShade ran from the launch folder.** ReShade names its log after its config (`ReShade.ini` → `ReShade.log`, in the base path `RESHADE_BASE_PATH_OVERRIDE` gives) and tries `ReShade.log1` to `.log10` if that one can't be opened ([`dll_main.cpp` L159-174](https://github.com/crosire/reshade/blob/v6.9.1/source/dll_main.cpp#L159-L174)); all are read. Logging is on unless `[INSTALL] Logging` says otherwise or `RESHADE_DISABLE_LOGGING` is set, so Sightline writes `[INSTALL] Logging=1`. No log means ReShade didn't load.
- **HLAE's add-on registered:** `Registered add-on "ReShade_advancedfx" v… using ReShade API version …` ([`addon_manager.cpp` L537](https://github.com/crosire/reshade/blob/v6.9.1/source/addon_manager.cpp#L537)), and no `Failed to register add-on` (L446-518) or `Failed to load add-on` (L209, L294, L318).
- **CinematicDOF compiled:** `Successfully compiled '<path>\CinematicDOF.fx'` (with or without ` permutation`, or `… with warnings`), and no `Failed to compile '<path>\CinematicDOF.fx'` ([`runtime.cpp` L2155-2167](https://github.com/crosire/reshade/blob/v6.9.1/source/runtime.cpp#L2155-L2167)). The file is matched by its last path component. The missing-texture `ERROR` lines (§33.6) don't count.

The log can be read while CS2 still runs: ReShade opens it with `FILE_SHARE_READ` and `FILE_FLAG_WRITE_THROUGH` and writes each message at once ([`dll_log.cpp` L40, L105](https://github.com/crosire/reshade/blob/v6.9.1/source/dll_log.cpp#L40)). The report is made when the script says the batch is done, long after the start-up lines. HLAE's own `AFXERROR: ReShade or ReShade_advancedfx.addon not loaded.` (`mirv_reshade`, `RenderSystemDX11Hooks.cpp` L6336 at `50a65533`) goes to CS2's console, which Sightline doesn't read, so the log is the check. `fixtures/reshade/render-log.txt` is the real render's log (§33.7), paths replaced by `<path>` and the hook and device lines left out. The tests remove or change its lines.

What it doesn't prove: that HLAE handed the add-on its depth on every frame, or that the preset's values took effect. §33.7's frames are the evidence for those.

### 33.12 Keeping the gun sharp in a POV shot (sources, then measured in CS2, 2026-12-21)

In §33.7's POV shot the gun was blurred and the crosshair sharp. The sources explain why, and what could change it.

- **HLAE gives ReShade the scene's depth with the viewmodel in it.** For ReShade, HLAE captures the current depth-stencil after post-processing (`CAfxRenderCallbackAfterPostProcessing`: `CaptureNormalDepth(…, g_pCurrentDepthStencilView, g_bReShadeCompositeSmoke, …)`, then `AdvancedfxRenderEffects` ([`AfxHookSource2/RenderSystemDX11Hooks.cpp` L2537-2571 at `d732556b`](https://github.com/advancedfx/advancedfx/blob/d732556bb62d8e6b594cec23dcb3f5ebe2f43fbe/AfxHookSource2/RenderSystemDX11Hooks.cpp#L2537-L2571); the same at `main` `50a65533`, L2547-2581). Its only option is smoke (`mirv_reshade depthCompositeSmoke`). By then CS2 has drawn the viewmodel into that depth, so the gun reads a few units away and gets near-plane blur. HLAE's viewmodel options (`viewModelAction`, `viewModelMatte`, L4705 and on) belong to `mirv_streams`, its separate recording passes; nothing in the source routes them to ReShade's depth. So HLAE can't keep the viewmodel out of ReShade's depth today. Doing so would be an HLAE change: a depth captured before the viewmodel pass, or a viewmodel mask passed to the add-on.
- **CinematicDOF has no depth floor, but it can switch near blur off.** Its settings ([`CinematicDOF.fx` at `193aa0bf`](https://github.com/FransBouma/OtisFX/blob/193aa0bf07ee82fbd5f142b5b813b19c5d169745/Shaders/CinematicDOF.fx)) have no "ignore nearer than" setting. `ManualFocusPlane`'s smallest value (0.1, about 10.5 u, §33.5) can't focus on a gun and a scene behind it at once. What it does have is `NearPlaneMaxBlur` (0-4, L247). At 0 the near-plane result is never blended in (`fragment.rgb = lerp(fragment.rgb, nearFragment.rgb, nearFragment.a * (NearPlaneMaxBlur != 0))`, L1328). The far pass leaves pixels nearer than the focus as they were (`blendFactor` from `realCoC`, which is negative there, L1316-1327), and its gather skips near samples (`(sampleRadius >= 0)`, L856). So with `NearPlaneMaxBlur=0` everything nearer than the focus stays sharp, the gun included. So would any wall or player between the camera and the focus. Only what lies beyond the focus blurs. Until this test Sightline wrote `NearPlaneMaxBlur=2` (`CinematicDof::for_setting`).
- **Measured in CS2 (2026-12-21, 13:14).** Two `--render-all` launches of one test project (debug build, temporary `APPDATA`, the watchdog and the lock), each one POV shot with depth of field (focus 300 u, blur 100 %) and the same shot without it, 123 frames, TGA 1280x720, 30 fps; nothing added to HLAE or ReShade. Launch A wrote `NearPlaneMaxBlur=2.000000`, launch B `0.000000` (read back from each batch's `reshade\presets\dof.ini`). All four shots PASS, the two with depth of field through §33.11's log check. By eye at the same frames: in A the gloves and knife are blurred and only the crane beam about 300 u away is sharp; in B the gloves and knife are as sharp as without depth of field, with clean edges and no halo, the beam sharp and the far hall blurred as in A. The side effect shows too: later in the shot a player and a wall nearer than the focus blur in A and stay sharp in B; only the crates at the focus and what lies beyond blur. CS2's 12 settings files were byte-identical afterwards; nothing in the game folder.
- **Decision (owner, 2026-12-21):** always like B, no switch. `CinematicDof::for_setting` writes `NearPlaneMaxBlur=0` for every shot, so depth of field blurs only what lies beyond the focus, and a near object can't be blurred. The Focus slider's tooltip says so.

### 33.13 The full app pass in CS2 (2026-12-21, batch 9 of the 0.1.7 integration)

Five CS2 launches of the merged 0.1.7 tree (debug build, temporary `APPDATA` and `LOCALAPPDATA` with ReShade copied in, a 6 GB watchdog, the cross-thread CS2 lock), on a copy of a pro demo (de_mirage, one patch older than the game; the original's size and SHA-256 were the same before and after). The test project had a POV shot of a killer with Frag clip and custom names on the killer and the victim (depth of field off), a camera path with depth of field (focus 300 u, blur 100 %), and a follow shot of the victim that stays on the body (Back mount), Frag clip with the same depth of field, listed in that order.

- **`--render-all`:** every shot PASS, the two with depth of field through §33.11's log check (`presets\dof.ini` has `NearPlaneMaxBlur=0`). Depth of field went off→on between the first and second shot. By eye: the kill feed reads the custom names; after the death the follow camera rides down with the body; the path's far doorway is soft.
- **`--play-in-cs2`** with the follow shot selected: the session folder got `reshade\` and ReShade's log shows the add-on registered and CinematicDOF compiled; the Play answered `playing` and `ended`, no `bodylost`; screen captures show the far window blurred and the near player sharp, then the camera riding the falling body. Closing Sightline (WM_CLOSE to its process id) closed CS2 first. Relaunch needs a second Play with other values from the UI and wasn't run (no input automation).
- **Body capture** (`body_capture` example): 641 frames from the death, saved to the (temporary) bodies cache.
- **Crash recovery:** a 60 s `--render` of the path; Sightline killed by its process id while CS2 ran; started again with `--start-screen`, it logged that the earlier session's settings wait until CS2 closes. CS2 had changed `cs2_video.txt` by then. CS2 didn't close on a plain `taskkill /PID` within 30 s and was forced by its process id; the waiter put the file back about 3 s later and logged it (`put back …\userdata\<account>\…`, left by an earlier render).
- **`--test-look`** on the follow shot: two takes (look and plain) in one launch, 63 previews each, the test's dot green (§33.11's check passed); the look shows the far window blurred.
- After every launch: CS2's 12 settings files byte-identical, the guard record cleared, no preview or look-test session folder left, and no Steam account number or SteamID64 in Sightline's log files. In CS2's folder only CS2's own files changed (`game\bin\win64\steam_appid.txt`, `game\csgo\ServerConfig.vdf`, `game\csgo\cfg\boot.vcfg`, the same three after every launch; not compared with a launch without Sightline); nothing of Sightline's or ReShade's.

So depth of field left `VisualSettings::untested`. Not run: Relaunch and Test look's Cancel (both need a click).

## 34. Test look: a short clip of each look, recorded in CS2 (built and measured 2026-12-21)

Owner's asks (2026-12-21): a Test look button that pauses Sightline like a render, opens the game and shows the look before rendering; a short clip; also for the overall look. Their choices: Test look for one shot and Test all looks for the queue; grey everything else out while it runs; compare with the shot plain, and with the previous test of the same shot; keep every test of the session.

- **It is a render, not a new path to CS2.** `StartRender { test: true }` runs `record::run_render` (the same checks, `guard::recover_then_persist`, `Cs2CommandLine`, ReShade, the settings guard) with `sightline_hlae::look_test`'s settings: a TGA sequence at the render's size and frame rate, no sound, video or PNG, CS2 quits at the end. Only the folder differs: `%TEMP%\Sightline\look-tests\<pid>-<unix secs>\batch-<secs>`, removed when Sightline exits; folders left by a crash go after a day (Play in CS2's `remove_stale_sessions` rule). Its `job.json` holds the demo's path and SteamIDs, so it stays local like Play in CS2's sessions.
- **The window** (`look_test::window`, `SECONDS` = 2 s): from the playhead when it is inside the take, else from the take's start, moved back so it ends inside the take. A follow shot always starts at its start, because its aim is smoothed from there and a body mount needs the player alive first. A path keeps its whole campath and only its recorded range moves (`RenderJob::set_window`: `preroll_tick`, `start_tick`, `start_time`, `end_time`; the render script records from `start_time` minus the lead-in to `end_time`). A POV shot is trimmed.
- **Look, then plain.** Each take is recorded with its look, then again with `VisualSettings::default()` (`look_test::plain`, name suffix ` (plain)`), in one launch. Test all looks follows the render's rule of one depth of field per launch (§33): two different values are refused, and a look with depth of field beside a plain take without it is allowed.
- **Previews.** After CS2 closes the retouch runs (grade, drawn crosshair, §23.12-§23.13), then HLAE's FFmpeg scales each take to at most 960 px wide PNGs in `<shot>\preview\%05d.png` (`-vf scale='min(960,iw)':-2:flags=bicubic -fps_mode passthrough -c:v png -compression_level 1`, log `ffmpeg-preview.log`) and the TGAs are deleted. Without FFmpeg Test look is refused, by the button and again before CS2 starts (`record::TEST_NEEDS_FFMPEG`, so `--test-look` and Test again too). Free space for the TGAs (`look_test::tga_bytes`: each prepared take's own `expected_frames` at its own frame rate, so a 240 fps POV shot in a 60 fps project counts 240 fps, plus `SLACK_FRAMES` (2), at w·h·3; plus the largest take with a colour grade or drawn crosshair once more, because `ffmpeg::Retouch` rewrites one take at a time through a scratch copy, `retouch.tmp`, beside its frames; plus 1 GiB) is checked before CS2 starts. The render workspace's estimate (`ui::scope_estimate`) counts the same scratch copy for image sequences (round 6, 2026-12-21). A conversion that fails, or leaves fewer previews than the take's expected frames less `SLACK_FRAMES` (`preview_shortfall`), fails that take with the reason (round 5, 2026-12-21).
- **The viewer** (`sightline-app` `look_test`) plays a test over the viewport in the Render workspace: Look, Plain, Previous (the newest earlier test with the same take, window, size, demo file and frame rate, `Frozen::fps`, so Wipe never sets other moments side by side; shown only when there is one) and Wipe (Plain or Previous on the left, the look on the right, a draggable divider; Look clicked while wiping shows the look alone). Frames are decoded one at a time into one Bevy `Image` per side and overwritten in place, as the splash does. A take whose look changed since its test says so, with Test again. Takes are compared by what places the camera (the path or shot without name, id, queue tick or visuals), never by id.
- **What blocks it.** Test all looks follows the queue's checklist. Test look is checked for the selected path or shot alone (`ui::selected_scope`, ticked or not; `look_test::blocked_reason`): the install-level lines (demo, installs, HLAE too old, settings, recovery, a body capture, ReShade and a `ReShade.ini` beside `cs2.exe` when its look has depth of field) and its own problems (a path short of keys), never another shot's; the render folder and its free space never block a test. `--test-look` without a demo is refused at start (exit 2), and one whose demo fails to load, or that has no demo open once loading has started (`at_start_step`, run after `demo::start_loading`), ends as a failed test with the reason instead of waiting (`--screenshot` waits while a test is asked for). A disabled Test look names the selection's own red lines when the queue's checklist on screen doesn't show them (`blocked_reason`). A cancelled test is listed as cancelled, not failed; a cancel during the last take's conversion also ends as Cancelled.
- **While it runs** every panel but the Render column is covered by a veil that takes clicks and keys; the column shows the steps and Cancel. Cancel closes CS2 by the process id the run noted (`taskkill /PID`, forced after 10 s; with none known nothing is closed and the snapshot stays for the next start), waiting for a CS2 HLAE is still starting, and the settings are put back as after a render; after CS2 has closed it stops before the next take's FFmpeg step.
- **Measured in CS2 (2026-12-21, 14:10).** `--test-all-looks` on a test project (debug build, temporary `APPDATA` and `LOCALAPPDATA` with ReShade copied in, the watchdog and the lock): two POV shots of one player, both with depth of field (focus 300, blur 1), one with a grade (contrast 1.15, saturation 0.25). One CS2 launch recorded four takes, 256 frames, about 50 s from launch to previews. Each take has 63 previews (60 + the lead-in); the grade was put on before the previews (`grade.cube`, `ffmpeg-retouch.log` in the take); ReShade's log shows HLAE's add-on loaded and CinematicDOF compiled. Depth of field is on from the first frame of each look take and off from the first frame of each plain take (off→on and on→off between takes). A fresh test shows no "changed since" banner. After closing Sightline the session folder was gone, 12 of 12 CS2 settings files were byte-identical and nothing was written to CS2's folder. A second launch (14:27) tested a camera path listed before a POV shot that comes earlier in the demo, with the playhead inside the path: the path's takes recorded exactly the 2 s from the playhead (`start_time` 20.3125 s to `end_time` 22.3125 s at 64 tick/s, receipts from 20.27 s with the lead-in) on its whole campath, the POV shot's from its own start; the takes pair by list order; every take passed the render's checks, ReShade's log check included (the list's dot is green only then, `Test::passed`); no banner on the fresh path test. A capture during recording shows every panel greyed out but the Render column, with the steps and Cancel. Before that, a path with two keys and Cubic was refused before CS2 started, and the refusal was listed as a failed test with its reason. Afterwards again 12 of 12 settings files identical, the session folder gone, CS2's folder untouched. Not run in CS2: Cancel (no input automation; covered by reading the code only), a follow shot, and a single Test look (`RenderScope::Selected` differs from the reel only in `render_order`).

## 35. Website camera and trailer (2026-12-18)

- The [promo](https://github.com/Brambler/sightline/blob/docs/assets/promo/README.md) shows five round-one kills at 33.28, 35.67, 36.59, 48.16 and 52.02 seconds after the round went live. These match ticks 3571, 3724, 3783, 4523 and 4770 at 64 Hz, live start 1441. The site freezes the action at **4625** so the camera can go all the way round without hitting the wall by the fourth kill. The eight-second control moves the camera, not the match.
- The stills are offscreen Sightline renders ([Bevy `Screenshot::image`](https://docs.rs/bevy/0.20.1/bevy/render/view/screenshot/struct.Screenshot.html#method.image)), not a map export. Local capture: scene only, gizmos off, sun shadows on, centre (50.79, 43.83, −2.54) in renderer metres via `coords`. Overview: 48 m wide, orthographic, tilted 24° from vertical and rotated −15°. Orbit: radius 3.35 m, eye 0.74 m above centre, from +X towards +Z. This is an orbit, not free flight or a simulation of HLAE rotation.
- The default cubic path is rendered at each of 480 positions (`at(frame / 60)` in [editor.js](https://github.com/Brambler/sightline/blob/docs/site/editor.js)). The camera looks at the centre with horizontal FOV `2 atan(zoom)` for the 90° setting. The browser plays H.264 at 60 fps, 1920×1080 or 960×540 up to 600 CSS pixels wide, and [currentTime](https://developer.mozilla.org/en-US/docs/Web/API/HTMLMediaElement/currentTime) drives the playhead. The poster is frame 240. Regenerate both clips and the poster if the initial keys, timing, interpolation or framing change.
- Editing a key, smoothing or field of view, or a video failure, switches to 144 views rendered at 1920×1080, horizontal FOV 110°, at 2.5° intervals. [FFmpeg tile](https://ffmpeg.org/ffmpeg-filters.html#tile) in row order: six 6×4 sheets of 576×324 views and 36 2×2 sheets of 1600×900 views. [camera.js](https://github.com/Brambler/sightline/blob/docs/site/camera.js) [decodes](https://developer.mozilla.org/en-US/docs/Web/API/HTMLImageElement/decode) sheets on demand, blends adjacent views in motion and picks the nearest exposure when paused. Distance and field of view crop each image.
- [IntersectionObserver](https://developer.mozilla.org/en-US/docs/Web/API/Intersection_Observer_API) starts the muted trailer once 35% is visible. The [autoplay policy](https://developer.mozilla.org/en-US/docs/Web/Media/Guides/Autoplay) can still block playback; native controls stay available. Clicking “Watch the trailer” requests playback with sound.
- **Record in CS2:** the [trailer](https://github.com/Brambler/sightline/blob/docs/assets/promo/README.md) wipe at 43.2 s, split back into its two original inputs. The local edit (`one-round/film.py`, 40.8–45.6 s) samples the preview at `(43.2 − 40.8) × 0.85` seconds (frame 122 at 60 fps) and the game take 11.53125 s later (frame 407 at 30 fps). Both use the trailer’s 1.12× framing after cropping the editor viewport. A [range input](https://developer.mozilla.org/en-US/docs/Web/HTML/Reference/Elements/input/range) controls the [clip](https://developer.mozilla.org/en-US/docs/Web/CSS/clip-path) over the full CS2 still. No second timeline or separate camera interpolation.
- **Frame the action:** frame 152 of the original 30 fps POV recording, before adding the five diamonds. The fixed crosshair is retouched out. The gun-off example is a composite with the unobstructed doorway from frame 179 and nearby floor, not another CS2 recording. As in the desktop [HUD mock-up](../crates/sightline-app/src/hud_preview.rs), the overlay illustrates the [visual presets](../crates/sightline-core/src/visuals.rs) and overrides. The radar, counters and kill notice are examples, not game data.

## 36. Demos recorded without their event list (checked 2026-12-24)

A 2023 demo (patch 13969) opened in 0.1.8 with rounds, players and grenades, but no kills, smokes or fires, and no error. The events are in the file. What is missing is the message that names them.

### 36.1 What the file holds

- **Whole, not cut short:** `DEM_Stop` at tick 157840, then `DEM_FileInfo` (157840 ticks) ending on the file's last byte. 20 rounds. Read with a scratch walker of the raw packets, separate from awpy's.
- **Events are ids and unnamed values** (`CMsgSource1LegacyGameEvent`, message 207). The names and each value's name come once, at tick -1, in `CMsgSource1LegacyGameEventList` (message 205). This demo has 31,246 events of 53 ids and **no message 205**.
- **219 events are kills:** id 53 with the 24 value types of `player_death`. Checked against the list in a demo of patch 13964, all 53 ids have exactly the types that list gives them, and the counts agree with each other (219 `entity_killed`, 20 `round_freeze_end`, 14 plants).

### 36.2 Where they are lost

- awpy 3.3.1 names an event without a description `event_<id>` and gives it no keys ([`events.rs` `decode_legacy_event`](https://docs.rs/crate/awpy/3.3.1/source/src/demo/events.rs)). `Parser::kills` keeps events named `player_death`, so it returns an empty list, not an error.
- **Smokes and fires go too:** awpy takes their start and end from `smokegrenade_detonate`, `smokegrenade_expired`, `inferno_startburn` and `inferno_expire` ([`datasets.rs`](https://docs.rs/crate/awpy/3.3.1/source/src/datasets.rs)).
- Rounds, positions, weapons in hand, grenade flights, agents and crosshair codes come from entities and are complete.
- awpy's main branch, after 3.7.0, is no different ([`events.rs` at 65e4b84b](https://github.com/pnxenopoulos/awpy/blob/65e4b84bd611a2b80b79394c13d5aefe0502d7e4/crates/awpy/src/demo/events.rs#L44)), and none of its issues mentioned it. An upgrade wouldn't help. Reported on 2026-12-24 as [awpy #551](https://github.com/pnxenopoulos/awpy/issues/551).

### 36.3 Which demos

- Start of each of the owner's 44 CS2 demos (first 8 MB, read only): **14 of the 17 from patches 13960 to 13971 have no list**; all 27 from 13985 on have one. Demos of 13961 and 13964 exist both with and without, so it depends on the recording, not the patch.
- demoinfocs puts it down to "a CS2 bug with `sv_hibernate_when_empty`" ([options.go](https://github.com/markus-wa/demoinfocs-golang/blob/e1fd8279e101988711b8557d5de4e5f00bbab049/pkg/demoinfocs/options.go#L119-L121)). demoparser had the same report about Esportal demos in November 2023 ([#63](https://github.com/LaihoE/demoparser/issues/63)).
- Different problem, same symptom: in #63 demoparser's author says some matchmaking demos of that month hold no game events at all. Those kills can't be recovered this way. None of the owner's demos is like that.

### 36.4 What others do

Both ship whole lists and use one when the demo has none: demoinfocs picks by patch, one list for everything before 13992 ([s2_commands.go](https://github.com/markus-wa/demoinfocs-golang/blob/e1fd8279e101988711b8557d5de4e5f00bbab049/pkg/demoinfocs/s2_commands.go#L512)); demoparser has a single one ([parser.rs](https://github.com/LaihoE/demoparser/blob/857808f32a57e5d4b3ecc9e2ff3fa308cfdc3a17/src/parser/src/first_pass/parser.rs#L193-L239)).

Ids in nine lists read from demos (the lists of 13961, 13964, 13985, 13990 and 13992 are identical, 277 events):

| Patch | `player_death` | smoke detonate, expired | inferno start, expire |
|---|---|---|---|
| 13961 to 13992 | 53, 24 values | 190, 191 | 196, 197 |
| 13993, 14002 | 53, 24 values | 191, 192 | 197, 198 |
| 14012 | 53, 25 values (`attackerinair`) | 189, 190 | 195, 196 |
| 14202 | 53, 25 values | 191, 192 | 197, 198 |

demoinfocs already changes list at 13992, while the 13992 demo read here still has the older ids, so Sightline trusts the smoke and fire ids only up to 13990, where both agree. In the lists of 13964, 14002 and 14202, no other event starts with `player_death`'s 24 types. The smoke and fire events share theirs with others.

### 36.5 What Sightline does (`sightline_demo::event_names`)

- awpy can't be handed descriptions, but it reads a demo from memory. When a demo parses without kills and none of its events has a name, Sightline puts one signon packet with the missing descriptions after the file header, in a copy in memory (the header's two offsets move with it), and awpy reads that. No new dependency, no Valve data. Such a demo is parsed twice, once (10.6 s instead of 5), and needs its own size in memory meanwhile. The normal parse comes first because awpy's event scan believes the sizes a demo claims (an 84-byte file can ask for 1 GiB), while the other passes have limits.
- `player_death` is found by its types, on any patch. Smokes and fires go by id, only up to patch 13990, and only if the types fit. A later demo without a list would get its kills but no smokes or fires; none is known.
- **Caches:** format 6 and `PARSER_ID` are unchanged. A current cache without kills has its demo's events scanned (0.2 s for a 142 MB demo without any). The demo is parsed again only if its list is missing and its events can add something the cache lacks, so one with smokes but no kills is parsed again once, not on every load. (Left: a demo with a smoke or fire start awpy can't match to its grenade, no other effects and no kills is parsed again each time.) The cache is replaced only if the demo is still the same file afterwards and the new timeline is no worse (`cache::improves`): same map, tick rate and patch, the same players in the same places (captured bodies name them by index), at least as many ticks, samples, rounds, grenades, smokes and fires, the same kills as far as the old one goes, and the same end and winner for every round but its last. Otherwise the cache is kept and used. A demo that is gone or damaged leaves it as it was, byte for byte.
- **A demo that changed and holds less.** A demo cut between two commands, or with a zeroed tail, can still parse (its header's file-info offset, if set, must lie inside the file). Before, that short parse replaced the whole saved match. Now `cache::keep_fuller` first gives the old cache a second name, `<hash>-kept-<unix secs>.sltimeline` (a hard link, else a copy), so nothing is lost if the new one can't be written, and the load says so. Sightline reads kept files twice: before keeping another, so the same one isn't kept twice, and when a saved match is opened without its demo, where it reads every one (many would slow that opening) and the warning names the fullest that holds something the opened one lacks. It never shows or removes one itself. To use it, give it the old name while the demo is missing.
- With no kills read, the Match and Highlights tabs say "No kills could be read from this demo."

### 36.6 Checked

- The list was removed from copies of demos that have one, and each parsed next to its original. Patches 13964 and 13990: **the whole timelines are equal** (140 and 136 kills, 133 and 181 smokes and fires). Patches 14002 and 14202: the same 160 and 143 kills, field for field, and no smokes or fires, as expected.
- The demo in question: 219 kills (99 headshots, 210 with both players known), 200 smokes and fires, 18 highlights. A cache written by 0.1.8's code was replaced on the first load (5.9 s) and read as usual on the second (0.16 s); the file is the same, byte for byte, as one made from nothing. Apart from kills, smokes and fires, the new timeline equals the old cache's.
- In the app (`--screenshot`): the Match tab lists each round's kills and the Highlights tab its 18 moments. The second start read the cache.
- The same demo cut to a third, its header offsets cleared: 103 kills load, and the cache of the whole match is kept aside byte for byte.
- Not related: one demo of patch 13960 was cut off while recording, and awpy refuses the whole file. Only its last command is incomplete, 89 bytes of 129 MB. A scratch copy without them and with a `DEM_Stop` added parses to tick 140759: 22 rounds, 163 kills. Sightline doesn't do this yet (§36.7).

### 36.7 Idea for a later release: demos cut off while recording (not built)

**The problem.** A recording that stops halfway through a command (a crash, a full disk, a server killed) ends in part of one. pbdems2's `CommandIter` returns an error there, awpy passes it on, and nothing opens, though everything before it is whole. One of the owner's 44 demos is like this (§36.6).

**What it takes**

1. Only after the normal parse fails: walk the outer commands (command, tick, size, body; [`stream.rs`](https://docs.rs/crate/pbdems2/0.4.2/source/src/demo/stream.rs)) to the last whole one. The walk reads headers only, so it is quick, and it must keep pbdems2's size limits.
2. If only the last command is incomplete, parse a copy in memory cut after the last whole one. The demo itself is never written. `named_parser` already parses from such a copy, so a cut-off demo without its event list needs both steps on the same one.
3. The test copy also got a `DEM_Stop`. From the code it may not need one, since the iterator ends quietly at the end of the data. Try without first.
4. Zero the header's file-info offset if it points past the cut.
5. A new `LoadSource`, or a warning, saying the recording ends early and where. `recording_refusal` has to decide about Render, Test look, Play in CS2 and body capture.

**What could go wrong**

- **A cache is replaced by less.** Today a demo that fails to parse leaves its cache alone and `salvage` opens it. If it parses in part, it takes the ordinary path and writes a cache. `keep_fuller` would keep the old one, but the short one would then be the one that opens. The saved copy must win whenever it holds more. This matters most for a match whose only copy is its cache.
- **A copy or download still running looks the same.** Its partial timeline would be saved. The size and time change when it finishes, so the next load parses it again, but it shouldn't be saved in the first place.
- **Damage in the middle isn't a cut.** After one wrong size the walk reads nonsense, which can look like an incomplete last command. Accept a cut only when the ticks never go back and the lost part is small, and say how much was lost.
- **The last round is unfinished:** no winner, perhaps a last kill without its victim's death. Rounds, highlights and shots near the end need checking.
- **CS2 may not play it.** Unknown, and it needs a test. Until then the timeline should be for editing only.
- **Memory:** a second copy of the demo while it is parsed, as in §36.5.

## 38. Add-ons: the installer, setup rows and the renderer contract (built 2026-12-24)

The contract for people who write add-ons is [`addons.md`](addons.md); this section is why the installer works as it does.

- **Packages are zips unpacked by Windows' own `tar.exe`** (bsdtar, in Windows since 10 1803), always `%SystemRoot%\System32\tar.exe`, never one from `PATH`. So no new dependency, as for ReShade (§33). What a zip holds is read first by `sightline-addons::zip` from the end record and the central directory ([APPNOTE.TXT](https://pkware.cachefly.net/webdocs/casestudies/APPNOTE.TXT) §4.3.7, §4.3.12, §4.3.16), and only plain parts are taken: one disk, no comment, no zip64, no encryption, methods 0 and 8, ordinary files and folders. Every entry's local header, or the data descriptor behind its data (§4.3.9), must give the same name, method, sizes and CRC as the central directory, because an unpacker may go by either, and the entries must fill the file from its start to the central directory, so nothing hides between them. `tar` (bsdtar 3.8.9) goes by the local sizes and finds out that a file is bigger than told only after writing it (a review's probe: 1 MiB written from a zip that listed 64 bytes), so while it runs the folder's size is looked at about every 250 ms and `tar` is ended once it is over the listed total. That is a brake, not a wall: for a moment more can be on the disk. Extra fields that can rename an entry or make it a link (`0x7075`, the Unicode path, §4.6.9; `0x6c78`, libarchive's) are refused. `tar` also decides by the content what a file is, and rates a tar header with a right checksum or a disc image's mark above a zip ([tar](https://github.com/libarchive/libarchive/blob/v3.8.1/libarchive/archive_read_support_format_tar.c#L369), [ISO 9660](https://github.com/libarchive/libarchive/blob/v3.8.1/libarchive/archive_read_support_format_iso9660.c#L504)), so a zip that is one of those too is refused (`zip::also_something_else`). It also follows a zip64 locator right before the end record to another table of contents ([zip](https://github.com/libarchive/libarchive/blob/v3.8.1/libarchive/archive_read_support_format_zip.c#L3757)), so one there is refused, and the harmless extra fields may be no longer than they ever are. Tests write such zips byte by byte (`testing.rs`).
- **GitHub links, tried against the real GitHub (2026-12-29).** A test add-on in a public repository was installed from the page and then updated, and taken away again. [`releases/latest`](https://docs.github.com/en/rest/releases/releases#get-the-latest-release) answers 404 while there is only a pre-release. Its answers are cached (`max-age=60`, apart for each `Accept-Encoding`), so a new release was seen after 14 to 26 s, and in one try not yet after 62 s. Without an account an address gets [60 answers an hour](https://docs.github.com/en/rest/using-the-rest-api/rate-limits-for-the-rest-api), then 403 or 429; one look at a link takes two.
- **What counts is the disk.** After `tar` the folder is walked without following links: it must hold exactly the listed files with the listed sizes, and nothing that is a reparse point.
- **File names** are an allow list of ASCII characters, without a trailing dot or space and without device names ([Naming Files, Paths, and Namespaces](https://learn.microsoft.com/en-us/windows/win32/fileio/naming-a-file)). Names that differ only by capitals are refused.
- **Nothing the player made or changed is destroyed unless they press Empty.** So a removal, an update and a repair do the same with what is there: move the add-on's whole folder into a new entry of `.trash`, in one rename (`Addons::discard`). No file is compared to decide what to delete, and none is put back by itself. The page names the files that were changed or added, says where they are, shows how big the trash is, and Empty lists them again before it deletes (`Addons::trash`, `Addons::empty`). (The first version deleted an add-on's own files one by one and put the player's back. Four reviews found ways to lose a file in that; this one has nothing to take apart.) The price: removing an add-on doesn't free its space until Empty. Its cache is freed at once.
- **If the one rename fails, nothing has changed**, and the page says which folder is in use. Windows tells *which program* uses it only through the [Restart Manager](https://learn.microsoft.com/en-us/windows/win32/rstmgr/about-restart-manager), which needs `unsafe` code, and the workspace forbids that. A program that runs doesn't keep its folder from being renamed (tried on Windows 11 26200 by the example tests); a file or folder opened without delete sharing does.
- **An update** checks the new copy in full before anything moves, then moves the old one to the trash and the new one into place. If the second move fails the old one is moved back, whole. If the PC goes off between the two, the add-on shows as not installed and the old copy is whole in the trash.
- **Switches are saved for one install**, by its stamp (below), in `.state\<key>.json`. When a folder takes another's place, so do its switches; no crash leaves a version with more than it had. The file says that it is Sightline's (`format`); one that doesn't, or is damaged, is named and left alone, and until it is moved away the add-on counts as off and isn't changed or removed.
- **What may be deleted whole**: an unfinished install, the cache, an entry of the trash. Sightline makes each of them itself with `create_dir`, which fails if there is anything, and writes a marker into it (`sightline-folder.json`: what it is for, which add-on's, and the folder's own name, so a copied marker proves nothing), flushed to the disk before anything else goes in. The marker is read again right before the deletion and goes last. A cache folder gets its marker before it gets its name. One that was there already isn't used or deleted, not even an empty one: the add-on doesn't start, and the page names the folder.
- **The cache** can be several GB and all of it can be made again, so the question before a removal has a tick box for it, on by default, with its size. It must be `.cache\<key>`, which Sightline chose and wrote into `installed.json` (no add-on can name another), with the marker, and not a link; else it stays and the page says why. It is moved into the add-on's entry of the trash and deleted there, so a file in use leaves it whole, and what a crash leaves goes with Empty.
- **Links.** Rust's `remove_dir_all` doesn't follow a link it meets and deletes the link itself, but listing a folder *through* a junction gives paths on its other side. So every folder below the add-ons folder is checked for a reparse point before anything is made, moved or deleted under it (`Addons::own`); the add-ons folder itself may be a link, which is the player's own choice.
- **`fs::rename` can replace things**: on Windows a folder renamed onto a file deletes the file, onto an empty folder replaces it, and onto a folder with something in it fails with error 145 (tried on Windows 11 26200). So `install::rename` looks first and refuses if anything has the name.
- **"Not now" isn't "missing".** A record or a switch file that another program holds open fails what needs it and changes nothing (`for_now`).
- **Out of scope:** another program, running as the same Windows user, that swaps folders in the moment between a look and what follows it. It could delete the same files itself. In scope, and tested: ordinary use, a crash or power loss at any step, two Sightlines at once, files in use, folders that were already there, and a hostile package.
- **Everything that is made, moved or deleted under the add-ons folder.** Each goes through `Addons::own` first (no link on the way), and only `install.rs` does it, but for the lines marked *. (`.sent` lies elsewhere and has a marker and a lock of its own.)

| What | By | What has to be true right before |
|---|---|---|
| Delete `.work\<key>\part-…` | `sweep`, `Staged::drop` | its marker; the add-on's lock is held; for `sweep` also its runs' lock, alone |
| | `Scratch::drop`: what a shared render was packed into or came back in | its marker; the runs' lock is held |
| Delete `<render folder>\.sent\<version>-…`* | `share::folder`: `delete`, `tidy` | the render folder was made here; `sightline.share` is held; its marker, read again, goes last; nobody has its standard input open; it isn't a link; all came, or its version is done or gone |
| Delete in its `out`* | `share`: `clear`, a picture and its record; `cancel`, `finish-here`, the request | as above; `collect` ended with `done` for that pair |
| Delete `.trash\<key>-…` | `empty` | its marker; it is as the question showed it; its program isn't running; the short lock |
| | `discard`, `restore`, `drop_empty_bin` | its marker; made for this move, and nothing is left in it but the marker and the list |
| Delete a cache | `drop_cache`, in its entry of the trash | before it is moved there: the player's tick, the install's record, its marker |
| Delete a file | `forget`: `.state\<key>.json` | its `format`; the add-on is in the trash, or its install failed and there was none |
| | `write_whole`, `make_marked`: their own new file or folder | writing it failed |
| | `own_looks.rs`: a look's new file, its `.json.new` and what came with it | it made them in this very call, and they couldn't get their place |
| Move a look of the player's out | `throw`, `put_in_place`: `.data\<key>\presets\<kind>\…` to an entry of the trash with a list (`look.json`) | the short lock; it was read under it; all of its files or none |
| Move a look in | `put_in_place`: `<id>.json.new` to `<id>.json`; `Making::place`: from a `part-…`; `put_back`: from the trash | read and checked under that name; the short lock; nothing has the name |
| Write over a look | `relabel`: another `label` in `<id>.json` | the short lock; written whole under another name first; every other field stays; if one of a look's files can't be, the others get their old name back |
| Delete an empty folder | `<key>` in `.work` and `.data` | the add-on's lock; `remove_dir` only takes an empty one |
| Move the add-on out | `discard`, for `commit` and `remove` | `ours`; the short lock; nothing has the new name |
| Move it in | `commit`: from its `part-…`; `restore`: from the trash | the marker and every file's hash; made for this move; nothing has the name |
| Move a cache | `make_cache`: gives it its name; `drop_cache` | nothing has the name |
| Write over a file | `write_whole`: `.state\<key>.json` | there is none, or its `format`; the short lock; written whole under another name first |
| Make | `make_marked`: `part-…`, an entry of the trash, a cache | `create_dir`: nothing has the name |
| | in a `part-…`: `package.zip` (`fetch`*), `content\` (`tar`*), `installed.json`; `into\` and `from\` of a shared render | the folder is new |
| | `<render folder>\sightline.share`*, `.sent`* and a folder in it | the first stays; `create_dir`: nothing has the name |
| | `.work`, `.trash`, `.state`, `.cache`, `.data`, `.locks`; `.locks\<key>`, `…@`, `…@setup`, `…@run`; `.data\<key>` | these stay: another Sightline may be about to use them |

- **The player's looks** (`own_looks.rs`) are files like any other of theirs, so the same holds for them. A look that is removed, or saved over, moves to an entry of the trash of its own, with its file and the style that was made for it if no other look uses that. The entry says first what belongs in it. If one of them can't be moved, those already moved go back. A new look is written as `<id>.json.new`, with everything it needs already in place, and gets its name last. Saving over one moves the old one away in between, so after a crash a `.new` without its `.json` was about to count, and is finished; one beside its `.json` never counted, and goes to the trash. That happens under the short lock, so nobody finishes a swap that is under way, and before every other change, so an old `.new` can't bring back a look that was removed. Ids end in six random digits and are never used again. Put back moves the look itself last.
- **A look an add-on makes** (an action with `makes`) is written into a `part-…` folder, not among the player's. It has to hold exactly the files the contract names, none of them a link. Sightline writes the names and what was made for what itself, then does as for any other look.
- **What an add-on says it has in other programs** (`registered` in a setup answer) is kept with its record of switches, so that the page can show it when the add-on may not run any more, before a removal and after it. An answer without the field keeps the last list; an empty one clears it.
- **What a player types into a setup row** (`ask`) goes to the program on standard input, once, and nowhere else: not on a command line, which every program of the user can read, not in the log, not in a file (`setup::Typed`, which prints as nothing).
- **While a renderer works its add-on stays.** Every run holds a shared lock, `<key>@run`; an install and a removal take it alone or are refused at once, also from a second Sightline. The order is always: the install lock, setup's, the runs', the short one.
- **Ending a renderer** is `taskkill /T`, which takes what it started along. Not once its `progress.json` says `done`: then only the program itself is ended, because it may have opened a window with the player's work in it, as its last step. A window that was handed the program's handles keeps the folder's lock (in Rust that can be left out since 1.101, with [`inherit_handles`](https://doc.rust-lang.org/std/os/windows/process/trait.CommandExt.html), and the example is built for older ones too; Python does [by default](https://docs.python.org/3/library/subprocess.html), unless standard output is redirected and input isn't). That costs a wait and nothing else.
- **What a renderer can be set to** (`look.rs`) is read as data, with limits on everything, and no program runs for it. The add-on's own files are right or the renderer can't be used. A bad look of the player's concerns that look only. No look takes another's place without a word, and no value that doesn't fit is sent.
- **A render folder is a source of its own** (`renders.rs`), because it can come from somebody else whichever add-on is installed. Listing has limits and follows no link; only PNGs are shown, after their size was read from the head; only videos and pictures are opened, never a program. They and folders are handed to `explorer.exe`, whose command line is divided by commas (as in `/select,<file>`), so nothing with a comma anywhere in its full path is opened: `x.cmd,y` could end at `x.cmd`. Nor with a `=`: for a path without spaces Explorer then opened Documents instead (tried with marker files, 2026-12-25). `renders.json` remembers which folders Sightline made: the full path, a random id that also lies in the folder (`sightline.id`), and the add-on. Going on with any other asks first, and the yes is for the shot's three files as they are now and the names of the versions that are there, not for what is in them, and not for one add-on only. **Known limit:** what is copied into a folder that was made here counts as made here too. What an add-on says goes to the player with the add-on's name before it, and never into the log (`render::Said`), because it can hold a player's name.
- **An answer is for the install it was shown for.** Questions, switches and starts carry the SHA-256 of that install's `installed.json` (`Addons::stamp`), which holds a random id, so two installs of the same version differ too. The stamp is of the same bytes the page's row was read from. It is compared under the lock that keeps others from replacing the add-on; if another Sightline has replaced or removed it since, nothing happens and the page says so. The question before an install keeps the whole package it showed (publisher, version, sockets, what it asks for and needs, hash); if the list has another one by then, nothing is installed.
- **Without the list nothing starts.** The list is read again right before each start, after all waiting for locks (`Rules::list`), so a version that was stopped in the meantime doesn't start, not even to take out its setup. If the list can't be read, the last one this Sightline read counts. If there was none, or none is set, nobody can tell what was stopped, so only a local copy starts.
- **What is Sightline's** (`Addons::ours`): a folder with a valid `installed.json`, or a damaged one together with the switches Sightline saved for it (by their `format`, not by the file's name). Those switches also tell which add-on a damaged one was, so that a repository can't put another in its place. Any other folder there, such as a program copied in by hand, isn't shown, replaced or removed; if it has a listed add-on's name, the page says that it is in the way (`Addons::in_the_way`).
- **Two Sightlines** are kept apart by three lock files per add-on (`std::fs::File::try_lock`, which is `LockFileEx`); Windows lets them go if the process dies. One is held for a whole install or removal, also while a question is open; one while the add-on's setup runs, so that its answer isn't saved for another install; one for a moment: from the check of the files to the program's start, for saving a switch, for the swap of two copies, and for deleting an entry of the trash. Tested with a second process.
- **Who may connect** (`live.rs`, phase 2). Another app starts a `live` add-on, not Sightline, so there is no start to check it before. The channel asks one list instead, `LiveList`, which the page keeps. In it are only add-ons that use `live`, are on, fit, aren't stopped, and whose whole folder was as installed when this Sightline last checked it (at the start, when switched on, after an install, and at each look of the page). `now()` is memory; `fresh()` reads the records and switches again, because a second Sightline may have changed them. While somebody installs, updates, repairs or removes an add-on it is `unchecked`: the first of the three locks tells, which `fresh()` tries for 0.1 s; an install and a removal wait 2 s for it, so a look never makes them fail. A file that can't be opened just now says nothing about the add-on: it stays `unchecked` and is tried again after 5 s, then after twice as long each time up to 2 minutes, and at once when the window gets the focus (`check_waiting`, which reads only the folders that wait). So is one that is there but that no check can find, such as a local copy without its program. Checks are numbered, and an older one that ends later changes nothing.
- **An older copy that still runs** has the path of the new one: Windows gives a running program's path as it was when it started. So the list says `since`, set in the switches (not in the record, which is written before the folder is in place) right after the new folder is there: a program that started by then is turned away. Missing, or in the future after a change of the clock, it is set to now, once. (Known limit: after the clock was set back, a program from before an update can pass once the clock has caught up. Windows' own time correction can do that too, for example on a PC with two systems. It never lets a stopped version in.) For a version that was stopped no clock is asked: as long as a program of such a version in `.trash` can't be opened for writing, or `.trash` can't be read, nobody gets in as that add-on.
- **One run per render folder.** `sightline.lock` is opened so that nobody else can open it ([`CreateFileW`](https://learn.microsoft.com/en-us/windows/win32/api/fileapi/nf-fileapi-createfilew), share mode 0) and given to the program as its standard input. Windows keeps it open until the program, and whatever inherited it, has ended, also when Sightline has gone in the meantime. A file lock would go with Sightline's own process. A run is known by an id it gets in `SIGHTLINE_ADDON_RUN` and writes into `progress.json`, not by times, and its request is a file of its own: a render that somebody started by hand in the same folder loses neither its request nor its progress to a second one that finds the folder busy. Sightline keeps a second handle on the lock until it has read how the run ended (`Run::poll`), so the next run can't write over that first.
- **The installed folder is compared with `installed.json` before every start** (size and SHA-256 of every file; an added file counts, since a DLL beside a program is loaded before the system's). This finds damage and other programs' changes. It isn't a wall against something running as the same Windows user, which could change the record too.
- **GitHub:** [`releases/latest`](https://docs.github.com/en/rest/releases/releases#get-the-latest-release) gives each asset's `digest` (`sha256:…`), `size` and `browser_download_url`. A linked add-on needs exactly one `*.sightline-addon.zip` whose size and digest match, and the release's own `html_url` must be under the repository. The digest shows that the download is what GitHub holds, not that it is safe, so a linked add-on stays marked Not reviewed. Its key is `gh-<owner>.<repo>` in lower case: a dot can't be in an owner's name, so two repositories never share a key, and a listed id can't start with `gh-`. **Only tried against a folder that plays GitHub**, not against github.com. An update is the same add-on if it comes from the same address, has the same id and comes from the repository with the same number. The number is GitHub's `id` for the repository, from [`GET /repos/{owner}/{repo}`](https://docs.github.com/en/rest/repos/repos#get-a-repository), a second request because the release doesn't have it (checked live 2026-12-29). It belongs to the repository, not to its address, so somebody who takes over a free address has another one and can't send an update. (GitHub's documentation doesn't say in so many words that a number is never used again.) It is written down at the install, in `installed.json` and beside the switches; one that is missing or different means no update and no repair, and nothing is changed. The answer's `full_name` has to be the address that was asked for, because GitHub [redirects](https://docs.github.com/en/rest/using-the-rest-api/best-practices-for-using-the-rest-api#follow-redirects) a renamed one. Without an account GitHub answers [60 requests an hour](https://docs.github.com/en/rest/using-the-rest-api/rate-limits-for-the-rest-api#primary-rate-limit-for-unauthenticated-users) for each internet address, so 30 looks; a refusal is an error and changes nothing.
- **The Render column of a renderer** (`sightline-app::renderer`, built 2026-12-25). What reads a disk, waits for a lock or starts a program is on a worker; the panel draws from memory. Its setup rows are asked for while the Render workspace is open with it picked, which starts its program, so a plain `--screenshot` doesn't ask. Checked with the real app and the example renderer as a local copy, in settings folders of its own, without CS2 (2026-12-25): a camera path, a follow shot, a quick preview, the queue, named looks and a quality; refused with exit code 2 while it is switched off, not set up, or a look or the add-on isn't there; and with a pick saved, `--screenshot --workspace render` made neither the setup's nor a run's lock file and left `renderers.json` as it was. What a shot needs is written down in the frame of the click, because it is the project as it was then: measured with that app, 12 paths of 10 s at 60 fps took 91 ms and 6 of 30 s took 147 ms, once. The files are written on the worker. Nothing is rendered into CS2's folder, as for a render in CS2 (`output::in_game_folder`), and a render folder given as a relative path is made whole first. While an add-on works nothing in the column moves by itself: with egui's spinner in it the window was drawn all the time and took 188% of a processor core (dev build, small window, no map; 2026-12-25), without it 18%.
  - With the real example program (ignored tests in `renderer/tests.rs`; `SIGHTLINE_TEST_EXAMPLE` and `SIGHTLINE_EXAMPLE_SLOW=5`): Render goes on with a preview unless the look or the render folder changed, a queue goes on after a failure and stops with the add-on, Cancel and going on after it, and End it now, after which the folder is free again.
- **Programs from the Microsoft Store and job objects** (seen 2026-12-25, with the Store's Blender 5.3.1 only): started by a program inside a Windows job object, Blender was not in that job (`IsProcessInJob`), and what Blender started was not in the job Blender had been put into. So an add-on can't count on a job to end its worker.
- **Doors in a shot** (`sightline_demo::doors`, 2026-12-25). Class `CPropDoorRotating`: the place from `CBodyComponent.m_skeletonInstance.m_vecOrigin` (`m_cellX` and so on, 512 units a cell, 32 the middle, plus `m_vecX`), the yaw from its `m_angRotation`. Every round makes new entities at the same places, and a door that breaks vanishes until the next round (seen in one film from CS2). A door that isn't listed counts as not there, so one doubt leaves the whole field out: a door that can't be read, a demo that isn't a `SourceTV Demo` by its header's `client_name` (only that one was seen here; a player's own recording lacks what was out of sight), or more than the shot file may hold. Two doors in one place at one tick count as doubt too when they are turned differently. When a round begins, a new door can take the old one's place from one tick to the next (14 times in one match on Nuke, four doors together, by the entity's number and serial); its angle then jumps, and no swing is made of it. Only this class: `func_door_rotating` and other brushes that move are not read, and `docs/addons.md` says so. Read on the render's worker, once per demo file, in memory only; the file's size and time have to be those of the match that was opened, before and after the read, since another file can take its place.
- **`DemoStatus::Ready` comes before `DemoTimeline`**: `finish_loading` inserts the timeline with a command, which runs after the system. Anything that starts by itself once a demo is ready has to wait for both (`begin_at_start` failed on that at first; no unit test could see it).
- **Windows' refusals to start a program** are told apart by `winerror.h`'s numbers: 4551 `ERROR_SYSTEM_INTEGRITY_POLICY_VIOLATION`, 1260 `ERROR_ACCESS_DISABLED_BY_POLICY`, 225 `ERROR_VIRUS_INFECTED`. That Smart App Control answers with 4551 hasn't been seen here.
- **The published list is signed** (`sightline_addons::published`, 2026-12-29): Ed25519 ([RFC 8032](https://www.rfc-editor.org/rfc/rfc8032)) through [`ring::signature::ED25519`](https://docs.rs/ring/0.17.14/ring/signature/index.html), over every byte after the file's first line, checked before anything else is read. The public halves are built into the app (`LIST_KEYS`); without any, no list counts and nothing starts but a local copy. A lower number, the same number with other bytes, and a list that drops or narrows an earlier stop are refused, also with a good signature. So a stolen key can stop add-ons and offer its own, but can't bring a stopped one back.
  - *The copy on this PC* is `%LOCALAPPDATA%\Sightline\addons-list.txt`, the signed file as it came, checked again at every read. Every start reads it; only the page (after 5 minutes, or 1 after a failure) and an installed add-on (every 6 hours) ask the internet. Nobody is asked for a screenshot, or in a Sightline without add-ons whose page isn't open.
  - *Known limit:* somebody who controls the way to the internet can hold a newer list back, and a stop with it. An expiry date would catch that, but would also stop every add-on of a player who is offline for long, or if nobody signs a list in time.
  - *The key* is made and used by `sign-addon-list` (`docs/addon-list.md`): the seed is locked with ChaCha20-Poly1305 under PBKDF2-HMAC-SHA256 with 1,000,000 rounds ([OWASP](https://cheatsheetseries.owasp.org/cheatsheets/Password_Storage_Cheat_Sheet.html#pbkdf2) asks for 600,000). No test key is written down anywhere: each test makes its own, so none can end up in a release.
- **Only `setup`, `renderer` and `live` are offered** (`manifest::OFFERED`). The other sockets are for builds with the feature `all-addons`; so are `addons_catalog` and the `--render-with` options. An add-on that uses one is shown as needing a newer Sightline, from the list as well as by link.

**Prepare this shot again** (`"anew": 1` in the manifest's `renderer`, `Ask::Again`). A renderer keeps what it once prepared for a shot and builds later versions on it. The button asks for a new version that takes nothing from what was kept: the request has `"anew": true` and no version, and Sightline refuses to send it with one, or to an add-on that doesn't know it. A quick preview from before is forgotten, so that Render doesn't go on with the old scene. Nothing older is deleted.

**Sharing a render** (the socket `share`, `sightline-addons::share`, `sightline-app::renderer::computers`) lets an add-on have the frames of a clip drawn by the player's other computers. It isn't offered yet: the published Sightline takes no add-on that uses it (`OFFERED`), never shows "Render on", and connects to nobody for it. It asks its own `OFFERED` for that at every step, not the renderer's manifest or what lies in the render folder (`Site::open`, `render::start`). What an add-on has to do for it will be in `addons.md` when it is.

## 40. Victim impact shots (built 2026-12-29; two surveys of real falls in CS2 the same day)

A low camera beside the shot that killed someone: it starts 0.5 s before the kill and holds 1.75 s after it. Placement is in `sightline-core::impact`, what comes from the demo in `sightline-demo::impact`, the buttons in `sightline-app::impact`.

- **The fall isn't in the demo** (§30.1), and CS2 makes it up anew each time: the same death captured twice in one run ended 0, 1, 36 and 89 u apart (survey 2 below; §30.3 saw about 12 u). So the 3D view shows a fall only where the body was *captured* once in CS2 (§30.6), and the pictures' captions and the review speak of the body only then. Without a capture the review says that where the body falls isn't known (`Fall::None`).
- **No estimate, and why.** The first build drew a guessed fall and a landing area, labelled as estimates. Both were taken out before the release because the area failed against CS2. `examples/fall_survey.rs` captured the bodies; all numbers are from the victim's feet at the last tick before the kill, `along` the horizontal shot direction and `across` to its left, minus 0.15 s of the victim's horizontal speed. A death counts as inside when head (`clip_limit`) and back (`c4`) both lie in the area at the sample nearest 1.75 s after the kill; of a death captured twice the first capture counts.
  - *Survey 1* (de_nuke, 15 gun deaths and one zeus): the area assumed at first, 24 u behind the feet to 96 u along the shot and 40 u to each side, held 9 of 15 gun deaths; a circle of 60 u held 3. The rule set beforehand asked for 80%. From these falls a new area was fixed, 25 to 145 u along and 40 u to each side, to be judged on another demo only.
  - *Survey 2* (de_inferno, 16 gun deaths by a rule written down before the start, four of them twice): the new area held 11 of 16 (69%), not the 80% asked for. So there is no area and no guess. The first area held 3 of these 16, so 12 of 31 over both.
  - What does hold: after a gun death the head lies further along the shot than the feet stood, in 29 of 31. The one zeus body fell the other way (33 u back, 57 u across), so nothing is assumed about zeus kills.
- **What the camera aims at** (`impact::assumed`): after the kill it turns to the middle of the floor from 24 u behind the feet to 96 u along the shot, 40 u to each side. That is a choice of aim, not a claim that the body lands there. Worked out for a camera beside the shot line with nothing in the way, on both surveys' gun deaths, on average over the two sides, it has head and back in the picture 1.75 s after the kill in about 27 of 31; a camera that keeps looking at where the victim stood has 21 or 22. Not tried in CS2 with the shot's own camera yet. A body is large enough in the picture from 15% of its width, which is a choice too.
- **A path like any other.** An impact shot is a `CameraPath` with a few keys, so preview, wall check, export and render need nothing new. It also remembers the kill, the victim's index and the numbers it was placed with (`CameraPath::impact`), so they stay editable. Changing a key by hand drops that memory, never the path. `roam` tells the render script to leave the player it was spectating, so the victim's body isn't hidden; its pre-roll is at least 128 ticks (`ROAM_PREROLL`) so that is over before the first frame. Play in CS2 doesn't roam first yet.
- **Walls** come from the map's collision (§26). Of the places that fit, the one with the best view of the victim and of that floor wins; numbers the user gave are kept, never bent. Without the geometry the shot is made and says that walls weren't checked.
- **Bounded:** all of one request (its impact shots, its review after a kill, the bodies in its pictures) shares `REQUEST_WORK` visits of the map's tree, and an add-on's request that only looks, a draft too, a quarter of it. The search runs in the app's frame, so the window stands still for that long. Timed on 2026-12-29 with `cargo run --release -p sightline-core --example impact_timing` on a Linux computer, on made-up maps of 6 and 9.8 million triangles (the reader refuses more than about 9.85 million): a street 7-9 ms, a corridor 3 ms, a closet without a place 3-5 ms, the slowest of 5,000 kills in random places 17 ms and 0.7 million visits, so 32 shots in one request fit. A mesh made so that the tree rules nothing out uses up all 32 million visits in 0.6 s and is then refused. Not timed on a real map or on Windows. An add-on's request that runs out is refused (`too_much`) and changes nothing. While the map's walls are still being read it is refused with `walls_loading` before anything changes.
- **The review** (`Review::after_kill`) looks at a captured body 0.5 s and 1 s after the kill and at the end: the share in the picture, how large, the share behind walls, and whether most of it is behind a smoke. In a recording the body can end up elsewhere, and the review says so. It looks at walls and smokes there, not at doors or other players.
- **Suggestions:** `impact::suggest` names at most one kill per highlight, none for grenades and fire.

## 41. The viewport's look: a map's own light, tints, sky and tone curve (checked and built 2026-12-30)

Until now the viewport drew each colour texture under one white ambient light and one unshadowed sun. This section is what CS2's files hold instead, read from the installed VPKs, and how Sightline shows it (`sightline_source2::{environment, look}`, `sightline-app::map_look`). CS2 itself wasn't started for it. The source for everything not measured here is ValveResourceFormat's renderer ("VRF", which follows the game's compiled shaders) at commit [`b995fe6`](https://github.com/ValveResourceFormat/ValveResourceFormat/tree/b995fe6e71df4738b40a9b4e908f98195601400e/Renderer); the glb facts are from the exporter Sightline uses, [21.2](https://github.com/ValveResourceFormat/ValveResourceFormat/tree/b995fe6e71df4738b40a9b4e908f98195601400e/ValveResourceFormat/IO/Gltf).

### 41.1 Where it is

| What | File | Fields |
|---|---|---|
| Lightmaps | `maps/<map>/world.vwrld` | `m_worldLightingInfo`: `m_bHasLightmaps`, `m_nLightmapVersionNumber` (8 on the six maps looked at), `m_lightMaps[]` |
| Entities | the `.vents` lumps in `m_entityLumps[]` and their `m_childLumps[]` | `m_entityKeyValues[].keyValues3Data` |
| Sun | `light_environment` | `angles`, `color` (sRGB 0-255) × `brightness` × `brightnessscale`, `bakedshadowindex` |
| Lamps | `light_barn`, `light_omni2`, `light_rect` | `directlight`: 1 is in the lightmaps already, 2 and 3 are lit as the game draws, 3 with a baked shadow (`bakedshadowindex`); `brightness` (stops), `color`, `range`, `skirt`, `size_params`, `shear`, `soft_x/y`, `shape`, cone angles |
| Light probes | `env_combined_light_probe_volume`, `env_light_probe_volume` | `box_mins`/`box_maxs`, `origin`, `angles` (yaw only), `light_probe_size_x/y/z`, `light_probe_atlas_x/y/z`, `lightprobetexture`, `lightprobetexture_dlshd`, `handshake` |
| Sky | `env_sky` | `skyname` (a `sky.vfx` material: `g_tSkyTexture`, `g_flBrightnessExposureBias`, `g_flRenderOnlyExposureBias`, `g_vTint`), `tint_color`, `brightnessscale`, `angles` |
| Fog | `env_gradient_fog` | `fogstart`, `fogend`, `fogfalloffexponent`, `fogmaxopacity`, `fogcolor`, `fogstrength`, `heightfog`, `fogstartheight`, `fogendheight`, `fogverticalexponent` |
| Exposure, tone curve, colour table | `post_processing_volume` with `master`, and its `.vpost` | `minexposure`/`maxexposure` (or the `log` ones), `exposurecompensation`; `m_toneMapParams`, `m_colorCorrectionVolumeData` (RGBA8, `m_nColorCorrectionVolumeDim` = 32 on all six) |

Read without an error on de_ancient, de_cache, de_dust2, de_inferno, de_mirage and de_nuke. de_ancient's own sky entity is off (below), de_mirage and de_dust2 have no gradient fog that is on; each has between 43 and 116 probe volumes. The example `environment` prints a map's.

**The sky of the map behind** (2026-12-31). A map's far hills and houses are a small map of their own, named by its `skybox_reference` (`targetMapName`) and packed by itself: `maps/prefabs/de_ancient/de_ancient_skybox.vpk` for de_ancient. All eleven maps looked at name one: de_ancient, de_ancient_night, de_anubis, de_cache, de_dust2, de_inferno, de_mirage, de_nuke, de_overpass, de_train and de_vertigo. Each of those small maps has an `env_sky` that is on. VRF loads the named map with the main one ([`SpawnGroupLoader.HandlePointPrefab`](https://github.com/ValveResourceFormat/ValveResourceFormat/blob/b995fe6e71df4738b40a9b4e908f98195601400e/Renderer/Renderer/World/SpawnGroupLoader.cs), the name in [`WorldLoader.GetSpawnGroupMapName`](https://github.com/ValveResourceFormat/ValveResourceFormat/blob/b995fe6e71df4738b40a9b4e908f98195601400e/Renderer/Renderer/World/WorldLoader.cs)) and puts its sky behind the picture before the main map's (`BackgroundFor` in [`Renderer.cs`](https://github.com/ValveResourceFormat/ValveResourceFormat/blob/b995fe6e71df4738b40a9b4e908f98195601400e/Renderer/Renderer.cs)); a sky that is off isn't shown ([`EnvSky.cs`](https://github.com/ValveResourceFormat/ValveResourceFormat/blob/b995fe6e71df4738b40a9b4e908f98195601400e/Renderer/Renderer/Entities/EnvSky.cs)). So the sky of the map behind counts first here too, and the map's own only where that one has none that is on or its package is missing (`Environment::read_sky_map`). The materials are in `pak01_dir.vpk`. Where it makes a difference:

| Map | Its own `env_sky` | In the map behind | `brightnessscale` | Turned by |
|---|---|---|---|---|
| de_ancient | `sky_hr_aztec_02_lighting`, off | `sky_hr_aztec_02_v1` | 1.0 | 70° |
| de_anubis | off | `sky_de_annubis` | 1.45 | 270° |
| de_vertigo | off | `sky_de_vertigo` | 2.0 | 247.5° |
| de_inferno | `s2_de_inferno_sky01`, brightness 0.5 | the same | 0.8 | 245°, as its own |
| de_mirage | `sky_de_mirage`, not turned | the same | 1.0 | 146.25° |

On the other six both are alike. Nothing else of that map is read, so its hills and houses aren't drawn. A turn of the `skybox_reference` itself isn't added to the sky's; it is 0 on all eleven. On de_ancient the glow in the sky then stands where the map's sun is, within 10 degrees (read off a picture). de_mirage's sky is a plain gradient without a sun, so its turn can't be checked that way and hardly shows.

On de_inferno four frames CS2 recorded say which of the two it shows. Light on screen (linear, all pixels of the sky, the median), CS2's divided by Sightline's:

| Tick | Sky, brightness 0.5 | Sky, brightness 0.8 | Bright surfaces |
|---|---|---|---|
| 30020 | 1.14 | 0.94 | 0.83 |
| 30120 | 1.17 | 0.94 | 0.87 |
| 30220 | 1.21 | 0.96 | 0.84 |
| 30320 | 1.24 | 0.99 | 0.88 |

With 0.8 the sky is 1 to 6 % too bright, and what else is bright in those frames 12 to 17 %. That fits an exposure under 1.0, which CS2 finds by itself and Sightline keeps fixed (§41.2); with 0.5 the sky would have to be the one thing CS2 shows brighter. The brightness only goes into the drawn sky: walls and reflections take theirs from the baked textures.

### 41.2 The light

- **Lightmaps.** `irradiance` (BC6H, 8192² with 2 mips) is the bounced and sky light at every surface with every lamp in it that is baked (`directlight` 1); the diffuse light is texture × occlusion, with no division by π. `direct_light_shadows` (8192²) holds how much of each baked light is *blocked*, one light per channel; the sun's is `bakedshadowindex`. Its format differs: BC7, ATI2N (de_inferno) or ATI1N (de_mirage, de_cache). `directional_irradiance` is only for normal maps and is skipped. ([`lighting_common.slang`, `lighting.slang`](https://github.com/ValveResourceFormat/ValveResourceFormat/tree/b995fe6e71df4738b40a9b4e908f98195601400e/Renderer/Shaders/common))
- **Sun.** `max(0, n·l)` × colour × (1 − blocked).
- **Lamps.** Most are baked; de_nuke has 15 of 174 that aren't and de_inferno 6. Leaving them out made the floor under one 2.4 stops too dark against a frame CS2 recorded, with the walls around it right. The beams are VRF's ([`SceneLight.cs`](https://github.com/ValveResourceFormat/ValveResourceFormat/blob/b995fe6e71df4738b40a9b4e908f98195601400e/Renderer/Renderer/SceneEnvironment/SceneLight.cs), [`lighting_barn.slang`](https://github.com/ValveResourceFormat/ValveResourceFormat/blob/b995fe6e71df4738b40a9b4e908f98195601400e/Renderer/Shaders/common/lighting_barn.slang)): a light through a rectangle, spread, slanted, with soft edges, its brightness counted 100 units in front of it. A grid of 64-unit cells names the lamps that reach a place, so only pixels near one pay. Patterns ("cookies") and the moving shadows of `directlight` 2 are left out.
- **Probes.** Six ambient-cube faces (+X, +Y, +Z, −X, −Y, −Z) stacked in the depth of a BC6H volume texture; the sun's shadow is in a second one a sixth as deep. The light is Σ face × n² over the three faces the normal points to, looked up half a probe inside the box at most. Volumes only ever turn about the vertical.
- **Which one lights what.** A draw call with `m_bHasBakedLightingFromLightMap` uses the lightmap. Everything else uses the volume whose `handshake` its scene object names, and what an entity places (props, players, weapons) uses the finest volume it stands in. That last rule is Sightline's; the game's isn't known.
- **Tone.** Exposure, then the "Uncharted 2" curve with the map's numbers (× 2.8 in front, divided by its value at the white point), then the 32³ table over the sRGB result, all in the material's own shader. So the viewport, the key preview, the Angles tiles and add-ons' pictures match without HDR targets or a post pass ([`post_processing.slang`](https://github.com/ValveResourceFormat/ValveResourceFormat/tree/b995fe6e71df4738b40a9b4e908f98195601400e/Renderer/Shaders)).
- **A straight tone curve.** de_nuke's `.vpost` turns the curve off with numbers that make a line (shoulder 0, linear strength and angle 0.001, toe 1, white 1.5 stops) and leaves the look to its table. The line runs below zero and its white with it, so a check for a positive white point throws the map's own numbers away.
- **Exposure is fixed.** The game measures the picture and moves between the map's bounds. Sightline takes 1.0 and bounds it the way VRF does: under the minimum gives the minimum, anything else at most the maximum (de_nuke's range is 1.0 to 0.85, so 0.85).

### 41.3 Which texture coordinate is the lightmap's

Source2Viewer writes a draw call's two-component `TEXCOORD`s as `TEXCOORD_0`, `_1`, … in the order of its vertex buffers' fields, and drops the names ([`GltfModelExporter.Mesh.cs` at 21.2, L396-426](https://github.com/ValveResourceFormat/ValveResourceFormat/blob/b995fe6e71df4738b40a9b4e908f98195601400e/ValveResourceFormat/IO/Gltf/GltfModelExporter.Mesh.cs#L396-L426)). It also multiplies the lightmap UV by the world's scale already.

- `CTRL.embedded_meshes[].m_vertexBuffers[].m_inputLayoutFields[]` has the layouts. On de_inferno the lightmap's field has `m_szShaderSemantic` = `LightmapUV`.
- de_nuke's layouts have no such labels. There the material's input signature (`INSG`, `m_elems[]`) says it: the element named `vLightmapUV` has `m_nD3DSemanticIndex` 3, and that is the field to take.
- On both maps it is always the *last* two-component set, so `map_mesh` keeps the last set next to `TEXCOORD_0`, and a draw call whose lightmap set isn't that one is lit by probes instead.

### 41.4 Tints

- A draw call has `m_vTintColor`, a scene object `m_vTintColor`, an aggregate's fragment its own (`m_aggregateMeshes[].m_vTintColor`, 0-255), an entity `rendercolor`. They multiply. A glb node is matched to its scene object by model name and place (within half a unit), since the glb holds neither.
- **A thing with a skeleton** (de_nuke's four swinging doors and three vents, a fan and one more on de_inferno) has its mesh node at the glb's origin and stands where its skeleton does, as glTF has it. So its place is its first joint's (`map_textures::stands`). Without that no scene object matched, and the doors were left in their texture's own light grey, in the light of the map's origin. Their orange is the entity's `rendercolor` (255 153 0 and 223 149 32) on a `csgo_complex` material with `F_TINT_MASK`; the door's model has no material groups, and the entity asks for no skin.
- `csgo_environment` and `csgo_environment_blend` take the tint's hue and keep the texture's brightness (`ColorizeTint`), only where the material's mask is. The others multiply (`g_flModelTintAmount`), where `g_tTintMask` lets them.
- Vertex paint (`COLOR_0`): the environment shaders use it by its alpha; `csgo_complex` and the overlays multiply by it as it is, and all zeros means unpainted. The blend paint comes out of the exporter as `_TEXCOORD_4`.

### 41.5 Recolouring and layers

`sightline_source2::look` has the rules by shader, each with its VRF file. In short: contrast, saturation, brightness and a tint as two colour matrices per layer (`MatrixColorCorrect2`, `MatrixColorTint2` in [`VfxEvalFunctions.cs`](https://github.com/ValveResourceFormat/ValveResourceFormat/blob/b995fe6e71df4738b40a9b4e908f98195601400e/ValveResourceFormat/Serialization/VfxEval/VfxEvalFunctions.cs)), about the colour texture's average, which is the reflectivity in its header; the texture's own scale, turn and offset; and for two layers, whichever's height texture reaches further, moved by the paint (`GetOldBlend`; no material on either map sets `F_USE_NEW_BLENDING`).

One smaller thing the pictures showed: **surfaces that lie on others** (signs, stripes, logos: `F_DEPTH_BIAS`, or the material's `overlay` attribute) are modelled in the wall's own plane or a hair behind it. They need a depth bias or they flicker or sink in.

**Water** (`csgo_water_fancy`) has no colour texture. Its colour is in its numbers, and `ShadeWater` in [`csgo_water_fancy.frag.slang`](https://github.com/ValveResourceFormat/ValveResourceFormat/blob/b995fe6e71df4738b40a9b4e908f98195601400e/Renderer/Shaders/csgo/csgo_water_fancy.frag.slang) says how: what lies under the water fades with depth *d* (in hundreds of units) by `exp(-d × (1 - g_vWaterDecayColor) × g_flWaterDecayStrength)`, and `1 - exp(-d × g_flWaterFogStrength)` of `g_vWaterFogColor`, faded the same way, takes its place at four times the light a surface would get. `g_flWaterFogShadowStrength` is the part that is lit like a surface instead. `Material::water` does that sum. Waves, foam, floating dirt, caustics and reflections are left out.

The game takes the depth from the picture behind the water, which one pass doesn't have. So the depth is Sightline's own choice: where 1/e of the light gets through, by the luminance of the material's own decay and fog. Whoever made the water set those strengths for the depth it has, and it fits the maps, where a line straight down from the water was measured in the glb:

| Material | Assumed depth, units | Measured, units | Colour (linear, × the light) | Covers |
|---|---|---|---|---|
| `nuke_water`, de_nuke's pool | 150 | 262 | 0.20, 1.11, 1.88 | 83 % |
| `hr_aztec_water_shallow`, de_ancient | 25 | about 18 | 0.02, 0.02, 0.01 | 79 % |
| `inferno_fountain`, de_inferno | 57 | about 21 | 0.04, 0.10, 0.06 | 70 % |

So the pool is cyan as in CS2's frames, and the fountain is cloudier than it should be. de_ancient hasn't been looked at.

**Other materials without a `g_tColor`** (all on de_nuke, de_inferno, de_cache, de_mirage, de_dust2 and de_ancient): `csgo_glass` shows its dust texture, as opaque as `g_flTranslucencyRemap` says, and lamp glass is the same shader; `csgo_black_unlit` (`dev/black_simple`) is black; `csgo_effects` isn't drawn. On de_nuke two surfaces stay unknown, so grey: `dev/reflectivity_30` is in `game/core/pak01_dir.vpk`, which Sightline doesn't open.

### 41.6 A map CS2 has changed since its glb was made

The lightmap's coordinates are in the glb, the lightmap in the installed VPK. CS2 relights a map with most updates to it (de_inferno, de_mirage and de_cache on 2026-12-17), and then the coordinates point at the wrong places: blotches of light and shadow all over. `map_import::is_outdated` tells: by the import's record of the VPK, else by which file is newer. An outdated map gets its light from the probes, which are placed in the world and always fit, and reads no lightmap. The Map chip reads "de_inferno · outdated" and offers Import again.

**Its pieces have other names too.** The compiler numbers the merged pieces afresh, so a name in the old glb can mean another piece in the new package: a wall in the wrong stone, a sign's arrow on a facade, plain white where a name is gone. The glb gives a piece's number of indices, and so does its draw call (`m_nIndexCount`). A box can't be compared, since the exporter gives every fragment its whole group's. On a de_inferno glb from before 2026-12-17, of 6,192 fragments:

| Fragments | Triangles | |
|---|---|---|
| 2,008 | 1.86 M | same size under the same name |
| 1,884 | 1.31 M | that size elsewhere in the same group |
| 2,300 | 5.12 M | no piece of that size left |

Of 412 other pieces (`n0_lr0_c18_s_cb_mesh`) 298 had moved, mostly by one in the cluster's number; the 128 placed models were all as before. So for an outdated map only (`Resolver::resolve_older`, tests beside it):

- Same name and same size: what the name says. Placed models always count as this.
- A fragment of another size: the piece of that size in its group; if several, or none, the material and tint most of the triangles have.
- Another piece: the one named the same but for its numbers, by size. One that wasn't merged (`…_nomerge44_inferno_tile_floor_03_b`; the compiler cuts the material's name at 23 letters) else gets what its like have.
- A decal (`…_mesh_overlay…`) that isn't the same piece isn't drawn: none is calmer than a wrong one.
- What is still unknown is grey, in the map's light. That goes for a current map's surfaces too when their material can't be read or has no look (§41.5); they used to be white.

Its light has two rules of its own, since probes stand some way apart and some are inside walls, where it is dark. A piece uses the finest volume that holds two thirds of its box's corners and middle (`volume_around`), not the one at its middle; and each point is looked up one probe in front of its surface (`LitBy::InFrontOf`). Next to four frames CS2 recorded on de_inferno the outdated map shows the right materials; what is missing is the lightmap's detail, above all the sun's sharp shadows, some tints (a yellow house is grey) and the decals.

**Import again** (`map_import`, `ImportJob::again`) exports into the scratch folder, checks the new glb, swaps it in and has it read again, with the first import's limits and disk rule. Until the swap the old map stays in use, and a failed or cancelled import changes nothing. If the swap itself fails, every file moved aside is moved back, the map first (`put_back`), and if the map can't be, the message gives the name it has now. Only a map that Sightline installed and nobody changed since is replaced. Any other is renamed to `<map>.kept-<unix secs>.glb`, with its `_physics` and `_world_physics` files, and the chip says so, with its size. That includes every map imported before 0.1.5, which wrote no records. The lookup by map name takes `<map>.glb` only, in 0.2.0 as well, so neither sees the kept file. Bevy hands out a file it still has loaded, so the scene first lets go of the old map and asks for the new one once the asset server has forgotten the path (`scene::wait_for_map`). The CLI may use its 6 GiB while a map is loaded.

### 41.7 Sightline's own choices: the darkest surface, and fog from high up

**Black surfaces.** On a current de_inferno a follow camera at tick 30000 showed pure black: "Over the shoulder" 100 % of the picture, "High shoulder" 76 %, "Chase" 30 %. That isn't a fault: the lightmap coordinates are right and the texels under them are 0 to 3 of 255. The camera stands 2.5 to 13 units from the inside of a gap 5 to 16 units wide, where no player's eye gets and no light does either; the game's own camera would show black too. Where players look nothing is that dark. Of 3,831 rays from living players' eyes on both maps, 3 hit a texel of exactly 0, none one of 1 to 13, and 0.2 % one of up to 20.

So surfaces have a least light (`lift_black` in `map_look.wesl`), 0.03 linear, about half the darkest a player sees: enough to tell shapes, up to 4 times as much on a surface nearer than half a player's width (which only a camera can be), and less the more it is seen edge on. It only fills up to that level, so it leaves everything lighter as it is. On four player views from the ground at most 0.03 % of the pixels moved by more than 2 of 255.

**Fog from high up.** `env_gradient_fog` counts the distance from the camera, so the game's own numbers do give haze over a whole map seen from above: 4 of 255 on average in de_inferno's opening view, a visible blue veil. They were set for players. The fog is therefore whole up to 1,000 units above the highest place a player starts (`info_player_terrorist`, `info_player_counterterrorist`), gone 1,000 higher, and smooth between. Views from the ground stay exactly as they were. The other side of it: a path camera up there shows less haze than CS2 records.

### 41.8 What is still different from the game

Left out, roughly by how much it shows: normal maps, reflections and highlights on what §41.11 leaves out, the shadows of the sun's moving cascade other than the players' (§41.9; the baked shadow is softer and has no wire fence in it), the 3D skybox (hills, cooling towers), automatic exposure, bloom, light shafts and other `csgo_effects` surfaces, lamp patterns, texture details and a blend's third layer and border tint, blood and bullet holes.

Under the horizon the sky darkens to the viewport's backdrop. That is Sightline's own choice: the game never shows it, and on de_inferno it is glaring white.

### 41.9 The shadows of players and what they hold

The baked light has nothing in it that moves, so players looked as if they floated. CS2 draws them into the sun's shadow map. Sightline draws no shadow map: a second pass over the map's depth is what weaker GPUs can't spare, and the baked light says already where the sun reaches. The map's one pass works the shadows out from a rough body (`map_look/bodies.rs`, `past_bodies` in `map_look.wesl`):

- **The body** is the game's own: a model's hitboxes, 19 capsules on its bones (`m_hitboxsets[0].m_HitBoxes[]` in the model's `DATA`: `m_sBoneName`, `m_vMinBounds` and `m_vMaxBounds` as the capsule's ends, `m_flShapeRadius`, `m_nShapeType` 2; [`Hitbox.cs`](https://github.com/ValveResourceFormat/ValveResourceFormat/blob/b995fe6e71df4738b40a9b4e908f98195601400e/ValveResourceFormat/Resource/ResourceTypes/ModelData/Hitbox.cs)). The bone names there differ from the skeleton's in case only (`leg_upper_l`, `leg_upper_L`). They sit on the posed bones, so the shadow walks as the player does. A model without them, and a player drawn as a capsule, throws the hull's shadow. What a player holds is cut across its length into five parts, each a rod as thick as the part.
- **The sun**: a pixel the sun reaches looks along the ray to the sun for the rod nearest to it. The edge widens with the distance to the rod by half the sun's width in the sky (`angulardiameter` of `light_environment`: 0.4° on de_nuke, 0.3° on de_inferno). This takes from the sun's part of the light only, which the lightmap has already made nothing in the shade, so nothing is darkened twice.
- **The baked light** loses what the rods nearby hide of the surface's view, each taken as a ball at its nearest point, fading out 0.9 m from the body. That grounds a player who stands in shade, where there is no sun to take.

All bodies are in one 64 x 96 half-float texture, written when something moved: per body its rods, and a plan of the map seen along the sun, whose 2 m cells name the bodies that can matter there (it repeats every 128 m). A pixel with nobody near reads one texel and is done. All views read the same texture, so the Angles tiles, the key preview and its Pop out show the same shadows. A player looked out of is hidden from that camera only and keeps their shadow.

Sightline's own choices, not the game's: the 0.9 m; an edge at least 2 cm soft either way; the hidden share counting up to double on floors, as baked light comes more from above than from all sides alike; at most 32 bodies and 31 rods each. Left out: players throw no shadow on themselves or each other, bodies and dropped weapons none at all, and lamps no sharp ones. Without map light or with map textures off there are no shadows.

### 41.10 What it costs (measured 2026-12-30)

Measured before §41.7 and the rules for an outdated map were added, which cost a few instructions a pixel. The times with everything are under "The RTX card, everything together", below.

RTX 4070 Ti, release build, 1920x1080 window, no vsync, drawing every frame, 1,500 frames a view after everything had loaded; the middle of three runs each, `origin/main` 94d0bab and this version taking turns. Player views are the first living player of each side at tick 30000; the grid is the Angles grid's eight pictures. GPU time is from two more runs with Bevy's render diagnostics on, summed over the passes.

| Map, view | Median ms | Slowest 1 % ms | GPU ms |
|---|---|---|---|
| de_nuke, opening view | 4.69 → 4.47 | 6.2 → 6.3 | 1.06 → 1.23 |
| de_nuke, player, T | 4.94 → 4.57 | 7.7 → 7.1 | 1.18 → 1.18 |
| de_nuke, player, CT | 4.64 → 4.18 | 6.2 → 5.8 | 0.97 → 1.04 |
| de_nuke, Angles grid | 11.26 → 10.85 | 16.2 → 16.0 | 2.90 → 2.58 |
| de_inferno, opening view | 4.41 → 4.35 | 6.9 → 6.8 | 1.15 → 1.28 |
| de_inferno, player, T | 4.70 → 4.65 | 6.1 → 6.1 | 0.82 → 0.91 |
| de_inferno, player, CT | 4.44 → 4.25 | 7.1 → 6.3 | 1.14 → 1.29 |
| de_inferno, Angles grid | 10.81 → 9.93 | 17.9 → 17.5 | 2.67 → 2.44 |

| Map | Start to textured map, s | Peak private memory, MB | Graphics memory, MB |
|---|---|---|---|
| de_nuke | 1.3 → 1.5 | 2213 → 2367 | 855 → 1111 |
| de_inferno | 2.7 → 3.3 | 4278 → 4599 | 1405 → 1405 |

**On a weaker GPU** (Apple M1 Pro, Metal, the same views and window, the median in ms of 500 to 1,500 frames; no GPU times there). The RTX card hid two faults of the shader that this one shows, both mended (two views are the same to the pixel before and after; in the Angles grid 1 % of the pixels moved, nearly all by 1 of 255):

- `discard` stood in every material's shader behind a flag. A shader that may leave a pixel out can't have hidden surfaces skipped before it runs. It is now compiled in only for materials with holes (`MAY_DISCARD`, which Bevy sets for `AlphaMode::Mask`).
- The material's 700 bytes were copied for every vertex and pixel. They are now read in place, through a pointer.

| Map, view | 94d0bab | Before | Mended | With players' shadows |
|---|---|---|---|---|
| de_inferno, opening view | 8.0 | 16.6 | 11.4 | 12.2 |
| de_inferno, player, T | 4.7 | 6.8 | 5.2 | 5.2 |
| de_inferno, player, CT | 5.7 | | 8.2 | 8.8 |
| de_inferno, Angles grid | 18.5 | | 25.4 | 27.2 |
| de_nuke, opening view | 6.0 | | 7.3 | 7.4 |
| de_nuke, player, T | 5.3 | | 6.3 | 6.5 |
| de_nuke, player, CT | 4.8 | | 5.0 | 5.0 |
| de_nuke, Angles grid | 21.1 | | 27.4 | 28.5 |
| de_inferno, close to a player in the sun | | | 5.1 | 5.1 |
| de_nuke, close to a player in the sun | | | 5.7 | 5.7 |

The first numbers from this Mac, taken while the look was built, were compared only with the version it was picked from (the column "Before"), not with 94d0bab; that column came later. The RTX card was timed again on 2026-12-31, below.

About 1 ms of the difference to 94d0bab is there for every picture drawn, also in a 640x360 window (5.1 → 6.2) and for a good part also with a shader that only reads the colour texture, so eight times in the grid. It goes with the textures bound: the same window took 6.7 ms with groups of 32 textures instead of Bevy's 64 on macOS, and 12.0 to 12.3 without groups (Bevy's number elsewhere, 2,048, gives the same on a Mac, because it isn't used: Bevy counts a material's textures as samplers too, over a dozen here, and that many times 2,048 is over the 1,024 a Mac allows), and wgpu announces every texture of a group to Metal again whenever the group is bound. The RTX card shows nothing of it: no view's frame takes measurably longer there than 94d0bab's (below). The rest is per pixel, about 0.5 ms for each further texture read at this size, which is also what the shadows cost where nobody is near. Their texture is 48 KiB. The first table for the RTX 4070 Ti, above, is from before the two mends and the shadows; the last one, below, is with them.

So on a Mac a material's textures and samplers together, times 64, have to stay within 1,024 ([`sampler_binding_count`](https://docs.rs/bevy_render_macros/0.20.1/src/bevy_render_macros/as_bind_group.rs.html)): a 17th in `MapLook` would give every material a set of its own there.

**One vertex layout** (2026-12-31). Bevy draws in groups, one for each pipeline, set of textures and block of meshes, and does some work on the processor for each group, view and frame. A pipeline is also split by the attributes its meshes have, and the exports differ there: only blended map surfaces had the layer blend, and what hangs on a skeleton came with or without tangents, a second UV set and face shapes. None of that is drawn or moved (no exported clip moves a face, and every resting weight is 0). So every map mesh has the blend now, zeros where the file has none, and what hangs on a skeleton keeps place, normal, texture coordinates, joints and weights only (`map_mesh::skinned`). Groups a frame where one set holds all textures, as on Windows (counted on the Mac by leaving the set out of the count), and the median ms of a frame on the M1 Pro (two runs each, the programs taking turns; a range where the runs differ):

| Map, view | Groups | M1 Pro, ms |
|---|---|---|
| de_inferno, opening view | 10 → 6 | 12.1 → 11.8 |
| de_inferno, player, T | 6 → 5 | 5.0-5.1 → 4.6-4.7 |
| de_inferno, player, CT | 9 → 6 | 8.7 → 8.2 |
| de_inferno, Angles grid | 74 → 47 | 27.3 → 26.2 |
| de_nuke, opening view | 8 → 5 | 7.4 → 7.2-7.4 |
| de_nuke, player, T | 8 → 5 | 6.4 → 6.3 |
| de_nuke, player, CT | 8 → 5 | 5.0 → 4.8-4.9 |
| de_nuke, Angles grid | 72 → 45 | 28.3 → 26.7 |

The single views are the same but for 5 pixels in a frame at most, the grids but for 550 to 2,250 of 2 million, up to 39 of them by more than 4 of 255 (this and the change of the sky's order together). The blend takes 4 bytes a vertex, about 30 MB of graphics memory on de_inferno and 17 on de_nuke (worked out, not measured); what is on a skeleton takes less than before. The RTX card's times are below.

**The shadows close by** (2026-12-31). The RTX card was timed again with the mends and the shadows: every view's frame time is below 94d0bab's, but de_inferno's T view took the GPU 0.86 → 1.10 ms, 28 % more, with a map file imported before a game update (23 % with a fresh one). That view looks out of a player who stands beside a wall: their own body, hidden from the view, and their weapon are near a fifth of it, and each such pixel looks at all 24 rods. On the M1 Pro, where the difference shows only in a 3840x2160 window (the mean in ms, as fast and slow frames take turns there):

| de_inferno, player, T | ms |
|---|---|
| Without shadows | 8.50 |
| As first built | 10.00 |
| The sun's part worked out after the lamps instead of before | 9.67 |

A value kept through the lamps' loop costs every pixel, near a player or not, so the other views gained too: 0.2 to 0.4 ms at that size, up to 0.3 ms in the usual window. What is left can't be had for nothing: reading the plan is 0.28 ms, looking at the bodies it names 0.16 and the rods 0.6, in proportion to their number. Without a gain worth its code, or slower: plan cells of 1 m (0.05 ms), the plan read earlier or from another texture, several rods read at once, numbers worked out beforehand, and leaving out the baked shadow on surfaces that face away from the sun. Sharing the rods among the four pixels of a square took 0.4 ms off, but left squares under a shoe. On the RTX card, with the changes after it, that view now takes 0.93 ms with a fresh map file (9 % over 94d0bab); with the old file it gained nothing (1.10 before, 1.12 now).

**The RTX card, everything together** (2026-12-31): the mends, the shadows, the sky, one vertex layout and, in the last number of each, shine with fewer kinds of material (§41.11). The same card and runs as in the first table, but a window of 1936x1119 with a 3D view of 1396x887 (1344x887 for the grid), the interface of 94d0bab in all three programs, and the programs taking turns; the middle of three runs each, except the GPU times of de_nuke and of the old file, which are one run. 94d0bab → without shine → with shine:

| Map, view | Median ms | GPU ms |
|---|---|---|
| de_inferno, opening view | 4.17 → 4.05 → 4.12 | 1.17 → 1.32 → 1.30 |
| de_inferno, player, T | 4.78 → 4.73 → 4.60 | 0.85 → 0.93 → 0.96 |
| de_inferno, player, CT | 4.15 → 4.17 → 4.13 | 1.16 → 1.31 → 1.31 |
| de_inferno, Angles grid | 10.69 → 9.20 → 9.50 | 2.59 → 2.41 → 2.43 |
| de_inferno from before a game update, opening view | 4.22 → 4.16 → 4.08 | 1.14 → 1.38 → 1.31 |
| the same, player, T | 4.82 → 4.50 → 4.59 | 0.86 → 1.12 → 1.15 |
| the same, player, CT | 4.19 → 4.18 → 4.12 | 1.15 → 1.28 → 1.30 |
| the same, Angles grid | 10.81 → 9.15 → 9.36 | 2.60 → 2.46 → 2.65 |
| de_nuke, opening view | 4.68 → 4.35 → 4.54 | 1.02 → 1.17 → 1.22 |
| de_nuke, player, T | 4.99 → 4.44 → 4.54 | 1.18 → 1.19 → 1.29 |
| de_nuke, player, CT | 4.60 → 4.45 → 4.32 | 0.95 → 1.00 → 0.96 |
| de_nuke, Angles grid | 11.06 → 10.00 → 10.76 | 2.82 → 2.66 → 2.82 |

| Map | Start to textured map, s | Peak private memory, MB |
|---|---|---|
| de_inferno | 2.8 → 3.4 → 3.1 | 4256 → 4660 → 4834 |
| de_inferno from before a game update | 2.7 → 3.1 → 3.4 | 4302 → 4381 → 4413 |
| de_nuke | 1.5 → 1.5 → 1.7 | 2153 → 2291 → 2361 |

No view's frame takes longer than 94d0bab's beyond what runs of one program differ by, and the grids are 3 to 15 % faster. The slowest 1 % goes both ways by up to a fifth, no more than between runs of one program. The GPU has at most 21 % more to do, but for the T view with the old map file (30 % without shine, 34 % with it), which a new import mends. The highest memory of any run was 5,017 MB, on de_inferno with shine.

Windows' counter of graphics memory grows in blocks of 256 MB; the light itself is 124 MB on de_nuke and 135 MB on de_inferno, and the extra masks and layers 35 and 80 MB.

**Drawing is bound by the CPU here**, with 6,000 to 9,000 map meshes: a frame is 4 to 5 ms and the GPU has about 1.2 ms of it. What paid for the look:

- `apply_textures` went over every map primitive in every frame, because the UI touches `SceneView` each frame and `is_changed` says so. It now compares the switch itself. About 1 ms.
- Bevy sorts lights into a grid per camera even when a scene has no point lights, on the GPU by default (`GlobalClusterSettings`). `ClusterConfig::Single` and no GPU clustering leave it out.
- The camera that carries egui had the default 4x MSAA, so the finished picture was copied into a multisampled target first. `Msaa::Off` on that camera.
- Every map mesh has the same vertex attributes, so there is one pipeline to bind instead of one per combination, and normals and lightmap coordinates are packed (`compress_normals`, `compress_uv1`).
- Textures are read on up to six threads (`MaterialSet::fetch`): the map's share of the job fell from 2.9 to 1.9 s on de_inferno and from 1.5 to 1.05 s on de_nuke, with pixel-identical pictures.

On a weak GPU the balance turns: the single views cost the GPU 0 to 16 % more than before (at most 0.17 ms here), the Angles grid about 10 % less.

Checked too: without bindless textures and on DirectX 12 the picture is right (DirectX 12 with the same private memory as before, not timed); a GPU without BC6H gets the plain look. Idle still falls to four frames a second, with the same CPU use as before.

### 41.11 What shines: roughness, metal and the map's own cube maps (built 2026-12-30)

Without this metal is plain grey paint: on de_nuke 4,913 of 8,581 draw calls have some metal in them. The game adds, to the light a surface scatters, the light it mirrors from around it (cube maps placed in the map) and the sun's highlight. `map_look.wesl` does both in the same one pass. The formulas are VRF's: [`pbr.slang`](https://github.com/ValveResourceFormat/ValveResourceFormat/blob/b995fe6e71df4738b40a9b4e908f98195601400e/Renderer/Shaders/common/pbr.slang), [`envmap.slang`](https://github.com/ValveResourceFormat/ValveResourceFormat/blob/b995fe6e71df4738b40a9b4e908f98195601400e/Renderer/Shaders/common/envmap.slang), [`lighting.slang`](https://github.com/ValveResourceFormat/ValveResourceFormat/blob/b995fe6e71df4738b40a9b4e908f98195601400e/Renderer/Shaders/common/lighting.slang), [`SceneEnvMap.cs`](https://github.com/ValveResourceFormat/ValveResourceFormat/blob/b995fe6e71df4738b40a9b4e908f98195601400e/Renderer/Renderer/SceneEnvironment/SceneEnvMap.cs).

**The switch.** `map_look::SHINE` is a constant in the source, and there is no button for it. Off, no shader has the code, no texture more is read, and four pictures were the same to the pixel as before it was built. On, only materials that mirror something get the shader with it (`SHINE` as a shader definition, like `MAY_DISCARD`).

**Where the numbers are**

| What | Where |
|---|---|
| Roughness | the blue of the normal texture (`g_tNormal`, `g_tNormal1`, `g_tLayer1NormalRoughness`); the environment shaders move it by `g_fTextureRoughnessContrastN` and `g_fTextureRoughnessBrightnessN` |
| Metal, environment shaders | the alpha of `g_tHeightN`, unless `g_bMetalnessN` is off |
| Metal, `csgo_complex` and `csgo_simple` | with `F_METALNESS_TEXTURE` the colour's alpha, or the green of `g_tMetalness` where that alpha is the material's holes; else the number `g_flMetalness` |
| `csgo_lightmappedgeneric` | mirrors only with `F_SPECULAR_INDIRECT` |
| Cube maps | `cubemaptexture` and `array_index` of `env_combined_light_probe_volume` and `env_cubemap_box`: one BC6H array a map, 256 texels a side, 7 mips; 116 cubes on de_inferno, 93 on de_nuke |
| Which one | the box (`box_mins`, `box_maxs`, `origin`, `angles`) that holds the place; where several do, the higher `indoor_outdoor_level`, then the smaller |
| The light a cube holds | the array's extra data of type 5 (`CUBEMAP_RADIANCE_SH`): 27 numbers a cube, nine each for red, green and blue |

**How it is put together**

- The mirrored ray is followed to the wall of its box and looked up from the box's middle, blurred by roughness (mip √roughness × 5).
- A cube map stands for a whole room. What it gives is scaled down where less light reaches the surface than the cube map holds towards the same side (`min(luminance of the baked light / light of the cube, 1)`). Without that dark corners glow.
- Under the lightmap, non-metals go from the cube map to the lightmap's own light between roughness 0.2 and 0.3, as in the game.
- What is mirrored is taken from what is scattered. Metal scatters nothing and mirrors in its own colour.
- The boxes and a grid of 96-unit cells naming up to four of them go into the small table the lamps are in already, so a pixel looks at one box, mostly.
- The roughness texture takes the place of the second layer's colour, which one-layer materials have no use for, and the numbers sit in unused parts of the material's block. So the cube maps are the only new texture bound.

**Sightline's own choices**

- *Which materials mirror* (`settle_gloss`): those with an average roughness under 0.4 or an average metal over 0.05, by the averages in the textures' headers (within about 0.1 of the texels' own mean on both maps). A non-metal under the lightmap shows no cube map from 0.3 on, and a texture is smoother in places than on average.
- Cube maps are read at 64 texels a side, roughness at 512.
- Two-layer materials take each layer's average roughness, as both textures of the layers are in use.
- The table of how much a surface mirrors is replaced by [Karis' fit](https://www.unrealengine.com/en-US/blog/physically-based-shading-on-mobile), which needs no texture.

**Checked.** With every surface made a mirror for a test, reflections lie where they belong: the red shop on its own side of the street and on the wall across from it. Distance from the eight frames CS2 recorded (mean colour difference, less is closer): de_inferno 5.6, 4.9, 5.1, 5.9 → 5.6, 4.9, 5.1, 5.5; de_nuke 27.7, 16.4, 15.3, 12.4 → 26.0, 15.2, 14.7, 11.9. The bright patch on de_nuke's lower floor lies nearly where CS2 has it. An outdated map stays calm.

**Left out:** bumps in the mirrored picture (that takes the normal maps, which are in the same textures), highlights of lamps, soft edges between two boxes, and any shine on players, weapons, glass, water, overlays and other see-through things. The lightmap's faint reflection on rough surfaces is left out for materials that don't mirror. A metal door near a lamp that isn't baked is therefore a little too dark.

**What it costs** on the M1 Pro of §41.10, 1920x1080, median ms of 500 frames, the three taking turns:

| Map, view | Before | Built in, off | On | On, materials sorted |
|---|---|---|---|---|
| de_inferno, opening view | 12.2 | 12.4 | 12.8 | 12.2 |
| de_inferno, player, T | 5.1 | 5.2 | 6.1 | 5.1 |
| de_inferno, player, CT | 8.8 | 8.5 | 9.1 | 8.7 |
| de_inferno, Angles grid | 27.2 | 27.4 | 28.1 | 26.8 |
| de_nuke, opening view | 7.6 | 7.4 | 9.7 | 9.6 |
| de_nuke, player, T | 6.5 | 6.2 | 7.6 | 7.3 |
| de_nuke, player, CT | 5.1 | 5.0 | 5.6 | 5.0 |
| de_nuke, Angles grid | 28.5 | 27.5 | 32.6 | 31.8 |

So with the materials sorted (below) nothing on de_inferno against "Before", and up to 2.0 ms in single views of de_nuke, where most of the picture is metal. In de_nuke's opening view about 0.9 ms of it is finding the box and the ray's wall, 0.3 the cube map and 0.2 the roughness (measured with those parts of the shader left out); the rest is arithmetic. On the RTX 4070 Ti (2026-12-31, materials sorted, the middle of three runs with and without shine; a build with the new interface, so a 3D view of 1396x836, and a de_inferno map file from before a game update, §41.10) shine took the GPU 0.02 to 0.04 ms more in de_inferno's single views and 0.03 to 0.10 in de_nuke's, and 0.11 and 0.14 in the grids. The frame time there is the processor's: nothing in de_nuke's single views (-0.07 to 0.01 ms) and 0.15 in its grid, but on de_inferno 0.19 in the opening view (4.26 → 4.45), 0.23 in the CT view (4.16 → 4.39) and 0.83 in the grid (9.87 → 10.70).

"Off" isn't quite "Before", by up to 0.3 ms in a single view and 1.0 in the grid, mostly to the good, though the pictures are the same to the pixel. **Such differences come from how `MapLook` is declared, and aren't understood.** One more plain `bool` in the struct, which only repeated whether the cube maps were there, cost de_nuke's opening view 0.9 ms and its grid 2.2 ms with shine on or off, and made de_inferno's opening view 0.6 ms faster; it is the same in every run. The binding for the cube maps alone, and one more value in the pipeline's key alone, change nothing. So on this Mac time any change to that struct before believing a millisecond.

**Materials are sorted by kind** (`map_look::sort_by_kind`). As first built, de_inferno's Angles grid had 6 to 11 late frames in a hundred (over 4 ms late), where "Before" had one at most; its slowest 1% took 40 ms at a median of 28, against 29 to 30 at 27. The marks of each frame's steps showed why:

- Bevy draws in groups, one for each pipeline, each set of textures and each block of meshes, and writes small buffers for every group, view and frame. A set holds [64 textures on a Mac and 2048 elsewhere](https://docs.rs/bevy_render/0.20.1/src/bevy_render/render_resource/bindless.rs.html), so on a Mac the map has over 20. Sets are filled in the order new materials come out of a hash set, so nearly every set held shiny and plain materials, and each made a group: 720 a frame in the nine views, against 471 before.
- That step took 13 ms instead of 8, submitting 11.4 instead of 9.6, and the render thread no longer waited for the screen's next buffer (6 ms before, 0.1 after). So nothing was left to make up for a hiccup (that this is why frames were late is inferred, from the late frames going away with the groups). Memory wasn't it: nothing was swapped during a run.
- The timer showed more than was late: it sits at the end of the main thread's work, which now overlapped with that step. In some frames the main thread helps with it and gets done 10 to 13 ms later, and the next frame is as much shorter.

Sorted, there are 384 groups, the render thread waits 9 ms again, and the slowest 1% is at 29 (one run of four: 32). The sorting isn't behind `SHINE`. With shine off the grids take 26.2 and 26.8 ms, and the opening views are the same to the pixel. In the grids a few hundred of 2 million pixels change a little (up to 35 by more than 4 of 255), as where two surfaces lie in each other the order decides which shows. The eight frames score the same. On Windows each map fits into one set (de_inferno names 1,075 textures of 2,048 with shine, de_nuke 1,028), so there the sorting has nothing to save.

**Fewer kinds of material** (2026-12-31). What shine cost the processor on the RTX card (above) goes with groups too, though there is one set: it split nearly every kind of material into one that shines and one that doesn't, and each is a pipeline. Groups as Windows draws them, counted, without and with shine: de_inferno 10 → 15 in the opening view, 9 → 14 for CT, 6 → 9 for T, 74 → 111 in the grid; de_nuke 8 → 12, 8 → 9, 8 → 12 and 72 → 103. Against the frame times of six pairs of runs on the card that is a correlation of 0.93, at about 17 µs a group. That the groups are the cause is inferred from it, and from two of Bevy's steps for each group on the graphics card having grown by as much as the groups did.

So only the kind that fills the picture, opaque and one-sided on the map, keeps two shaders. Everything else (double-sided, with holes, see-through, overlays, players and weapons) has the cube maps bound whether it shines or not, and a flag, `SHINES`, tells the shader. With that and the one vertex layout of §41.10 there are fewer groups with shine than there were without:

| Map, view | Groups, shine | M1 Pro, ms |
|---|---|---|
| de_inferno, opening view | 15 → 7 | 12.5-12.6 → 12.2 |
| de_inferno, player, T | 9 → 6 | 5.3 → 4.9 |
| de_inferno, player, CT | 14 → 8 | 8.7-8.8 → 8.3 |
| de_inferno, Angles grid | 111 → 56 | 27.6 → 25.1 |
| de_nuke, opening view | 12 → 6 | 9.6 → 9.2-9.6 |
| de_nuke, player, T | 12 → 6 | 7.3-7.4 → 7.1-7.4 |
| de_nuke, player, CT | 9 → 6 | 5.1 → 4.8-4.9 |
| de_nuke, Angles grid | 103 → 54 | 31.8 → 29.9 |

In a 3840x2160 window, where the M1's graphics card decides, de_inferno's T view takes 11.35 → 10.93 (three runs each, both changes together). One shader for the common kind as well was tried: de_nuke's opening view 1.0 ms faster, de_inferno's 0.8 slower, as every dull wall then runs the longer shader. The pictures are the same but for 5 pixels in a single view at most and 600 to 1,150 of 2 million in the grids, up to 22 of them by more than 4 of 255, and the eight frames score the same.

On the RTX card (2026-12-31, the table is in §41.10) shine now costs nothing that can be told from the differences between runs in the single views (-0.13 to 0.19 ms a frame) and 0.2 to 0.3 ms in de_inferno's grid, where it was 0.83. De_nuke's grid took 0.76 ms more (its three runs with shine: 10.2, 10.8 and 11.1 ms), still under 94d0bab's 11.06. The GPU takes up to 0.10 ms more in single views and 0.02 to 0.19 in the grids.

| Map | Textures | Their size, MiB | Light, MiB |
|---|---|---|---|
| de_inferno | 561 → 648 | 324.8 → 351.5 | 135.1 → 138.7 |
| de_nuke | 477 → 603 | 142.8 → 170.2 | 123.6 → 126.5 |

### 41.12 Pieces of other game modes (2026-12-31)

A map's `.vents` hold the props of every mode at once, and Source2Viewer exports them all. What isn't there when a match starts has `StartDisabled` = true. Read from the entities of all 21 maps in the install:

| Map | Wingman (`props.2v2`) | Blockers (`brush.blocker`) | Retakes (`retake.asite`, `retake.bsite`) |
|---|---|---|---|
| de_inferno | 31 | 24 | - |
| de_nuke | 3 | 8 | 4 |
| de_overpass | 3 | 12 | - |
| de_cbble | 4 | 8 | - |
| de_vertigo | 17, as `props.2v2.a` and `.b` | 17, as `.a` and `.b` | 15 |
| de_mirage | - | - | 29 |

Every one of them is off at the start. `logic_auto` calls `GameModeCheck` in the map's pulse script (`pulse/csgo_devonly/de_inferno_script.vpulse` in `pak01_dir.vpk`), which asks `CCSPointPulseAPI::GetIsWingman` and then sends `Enable` to `brush.blocker` and `props.2v2`, or `Disable` to `brush.blocker`. So Sightline doesn't draw a model that starts disabled (`Environment::off`, `MapTextures::is_off`), except those two names when the demo is a Wingman match. A demo's header doesn't name the mode; `Timeline::is_wingman` is true when no side ever starts a round with more than two players. De_vertigo's end in `.a` and `.b`, one set for each bomb site; which was played isn't known, so both stay off there. A few others that start off may be switched on later in any match (two of de_mirage's shutters, a sign and two toilet doors on de_vertigo); they aren't drawn either.

A piece is found in the glb by its model's name and its place, within half a unit. On de_inferno, de_nuke, de_vertigo and de_mirage every such prop had exactly one node, also in a glb made before CS2 last changed the map, and none stands where another of the same model does that is on. The invisible blockers aren't in the glb. This needs CS2's files, like the textures: with map textures off since the start nothing is read, and the pieces show.

## 42. Shot editing and timeline navigation (2026-12-30)

The [Edit workspace](../crates/sightline-app/src/ui.rs) keeps Shots, Highlights and Match visible as separate tabs. Focus temporarily hides editing panels without changing the camera. The [shot tools](../crates/sightline-app/src/ui/shot_tools.rs) use the same trim limits as the inspector. The shared output folder goes through the existing Browse dialog. No new project or cache format.

- [Timeline navigation](../crates/sightline-app/src/timeline.rs) follows [Adobe After Effects: Scroll or zoom with the mouse wheel](https://helpx.adobe.com/after-effects/desktop/get-started/get-familiar-with-the-interface/general-user-interface-items.html): wheel scrolls tracks, Shift+wheel pans in time, Alt+wheel zooms at the pointer. Edit and Render use the same gestures across the ruler, tracks and names. Over names there's no tick, so zoom around the centre. Reaching the scroll limit doesn't switch to zoom. [egui 0.36.2 input](https://docs.rs/egui/0.36.2/src/egui/input_state/mod.rs.html) already maps Shift and Ctrl/Command and supports pinch. Remember Alt from the [wheel event](https://docs.rs/egui/0.36.2/egui/enum.Event.html#variant.MouseWheel) so releasing it during smoothing doesn't scroll tracks.
- [CameraTrial::save_angle](../crates/sightline-app/src/editor.rs) keeps the original and places the alternate immediately after it with a fresh id and queue off. It refuses an angle that cannot cover the entire range. Assign camera still edits the original.
- Record… opens Render. For CS2 the selector switches between the existing [Selected and Queued scopes](../crates/sightline-app/src/record.rs) without changing queue ticks. Counts, duration, estimates, checks and the recording button follow the chosen scope. Test look always uses the selection and Test all looks the queue.
