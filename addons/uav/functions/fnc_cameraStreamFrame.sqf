#include "..\script_component.hpp"
/*
 * EachFrame handler of the UAV camera stream: the only caller of
 * uas:r2t_cam_tick and uas:r2t_cam_capture. Moves each of our cameras onto
 * its camera source, keeps the hidden controls alive, points the seat path
 * at the player's seat and hands the due frames to the extension, all under
 * one graphics lock.
 *
 * Pose and zoom: fnc_cameraPose for each source, with no adjustment of our
 * own.
 *
 * Arguments:
 * None
 *
 * Return Value:
 * None
 */

private _uav = GVAR(camUav);
if (isNull _uav || {!alive _uav}) exitWith {["UAV lost, camera stream stopped"] call FUNC(stopCameraStream)};
if (!alive player) exitWith {["Player killed"] call FUNC(stopCameraStream)};
if ((getConnectedUAV player) isNotEqualTo _uav) exitWith {["UAV disconnected, camera stream stopped"] call FUNC(stopCameraStream)};
if (((values GVAR(camViews)) findIf {isNull (_x get "camera")}) >= 0) exitWith {["Camera lost, restarting"] call FUNC(stopCameraStream)};

{
    private _source = _x;
    private _view = _y;
    private _camera = _view get "camera";
    ([_uav, _source] call FUNC(cameraPose)) params ["_point", "_offset", "_dir", "_up", "_fov", "_exact"];
    _view set ["pose", [_point, _offset, _dir, _up]];
    _view set ["fov", _fov];
    _view set ["exact", _exact];
    // Attached at the engine's point: the camera moves with the UAV as it
    // is rendered. setPosASL each frame lagged the airframe by one frame.
    private _attach = [_uav, _point, _offset];
    if ((attachedTo _camera) isNotEqualTo _uav || {_attach isNotEqualTo (_view get "attach")}) then {
        _view set ["attach", _attach];
        if (_point isEqualTo "") then {
            _camera attachTo [_uav, _offset];
        } else {
            _camera attachTo [_uav, _offset, _point, false];
        };
    };
    if ((abs (_fov - (_view get "fovSet"))) > 0.0001) then {
        _view set ["fovSet", _fov];
        _camera camSetFov _fov;
        _camera camCommit 0;
    };
    // Relative to the UAV while attached.
    _camera setVectorDirAndUp [vectorNormalized _dir, vectorNormalized _up];

    private _crew = if (_source isEqualTo "driver") then {driver _uav} else {gunner _uav};
    private _vision = if (isNull _crew) then {0} else {currentVisionMode _crew};
    if (_vision isEqualType []) then {_vision = _vision param [0, 0]};
    if (_vision isNotEqualTo (_view get "vision")) then {
        _view set ["vision", _vision];
        (_view get "name") setPiPEffect [[0, 1, 2] param [_vision, 0]];
    };
} forEach GVAR(camViews);

private _textures = (values GVAR(camViews)) apply {_x get "texture"};
{
    private _display = findDisplay _x;
    if (!isNull _display) then {
        private _index = GVAR(camCtrls) findIf {(_x select 0) isEqualTo _display};
        private _ctrls = if (_index < 0) then {[]} else {(GVAR(camCtrls) select _index) select 1};
        if (_index < 0 || {(_ctrls findIf {isNull _x}) >= 0} || {(count _ctrls) isNotEqualTo (count _textures)}) then {
            {ctrlDelete _x} forEach _ctrls;
            _ctrls = _textures apply {
                private _ctrl = _display ctrlCreate ["RscPicture", -1];
                _ctrl ctrlSetPosition [safeZoneX, safeZoneY + safeZoneH - 2 * pixelH, 2 * pixelW, 2 * pixelH];
                _ctrl ctrlSetText _x;
                _ctrl ctrlCommit 0;
                _ctrl
            };
            if (_index < 0) then {
                GVAR(camCtrls) pushBack [_display, _ctrls];
            } else {
                GVAR(camCtrls) set [_index, [_display, _ctrls]];
            };
        };
    };
} forEach [46, 12, 160, 49];
GVAR(camCtrls) = GVAR(camCtrls) select {!isNull (_x select 0)};

