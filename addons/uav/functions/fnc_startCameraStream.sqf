#include "..\script_component.hpp"
/*
 * Publishes the cameras of a UAV, one RTSP path per camera, each with the
 * KLV of its own camera (SRT with KLV, see uas:r2t_cam_publish):
 *
 * - UAV with a turret: <url>_driver shows the driver view, <url>_turret the
 *   turret view, both always; <url> itself (the path of the video CoT and
 *   of anyone who registered it) shows the camera of the seat the player
 *   holds, else the last seat held, else the turret (uas:r2t_cam_mirror,
 *   no third render).
 * - UAV without a turret: <url> shows the driver view, nothing else.
 *
 * Each camera is our own render-to-texture camera shown in a hidden 2x2
 * pixel control so its texture keeps updating. One EachFrame handler moves
 * the cameras and drives uas:r2t_cam_tick / uas:r2t_cam_capture. All
 * sessions start or none: on any refusal everything is stopped and retried.
 * Stops any previous stream first.
 *
 * Arguments:
 * 0: UAV <OBJECT>
 * 1: Publish URL on this machine, rtsp:// or rtsps:// <STRING>
 *
 * Return Value:
 * Started <BOOL>
 */

params [["_uav", objNull, [objNull]], ["_url", "", [""]]];

[""] call FUNC(stopCameraStream);
if (isNull _uav || {_url isEqualTo ""}) exitWith {false};

([_url] call FUNC(videoUrlInfo)) params ["", "", "", "_displayUrl"];
private _callsign = [_uav] call armatak_fnc_extract_marker_callsign;
private _sources = [_uav] call FUNC(cameraSources);
private _hasTurret = "turret" in _sources;

// [source, session key, render-to-texture name, publish URL]
private _layout = if (_hasTurret) then {
    [
        ["driver", "drv", R2T_NAME + "drv", [_url, "driver"] call FUNC(cameraUrl)],
        ["turret", "tur", R2T_NAME + "tur", [_url, "turret"] call FUNC(cameraUrl)]
    ]
} else {
    [["driver", R2T_MIRROR_KEY, R2T_NAME + "drv", _url]]
};

"armatak" callExtension ["uas:r2t_stop", []];
// KLV: the map transform the mod uses for CoT and MAVLink, sampled at three
// corners of the map (it is linear) and passed as text, as numbers would
// lose digits on the way to the extension.
private _size = worldSize;
private _transform = [_size toFixed 3];
{
    ([_x select 0, _x select 1, 0] call armatak_client_fnc_convertClientLocation) params [["_lat", 0], ["_lon", 0]];
    _transform append [_lat toFixed 10, _lon toFixed 10];
} forEach [[0, 0], [_size, 0], [0, _size]];
private _platform = getText (configOf _uav >> "displayName");

// Starts every session with that SRT port (0: video only); [ok, replies].
private _startAll = {
    params ["_srtPort"];
    private _replies = [];
    private _ok = true;
    {
        _x params ["_source", "_key", "_name", "_camUrl"];
        private _reply = ("armatak" callExtension ["uas:r2t_cam_publish", [_key, _name, R2T_FPS, _camUrl, R2T_OUT_W, R2T_OUT_H, _srtPort, _transform, _callsign, _platform]]) select 0;
        _replies pushBack format ["%1: %2", _key, _reply];
        if ((_reply find "OK started") isNotEqualTo 0) exitWith {_ok = false};
    } forEach _layout;
    if (_ok && {_hasTurret}) then {
        private _reply = ("armatak" callExtension ["uas:r2t_cam_mirror", [R2T_MIRROR_KEY, R2T_FPS, _url, R2T_OUT_W, R2T_OUT_H, _srtPort, _transform, _callsign, _platform]]) select 0;
        _replies pushBack format ["%1: %2", R2T_MIRROR_KEY, _reply];
        _ok = (_reply find "OK started") isEqualTo 0;
    };
    if (!_ok) then {"armatak" callExtension ["uas:r2t_stop", []]};
    [_ok, _replies joinString "; "]
};

