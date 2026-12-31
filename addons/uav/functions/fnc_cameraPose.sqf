#include "..\script_component.hpp"
/*
 * Pose of a UAV camera source for this frame, in the UAV's model space: the
 * camera is attached to the UAV at the source's memory point (so it moves
 * with the vehicle as rendered, with no frame of lag), and its direction
 * and up are set relative to the UAV. No adjustment of our own.
 *
 * - The player is in that view (cameraOn is the UAV, the player holds the
 *   source's seat in UAVControl, cameraView is GUNNER or INTERNAL): the
 *   direction, up and zoom of the player's camera are copied, and the zoom
 *   is kept for that source.
 * - Otherwise: turret direction from weaponDirection, driver direction fixed
 *   to the body (fnc_cameraSources); up from the UAV's up axis. The zoom of
 *   a view the player is not in cannot be read: the last zoom measured in
 *   that view is used, else the config initFov.
 *
 * Arguments:
 * 0: UAV <OBJECT>
 * 1: Source, "turret" or "driver" <STRING>
 * 2: Camera sources of the UAV, fnc_cameraSources <HASHMAP> (default: the
 *    stream's, GVAR camSources)
 *
 * Return Value:
 * [memoryPoint, modelOffset, modelDir, modelUp, fov, exact] <ARRAY>
 *   memoryPoint "" means attach at modelOffset from the model origin.
 */

params [["_uav", objNull, [objNull]], ["_source", "turret", [""]], ["_sources", GVAR(camSources), [createHashMap]]];

private _data = _sources getOrDefault [_source, []];
if (_data isEqualTo []) exitWith {["", [0, 0, 0], [0, 1, 0], [0, 0, 1], R2T_DEFAULT_FOV, false]};
_data params ["_role", "_posPoint", "_pair", "_initFov", "_turret", "_weapon", ["_fixedDir", []]];

private _point = {
    params ["_name"];
    if (_name isEqualTo "") exitWith {[]};
    private _p = _uav selectionPosition [_name, "Memory"];
    if (_p isEqualTo [0, 0, 0]) exitWith {[]};
    _p
};
private _modelPos = [_posPoint] call _point;
private _attachPoint = [_posPoint, ""] select (_modelPos isEqualTo []);

private _control = UAVControl _uav;
private _seat = _control find player;
private _playerRole = if (_seat >= 0) then {_control param [_seat + 1, ""]} else {""};
private _exact = (cameraOn isEqualTo _uav) && {_playerRole isEqualTo _role} && {cameraView in ["GUNNER", "INTERNAL"]};

private _dir = [];
private _up = [];
if (_exact) then {
    private _eye = AGLToASL (positionCameraToWorld [0, 0, 0]);
    private _worldDir = (AGLToASL (positionCameraToWorld [0, 0, 1])) vectorDiff _eye;
    private _worldUp = (AGLToASL (positionCameraToWorld [0, 1, 0])) vectorDiff _eye;
    _dir = _uav vectorWorldToModelVisual _worldDir;
    _up = _uav vectorWorldToModelVisual _worldUp;
    // A point 0.57 deg right of the view axis gives tan(hfov / 2); the
    // camSetFov value is that over the screen aspect, i.e. tan(vfov / 2),
    // the same unit as the config initFov.
    private _screen = worldToScreen (positionCameraToWorld [100, 0, 10000]);
    if (_screen isNotEqualTo []) then {
        private _dx = (_screen select 0) - 0.5;
        if (_dx > 0.000001) then {
            GVAR(camFovs) set [_source, ((safeZoneW / 2) / _dx * 0.01) * safeZoneH / safeZoneW];
        };
    };
    if (diag_tickTime >= (GVAR(camCheckAt) getOrDefault [_source, 0])) then {
        // Logged with the status. pos: distance from the engine view to our
        // attach point, the UAV speed, and that distance over the distance
        // flown in one frame (about 1 means one frame of lag). driver: angle
        // between the engine view and the config driver direction.
        GVAR(camCheckAt) set [_source, diag_tickTime + 1];
        private _ours = if (_modelPos isEqualTo []) then {getPosASLVisual _uav} else {_uav modelToWorldVisualWorld _modelPos};
        private _dist = _eye vectorDistance _ours;
        private _speed = vectorMagnitude (velocity _uav);
        private _perFrame = _speed / (diag_fps max 1);
        GVAR(camPosCheck) = [
            round (_dist * 100) / 100,
            round (_speed * 10) / 10,
            if (_perFrame > 0.01) then {round (_dist / _perFrame * 100) / 100} else {-1}
        ];
        if (_fixedDir isNotEqualTo []) then {
            private _cos = ((vectorNormalized _dir) vectorDotProduct (vectorNormalized _fixedDir)) max -1 min 1;
            GVAR(camDriverCheck) = round ((acos _cos) * 10) / 10;
        };
    };
} else {
    if (_fixedDir isNotEqualTo []) then {
        _dir = _fixedDir;
    } else {
        private _weaponDir = if (_weapon isEqualTo "") then {[0, 0, 0]} else {_uav weaponDirection _weapon};
        private _pairPos = [_pair select 0] call _point;
        private _pairDir = [_pair select 1] call _point;
        private _pairVector = if (_pairPos isNotEqualTo [] && {_pairDir isNotEqualTo []}) then {_pairDir vectorDiff _pairPos} else {[]};
        _dir = switch (true) do {
            case ((vectorMagnitude _weaponDir) > 0.5): {_uav vectorWorldToModelVisual _weaponDir};
            case (_pairVector isNotEqualTo [] && {(vectorMagnitude _pairVector) > 0.0001}): {_pairVector};
            default {[0, 1, 0]};
        };
        if (diag_tickTime >= (GVAR(camCheckAt) getOrDefault [_source, 0])) then {
            // Logged with the status: memory pair vs weaponDirection and
            // lockCameraTo target vs weaponDirection, in degrees (-1: none).
            GVAR(camCheckAt) set [_source, diag_tickTime + 1];
            private _angle = {
                params ["_a", "_b"];
                acos ((((vectorNormalized _a) vectorDotProduct (vectorNormalized _b)) max -1) min 1)
            };
            private _hasWeapon = (vectorMagnitude _weaponDir) > 0.5;
            private _memAngle = -1;
            if (_hasWeapon && {_pairVector isNotEqualTo []}) then {
                _memAngle = [_uav vectorModelToWorldVisual _pairVector, _weaponDir] call _angle;
            };
            private _lockAngle = -1;
            private _locked = if (_turret isEqualTo []) then {nil} else {_uav lockedCameraTo _turret};
            if (!isNil "_locked" && {_hasWeapon}) then {
                private _target = if (_locked isEqualType objNull) then {getPosASLVisual _locked} else {_locked};
                if (_target isEqualType [] && {count _target == 3}) then {
                    _lockAngle = [_target vectorDiff (getPosASLVisual _uav), _weaponDir] call _angle;
                };
            };
            GVAR(camDirCheck) = [round (_memAngle * 10) / 10, round (_lockAngle * 10) / 10];
        };
    };
    _dir = vectorNormalized _dir;
    private _right = _dir vectorCrossProduct [0, 0, 1];
    if ((vectorMagnitude _right) < 0.01) then {
        // Looking along the body's up axis: keep the UAV's nose at the top.
        _right = _dir vectorCrossProduct [0, 1, 0];
    };
    _up = _right vectorCrossProduct _dir;
};

[_attachPoint, [0, 0, 0], _dir, _up, GVAR(camFovs) getOrDefault [_source, _initFov], _exact]
