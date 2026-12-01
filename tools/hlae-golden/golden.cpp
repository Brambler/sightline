// Sightline: golden values for HLAE camera path interpolation.
//
// Built against HLAE's own shared/AfxMath.cpp (not vendored; see README.md),
// so the numbers come from HLAE's code, not from a re-implementation.
//
// Each case mirrors what HLAE's CamPath does (shared/CamPath.cpp):
//   - keyframes go into one CInterpolationMap, one view per channel
//     (X, Y, Z, R, Fov), with the same interpolation classes CamPath picks for
//     "linear"/"cubic" and "sLinear"/"sCubic" (CamPath.cpp L215-286);
//   - Euler keyframes become quaternions exactly like
//     CamPathValue(x, y, z, pitch, yaw, roll, fov) (CamPath.cpp L104-112);
//   - Eval is one Eval per channel (CamPath.cpp L378-390);
//   - angles handed to the game are R.ToQREulerAngles().ToQEulerAngles()
//     (AfxHookSource2/main.cpp L687-688).
//
// Output is JSON on stdout. Numbers are printed with %.17g so a double
// round-trips exactly.

#include "stdafx.h"

#include "AfxMath.h"

#include <algorithm>
#include <cstdio>
#include <cstdlib>
#include <vector>

using namespace Afx::Math;

namespace {

struct Key {
    double X;
    double Y;
    double Z;
    Quaternion R;
    double Fov;
};

double XSel(Key const& v) { return v.X; }
double YSel(Key const& v) { return v.Y; }
double ZSel(Key const& v) { return v.Z; }
Quaternion RSel(Key const& v) { return v.R; }
double FovSel(Key const& v) { return v.Fov; }

struct KeyIn {
    double t, x, y, z, pitch, yaw, roll, fov;
};

struct Case {
    const char* name;
    const char* note;
    const char* positionInterp; // "linear" | "cubic"
    const char* rotationInterp; // "sLinear" | "sCubic"
    const char* fovInterp;      // "linear" | "cubic"
    std::vector<KeyIn> keys;
};

// Same construction as CamPathValue(x, y, z, pitch, yaw, roll, fov).
Quaternion QuatFromEuler(double pitch, double yaw, double roll) {
    return Quaternion::FromQREulerAngles(
        QREulerAngles::FromQEulerAngles(QEulerAngles(pitch, yaw, roll)));
}

// Same conversion AfxHookSource2/main.cpp applies before setting the view.
QEulerAngles EulerFromQuat(Quaternion const& q) {
    QREulerAngles r = q.ToQREulerAngles();
    return r.ToQEulerAngles();
}

bool IsLinear(const char* s) { return s[0] == 'l'; }
bool IsSLinear(const char* s) { return s[1] == 'L'; }

void PrintNum(double v) { std::printf("%.17g", v); }

void PrintQuat(Quaternion const& q) {
    std::printf("[");
    PrintNum(q.W);
    std::printf(", ");
    PrintNum(q.X);
    std::printf(", ");
    PrintNum(q.Y);
    std::printf(", ");
    PrintNum(q.Z);
    std::printf("]");
}

void PrintEuler(QEulerAngles const& a) {
    std::printf("[");
    PrintNum(a.Pitch);
    std::printf(", ");
    PrintNum(a.Yaw);
    std::printf(", ");
    PrintNum(a.Roll);
    std::printf("]");
}

void RunCase(Case const& c, bool last) {
    CInterpolationMap<Key> map;
    for (KeyIn const& k : c.keys) {
        Key v;
        v.X = k.x;
        v.Y = k.y;
        v.Z = k.z;
        v.R = QuatFromEuler(k.pitch, k.yaw, k.roll);
        v.Fov = k.fov;
        map[k.t] = v;
    }

    CInterpolationMapView<Key, double> xView(&map, XSel);
    CInterpolationMapView<Key, double> yView(&map, YSel);
    CInterpolationMapView<Key, double> zView(&map, ZSel);
    CInterpolationMapView<Key, Quaternion> rView(&map, RSel);
    CInterpolationMapView<Key, double> fovView(&map, FovSel);

    CInterpolation<double>* xI;
    CInterpolation<double>* yI;
    CInterpolation<double>* zI;
    CInterpolation<Quaternion>* rI;
    CInterpolation<double>* fovI;

    if (IsLinear(c.positionInterp)) {
        xI = new CLinearDoubleInterpolation<Key>(&xView);
        yI = new CLinearDoubleInterpolation<Key>(&yView);
        zI = new CLinearDoubleInterpolation<Key>(&zView);
    } else {
        xI = new CCubicDoubleInterpolation<Key>(&xView);
        yI = new CCubicDoubleInterpolation<Key>(&yView);
        zI = new CCubicDoubleInterpolation<Key>(&zView);
    }
    if (IsSLinear(c.rotationInterp)) {
        rI = new CSLinearQuaternionInterpolation<Key>(&rView);
    } else {
        rI = new CSCubicQuaternionInterpolation<Key>(&rView);
    }
    if (IsLinear(c.fovInterp)) {
        fovI = new CLinearDoubleInterpolation<Key>(&fovView);
    } else {
        fovI = new CCubicDoubleInterpolation<Key>(&fovView);
    }

    std::printf("    {\n");
    std::printf("      \"name\": \"%s\",\n", c.name);
    std::printf("      \"note\": \"%s\",\n", c.note);
    std::printf("      \"position_interp\": \"%s\",\n", c.positionInterp);
    std::printf("      \"rotation_interp\": \"%s\",\n", c.rotationInterp);
    std::printf("      \"fov_interp\": \"%s\",\n", c.fovInterp);

    // Keyframes as HLAE stores them (map order = time order).
    std::printf("      \"keyframes\": [\n");
    {
        size_t i = 0;
        for (KeyIn const& k : c.keys) {
            Quaternion q = QuatFromEuler(k.pitch, k.yaw, k.roll);
            std::printf("        {\"t\": ");
            PrintNum(k.t);
            std::printf(", \"pos\": [");
            PrintNum(k.x);
            std::printf(", ");
            PrintNum(k.y);
            std::printf(", ");
            PrintNum(k.z);
            std::printf("], \"euler\": [");
            PrintNum(k.pitch);
            std::printf(", ");
            PrintNum(k.yaw);
            std::printf(", ");
            PrintNum(k.roll);
            std::printf("], \"fov\": ");
            PrintNum(k.fov);
            std::printf(", \"quat\": ");
            PrintQuat(q);
            std::printf("}%s\n", ++i < c.keys.size() ? "," : "");
        }
    }
    std::printf("      ],\n");

    // Sample times: 17 evenly spaced over [first, last] plus every key time.
    std::vector<double> times;
    double lo = map.cbegin()->first;
    double hi = (--map.cend())->first;
    const int even = 17;
    for (int i = 0; i < even; ++i) {
        times.push_back(lo + (hi - lo) * (double)i / (double)(even - 1));
    }
    for (auto const& kv : map) {
        times.push_back(kv.first);
    }
    std::sort(times.begin(), times.end());
    times.erase(std::unique(times.begin(), times.end()), times.end());

    bool canEval = xI->CanEval() && yI->CanEval() && zI->CanEval() &&
                   rI->CanEval() && fovI->CanEval();
    if (!canEval) {
        std::fprintf(stderr, "case %s: CanEval() is false\n", c.name);
        std::exit(2);
    }

    std::printf("      \"samples\": [\n");
    for (size_t i = 0; i < times.size(); ++i) {
        double t = times[i];
        double x = xI->Eval(t);
        double y = yI->Eval(t);
        double z = zI->Eval(t);
        Quaternion q = rI->Eval(t);
        double fov = fovI->Eval(t);
        QEulerAngles a = EulerFromQuat(q);

        std::printf("        {\"t\": ");
        PrintNum(t);
        std::printf(", \"pos\": [");
        PrintNum(x);
        std::printf(", ");
        PrintNum(y);
        std::printf(", ");
        PrintNum(z);
        std::printf("], \"quat\": ");
        PrintQuat(q);
        std::printf(", \"euler\": ");
        PrintEuler(a);
        std::printf(", \"fov\": ");
        PrintNum(fov);
        std::printf("}%s\n", i + 1 < times.size() ? "," : "");
    }
    std::printf("      ]\n");
    std::printf("    }%s\n", last ? "" : ",");

    delete fovI;
    delete rI;
    delete zI;
    delete yI;
    delete xI;
}

} // namespace

