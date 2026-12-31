#include "..\script_component.hpp"

params [
    ["_uav", objNull, [objNull]],
    ["_uuid", "", [""]],
    ["_sysid", 0, [0]],
    ["_camera", "", [""]],
    ["_home", [], [[]]],
    ["_mslOffset", 0, [0]]
];

if (!hasInterface || {GVAR(observationPFH) < 0}) exitWith {false};
if (isNull _uav || {!alive _uav} || {!unitIsUAV _uav}) exitWith {false};
if (_uuid isEqualTo "" || {_sysid < 1 || {_sysid > 250}} || {_camera isEqualTo ""}) exitWith {false};
if (count _home isNotEqualTo 3 || {!(_home isEqualTypeAll 0)}) exitWith {false};

private _kind = if (_uav isKindOf "Plane") then {1} else {[2, 3] select (_uav isKindOf "Helicopter")};
private _source = [_uav, _uuid, _sysid, _kind, _camera, _home, _mslOffset];
if (_source isEqualTo GVAR(observationSource)) exitWith {true};
GVAR(observationGeneration) = GVAR(observationGeneration) + 1;
GVAR(observationSource) = _source;
true

