#include "..\script_component.hpp"
/*
 * Starts, switches or stops the UAV camera stream. Called from the MAVLink
 * broadcast handler (every 0.5 s) while the client UDP socket is running.
 *
 * The camera of the UAV the player is connected to is published when the
 * EUD is connected, the player and the UAV are alive and the UAV's video
 * URL (3DEN URL, else the dialog's Video Feed URL) is rtsp:// or rtsps://
 * with a host on this machine. Any other URL is announced but not published.
 *
 * Arguments:
 * None
 *
 * Return Value:
 * None
 */

private _uav = getConnectedUAV player;
private _url = "";
if ((player getVariable [QEGVAR(client,eudConnected), false]) && {alive player} && {!isNull _uav} && {alive _uav}) then {
    private _raw = [_uav, false] call FUNC(resolveVideoUri);
    ([_raw] call FUNC(videoUrlInfo)) params ["_isLocal", "_isRtsp"];
    if (_isLocal && {_isRtsp}) then {
        _url = _raw;
    };
};

if (_url isEqualTo "") exitWith {
    if (GVAR(camActive)) then {
        ["UAV camera stream stopped"] call FUNC(stopCameraStream);
    };
};

// Render-to-texture needs PiP; with PiP disabled in the video options the
// camera texture is never drawn.
if (!isPiPEnabled) exitWith {
    if (GVAR(camActive)) then {
        ["UAV camera stream stopped: PiP is disabled"] call FUNC(stopCameraStream);
    };
    if (GVAR(pipNotice) isNotEqualTo "disabled") then {
        GVAR(pipNotice) = "disabled";
        "armatak" callExtension ["log", [["warn", "UAV camera stream not started: PiP is disabled in the video options"]]];
        ["The UAV camera cannot be sent to ATAK because Picture-in-Picture is disabled. Enable it in Options, Video, PiP quality.", "warning", "UAS Video"] call EFUNC(main,notify);
    };
};

if (GVAR(camActive) && {_uav isEqualTo GVAR(camUav)} && {_url isEqualTo GVAR(camUrl)}) exitWith {
    if (diag_tickTime < GVAR(camStatusAt)) exitWith {};
    GVAR(camStatusAt) = diag_tickTime + 2;
    // Every session: the cameras, then the seat path, whose state is told.
    private _keys = (values GVAR(camViews)) apply {_x get "key"};
    if (GVAR(camMirror)) then {_keys pushBack R2T_MIRROR_KEY};
    private _statuses = createHashMap;
    {
        private _status = ("armatak" callExtension ["uas:r2t_cam_status", [_x]]) select 0;
        _statuses set [_x, _status];
        private _keyState = ((_status splitString " ") param [1, ""]) select [6];
        if (_keyState isNotEqualTo (GVAR(camStates) getOrDefault [_x, ""])) then {
            "armatak" callExtension ["log", [["info", format ["UAV camera session %1 state %2 -> %3: %4", _x, GVAR(camStates) getOrDefault [_x, ""], _keyState, _status]]]];
            GVAR(camStates) set [_x, _keyState];
        };
    } forEach _keys;
    private _state = GVAR(camStates) getOrDefault [R2T_MIRROR_KEY, ""];
    if (_state isNotEqualTo GVAR(camState)) then {
        private _previous = GVAR(camState);
        GVAR(camState) = _state;
        switch (_state) do {
            case "running": {
                ["UAV camera stream delivering", "success", "UAS Video"] call EFUNC(main,notify);
            };
            case "starting": {};
            default {
                if (_previous isEqualTo "running") then {
                    [format ["UAV camera stream %1", _state], "warning", "UAS Video"] call EFUNC(main,notify);
                };
            };
        };
    };
    // The texture size is the same for every camera (the PiP quality).
    private _capture = _keys select 0;
    if ((GVAR(camStates) getOrDefault [_capture, ""]) isEqualTo "running") then {
        [_statuses get _capture] call FUNC(checkCameraTexture);
    };
    if (diag_tickTime >= GVAR(camLogAt)) then {
        GVAR(camLogAt) = diag_tickTime + R2T_STATUS_S;
        private _views = GVAR(camViews) apply {format ["%1 exact_view=%2 fov=%3", _x, _y get "exact", _y get "fov"]};
        "armatak" callExtension ["log", [["info", format ["UAV camera stream status: seat_path=%1 %2 turret_check=%3 pos_check=%4 driver_check=%5", GVAR(camSource), _views, GVAR(camDirCheck), GVAR(camPosCheck), GVAR(camDriverCheck)]]]];
        {
            "armatak" callExtension ["log", [["info", format ["UAV camera session %1: %2", _x, _y]]]];
        } forEach _statuses;
    };
};

if (diag_tickTime < GVAR(camRetry)) exitWith {};
[_uav, _url] call FUNC(startCameraStream);