int main(int argc, char** argv) {
    // argv[1]: the HLAE commit this was built from (build.ps1 passes it).
    const char* hlaeCommit = argc > 1 ? argv[1] : "unknown";

    // Synthetic paths only: no game, map or demo data.
    const std::vector<KeyIn> basic4 = {
        {0.0, 0.0, 0.0, 64.0, 0.0, 0.0, 0.0, 90.0},
        {1.0, 256.0, 128.0, 96.0, 10.0, 45.0, 0.0, 80.0},
        {2.5, 512.0, -64.0, 160.0, -15.0, 120.0, 5.0, 70.0},
        {4.0, 640.0, -256.0, 128.0, 5.0, 200.0, 0.0, 95.0},
    };

    const std::vector<Case> cases = {
        {"basic_4", "Minimum key count for cubic. Uneven spacing.",
         "cubic", "sCubic", "cubic", basic4},
        {"basic_4_linear", "Same keys as basic_4, linear modes.",
         "linear", "sLinear", "linear", basic4},
        {"mixed_modes_5", "Cubic position, sLinear rotation, linear FOV.",
         "cubic", "sLinear", "linear",
         {
             {0.0, -300.0, 200.0, 0.0, 0.0, -30.0, 0.0, 90.0},
             {0.75, -150.0, 260.0, 40.0, 20.0, 10.0, 0.0, 75.0},
             {1.5, 0.0, 240.0, 80.0, 35.0, 60.0, -8.0, 60.0},
             {3.0, 220.0, 100.0, 40.0, 10.0, 95.0, 0.0, 85.0},
             {3.25, 260.0, 80.0, 32.0, 0.0, 100.0, 3.0, 90.0},
         }},
        {"yaw_wrap_6", "Yaw crosses +/-180 (quaternion sign flip), pitch up to 80, roll both ways.",
         "cubic", "sCubic", "cubic",
         {
             {0.0, 100.0, 0.0, 128.0, -20.0, 150.0, -10.0, 90.0},
             {0.5, 80.0, 40.0, 140.0, 0.0, 170.0, -5.0, 90.0},
             {1.0, 40.0, 60.0, 160.0, 30.0, -170.0, 0.0, 85.0},
             {1.5, 0.0, 60.0, 180.0, 60.0, -150.0, 5.0, 80.0},
             {2.0, -40.0, 40.0, 200.0, 80.0, -120.0, 10.0, 80.0},
             {2.5, -80.0, 0.0, 210.0, 45.0, -100.0, 0.0, 90.0},
         }},
        {"irregular_8", "Uneven spacing incl. one 1/64 s gap, large rotation steps, map-scale coords.",
         "cubic", "sCubic", "cubic",
         {
             {0.0, -2000.0, 1500.0, 200.0, 0.0, 0.0, 0.0, 90.0},
             {0.015625, -1990.0, 1495.0, 201.0, 1.0, 2.0, 0.0, 90.0},
             {1.0, -1200.0, 800.0, 260.0, -60.0, 150.0, 0.0, 70.0},
             {1.25, -900.0, 600.0, 300.0, 60.0, -60.0, 20.0, 110.0},
             {3.0, 0.0, 0.0, 400.0, 0.0, 90.0, -20.0, 90.0},
             {3.5, 400.0, -300.0, 380.0, -30.0, -150.0, 0.0, 60.0},
             {5.0, 1500.0, -900.0, 250.0, 15.0, 30.0, 45.0, 100.0},
             {7.5, 2000.0, -1500.0, 180.0, 0.0, 0.0, 0.0, 90.0},
         }},
        {"demo_ticks_64", "Key times are tick/64, as a Sightline export at 64 ticks/s.",
         "cubic", "sCubic", "cubic",
         {
             {1000.0 / 64.0, 512.0, -1024.0, 96.0, 5.0, 90.0, 0.0, 90.0},
             {1032.0 / 64.0, 560.0, -980.0, 100.0, 8.0, 100.0, 0.0, 88.0},
             {1100.0 / 64.0, 700.0, -900.0, 120.0, 12.0, 130.0, 0.0, 80.0},
             {1180.0 / 64.0, 820.0, -760.0, 150.0, 20.0, 170.0, 0.0, 75.0},
             {1250.0 / 64.0, 860.0, -600.0, 170.0, 25.0, -160.0, 0.0, 75.0},
             {1300.0 / 64.0, 840.0, -500.0, 165.0, 15.0, -130.0, 0.0, 85.0},
             {1420.0 / 64.0, 760.0, -400.0, 140.0, 0.0, -90.0, 0.0, 90.0},
         }},
    };

    // Euler -> quaternion -> Euler, the same conversions as above.
    const double euler[][3] = {
        {0.0, 0.0, 0.0},     {89.0, 0.0, 0.0},    {-89.0, 90.0, 0.0},
        {90.0, 0.0, 0.0},    {-90.0, 45.0, 0.0},  {30.0, 180.0, 0.0},
        {30.0, -180.0, 0.0}, {45.0, 135.0, -30.0}, {10.0, 370.0, 0.0},
        {0.0, 0.0, 180.0},   {60.0, -45.0, 90.0}, {89.9, 10.0, 20.0},
    };

    std::printf("{\n");
    std::printf("  \"generator\": \"tools/hlae-golden/golden.cpp\",\n");
    std::printf("  \"hlae_commit\": \"%s\",\n", hlaeCommit);
    std::printf("  \"msc_full_ver\": %d,\n", _MSC_FULL_VER);
    std::printf("  \"cases\": [\n");
    for (size_t i = 0; i < cases.size(); ++i) {
        RunCase(cases[i], i + 1 == cases.size());
    }
    std::printf("  ],\n");
    std::printf("  \"euler_roundtrip\": [\n");
    const size_t ne = sizeof(euler) / sizeof(euler[0]);
    for (size_t i = 0; i < ne; ++i) {
        Quaternion q = QuatFromEuler(euler[i][0], euler[i][1], euler[i][2]);
        QEulerAngles back = EulerFromQuat(q);
        std::printf("    {\"euler\": [");
        PrintNum(euler[i][0]);
        std::printf(", ");
        PrintNum(euler[i][1]);
        std::printf(", ");
        PrintNum(euler[i][2]);
        std::printf("], \"quat\": ");
        PrintQuat(q);
        std::printf(", \"back\": ");
        PrintEuler(back);
        std::printf("}%s\n", i + 1 < ne ? "," : "");
    }
    std::printf("  ]\n");
    std::printf("}\n");
    return 0;
}