([R2T_SRT_PORT] call _startAll) params ["_started", "_reply"];
GVAR(camKlv) = _started;
// Any refusal (also an extension without the commands) falls back to video only.
if (!_started) then {
    "armatak" callExtension ["log", [["warn", format ["UAV camera stream for %1 without KLV: %2 (transform %3)", _callsign, _reply, _transform]]]];
    ([0] call _startAll) params ["_startedPlain", "_replyPlain"];
    _started = _startedPlain;
    _reply = _replyPlain;
};
if (!_started) exitWith {
    GVAR(camRetry) = diag_tickTime + R2T_RETRY_S;
    "armatak" callExtension ["log", [["error", format ["UAV camera stream for %1 not started: %2", _callsign, _reply]]]];
    if (_reply isNotEqualTo GVAR(camLastError)) then {
        GVAR(camLastError) = _reply;
        [format ["Camera stream not started (%1), retrying every %2 s", _reply, R2T_RETRY_S], "error", "UAS Video"] call EFUNC(main,notify);
    };
    false
};

private _views = createHashMap;
{
    _x params ["_source", "_key", "_name", "_camUrl"];
    private _camera = "camera" camCreate (ASLToAGL getPosASLVisual _uav);
    _camera cameraEffect ["Internal", "Back", _name];
    _camera camSetFov R2T_DEFAULT_FOV;
    _camera camCommit 0;
    _name setPiPEffect [0];
    _views set [_source, createHashMapFromArray [
        ["key", _key],
        ["name", _name],
        ["texture", format ["#(argb,%1,%1,1)r2t(%2,1.7778)", R2T_EDGE, _name]],
        ["url", _camUrl],
        ["camera", _camera],
        ["attach", []],
        ["fov", R2T_DEFAULT_FOV],
        ["fovSet", R2T_DEFAULT_FOV],
        ["exact", false],
        ["vision", 0]
    ]];
} forEach _layout;

GVAR(camActive) = true;
GVAR(camUav) = _uav;
GVAR(camUrl) = _url;
GVAR(camViews) = _views;
GVAR(camMirror) = _hasTurret;
GVAR(camSources) = _sources;
// What <url> shows: set by the first frame from the player's seat.
GVAR(camSource) = ["driver", ""] select _hasTurret;
GVAR(camFovs) = createHashMap;
GVAR(camPosCheck) = [];
GVAR(camDriverCheck) = -1;
GVAR(camCheckAt) = createHashMap;
GVAR(camDirCheck) = [];
GVAR(camKlvError) = "";
GVAR(camStates) = createHashMap;
GVAR(camState) = "starting";
GVAR(camStatusAt) = diag_tickTime + 2;
GVAR(camLogAt) = diag_tickTime + R2T_STATUS_S;
GVAR(camRetry) = 0;
GVAR(camLastError) = "";
GVAR(camCtrls) = [];
GVAR(camUnit) = player;
GVAR(camFrameEH) = addMissionEventHandler ["EachFrame", {call FUNC(cameraStreamFrame)}];
GVAR(camEndedEH) = addMissionEventHandler ["Ended", {["Mission ended"] call FUNC(stopCameraStream)}];
GVAR(camMPEndedEH) = addMissionEventHandler ["MPEnded", {["Mission ended"] call FUNC(stopCameraStream)}];
GVAR(camKilledEH) = player addEventHandler ["Killed", {["Player killed"] call FUNC(stopCameraStream)}];
GVAR(camRespawnEH) = player addEventHandler ["Respawn", {["Player respawned"] call FUNC(stopCameraStream)}];
// Leaving the mission any other way (menu, editor, restart, disconnect) closes
// the mission display; pause, map and minimizing do not.
// Only the handler id is kept: a display cannot be stored in missionNamespace.
private _display = findDisplay 46;
GVAR(camUnloadEH) = if (isNull _display) then {-1} else {
    _display displayAddEventHandler ["Unload", {
        with missionNamespace do {["Mission closed", true] call FUNC(stopCameraStream)};
    }]
};

private _paths = _layout apply {format ["%1 %2", _x select 0, ([_x select 3] call FUNC(videoUrlInfo)) select 3]};
if (_hasTurret) then {_paths pushBack format ["seat camera %1", _displayUrl]};
"armatak" callExtension ["log", [["info", format ["UAV camera stream for %1 started (sources %2), publishing %3x%4 at %5 fps, KLV %6, paths %7: %8", _callsign, keys _sources, R2T_OUT_W, R2T_OUT_H, R2T_FPS, GVAR(camKlv), _paths, _reply]]]];
[format ["Publishing %1 camera<br/>%2", _callsign, _displayUrl], "success", "UAS Video"] call EFUNC(main,notify);
true
