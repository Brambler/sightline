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
- keeps only POSITION and NORMAL;
- decodes each shared accessor once per load.

It applies only to the `map://` source, and it leaves skinned, morph-target and non-triangle primitives to bevy_gltf. No new dependency is needed: bevy_gltf re-exports the `gltf` crate (`bevy::gltf::gltf`). The map also loads with `load_lights`, `load_cameras` and `load_animations` off, so the exported sun doesn't add to the scene's own light.

Result for de_inferno, release build: the map loads in about 2 s, and the process peaks at 3.5 GB private memory. That figure includes the 636 MB file, the decoded accessors (both held only during the load), the demo timeline and the GPU driver.

---

## 4. Launching CS2 through HLAE

HLAE has no CLI for its CS2 launcher dialog. The generic custom loader is scriptable; its arguments are parsed in [H/hlae/Program.cs](https://github.com/advancedfx/advancedfx/blob/d732556bb62d8e6b594cec23dcb3f5ebe2f43fbe/hlae/Program.cs) (~L170-230, L325-428), and the CS2 launcher's behaviour (DLL, environment) is in [H/hlae/LaunchCs2.cs](https://github.com/advancedfx/advancedfx/blob/d732556bb62d8e6b594cec23dcb3f5ebe2f43fbe/hlae/LaunchCs2.cs). Sightline reproduces what LaunchCs2 does through the custom loader:

```text
"<HLAE>\HLAE.exe" -customLoader -noGui -autoStart -noConfig
  -hookDllPath "<HLAE>\x64\AfxHookSource2.dll"
  -programPath "<CS2>\game\bin\win64\cs2.exe"
  -cmdLine "-steam -insecure -console -sw -w <W> -h <H> <extra>"
  -addEnv "SteamPath=<Steam>"
  -addEnv "SteamClientLaunch=1"
  -addEnv "SteamGameId=730"
  -addEnv "SteamAppId=730"
  -addEnv "SteamOverlayGameId=730"
```

- `<Steam>`: registry `HKLM\SOFTWARE\WOW6432Node\Valve\Steam`, value `InstallPath` (as LaunchCs2 does). User-overridable.
- `<CS2>`: `steamapps\common\Counter-Strike Global Offensive` (local: under `C:\Program Files (x86)\Steam`).
- `-sw -w 1920 -h 1080`: CS2 always runs windowed at a fixed 1920x1080 (owner's request, 2026-11-29). `Cs2CommandLine::new` adds these with `-insecure`; the constants are `WINDOW_WIDTH` and `WINDOW_HEIGHT` in `sightline-hlae::cmdline`. The path camera's preview is framed to the same 16:9 (§12).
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

## 9. Open questions and risks

1. **Parser switch** to awpy (§7): approved 2026-11-29. Closed.
2. **HLAE updated 2026-11-29** from 2.180.1 to 2.193.2 (`ProductVersion 2.193.2.0+d732556b`), which meets the 2.183.0+ that `getCurTime`/`getDemoTime` need. **FFmpeg went missing in the upgrade and was fixed with Repair.** After the upgrade, the old `<HLAE>\ffmpeg\bin` had been removed, and `ffmpeg.ini` pointed at `C:\Program Files (x86)\HLAE FFMPEG\ffmpeg\bin\ffmpeg.exe`, which didn't exist ("HLAE FFMPEG 1.2.18" was registered, but its folder held only `ffmpeg.ini`). HLAE's changelog (2.180.0 entry, in the installed `<HLAE>\changelog.xml`) documents an FFmpeg upgrade bug, with the workaround of running the newest `HLAE_Setup.exe` again and choosing Repair. A Repair run with the same verified installer installed FFmpeg `n9.0.2-17-g2a571b6068-20260930` at that path. Closed. TGA/BMP recording doesn't need FFmpeg; HLAE's FFmpeg presets do.
3. **FOV semantics.** HLAE writes the campath FOV straight into `CViewSetup` (+0x498). Its own `ScaleFovInverse` (main.cpp ~L355) assumes a 4:3 default aspect ratio, which suggests CS2 rescales FOV for wider screens. **Closed 2026-11-29:** a recording at FOV 90 in the 1920x1080 window lines up edge for edge with the preview (§12), so `coords::source_fov_to_vertical` (FOV is horizontal at 4:3, widened for 16:9) is right for this window.
4. **Offset stability** (§5): constant through a render, drift at most 0.002 ticks over renders 4-7. Seeking happens before the offset is set, so seeks don't matter. Pauses and `demo_timescale` during a take are untested. Closed for Phase 3.
5. **Source2Viewer glTF transform and units** (§3): read in Phase 1. It exports in metres, Y up, as a cyclic axis permutation. World space is the map's space. Closed. Checked on an exported de_inferno on 2026-11-29: players stand on the map floor with no correction (§3, "Exporting a map"). Loading it exposed the shared-vertex-buffer problem, which is now fixed (§3, "Loading the export"). Textured maps are still open: they need compressed or mipmapped textures.
6. **Hook offsets break on CS2 updates** (e.g. `+0x498`). HLAE releases follow; Sightline should show the HLAE version and fail with a clear message when the hook doesn't load.
7. **Golden interpolation values**: approved and generated 2026-11-29 (§2, `fixtures/hlae/interp_golden.json`). Closed.
8. **Eye height**: awpy doesn't expose `m_vecViewOffset`.
9. **Grenades**: awpy gives trajectories, not models; Phase 1 draws them as coloured markers and trails.
10. **Personal data**: demos contain player names and SteamIDs. Caches stay local (`*.sltimeline`, `/cache/` are git-ignored), and nothing Sightline publishes should include them. CS2's demo playback bar shows the spectated player's name, which is one more reason it is hidden while recording (§12).
11. **Demo compatibility.** CS2 refuses demos recorded before some later game patch. Observed, not from source: a demo with header patch 14201 plays and one with 13984 doesn't, on a game whose `game\csgo\steam.inf` says `PatchVersion=1.42.0.1` (14201 without the dots). Sightline can't tell in advance which old patches CS2 still accepts, so the proposal is a warning, not a block: before launching, compare the demo's patch with `steam.inf` and say "older than the installed game; CS2 may refuse it" when it is lower. **Owner decision (2026-11-29):** warn, never refuse; build it in Phase 4.
12. **Watermark.** Recordings carry CS2's small build/date text at the bottom left. No player data. Its panel id hasn't been found in CS2's panorama files, so it isn't hidden (a guessed id would just fail silently).
13. **Player highlights (X-ray).** Demo playback draws players through walls with a coloured glow, and it ends up in recordings (§12, renders 4-7). The owner asked (2026-11-29) for a setting that turns it off. Found: the `spec_show_xray` cvar (§13). Phase 4 turns it off for renders and puts it back afterwards.
14. **Recording environment and users' configs.** The owner asked (2026-11-29) for the settings people usually change when recording cinematics (skybox, FOV and the like), and for a way to bring in the `.cfg` files they used when setting up by hand. Designed and built in Phase 4 (§13). Constraints:
    - every command comes from a source (HLAE's CS2 hook at the pinned commit, or CS2 itself);
    - Sightline reads the user's file and runs its lines from the render script, the way `render.commands` already does, so nothing is written into the game folder;
    - lines that fight what Sightline controls (FOV and camera from the campath, demo seeking and timescale, `mirv_streams record`) are shown and skipped, not run silently;
    - check whether changed settings stay in the user's normal CS2 config after the session, and put them back if so.
15. **Key bindings file.** Decided 2026-11-29: rebound keys are saved per Windows user in `%APPDATA%\Sightline\settings.ron`. Sightline owns and writes that file, and it holds only the keys that differ from the defaults. It is not `sightline.local.ron`, which depends on the working directory and is hand-written, so rewriting it would drop comments. It is not the project either, because bindings belong to a person, not a shot. Built with the rebind screen (Phase 5, Settings > Keys; the stored shape is in §14).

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
- `demo` and `map` are optional. Relative paths are resolved against the project file's folder. Save writes absolute paths.
- Key `tick` is a demo tick (§5), the single source of time. `pos` is Source units, `rot` a Source-space quaternion in HLAE's convention (§3), `fov` degrees as HLAE stores it (its meaning is checked against a recording, §9.3).
- Interpolator names are HLAE's four (§2); `hold` is HLAE's flag. On export these map one to one onto `positionInterp`, `rotationInterp`, `fovInterp` and `hold` (§1).
- Keys are kept sorted by tick, at most one per tick per path; a file with duplicates or out-of-order keys loads sorted, the later duplicate winning.
- Writes go to a temporary file in the same folder, then rename over the target, so a failed save never leaves half a project.
- Command-line flags win over the project's `demo` and `map`; the project wins over `sightline.local.ron`.
- `render` (Phase 3) holds how to record (§12). It and each of its fields default, so files without it load.
- `view` (version 2, Phase 5) is where the session was looking when it was saved: playhead tick, free camera pose and fly speed, Free/Path view, active path and selected key. It is optional and every field defaults, so version 1 files open unchanged; a version 1 file is written back as version 2 on its next save. Changing the view alone doesn't mark the project unsaved.
- Known limit: the `map://` asset root is fixed when the app starts. Opening a project whose map lies outside it, from the Open button, can't load that map until the app is restarted with `--project`. (Since Phase 5 this is File > Open, the toolbar or dropping the file on the window.)

---

## 12. Recording through HLAE (Phase 3)

The round trip: Sightline exports the active camera path, starts CS2 through HLAE, records the path, and checks the recording against the preview. Code: `sightline-hlae` (`campath`, `cmdline`, `launch`, `script`, `render`) and `sightline-app::record`.

### The render folder

Every render gets its own folder under Sightline's render root: `%TEMP%\Sightline\renders` by default, or `--render-dir` / `render_dir` in `sightline.local.ron`. Nothing is written into the game folder.

```text
<root>\<path name>-<unix seconds>\
  job.json                    what was asked for, so a render can be re-checked
  shot.campath.xml            the path, exported with hold on (§1)
  render.js                   the mirv-script
  roundtrip.campath.xml       HLAE's save of shot.campath.xml
  receipt_view.campath.xml    the view the game rendered, one key per frame
  receipt_clock.campath.xml   demo time, demo tick and curtime, one key per frame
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

**First frame.** `record start` is sent from the frame whose demo time first reaches the first key, and HLAE's take begins on a following frame. So the first recorded frame is 0-2 frames (at most about 33 ms at 60 fps) after the first key. The check doesn't assume the take starts on the key: it compares every recorded frame with the preview at that frame's own demo time, and allows the frame count to differ from the expected count by 2. (Phase 6 found that how late the take begins depended on CS2's real frame time before recording, and fixed it; §13, "The lead-in drift".)

### Hiding CS2's demo panels

Demos play with CS2's playback bar (with the spectated player's name) and a "TrueView" row on screen. `cl_drawhud 0` doesn't hide them. `demoui` is documented by third parties as a toggle for the demo UI ([totalcsgo](https://totalcsgo.com/commands/demoui), [csdb.gg](https://csdb.gg/command/demoui/), [Valve Developer Community](https://developer.valvesoftware.com/wiki/Demoui)), but in render 5 the bar was still recorded.

What works: HLAE's `mirv_panorama panelStyle panelId=<id> opacity=<f>` ([DeathMsg.cpp L1938-1970](https://github.com/advancedfx/advancedfx/blob/d732556bb62d8e6b594cec23dcb3f5ebe2f43fbe/AfxHookSource2/DeathMsg.cpp#L1938-L1970); its help text uses `trueview_row` as the example). The bar's id comes from CS2's own HUD layout: `panorama/layout/hud/hud.xml` L59 is `<CSGOHudDemoController id="HudDemoController" />`. That file was read locally from `game\csgo\pak01_dir.vpk` with Source2Viewer-CLI and isn't kept in the repo (Valve asset). The script sets both panels' opacity to 0 when it arms and back to 1 when the take ends or fails (`HIDDEN_PANELS` in `script.rs`). Renders 6 and 7 have no demo UI. CS2's build/date watermark stays (§9.12).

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
- The output folder: `--render-dir`, else the project's `render.output_dir`, else `sightline.local.ron`'s `render_dir`, else `%TEMP%\Sightline\renders`. Never the game folder.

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
- It runs in a scratch folder inside the map folder, which is also its working directory, so `exceptions.txt` stays there. When it exits 0, the `.glb` files are moved into the map folder, `<map>.glb` last so the map never appears half-moved. An existing `<map>.glb` is never replaced. The scratch folder is always removed.
- Which CLI: `source2viewer_cli` in `sightline.local.ron`, else the newest `Source2Viewer-CLI.exe` under `%LOCALAPPDATA%\Sightline\tools\*\`. Sightline doesn't download it (owner rule).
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
- `paths`: the install paths set in Settings > Paths. The command line and `sightline.local.ron` win over them.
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
  - **MP4:** `-c:v libx264 -pix_fmt yuv420p -preset slow -crf 22`, as in `afxFfmpegYuv420p`. `-pix_fmt` is in [ffmpeg.html](https://ffmpeg.org/ffmpeg.html#Advanced-Video-options); `preset` and `crf` are libx264 options ([ffmpeg-codecs.html](https://ffmpeg.org/ffmpeg-codecs.html#libx264_002c-libx264rgb)).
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
ffmpeg -hide_banner -nostdin -start_number 0 -i <take>\%05d.tga -fps_mode passthrough -c:v png -start_number 0 <take>\%05d.png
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
  - The zlib level is `Z_DEFAULT_COMPRESSION` unless `-compression_level` is given ([`libavcodec/pngenc.c` L1247-1250](https://github.com/FFmpeg/FFmpeg/blob/n9.0.2/libavcodec/pngenc.c#L1247-L1250)). Sightline leaves it at the default.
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
- **Disk estimate:** the Render tab shows the TGA size, since that is what CS2 writes first and the peak need. It says the PNGs come out smaller.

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
- The 125 / 126 primitives without a colour texture are glass, a lamp's glass (110 on de_inferno), `materials/dev/black_simple.vmat` and a fountain's water: shaders that have no `g_tColor`. They keep the plain material.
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

- **Export.** For each agent a demo needs and the models folder lacks, `player_models` runs Source2Viewer-CLI as in §19.2: `-i <pak01_dir.vpk> -f <model>.vmdl_c -o <models>\<build>-<clip set>\.export\<stem>.glb --gltf_export_format glb --gltf_animation_list <26 clips>`. The clip names are the full names under `animation/anims/world/rifle/_default_rifle/` (§19.8). The `.export` folder is the CLI's working directory (it appends to `exceptions.txt` there) and is removed afterwards; only `<stem>.glb` is kept, not `_physics.glb`. Limits as the map import (§13): 6 GiB, 20 minutes per model, Cancel.
- **Layout.** `%LOCALAPPDATA%\Sightline\models\<build>-<clip set>\<model path>.glb` (or `models_dir`), the `models://` asset source. `<build>` is the game's patch number from `steam.inf`, so a game update or a new clip set exports again into a new folder.
- **Meshes.** The glb's meshes are named `<model>.<part>`; only `thirdperson_body` and `thirdperson_default_gloves` are drawn (§19.2), in team colours for now.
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

Not modelled: blending between neighbouring samples (the graph blends, Sightline picks one clip, so the stride jumps when the clip changes), the graph's sync tracks (foot phase kept across clips), jumps and landings, turning in place, aiming (upper body follows the body yaw, not the view) and the weapon.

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
