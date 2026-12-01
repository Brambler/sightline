# hlae-golden

Generates `fixtures/hlae/interp_golden.json`: camera path values computed by
HLAE's own interpolation code, so Sightline's Rust port can be tested against
the real thing instead of against our reading of it.

Dev-only. Nothing here is linked into Sightline or shipped.

## What it does

`golden.cpp` compiles against HLAE's
[`shared/AfxMath.cpp`](https://github.com/advancedfx/advancedfx/blob/d732556bb62d8e6b594cec23dcb3f5ebe2f43fbe/shared/AfxMath.cpp)
and [`shared/AfxMath.h`](https://github.com/advancedfx/advancedfx/blob/d732556bb62d8e6b594cec23dcb3f5ebe2f43fbe/shared/AfxMath.h)
at commit `d732556b` (the v2.193.2 tag; see `docs/research.md`). HLAE's source
is not copied into this repo: the build points at a local checkout.

For each synthetic path it does what HLAE's `CamPath` does
([`shared/CamPath.cpp`](https://github.com/advancedfx/advancedfx/blob/d732556bb62d8e6b594cec23dcb3f5ebe2f43fbe/shared/CamPath.cpp)):

- Euler keyframes become quaternions the way `CamPathValue(x, y, z, pitch, yaw, roll, fov)` does (L104-112).
- Each channel (X, Y, Z, rotation, FOV) uses the class `CamPath` picks for
  `linear`/`cubic` and `sLinear`/`sCubic` (L215-286).
- `Eval` is one `Eval` per channel (L378-390).
- The angles sent to the game come from `R.ToQREulerAngles().ToQEulerAngles()`, as in
  [`AfxHookSource2/main.cpp`](https://github.com/advancedfx/advancedfx/blob/d732556bb62d8e6b594cec23dcb3f5ebe2f43fbe/AfxHookSource2/main.cpp#L687-L688) L687-688.

`CamPath.cpp` itself isn't compiled. Its XML half needs the rapidxml submodule,
and the part that matters here, choosing the classes and calling `Eval`, is the
handful of lines mirrored above.

## Output

`fixtures/hlae/interp_golden.json`, about 40 KB:

- `cases[]`: each has its interpolation modes, keyframes (with the quaternion
  HLAE derives) and samples. There are 17 evenly spaced samples across the
  path, plus one at every key time. Each sample has position, quaternion
  `[w, x, y, z]`, the Euler angles HLAE hands the game, and FOV.
- `euler_roundtrip[]`: Euler → quaternion → Euler through HLAE's conversions.

Numbers are printed with `%.17g`, so every double round-trips exactly. Only
synthetic paths are used: no maps, demos or game data.

## Regenerate

Needs MSVC x64 C++ tools (Visual Studio 2022 or Build Tools) and an
advancedfx checkout at the pinned commit. Submodules aren't needed.

```powershell
git clone https://github.com/advancedfx/advancedfx.git <dir>
git -C <dir> checkout d732556bb62d8e6b594cec23dcb3f5ebe2f43fbe
.\tools\hlae-golden\build.ps1 -HlaeSrc <dir>
```

The script refuses any other commit. Build output goes to `target/hlae-golden/`
(git-ignored). The build is deterministic: a clean rebuild gives byte-identical
JSON. It was generated with MSVC 19.44.35229 (`msc_full_ver` in the file).

## Licence

HLAE is MIT ([README](https://github.com/advancedfx/advancedfx/blob/d732556bb62d8e6b594cec23dcb3f5ebe2f43fbe/README.md)).
The quaternion spline in `AfxMath.cpp` is James McEnnan's qspline (CC0). This
folder contains only our harness. The fixture is numbers computed by that code,
not a copy of it.
