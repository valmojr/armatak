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
// Prefix of the render-to-texture names, one per camera: armatakuasdrv,
// armatakuastur.
#define R2T_NAME "armatakuas"
// Session of the UAV's own video URL: the seat path that follows the
// player's seat, or the only camera of a UAV without a turret.
#define R2T_MIRROR_KEY "base"
#define R2T_FPS 15
#define R2T_OUT_W 1024
#define R2T_OUT_H 576
#define R2T_EDGE 1024
#define R2T_DEFAULT_FOV 0.75
#define R2T_RETRY_S 10
#define R2T_STATUS_S 30
// MediaMTX SRT port on this machine: the stream is published there as
// MPEG-TS with synchronous KLV (MISB ST 0601), and read by ATAK over RTSP.
#define R2T_SRT_PORT 8890
// Longest ray, in metres, for the frame centre and corners on the terrain.
#define R2T_GROUND_RAY 20000