// The seat path shows the seat the player holds, else the last one held.
if (GVAR(camMirror)) then {
    private _control = UAVControl _uav;
    private _seat = _control find player;
    private _role = if (_seat >= 0) then {_control param [_seat + 1, ""]} else {""};
    private _wanted = switch (_role) do {
        case "DRIVER": {"driver"};
        case "GUNNER": {"turret"};
        default {[GVAR(camSource), "turret"] select (GVAR(camSource) isEqualTo "")};
    };
    if (_wanted isNotEqualTo GVAR(camSource)) then {
        private _reply = ("armatak" callExtension ["uas:r2t_cam_follow", [R2T_MIRROR_KEY, (GVAR(camViews) get _wanted) get "key"]]) select 0;
        "armatak" callExtension ["log", [["info", format ["UAV camera seat path: %1 -> %2 (seat %3): %4", GVAR(camSource), _wanted, _role, _reply]]]];
        if ((_reply find "OK") isEqualTo 0) then {GVAR(camSource) = _wanted};
    };
};

private _keys = (values GVAR(camViews)) apply {_x get "key"};
if (GVAR(camMirror)) then {_keys pushBack R2T_MIRROR_KEY};
private _tick = ("armatak" callExtension ["uas:r2t_cam_tick", [_keys]]) select 0;
if ((_tick find "OK due=") isNotEqualTo 0) exitWith {};
private _due = (((_tick splitString " ") select 1) select [4]) splitString ",";
if (_due isEqualTo []) exitWith {};

// The 37 values of uas:r2t_tick_klv for one camera, from what it shows in
// this frame. World: x east, y north, z above sea level. Model: x right,
// y forward, z up.
private _metaValues = {
    params ["_view"];
    (_view get "pose") params ["_point", "_offset", "_dir", "_up"];
    private _fov = _view get "fov";
    private _sensor = if (_point isEqualTo "") then {
        _uav modelToWorldVisualWorld _offset
    } else {
        _uav modelToWorldVisualWorld ((_uav selectionPosition [_point, "Memory"]) vectorAdd _offset)
    };
    private _camDir = vectorNormalized _dir;
    private _camUp = vectorNormalized _up;
    // The picture's axes in the world, and its corners from the 16:9
    // frustum: _fov is tan(vfov / 2).
    private _wDir = vectorNormalized (_uav vectorModelToWorldVisual _camDir);
    private _wRight = vectorNormalized (_wDir vectorCrossProduct (_uav vectorModelToWorldVisual _camUp));
    private _wUp = _wRight vectorCrossProduct _wDir;
    private _halfW = _fov * R2T_OUT_W / R2T_OUT_H;
    private _ground = {
        params ["_sx", "_sy"];
        private _ray = vectorNormalized (_wDir vectorAdd (_wRight vectorMultiply (_sx * _halfW)) vectorAdd (_wUp vectorMultiply (_sy * _fov)));
        private _end = _sensor vectorAdd (_ray vectorMultiply R2T_GROUND_RAY);
        private _hit = terrainIntersectAtASL [_sensor, _end];
        // The sea surface comes first where the terrain is under water.
        if ((_ray select 2) < -0.0001 && {(_sensor select 2) > 0} && {_hit isEqualTo [0, 0, 0] || {(_hit select 2) < 0}}) then {
            private _t = (_sensor select 2) / -(_ray select 2);
            if (_t <= R2T_GROUND_RAY) then {_hit = _sensor vectorAdd (_ray vectorMultiply _t)};
        };
        if (_hit isEqualTo [0, 0, 0]) then {[]} else {_hit}
    };
    private _centre = [0, 0] call _ground;
    private _corners = [[-1, 1], [1, 1], [1, -1], [-1, -1]] apply {_x call _ground};
    private _allCorners = (_corners findIf {_x isEqualTo []}) < 0;

    private _values = _sensor + (vectorDirVisual _uav) + (vectorUpVisual _uav) + _camDir + _camUp + [_fov] + (velocity _uav) + [_view get "vision"];
    _values append ([[0, 0, 0, 0], [1] + _centre] select (_centre isNotEqualTo []));
    _values append ([[0] + ([0, 0, 0] + [0, 0, 0] + [0, 0, 0] + [0, 0, 0]), [1] + ((_corners select 0) + (_corners select 1) + (_corners select 2) + (_corners select 3))] select _allCorners);
    _values
};

private _entries = [];
{
    if ((_y get "key") in _due) then {
        _entries pushBack [_y get "key", if (GVAR(camKlv)) then {[_y] call _metaValues} else {[]}];
    };
} forEach GVAR(camViews);
private _reply = ("armatak" callExtension ["uas:r2t_cam_capture", [_entries]]) select 0;
if ((_reply find "ERR") isEqualTo 0 && {_reply isNotEqualTo GVAR(camKlvError)}) then {
    GVAR(camKlvError) = _reply;
    "armatak" callExtension ["log", [["error", format ["UAV camera capture refused: %1", _reply]]]];
};
