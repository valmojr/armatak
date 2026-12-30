#include "..\script_component.hpp"
/*
 * Stops the UAV camera stream and removes everything it created: handlers,
 * hidden controls, cameras and every RTSP publisher. Safe to call at any time
 * and more than once.
 *
 * Arguments:
 * 0: Reason shown to the player and logged, "" for none <STRING>
 * 1: Only log the reason <BOOL> (default: false)
 *
 * Return Value:
 * None
 */

params [["_reason", "", [""]], ["_quiet", false, [false]]];

if (GVAR(camFrameEH) >= 0) then {
    removeMissionEventHandler ["EachFrame", GVAR(camFrameEH)];
    GVAR(camFrameEH) = -1;
};
if (GVAR(camEndedEH) >= 0) then {
    removeMissionEventHandler ["Ended", GVAR(camEndedEH)];
    GVAR(camEndedEH) = -1;
};
if (GVAR(camMPEndedEH) >= 0) then {
    removeMissionEventHandler ["MPEnded", GVAR(camMPEndedEH)];
    GVAR(camMPEndedEH) = -1;
};
if (GVAR(camUnloadEH) >= 0) then {
    // A null display (already closed) ignores the removal.
    private _display = findDisplay 46;
    _display displayRemoveEventHandler ["Unload", GVAR(camUnloadEH)];
    GVAR(camUnloadEH) = -1;
};
if (!isNull GVAR(camUnit)) then {
    if (GVAR(camKilledEH) >= 0) then {
        GVAR(camUnit) removeEventHandler ["Killed", GVAR(camKilledEH)];
    };
    if (GVAR(camRespawnEH) >= 0) then {
        GVAR(camUnit) removeEventHandler ["Respawn", GVAR(camRespawnEH)];
    };
};
GVAR(camKilledEH) = -1;
GVAR(camRespawnEH) = -1;
GVAR(camUnit) = objNull;

{
    {ctrlDelete _x} forEach (_x select 1);
} forEach GVAR(camCtrls);
GVAR(camCtrls) = [];

{
    private _camera = _y get "camera";
    if (!isNull _camera) then {
        detach _camera;
        _camera cameraEffect ["Terminate", "Back", _y get "name"];
        camDestroy _camera;
    };
} forEach GVAR(camViews);
GVAR(camViews) = createHashMap;
GVAR(camMirror) = false;

if (GVAR(camActive)) then {
    private _reply = ("armatak" callExtension ["uas:r2t_stop", []]) select 0;
    "armatak" callExtension ["log", [["info", format ["UAV camera stream stopped (%1): %2", [_reason, "restart"] select (_reason isEqualTo ""), _reply]]]];
    if (_reason isNotEqualTo "" && {!_quiet}) then {
        [_reason, "warning", "UAS Video"] call EFUNC(main,notify);
    };
};

GVAR(camActive) = false;
GVAR(camUav) = objNull;
GVAR(camUrl) = "";
GVAR(camSources) = createHashMap;
GVAR(camSource) = "";
GVAR(camState) = "";
GVAR(camStates) = createHashMap;
GVAR(camKlv) = false;
