// Stand-in for HLAE's precompiled header. HLAE's shared/AfxMath.cpp includes
// "stdafx.h" first and uses M_PI from <math.h>, which MSVC only defines when
// _USE_MATH_DEFINES is set before the first <math.h> include.
#pragma once

#define _USE_MATH_DEFINES
#include <math.h>
