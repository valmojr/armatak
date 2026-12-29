#define COMPONENT uav
#define COMPONENT_BEAUTIFIED UAV
#include "\armatak\armatak\addons\main\script_mod.hpp"

// #define DEBUG_MODE_FULL
// #define DISABLE_COMPILE_CACHE
// #define ENABLE_PERFORMANCE_COUNTERS

#ifdef DEBUG_ENABLED_UAV
    #define DEBUG_MODE_FULL
#endif

#ifdef DEBUG_SETTINGS_UAV
    #define DEBUG_SETTINGS DEBUG_SETTINGS_UAV
#endif

#include "\z\ace\addons\main\script_macros.hpp"

// UAV camera published over RTSP from our own render-to-texture camera.
// The texture is square (power of two) and rendered with a 16:9 projection;
// the extension resamples it to R2T_OUT_W x R2T_OUT_H with square pixels.
#define R2T_OUT_W 1024
#define R2T_OUT_H 576
#define R2T_EDGE 1024
#define R2T_DEFAULT_FOV 0.75
